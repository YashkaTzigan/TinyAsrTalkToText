//! Windows-only dictation hotkeys and one-shot paste destinations.

use std::{
    cell::RefCell,
    marker::PhantomData,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    rc::Rc,
    sync::mpsc::{self, Receiver},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    System::{Com::*, Ole::*},
    UI::Accessibility::*,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::*,
    System::Threading::*,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Controls::{EM_GETPASSWORDCHAR, EM_REPLACESEL},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Cancel,
}
const MAIN: i32 = 0x4150;
const CANCEL: i32 = 0x4152;
const ESC: u32 = 0x1b;

pub(crate) fn safe_text(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 64 * 1024
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}
fn valid(m: u32, k: u32) -> bool {
    (1..=15).contains(&m)
        && if k == 0 {
            m.count_ones() >= 2
        } else {
            (8..=254).contains(&k) && !matches!(k,0x10..=0x12|0x5b|0x5c|0xa0..=0xa5)
        }
}
fn down(k: u32) -> bool {
    unsafe { GetAsyncKeyState(k as i32) < 0 }
}
fn modifiers() -> u32 {
    u32::from(down(0x12))
        | u32::from(down(0x11)) << 1
        | u32::from(down(0x10)) << 2
        | u32::from(down(0x5b) || down(0x5c)) << 3
}
fn released(key: u32) -> bool {
    modifiers() == 0 && !down(ESC) && !down(0x0d) && !down(0x09) && (key == 0 || !down(key))
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn register(hwnd: isize, id: i32, m: u32, k: u32) -> Result<(), String> {
    if unsafe { RegisterHotKey(hwnd as HWND, id, m | MOD_NOREPEAT, k) } != 0 {
        Ok(())
    } else {
        Err(format!(
            "Не удалось зарегистрировать сочетание (код Windows: {}).",
            unsafe { GetLastError() }
        ))
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Phase {
    Idle,
    Recording,
    Processing,
}
/// Owned by the window thread; call poll from its timer (typically every 25 ms).
pub struct Input {
    hwnd: isize,
    mods: u32,
    key: u32,
    toggle: bool,
    last_down: bool,
    main: i32,
    phase: Phase,
    lease: Option<OwnedHandle>,
    target: Option<Target>,
    session: Option<Watch>,
    cancel_registered: bool,
    _ui: PhantomData<Rc<()>>,
}
impl Input {
    pub fn new(hwnd: isize) -> Self {
        Self {
            hwnd,
            mods: 0,
            key: 0,
            toggle: false,
            last_down: false,
            main: 0,
            phase: Phase::Idle,
            lease: None,
            target: None,
            session: None,
            cancel_registered: false,
            _ui: PhantomData,
        }
    }
    pub fn configure(&mut self, mods: u32, key: u32, toggle: bool) -> Result<(), String> {
        if self.phase != Phase::Idle {
            return Err("Сначала завершите диктовку.".into());
        }
        if !valid(mods, key)
            || self.hwnd == 0
            || unsafe {
                GetWindowThreadProcessId(self.hwnd as HWND, null_mut()) != GetCurrentThreadId()
            }
        {
            return Err("Недопустимое окно или сочетание клавиш.".into());
        }
        if (self.mods, self.key) != (mods, key) {
            let next = if key == 0 {
                if self.lease.is_none() {
                    let h = unsafe {
                        CreateMutexW(null(), 0, wide("Local\\TinyAsr.ModifierShortcut").as_ptr())
                    };
                    let err = unsafe { GetLastError() };
                    let handle =
                        owned(h).ok_or("Не удалось зарезервировать сочетание модификаторов.")?;
                    if err == ERROR_ALREADY_EXISTS {
                        return Err("Сочетание используется другим экземпляром.".into());
                    }
                    self.lease = Some(handle);
                }
                0
            } else {
                let id = if self.main == MAIN { MAIN + 1 } else { MAIN };
                register(self.hwnd, id, mods, key)?;
                self.lease = None;
                id
            };
            if self.main != 0 {
                unsafe {
                    UnregisterHotKey(self.hwnd as HWND, self.main);
                }
            }
            self.main = next;
            self.mods = mods;
            self.key = key;
            self.last_down = key == 0 && modifiers() == mods;
        }
        self.toggle = toggle;
        Ok(())
    }
    pub fn on_message(&mut self, msg: u32, wparam: usize, lparam: isize) -> Option<Action> {
        if msg != WM_HOTKEY {
            return None;
        }
        if self.phase == Phase::Recording
            && wparam == CANCEL as usize
            && lparam == (ESC << 16) as isize
        {
            return self.finish(true);
        }
        if self.main != 0
            && wparam == self.main as usize
            && lparam == ((self.key << 16) | self.mods) as isize
        {
            self.press()
        } else {
            None
        }
    }
    pub fn poll(&mut self) -> Option<Action> {
        if self.mods == 0 || (self.key != 0 && self.phase != Phase::Recording) {
            return None;
        }
        let held = modifiers() == self.mods && (self.key == 0 || down(self.key));
        let escape = self.phase == Phase::Recording && down(ESC);
        match self.transition(held, escape)? {
            Action::Start => self.press(),
            Action::Stop => self.finish(false),
            Action::Cancel => self.finish(true),
        }
    }
    // Escape with held modifiers does not always produce the bare Esc WM_HOTKEY.
    // A modifier-only press is an edge, never a stream of keyboard events.
    fn transition(&mut self, held: bool, escape: bool) -> Option<Action> {
        let edge = held && !self.last_down && self.key == 0;
        self.last_down = held;
        match self.phase {
            Phase::Idle if edge => Some(Action::Start),
            Phase::Recording if self.key != ESC && escape => Some(Action::Cancel),
            Phase::Recording if (self.toggle && edge) || (!self.toggle && !held) => {
                Some(Action::Stop)
            }
            _ => None,
        }
    }
    fn press(&mut self) -> Option<Action> {
        if self.phase != Phase::Idle {
            return if self.phase == Phase::Recording && self.toggle {
                self.finish(false)
            } else {
                None
            };
        }
        // Занятый Esc не отключает диктовку: во время записи poll также проверяет Esc.
        self.cancel_registered = register(self.hwnd, CANCEL, 0, ESC).is_ok();
        self.session = inspect().and_then(Watch::new);
        self.target = self
            .session
            .as_ref()
            .and_then(|w| Target::capture(w, self.key));
        self.phase = Phase::Recording;
        Some(Action::Start)
    }
    fn finish(&mut self, cancel: bool) -> Option<Action> {
        self.release_cancel();
        self.phase = Phase::Processing;
        if cancel {
            self.session = None;
            self.target = None;
            Some(Action::Cancel)
        } else {
            Some(Action::Stop)
        }
    }
    pub fn take_target(&mut self) -> Option<Target> {
        self.target.take()
    }
    fn release_cancel(&mut self) {
        if std::mem::take(&mut self.cancel_registered) {
            unsafe {
                UnregisterHotKey(self.hwnd as HWND, CANCEL);
            }
        }
    }
    pub fn reset(&mut self) {
        self.release_cancel();
        self.session = None;
        self.target = None;
        self.phase = Phase::Idle;
        self.last_down = self.mods != 0 && self.key == 0 && modifiers() == self.mods;
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        self.reset();
        if self.main != 0 {
            unsafe {
                UnregisterHotKey(self.hwnd as HWND, self.main);
            }
        }
    }
}

// Metadata only: never inspect window titles, key streams, values or document text.
// Out-of-context events arrive on the installing thread's ordinary message pump.
struct FocusGuard {
    field: Field,
    invalid: AtomicBool,
    ax: Mutex<AxFocus>,
}
thread_local! { static HOOKS: RefCell<Vec<(HWINEVENTHOOK, Arc<FocusGuard>)>> = const { RefCell::new(Vec::new()) }; }
impl Field {
    fn invalidated_by(self, event: u32, hwnd: HWND, obj: i32, child: i32) -> bool {
        match event {
            EVENT_SYSTEM_FOREGROUND => hwnd as isize != self.root,
            // Для стандартного Edit HWND однозначно обозначает поле. В Qt один HWND
            // обслуживает много полей: такое же уведомление нельзя считать дубликатом.
            EVENT_OBJECT_FOCUS => {
                !(self.native && hwnd as isize == self.focus && obj == OBJID_CLIENT && child == 0)
            }
            _ => false,
        }
    }
}
// Chromium publishes a synthetic focus notification when it first creates the
// accessibility tree. Keep the exact event, never just the shared window. A
// second distinct child invalidates the session even if focus returns to A.
#[derive(Default)]
struct AxFocus {
    event: Option<(isize, i32)>,
    sealed: bool,
}
impl AxFocus {
    fn record(&mut self, event: (isize, i32)) -> bool {
        if let Some(first) = self.event {
            return first == event;
        }
        if self.sealed {
            return false;
        }
        self.event = Some(event);
        true
    }
}
fn chromium_host(field: Field, hwnd: HWND) -> bool {
    let mut class = [0; 64];
    let mut pid = 0;
    unsafe {
        !hwnd.is_null()
            && GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid == field.pid
            && GetAncestor(hwnd, GA_ROOT) as isize == field.root
            && RealGetWindowClassW(hwnd, class.as_mut_ptr(), class.len() as u32) as usize
                == "Chrome_RenderWidgetHostHWND".len()
            && class
                .iter()
                .copied()
                .take("Chrome_RenderWidgetHostHWND".len())
                .eq("Chrome_RenderWidgetHostHWND".encode_utf16())
    }
}
unsafe extern "system" fn focus_event(
    h: HWINEVENTHOOK,
    ev: u32,
    hwnd: HWND,
    obj: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    HOOKS.with(|hooks| {
        if let Some((_, g)) = hooks.borrow().iter().find(|(k, _)| *k == h) {
            if ev == EVENT_OBJECT_FOCUS
                && !g.field.native
                && obj == OBJID_CLIENT
                && child < 0
                && chromium_host(g.field, hwnd)
                && g.ax
                    .lock()
                    .is_ok_and(|mut ax| ax.record((hwnd as isize, child)))
            {
                return;
            }
            if g.field.invalidated_by(ev, hwnd, obj, child) {
                g.invalid.store(true, Ordering::Release);
            }
        }
    });
}
struct Watch {
    hooks: Vec<HWINEVENTHOOK>,
    guard: Arc<FocusGuard>,
}
impl Watch {
    fn new(field: Field) -> Option<Self> {
        let mut w = Self {
            hooks: Vec::new(),
            guard: Arc::new(FocusGuard {
                field,
                invalid: AtomicBool::new(false),
                ax: Mutex::new(AxFocus::default()),
            }),
        };
        // Смена foreground важна в любом процессе; события внутренних полей — только в исходном.
        for (event, pid) in [
            (EVENT_SYSTEM_FOREGROUND, 0),
            (EVENT_OBJECT_FOCUS, field.pid),
        ] {
            let h = unsafe {
                SetWinEventHook(
                    event,
                    event,
                    null_mut(),
                    Some(focus_event),
                    pid,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if h.is_null() {
                return None;
            }
            HOOKS.with(|hooks| hooks.borrow_mut().push((h, w.guard.clone())));
            w.hooks.push(h);
        }
        (inspect() == Some(field)).then_some(w)
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.guard.invalid.store(true, Ordering::Release);
        for &h in &self.hooks {
            HOOKS.with(|hooks| hooks.borrow_mut().retain(|(k, _)| *k != h));
            unsafe {
                UnhookWinEvent(h);
            }
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Field {
    root: isize,
    focus: isize,
    pid: u32,
    thread: u32,
    focus_thread: u32,
    native: bool,
}
fn message(h: isize, msg: u32, wp: usize, lp: isize) -> Option<usize> {
    let mut out = 0;
    (unsafe {
        SendMessageTimeoutW(
            h as HWND,
            msg,
            wp,
            lp,
            SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            500,
            &mut out,
        )
    } != 0)
        .then_some(out)
}
fn inspect() -> Option<Field> {
    unsafe {
        let root = GetForegroundWindow();
        if root.is_null()
            || IsWindowEnabled(root) == 0
            || IsWindowVisible(root) == 0
            || IsIconic(root) != 0
        {
            return None;
        }
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(root, &mut pid);
        if pid == 0 || pid == GetCurrentProcessId() || thread == 0 {
            return None;
        }
        let mut g = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut g) == 0
            || g.hwndActive != root
            || g.flags & !GUI_CARETBLINKING != 0
            || !g.hwndMenuOwner.is_null()
            || !g.hwndMoveSize.is_null()
            || !g.hwndCapture.is_null()
        {
            return None;
        }
        let focus = g.hwndFocus;
        // У windowless-провайдера может не быть отдельного HWND фокуса.
        // В этом случае разрешён только UIA с проверенным предком в этом root.
        if focus.is_null() {
            return Some(Field {
                root: root as isize,
                focus: 0,
                pid,
                thread,
                focus_thread: 0,
                native: false,
            });
        }
        let mut fp = 0;
        let ft = GetWindowThreadProcessId(focus, &mut fp);
        if ft == 0
            || fp != pid
            || GetAncestor(focus, GA_ROOT) != root
            || IsWindowEnabled(focus) == 0
            || IsWindowVisible(focus) == 0
            || IsWindowUnicode(focus) == 0
        {
            return None;
        }
        let mut class = [0; 128];
        let n = RealGetWindowClassW(focus, class.as_mut_ptr(), class.len() as u32);
        if n == 0 {
            return None;
        }
        let native = class[..n as usize]
            .iter()
            .copied()
            .eq("Edit".encode_utf16());
        // Query the password character only after the token check in Target;
        // do not even message a higher-integrity process.
        let style = GetWindowLongW(focus, GWL_STYLE);
        if native && (style == 0 || style & (ES_READONLY | ES_PASSWORD | ES_NUMBER) != 0) {
            return None;
        }
        Some(Field {
            root: root as isize,
            focus: focus as isize,
            pid,
            thread,
            focus_thread: ft,
            native,
        })
    }
}
fn owned(h: HANDLE) -> Option<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(unsafe { OwnedHandle::from_raw_handle(h) })
    }
}
fn token_level(proc: HANDLE) -> Option<(u32, bool)> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(proc, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = owned(token)?;
        let t = token.as_raw_handle();
        let mut n = 0;
        let mut elevation = TOKEN_ELEVATION::default();
        if GetTokenInformation(
            t,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut n,
        ) == 0
        {
            return None;
        }
        // Aligned storage for TOKEN_MANDATORY_LABEL plus the integrity SID.
        let mut buf = [0usize; 64];
        if GetTokenInformation(
            t,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut n,
        ) == 0
        {
            return None;
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        if IsValidSid(sid) == 0 {
            return None;
        }
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some((
            *GetSidSubAuthority(sid, u32::from(count) - 1),
            elevation.TokenIsElevated != 0,
        ))
    }
}
fn allowed(proc: &OwnedHandle) -> bool {
    let Some((level, false)) = token_level(proc.as_raw_handle()) else {
        return false;
    };
    let mut protection = PROCESS_PROTECTION_LEVEL_INFORMATION::default();
    let known_unprotected = unsafe {
        GetProcessInformation(
            proc.as_raw_handle(),
            ProcessProtectionLevelInfo,
            (&mut protection as *mut PROCESS_PROTECTION_LEVEL_INFORMATION).cast(),
            size_of_val(&protection) as u32,
        ) != 0
            && protection.ProtectionLevel == PROTECTION_LEVEL_NONE
    };
    known_unprotected
        && level < 0x3000
        && token_level(unsafe { GetCurrentProcess() }).is_some_and(|(own, _)| own >= level)
}

// Plain IDs cross threads, never COM interfaces or borrowed process/window state.
pub struct Target {
    field: Field,
    process: OwnedHandle,
    id: Option<Vec<i32>>,
    pending: Option<Receiver<Option<Vec<i32>>>>,
    deadline: Instant,
    guard: Arc<FocusGuard>,
    key: u32,
}
impl Target {
    fn capture(w: &Watch, key: u32) -> Option<Self> {
        let field = w.guard.field;
        let process =
            owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, field.pid) })?;
        if !allowed(&process) {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(3000);
        let pending = if field.native {
            None
        } else {
            Some(capture_uia(field, w.guard.clone(), deadline)?)
        };
        // Не посылаем сообщения чужому UI и не ждём UIA до запуска микрофона.
        Some(Self {
            field,
            process,
            id: None,
            pending,
            deadline,
            guard: w.guard.clone(),
            key,
        })
    }
    pub(crate) fn resolve(&mut self) -> bool {
        if let Some(rx) = self.pending.take() {
            self.id = rx
                .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
                .ok()
                .flatten();
        }
        self.is_native() || self.id.is_some()
    }
    pub(crate) fn keys_released(&self) -> bool {
        released(self.key)
    }
    fn unmasked(&self) -> bool {
        !self.is_native() || message(self.field.focus, EM_GETPASSWORDCHAR, 0, 0) == Some(0)
    }
    fn same_window(&self) -> bool {
        !self.guard.invalid.load(Ordering::Acquire) && inspect() == Some(self.field)
    }
    pub(crate) fn is_native(&self) -> bool {
        self.field.native
    }
    pub(crate) fn is_current(&self) -> bool {
        self.same_window()
            && allowed(&self.process)
            && released(self.key)
            && self.unmasked()
            && (self.is_native()
                || self.id.is_some() && focused_id(self.field, None).as_ref() == self.id.as_ref())
            && self.same_window()
            && released(self.key)
    }
}

// A slow provider must not stall WndProc or accumulate per-press threads. It may
// only return metadata, never perform a deferred insertion after a timeout.
fn capture_uia(
    f: Field,
    guard: Arc<FocusGuard>,
    deadline: Instant,
) -> Option<Receiver<Option<Vec<i32>>>> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::AcqRel) {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("rech-field".into())
        .spawn(move || {
            let id = (!guard.invalid.load(Ordering::Acquire))
                .then(|| focused_id(f, Some(&guard)))
                .flatten();
            let timely = Instant::now() <= deadline && !guard.invalid.load(Ordering::Acquire);
            let _ = tx.send(id.filter(|_| timely));
            BUSY.store(false, Ordering::Release);
        })
        .is_err()
    {
        BUSY.store(false, Ordering::Release);
        return None;
    }
    Some(rx)
}
// Native Chromium UIA and its MSAA bridge have different runtime ID spaces.
// Compare the event against the host's focused object *in the same bridge*,
// bracketed by native UIA focus checks. Never read names, values or text.
fn same_ax_focus(ui: &IUIAutomation2, host: isize, child: i32) -> Option<()> {
    use windows::{Win32::System::Variant::*, core::Interface};
    struct Variant(VARIANT);
    impl Drop for Variant {
        fn drop(&mut self) {
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }
    let hwnd = windows::Win32::Foundation::HWND(host as _);
    unsafe {
        let mut event = None;
        let mut id = Variant(VARIANT::default());
        AccessibleObjectFromEvent(
            hwnd,
            OBJID_CLIENT as u32,
            child as u32,
            &mut event,
            &mut id.0,
        )
        .ok()?;
        if id.0.Anonymous.Anonymous.vt != VT_I4 || id.0.Anonymous.Anonymous.Anonymous.lVal != 0 {
            return None;
        }
        let event = ui.ElementFromIAccessible(&event?, 0).ok()?;
        let mut root: Option<IAccessible> = None;
        AccessibleObjectFromWindow(
            hwnd,
            OBJID_CLIENT as u32,
            &IAccessible::IID,
            (&mut root as *mut Option<IAccessible>).cast(),
        )
        .ok()?;
        let focus = Variant(root?.accFocus().ok()?);
        if focus.0.Anonymous.Anonymous.vt != VT_DISPATCH {
            return None;
        }
        let acc = focus
            .0
            .Anonymous
            .Anonymous
            .Anonymous
            .pdispVal
            .as_ref()?
            .cast::<IAccessible>()
            .ok()?;
        let current = ui.ElementFromIAccessible(&acc, 0).ok()?;
        (event.CurrentHasKeyboardFocus().ok()?.as_bool()
            && ui.CompareElements(&current, &event).ok()?.as_bool())
        .then_some(())
    }
}
fn focused_id(f: Field, capture: Option<&FocusGuard>) -> Option<Vec<i32>> {
    unsafe {
        if inspect() != Some(f) {
            return None;
        }
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        let _com = Apartment;
        let ui: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        ui.SetConnectionTimeout(400).ok()?;
        ui.SetTransactionTimeout(400).ok()?;
        let mut e = ui.GetFocusedElement().ok()?;
        // Chromium may expose an unfocused Pane while its AX tree starts.
        // Only retry during initial capture, with a matching renderer event.
        // Never change a captured editor, or retry a password/read-only field.
        if let Some(guard) = capture {
            for _ in 0..4 {
                if e.CurrentControlType().ok()? != UIA_PaneControlTypeId
                    || e.CurrentProcessId().ok()? as u32 != f.pid
                    || e.CurrentHasKeyboardFocus().ok()?.as_bool()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(60));
                if guard.invalid.load(Ordering::Acquire) || inspect() != Some(f) {
                    return None;
                }
                if guard.ax.lock().ok()?.event.is_some() {
                    e = ui.GetFocusedElement().ok()?;
                }
            }
        }
        // CurrentIsPassword returns the UIA default (false) on unsupported properties.
        // Never interpret an unknown password state as permission to type.
        use windows::Win32::System::Variant::{VT_BOOL, VariantClear};
        let mut pw = e
            .GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true)
            .ok()?;
        let unmasked =
            pw.Anonymous.Anonymous.vt == VT_BOOL && pw.Anonymous.Anonymous.Anonymous.boolVal.0 == 0;
        let _ = VariantClear(&mut pw);
        if e.CurrentProcessId().ok()? as u32 != f.pid
            || !e.CurrentHasKeyboardFocus().ok()?.as_bool()
            || !e.CurrentIsEnabled().ok()?.as_bool()
            || e.CurrentIsOffscreen().ok()?.as_bool()
            || !unmasked
        {
            return None;
        }
        // PID alone cannot distinguish two windows in the same process. Most Qt
        // widgets have no native handle; walk up to the hosting HWND, not a title.
        let mut node = e.clone();
        let walker = ui.RawViewWalker().ok()?;
        let mut linked = false;
        for _ in 0..32 {
            if node.CurrentProcessId().ok()? as u32 != f.pid {
                break;
            }
            let h = node.CurrentNativeWindowHandle().ok()?.0;
            if !h.is_null() {
                linked = GetAncestor(h, GA_ROOT) as isize == f.root;
                break;
            }
            node = walker.GetParentElement(&node).ok()?;
        }
        if !linked {
            return None;
        }
        let kind = e.CurrentControlType().ok()?;
        if ![
            UIA_EditControlTypeId,
            UIA_DocumentControlTypeId,
            UIA_CustomControlTypeId,
        ]
        .contains(&kind)
        {
            return None;
        }
        let value = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId);
        let text = e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId);
        if kind == UIA_CustomControlTypeId && text.is_err() {
            return None;
        }
        if let Ok(value) = value {
            if value.CurrentIsReadOnly().ok()?.as_bool() {
                return None;
            }
        } else {
            // Word exposes a TextPattern instead of a ValuePattern. Ask for the
            // selection's attribute only; do not fetch the document or its contents.
            let selection = text.ok()?.GetSelection().ok()?;
            if selection.Length().ok()? != 1 {
                return None;
            }
            let mut v = selection
                .GetElement(0)
                .ok()?
                .GetAttributeValue(UIA_IsReadOnlyAttributeId)
                .ok()?;
            let writable = v.Anonymous.Anonymous.vt == VT_BOOL
                && v.Anonymous.Anonymous.Anonymous.boolVal.0 == 0;
            let _ = VariantClear(&mut v);
            if !writable {
                return None;
            }
        }
        let array = e.GetRuntimeId().ok()?;
        if array.is_null() {
            return None;
        }
        struct Array(*mut SAFEARRAY);
        impl Drop for Array {
            fn drop(&mut self) {
                unsafe {
                    let _ = SafeArrayDestroy(self.0);
                }
            }
        }
        let _array = Array(array);
        if SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 4 {
            return None;
        }
        let lo = SafeArrayGetLBound(array, 1).ok()?;
        let hi = SafeArrayGetUBound(array, 1).ok()?;
        if !(0..64).contains(&hi.checked_sub(lo)?) {
            return None;
        }
        let mut id = Vec::new();
        for i in lo..=hi {
            let mut word = 0i32;
            SafeArrayGetElement(array, &i, (&mut word as *mut i32).cast()).ok()?;
            id.push(word);
        }
        if let Some(guard) = capture {
            let event = {
                let mut ax = guard.ax.lock().ok()?;
                ax.sealed = true;
                ax.event
            };
            if let Some((host, child)) = event {
                if node.CurrentNativeWindowHandle().ok()?.0 as isize != host
                    || !chromium_host(f, host as HWND)
                    || kind != UIA_EditControlTypeId
                {
                    return None;
                }
                same_ax_focus(&ui, host, child)?;
            }
        }
        (ui.CompareElements(&e, &ui.GetFocusedElement().ok()?)
            .ok()?
            .as_bool()
            && inspect() == Some(f))
        .then_some(id)
    }
}

/// Run on a worker. Ok(false) means leave the transcript for manual insertion.
pub fn paste(target: Target, text: &str) -> Result<bool, String> {
    if !safe_text(text) || !target.is_current() {
        return Ok(false);
    }
    if !target.field.native {
        return Ok(false);
    }
    let data = wide(text);
    if !target.same_window() || !released(target.key) {
        return Ok(false);
    }
    // EM_REPLACESEL is a system-marshalled (< WM_USER) synchronous message.
    // No clipboard, focus restoration, synthetic key or whole-document replacement.
    message(target.field.focus, EM_REPLACESEL, 1, data.as_ptr() as isize)
        .map(|_| true)
        .ok_or_else(|| {
            "Поле не подтвердило обработку вставки. Проверьте результат перед повтором.".into()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_focus_changes_never_rebind_the_anchor() {
        let mut ax = AxFocus::default();
        assert!(ax.record((101, -47)));
        ax.sealed = true;
        assert!(ax.record((101, -47)));
        assert!(!ax.record((101, -48)));
        assert!(!ax.record((102, -47)));
        assert_eq!(ax.event, Some((101, -47)));
        let mut late = AxFocus {
            sealed: true,
            event: None,
        };
        assert!(!late.record((101, -47)));
    }

    #[test]
    fn transcript_is_not_a_sequence_of_commands() {
        assert!(safe_text("Съешь ещё 🍐"));
        for s in [
            "",
            " \u{a0}",
            "a\rb",
            "a\nb",
            "a\tb",
            "a\0b",
            "\u{85}",
            "a\u{2028}b",
            "a\u{2029}b",
        ] {
            assert!(!safe_text(s));
        }
    }

    #[test]
    fn valid_chords_exclude_lone_and_duplicate_modifiers() {
        assert!(valid(10, 0));
        assert!(valid(5, 0x79));
        assert!(valid(2, 0x1b));
        for (m, k) in [(1, 0), (0, 65), (16, 65), (3, 0x10), (2, 0xa5), (2, 0xff)] {
            assert!(!valid(m, k));
        }
    }

    #[test]
    fn modifier_hold_stops_once_and_never_restarts_during_processing() {
        let mut input = Input::new(0);
        input.mods = MOD_CONTROL | MOD_WIN;
        assert_eq!(input.transition(false, false), None);
        assert_eq!(input.transition(true, false), Some(Action::Start));
        input.phase = Phase::Recording;
        assert_eq!(input.transition(true, false), None);
        assert_eq!(input.transition(false, false), Some(Action::Stop));
        input.phase = Phase::Processing;
        assert_eq!(input.transition(true, false), None);
        input.mods = 0;
    }

    #[test]
    fn toggle_requires_a_new_edge_and_escape_wins_over_release() {
        let mut input = Input::new(0);
        input.toggle = true;
        input.phase = Phase::Recording;
        input.last_down = true;
        assert_eq!(input.transition(true, false), None);
        assert_eq!(input.transition(false, false), None);
        assert_eq!(input.transition(true, false), Some(Action::Stop));
        input.toggle = false;
        assert_eq!(input.transition(false, true), Some(Action::Cancel));
        input.key = ESC;
        assert_eq!(input.transition(true, true), None);
        input.phase = Phase::Processing;
    }

    #[test]
    fn ordinary_key_requires_an_exact_hotkey_message() {
        let mut input = Input::new(0);
        input.key = 0x78;
        input.mods = MOD_CONTROL;
        input.main = MAIN;
        assert_eq!(input.transition(true, false), None);
        assert_eq!(input.on_message(WM_HOTKEY, MAIN as usize, 0x780004), None);
        assert_eq!(input.on_message(WM_HOTKEY, CANCEL as usize, 0x1b0000), None);
        assert_eq!(input.on_message(WM_CHAR, MAIN as usize, 0x780002), None);
        input.main = 0;
    }

    #[test]
    fn worker_can_own_target() {
        fn send<T: Send>() {}
        send::<Target>();
    }
}
