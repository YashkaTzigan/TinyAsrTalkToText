//! Windows owns the controls; the message loop owns the controller and GDI resources.
#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    app::{App, Mode},
    settings::Settings,
};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, Registry::*},
        UI::{
            Controls::{Dialogs::*, *},
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    w,
};

#[path = "ui_draw.rs"]
mod draw;
#[path = "ui_settings.rs"]
mod editor;
#[path = "ui_overlay.rs"]
mod overlay;
use draw::Style;

const MAIN: *const u16 = w!("TinyAsrTalkToText.Main");
const SETTINGS: *const u16 = w!("TinyAsrTalkToText.Settings");
const TITLE: *const u16 = w!("TinyAsrTalkToText");
const TRAY: u32 = WM_APP + 1;
const SPEECH: i32 = 100;
const FILES: i32 = 101;
const THEME: i32 = 102;
const GEAR: i32 = 103;
const MIC: i32 = 104;
const REFRESH: i32 = 105;
const TEST: i32 = 106;
const RECORD: i32 = 107;
const OPEN: i32 = 108;
const DEMO: i32 = 109;
const CANCEL: i32 = 110;
const CLEANED: i32 = 111;
const ORIGINAL: i32 = 112;
const TIMES: i32 = 113;
const TEXT: i32 = 114;
const COPY: i32 = 115;
const SAVE: i32 = 116;
const LANGUAGE: i32 = 117;
const STATUS: i32 = 118;
const ELAPSED: i32 = 119;
const HINT: i32 = 120;
const COUNT: i32 = 121;
const PLACEHOLDER: i32 = 122;
const PROGRESS: i32 = 123;
const THEMES: [&str; 3] = ["system", "light", "dark"];
const LANGUAGES: [&str; 4] = ["auto", "ru", "en", "uk"];

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}
fn clock(seconds: f64) -> String {
    let s = seconds as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}
unsafe fn ctl(h: HWND, id: i32) -> HWND {
    GetDlgItem(h, id)
}
unsafe fn send(h: HWND, id: i32, msg: u32, w: usize, l: isize) -> isize {
    SendMessageW(ctl(h, id), msg, w, l)
}
unsafe fn text(h: HWND) -> String {
    let mut buf = vec![0; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n as usize])
}
unsafe fn label(h: HWND, id: i32, s: &str) {
    let c = ctl(h, id);
    if text(c) != s {
        SetWindowTextW(c, wide(s).as_ptr());
        InvalidateRect(c, null(), 1);
    }
}
unsafe fn show(h: HWND, id: i32, visible: bool) {
    let c = ctl(h, id);
    if (GetWindowLongW(c, GWL_STYLE) as u32 & WS_VISIBLE != 0) != visible {
        ShowWindow(c, if visible { SW_SHOWNA } else { SW_HIDE });
    }
}
unsafe fn enable(h: HWND, id: i32, enabled: bool) {
    let c = ctl(h, id);
    if (IsWindowEnabled(c) != 0) != enabled {
        EnableWindow(c, enabled as i32);
        InvalidateRect(c, null(), 1);
    }
}
unsafe fn choose(h: HWND, id: i32, idx: usize) {
    send(h, id, CB_SETCURSEL, idx, 0);
}
unsafe fn index(h: HWND, id: i32) -> usize {
    send(h, id, CB_GETCURSEL, 0, 0) as usize
}
unsafe fn add(h: HWND, id: i32, name: &str) {
    send(h, id, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
}
unsafe fn client(h: HWND) -> RECT {
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    r
}

struct Ui {
    main: Cell<HWND>,
    overlay: overlay::Overlay,
    settings: Cell<HWND>,
    controller: RefCell<Option<App>>,
    style: Style,
    icon: HICON,
    tray: Cell<bool>,
    taskbar_created: u32,
    modal: Cell<bool>,
    page: Cell<i32>,
    view: Cell<i32>,
    level: Cell<i32>,
    display: RefCell<String>,
    notice: RefCell<Option<(Instant, String)>>,
    status: RefCell<String>,
    last_mode: Cell<Option<Mode>>,
    closing: Cell<Option<Instant>>,
    keys: RefCell<Vec<u32>>,
}

impl Ui {
    unsafe fn new(overlay: overlay::Overlay) -> Self {
        // Single 48x48 BGRA image. Skip the ICO header and its directory entry.
        let ico = &include_bytes!("../assets/mic.ico")[22..];
        Self {
            main: Cell::default(),
            overlay,
            settings: Cell::default(),
            controller: RefCell::default(),
            style: Style::new(),
            icon: CreateIconFromResourceEx(
                ico.as_ptr(),
                ico.len() as u32,
                1,
                0x30000,
                0,
                0,
                LR_DEFAULTCOLOR,
            ),
            tray: Cell::default(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            modal: Cell::default(),
            page: Cell::new(SPEECH),
            view: Cell::new(CLEANED),
            level: Cell::default(),
            display: RefCell::default(),
            notice: RefCell::default(),
            status: RefCell::default(),
            last_mode: Cell::default(),
            closing: Cell::default(),
            keys: RefCell::default(),
        }
    }

    // Win32 can re-enter the window procedure synchronously (including inside a COM call).
    // Such a call must never get a second &mut App. Painting only reads the UI cache.
    fn app<R>(&self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        self.controller.try_borrow_mut().ok()?.as_mut().map(f)
    }
    fn modal(&self, open: bool) {
        self.modal.set(open);
        self.app(|app| app.set_modal(open));
    }
    unsafe fn error(&self, msg: &str) {
        let was_modal = self.modal.get();
        self.modal(true);
        let owner = if self.settings.get().is_null() {
            self.main.get()
        } else {
            self.settings.get()
        };
        MessageBoxW(owner, wide(msg).as_ptr(), TITLE, MB_OK | MB_ICONERROR);
        self.modal(was_modal);
    }
    fn notice(&self, s: &str) {
        self.notice.replace(Some((Instant::now(), s.into())));
    }

    unsafe fn window(&self, owner: HWND) -> Result<HWND, String> {
        let main = owner.is_null();
        let (class, title, mut width, mut height, flags) = if main {
            (MAIN, TITLE, 750, 688, WS_OVERLAPPEDWINDOW)
        } else {
            (
                SETTINGS,
                w!("Настройки · TinyAsrTalkToText"),
                486,
                640,
                WS_CAPTION | WS_SYSMENU | WS_THICKFRAME,
            )
        };
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        if !main {
            GetWindowRect(owner, &mut area);
        }
        let px = |n| self.style.px(n);
        width = px(width).min((area.right - area.left).max(px(486)));
        height = px(height).min((area.bottom - area.top).max(px(540)));
        let h = CreateWindowExW(
            0,
            class,
            title,
            flags | WS_CLIPCHILDREN,
            (area.left + area.right - width) / 2,
            (area.top + area.bottom - height) / 2,
            width,
            height,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            (self as *const Self).cast(),
        );
        if h.is_null() {
            Err(format!(
                "Не удалось открыть окно: {}",
                std::io::Error::last_os_error()
            ))
        } else {
            Ok(h)
        }
    }
    unsafe fn child(
        &self,
        h: HWND,
        id: i32,
        class: *const u16,
        name: &str,
        flags: u32,
    ) -> Result<HWND, String> {
        let c = CreateWindowExW(
            0,
            class,
            wide(name).as_ptr(),
            WS_CHILD | WS_VISIBLE | flags,
            0,
            0,
            0,
            0,
            h,
            id as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        if c.is_null() {
            return Err(format!("Не удалось создать элемент окна {id}."));
        }
        SendMessageW(c, WM_SETFONT, self.style.font(id) as usize, 0);
        Ok(c)
    }
    unsafe fn button(&self, h: HWND, id: i32, name: &str) -> Result<(), String> {
        self.child(h, id, w!("BUTTON"), name, WS_TABSTOP | BS_OWNERDRAW as u32)?;
        Ok(())
    }
    unsafe fn combo(&self, h: HWND, id: i32, values: &[&str]) -> Result<(), String> {
        self.child(
            h,
            id,
            w!("COMBOBOX"),
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | CBS_NOINTEGRALHEIGHT)
                    as u32,
        )?;
        for idx in [0, usize::MAX] {
            send(h, id, CB_SETITEMHEIGHT, idx, self.style.px(26) as isize);
        }
        for v in values {
            add(h, id, v);
        }
        Ok(())
    }
    unsafe fn edit(&self, h: HWND, id: i32, flags: i32) -> Result<(), String> {
        self.child(
            h,
            id,
            w!("EDIT"),
            "",
            WS_TABSTOP | WS_VSCROLL | (flags | ES_MULTILINE | ES_AUTOVSCROLL | ES_NOHIDESEL) as u32,
        )?;
        send(
            h,
            id,
            EM_SETLIMITTEXT,
            if id == TEXT { 0x7ffffffe } else { 256 * 1024 },
            0,
        );
        let margin = self.style.px(7);
        send(
            h,
            id,
            EM_SETMARGINS,
            (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize,
            (margin * 0x10001) as isize,
        );
        Ok(())
    }
    unsafe fn place(&self, h: HWND, id: i32, x: i32, y: i32, w: i32, height: i32) {
        let px = |n| self.style.px(n);
        SetWindowPos(
            ctl(h, id),
            null_mut(),
            px(x),
            px(y),
            px(w.max(1)),
            px(height.max(1)),
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
    unsafe fn build(&self, h: HWND) -> Result<(), String> {
        self.combo(h, THEME, &["Как в Windows", "Светлая", "Тёмная"])?;
        self.button(h, GEAR, "Настройки")?;
        self.button(h, SPEECH, "Диктовка")?;
        self.button(h, FILES, "Расшифровка файлов")?;
        self.combo(h, MIC, &[])?;
        for (id, name) in [
            (REFRESH, "Обновить микрофоны"),
            (TEST, "Проверить сигнал"),
            (RECORD, "Начать диктовку"),
            (OPEN, "Выбрать файл…"),
            (DEMO, "Тест речи"),
            (CLEANED, "Очищенный"),
            (ORIGINAL, "Исходный"),
            (TIMES, "Время слов"),
        ] {
            self.button(h, id, name)?;
        }
        self.edit(h, TEXT, ES_READONLY)?;
        for (id, name) in [
            (COPY, "Копировать"),
            (SAVE, "Сохранить .txt…"),
            (CANCEL, "Отменить"),
        ] {
            self.button(h, id, name)?;
        }
        self.combo(h, LANGUAGE, &["Авто", "Русский", "English", "Українська"])?;
        for (id, s, align) in [
            (STATUS, "", 0),
            (ELAPSED, "00:00", 1),
            (HINT, "", 1),
            (COUNT, "0 слов", 0),
            (PLACEHOLDER, "Здесь появится распознанный текст", 0),
            (PROGRESS, "", 1),
        ] {
            // SS_NOPREFIX keeps '&' in error messages and filenames intact.
            self.child(
                h,
                id,
                w!("STATIC"),
                s,
                align | 0x80 | if id == STATUS { 0x100 } else { 0 },
            )?;
        }
        self.layout(h);
        self.page(SPEECH);
        self.sync_settings();
        self.devices();
        DragAcceptFiles(h, 1);
        self.update(false);
        if SetTimer(h, 1, 60, None) == 0 {
            return Err("Не удалось запустить таймер интерфейса.".into());
        }
        Ok(())
    }
    unsafe fn layout(&self, h: HWND) {
        let (w, b) = self.style.size(h);
        let put = |id, x, y, width, height| self.place(h, id, x, y, width, height);
        put(THEME, w - 218, 18, 146, 180);
        put(GEAR, w - 62, 15, 38, 38);
        put(SPEECH, 24, 65, 122, 34);
        put(FILES, 152, 65, 198, 34);
        put(MIC, 24, 117, w - 266, 255);
        put(REFRESH, w - 232, 115, 38, 36);
        put(TEST, w - 184, 115, 160, 36);
        put(ELAPSED, w - 111, 165, 88, 29);
        put(RECORD, w / 2 - 122, 205, 244, 44);
        put(HINT, 20, 257, w - 40, 36);
        put(OPEN, w / 2 - 153, 201, 168, 42);
        put(DEMO, w / 2 + 25, 201, 128, 42);
        put(PROGRESS, 20, 256, w - 40, 30);
        put(CLEANED, w - 399, 305, 125, 32);
        put(ORIGINAL, w - 268, 305, 109, 32);
        put(TIMES, w - 153, 305, 117, 32);
        put(TEXT, 36, 349, w - 72, b - 481);
        put(PLACEHOLDER, 43, 350, w - 86, 34);
        put(COUNT, 42, b - 107, w - 354, 25);
        put(COPY, w - 314, b - 115, 119, 36);
        put(SAVE, w - 185, b - 115, 149, 36);
        let status_margin = if self.last_mode.get() == Some(Mode::Idle) {
            195
        } else {
            317
        };
        put(STATUS, 24, b - 53, w - status_margin, 49);
        put(CANCEL, w - 284, b - 50, 114, 36);
        put(LANGUAGE, w - 160, b - 48, 136, 175);
        InvalidateRect(h, null(), 1);
    }
    unsafe fn page(&self, page: i32) {
        self.page.set(page);
        let h = self.main.get();
        for id in [MIC, REFRESH, TEST, ELAPSED, RECORD, HINT] {
            show(h, id, page == SPEECH);
        }
        for id in [OPEN, DEMO, PROGRESS] {
            show(h, id, page == FILES);
        }
        for id in [SPEECH, FILES] {
            InvalidateRect(ctl(h, id), null(), 1);
        }
        InvalidateRect(h, null(), 1);
    }
    unsafe fn sync_settings(&self) {
        let Some((s, hotkey_error)) = self.app(|a| (a.settings.clone(), a.hotkey_error.clone()))
        else {
            return;
        };
        let h = self.main.get();
        choose(
            h,
            THEME,
            THEMES.iter().position(|&t| s.theme == t).unwrap_or(0),
        );
        choose(
            h,
            LANGUAGE,
            LANGUAGES.iter().position(|&t| s.language == t).unwrap_or(0),
        );
        let combo = editor::shortcut(&s);
        let action = if s.toggle {
            format!("Нажмите {combo} для старта и ещё раз для остановки.")
        } else {
            format!("Удерживайте {combo} и говорите.")
        };
        let paste = if s.paste {
            "Поставьте курсор в другом приложении."
        } else {
            "Автовставка выключена."
        };
        let hint = match hotkey_error {
            Some(e) => format!(
                "Глобальная диктовка недоступна: {}. Закройте другую копию TinyAsrTalkToText или выберите другое сочетание.",
                e.trim_end_matches('.')
            ),
            None => format!("{action} {paste}"),
        };
        label(h, HINT, &hint);
        self.style.theme(h, &s.theme);
    }
    unsafe fn devices(&self) {
        let h = self.main.get();
        let Some((devices, current)) =
            self.app(|a| (a.devices.clone(), a.settings.device_id.clone()))
        else {
            return;
        };
        send(h, MIC, CB_RESETCONTENT, 0, 0);
        if devices.is_empty() {
            add(h, MIC, "Микрофоны не найдены");
        }
        for (_, name) in &devices {
            add(h, MIC, name);
        }
        let selected = match current {
            Some(id) if !devices.is_empty() => devices
                .iter()
                .position(|(key, _)| key == &id)
                .unwrap_or(usize::MAX),
            _ => 0,
        };
        choose(h, MIC, selected);
    }
    unsafe fn update(&self, tick: bool) {
        let h = self.main.get();
        let Some(Some((
            mode,
            recognition,
            devices,
            has_mic,
            level,
            elapsed,
            progress,
            status,
            changed,
            has_times,
        ))) = self.app(|a| {
            if tick {
                a.tick();
            }
            let steady = tick && self.last_mode.get() == Some(a.mode);
            // Idle polling is only for shortcuts: don't scan a long transcript or redraw controls.
            if steady
                && a.mode == Mode::Idle
                && self.closing.get().is_none()
                && *self.status.borrow() == a.status
                && self.notice.borrow().is_none()
            {
                return None;
            }
            let reviewing = matches!(a.mode, Mode::Idle | Mode::Test);
            if reviewing && self.view.get() == TIMES && a.times.is_empty() {
                self.view.set(CLEANED);
            }
            let output = if reviewing {
                match self.view.get() {
                    ORIGINAL => &a.original,
                    TIMES => &a.times,
                    _ => &a.cleaned,
                }
            } else {
                &a.partial
            };
            let changed = if !(reviewing && steady) && *self.display.borrow() != *output {
                Some(output.clone())
            } else {
                None
            };
            let devices = !a.devices.is_empty();
            let has_mic = devices
                && a.settings
                    .device_id
                    .as_ref()
                    .is_none_or(|id| a.devices.iter().any(|(key, _)| key == id));
            Some((
                a.mode,
                if a.settings.show_overlay {
                    a.recognition_mode()
                } else {
                    None
                },
                devices,
                has_mic,
                a.level,
                a.elapsed,
                a.progress,
                a.status.clone(),
                changed,
                !a.times.is_empty(),
            ))
        })
        else {
            return;
        };
        let (idle, test, record, file) = (
            mode == Mode::Idle,
            mode == Mode::Test,
            mode == Mode::Dictation,
            mode == Mode::File,
        );
        if let Some(start) = self.closing.get() {
            if idle || start.elapsed() > Duration::from_secs(4) {
                DestroyWindow(h);
            }
            return;
        }
        self.overlay.sync(recognition, self.style.is_dark());
        if self.last_mode.replace(Some(mode)) != Some(mode) {
            self.notice.take();
            if record || test {
                self.page(SPEECH);
            } else if file {
                self.page(FILES);
            }
            self.tray_icon(if self.tray.get() { NIM_MODIFY } else { NIM_ADD });
            label(
                h,
                TEST,
                if test {
                    "Остановить тест"
                } else {
                    "Проверить сигнал"
                },
            );
            label(
                h,
                RECORD,
                if record {
                    "Завершить диктовку"
                } else {
                    "Начать диктовку"
                },
            );
            show(h, CANCEL, !idle);
            self.layout(h);
        }
        let files = self.page.get() == FILES;
        for (id, on) in [
            (GEAR, idle),
            (THEME, idle),
            (LANGUAGE, idle),
            (SPEECH, idle || !files),
            (FILES, idle || files),
            (MIC, (idle || test) && devices),
            (REFRESH, idle || test),
            (TEST, test || idle && has_mic),
            (RECORD, record || idle && has_mic),
            (DEMO, idle),
            (OPEN, idle),
            (CLEANED, idle || test),
            (ORIGINAL, idle || test),
            (TIMES, (idle || test) && has_times),
        ] {
            enable(h, id, on);
        }
        if let Some(result) = changed {
            let count = result.split_whitespace().count();
            let noun = match (count % 100, count % 10) {
                (11..=14, _) => "слов",
                (_, 1) => "слово",
                (_, 2..=4) => "слова",
                _ => "слов",
            };
            label(
                h,
                COUNT,
                &if self.view.get() == TIMES && idle {
                    format!("Строк: {}", result.lines().count())
                } else {
                    format!("{count} {noun}")
                },
            );
            SetWindowTextW(ctl(h, TEXT), wide(&crlf(&result)).as_ptr());
            if !idle {
                send(h, TEXT, EM_SETSEL, usize::MAX, -1);
                send(h, TEXT, EM_SCROLLCARET, 0, 0);
            }
            self.display.replace(result);
        }
        let empty = self.display.borrow().is_empty();
        show(h, TEXT, !empty);
        show(h, PLACEHOLDER, empty);
        enable(h, COPY, !empty);
        enable(h, SAVE, !empty);
        if !files {
            label(h, ELAPSED, &clock(elapsed));
            let level = (level.clamp(0., 1.) * 48.).round() as i32;
            if self.level.replace(level) != level {
                self.style.redraw_meter(h);
            }
        } else {
            let progress = if file {
                format!("Распознано: {}", clock(progress))
            } else {
                String::new()
            };
            label(h, PROGRESS, &progress);
        }
        if *self.status.borrow() != status {
            self.status.replace(status);
            self.notice.take();
        }
        if self
            .notice
            .borrow()
            .as_ref()
            .is_some_and(|(start, _)| start.elapsed() >= Duration::from_secs(3))
        {
            self.notice.take();
        }
        let msg = self
            .notice
            .borrow()
            .as_ref()
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| self.status.borrow().clone());
        label(h, STATUS, &msg);
    }
    unsafe fn command(&self, h: HWND, id: i32, code: u32) {
        if h == self.settings.get() {
            self.editor_command(h, id, code);
            return;
        }
        if self.modal.get() || !(SPEECH..=STATUS).contains(&id) || IsWindowEnabled(ctl(h, id)) == 0
        {
            return;
        }
        if matches!(id, MIC | THEME | LANGUAGE) {
            if code != CBN_SELCHANGE {
                return;
            }
        } else if code != BN_CLICKED {
            return;
        }
        match id {
            SPEECH | FILES => self.page(id),
            GEAR => {
                if let Err(e) = self.open_editor() {
                    self.error(&e);
                }
            }
            LANGUAGE | THEME => {
                let idx = index(h, id);
                if let Some(Err(e)) = self.app(|a| {
                    let mut s = a.settings.clone();
                    if id == LANGUAGE {
                        s.language = LANGUAGES.get(idx).ok_or("Выберите язык.")?.to_string();
                    } else {
                        s.theme = THEMES.get(idx).ok_or("Выберите тему.")?.to_string();
                    }
                    a.apply(s)
                }) {
                    self.error(&e);
                }
                self.sync_settings();
            }
            MIC => {
                let idx = index(h, id);
                self.app(|a| {
                    if let Some((id, _)) = a.devices.get(idx) {
                        a.select_device(id.clone());
                    }
                });
                self.devices();
            }
            REFRESH => {
                self.app(App::refresh_devices);
                self.devices();
            }
            TEST => {
                self.app(|a| {
                    if matches!(a.mode, Mode::Test) {
                        a.stop()
                    } else {
                        a.test()
                    }
                });
            }
            RECORD => {
                self.app(|a| {
                    if matches!(a.mode, Mode::Dictation) {
                        a.stop()
                    } else {
                        a.dictate()
                    }
                });
            }
            STATUS => {
                let message = text(ctl(h, STATUS));
                self.modal(true);
                MessageBoxW(h, wide(&message).as_ptr(), TITLE, MB_ICONINFORMATION);
                self.modal(false);
            }
            OPEN | SAVE => {
                // The worker can finish while the common dialog pumps window messages.
                let snapshot = (id == SAVE).then(|| self.display.borrow().clone());
                self.modal(true);
                let path = dialog(h, id == SAVE);
                self.modal(false);
                match path {
                    Err(e) => self.error(&e),
                    Ok(Some(path)) if id == OPEN => {
                        self.app(|a| a.file(path));
                    }
                    Ok(Some(path)) => {
                        let result = std::fs::write(path, snapshot.unwrap_or_default().as_bytes());
                        match result {
                            Ok(_) => self.notice("Текст сохранён"),
                            Err(e) => self.error(&format!("Не удалось сохранить текст: {e}")),
                        }
                    }
                    _ => {}
                }
            }
            DEMO => {
                self.app(App::demo);
            }
            CANCEL => {
                self.app(App::cancel);
            }
            CLEANED | ORIGINAL | TIMES => {
                self.view.set(id);
                for button in [CLEANED, ORIGINAL, TIMES] {
                    InvalidateRect(ctl(h, button), null(), 1);
                }
            }
            COPY => {
                let result = clipboard(h, &crlf(&self.display.borrow()));
                if result {
                    self.notice("Скопировано в буфер обмена")
                } else {
                    self.error("Не удалось скопировать текст. Буфер обмена занят.");
                }
            }
            _ => return,
        }
        self.update(false);
    }
    unsafe fn dropped(&self, drop: HDROP) {
        let n = DragQueryFileW(drop, 0, null_mut(), 0);
        let mut buf = vec![0; n as usize + 1];
        let len = DragQueryFileW(drop, 0, buf.as_mut_ptr(), n + 1);
        let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
        DragFinish(drop);
        if self.modal.get() {
            return;
        }
        if count != 1 || len == 0 {
            self.error("Перетащите один аудио- или видеофайл.");
            return;
        }
        let path = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
        if self.app(|a| matches!(a.mode, Mode::Idle)) == Some(true) {
            self.page(FILES);
            self.app(|a| a.file(path));
            self.update(false);
        } else {
            self.notice("Сначала завершите текущую операцию.");
        }
    }
    unsafe fn tray_icon(&self, action: u32) {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.main.get(),
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let state = match self.last_mode.get().unwrap_or(Mode::Idle) {
            Mode::Idle => "Готово",
            Mode::Test => "Проверка микрофона",
            Mode::Dictation => "Идёт диктовка",
            Mode::File => "Обработка файла",
            Mode::Finishing => "Завершение",
        };
        let tip = wide(&format!("TinyAsrTalkToText · {state}"));
        data.szTip[..tip.len()].copy_from_slice(&tip);
        let ok = Shell_NotifyIconW(action, &data) != 0;
        self.tray.set(ok && action != NIM_DELETE);
        if !ok && action == NIM_MODIFY {
            self.tray_icon(NIM_ADD);
        }
    }
    unsafe fn tray_action(&self, event: u32) {
        let h = self.main.get();
        if self.modal.get() {
            if !self.settings.get().is_null() {
                SetForegroundWindow(self.settings.get());
            }
            return;
        }
        let action = match event {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => 1,
            WM_RBUTTONUP => {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, 1, w!("Открыть TinyAsrTalkToText"));
                AppendMenuW(menu, MF_STRING, 2, w!("Выход"));
                let mut p = POINT::default();
                GetCursorPos(&mut p);
                SetForegroundWindow(h);
                let id = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    p.x,
                    p.y,
                    0,
                    h,
                    null(),
                );
                DestroyMenu(menu);
                PostMessageW(h, WM_NULL, 0, 0);
                id
            }
            _ => return,
        };
        if action == 1 {
            ShowWindow(h, SW_RESTORE);
            SetForegroundWindow(h);
        } else if action == 2 {
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
    }
    unsafe fn handle(&self, h: HWND, m: u32, w: usize, l: isize) -> isize {
        let main = h == self.main.get();
        match m {
            WM_COMMAND => self.command(h, (w & 0xffff) as i32, (w >> 16) as u32),
            WM_HOTKEY if main => {
                self.app(|a| a.on_message(m, w, l));
                self.update(false);
            }
            // The controller polls global shortcuts even when this HWND is hidden in the tray.
            WM_TIMER if main && w == 1 => self.update(true),
            WM_DROPFILES if main => self.dropped(w as HDROP),
            WM_SIZE if main && w as u32 == SIZE_MINIMIZED => {
                if self.tray.get() {
                    ShowWindow(h, SW_HIDE);
                }
            }
            WM_SIZE if main => self.layout(h),
            WM_SIZE if h == self.settings.get() => self.layout_editor(h),
            WM_GETMINMAXINFO => {
                let size = &mut *(l as *mut MINMAXINFO);
                let settings = GetWindow(h, GW_OWNER) != null_mut();
                size.ptMinTrackSize.x = self.style.px(if settings { 470 } else { 622 });
                size.ptMinTrackSize.y = self.style.px(if settings { 570 } else { 575 });
                return DefWindowProcW(h, m, w, l);
            }
            WM_SETTINGCHANGE if main => {
                if self.app(|a| a.settings.theme == "system") == Some(true) {
                    self.style.theme(h, "system");
                    if !self.settings.get().is_null() {
                        self.style.apply_theme(self.settings.get());
                    }
                }
            }
            WM_PAINT => self.paint(h),
            WM_ERASEBKGND => return 1,
            WM_DRAWITEM if l != 0 => {
                self.draw_item(&*(l as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_MEASUREITEM if l != 0 => {
                (*(l as *mut MEASUREITEMSTRUCT)).itemHeight = self.style.px(26) as u32;
                return 1;
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
                return self.style.colors(w as HDC, l as HWND);
            }
            TRAY if main => self.tray_action(l as u32),
            msg if msg != 0 && msg == self.taskbar_created && main => self.tray_icon(NIM_ADD),
            WM_CLOSE if main => {
                if !self.modal.get() {
                    if self.app(|a| a.mode == Mode::Idle) == Some(true) {
                        DestroyWindow(h);
                    } else {
                        // Let the worker release the microphone and its temporary recording.
                        self.closing.set(Some(Instant::now()));
                        self.overlay.sync(None, self.style.is_dark());
                        self.modal(true);
                        self.app(App::cancel);
                        ShowWindow(h, SW_HIDE);
                    }
                }
            }
            WM_CLOSE => self.close_editor(),
            WM_DESTROY if main => {
                KillTimer(h, 1);
                self.overlay.close();
                self.tray_icon(NIM_DELETE);
                PostQuitMessage(0);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                return DefWindowProcW(h, m, w, l);
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        0
    }
}

unsafe extern "system" fn procedure(h: HWND, m: u32, w: usize, l: isize) -> isize {
    if m == WM_NCCREATE {
        let create = &*(l as *const CREATESTRUCTW);
        SetWindowLongPtrW(h, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    // The Ui lives at a stable address until both windows have been destroyed.
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Ui;
    if ptr.is_null() {
        DefWindowProcW(h, m, w, l)
    } else {
        (*ptr).handle(h, m, w, l)
    }
}

pub fn run() -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        let ui = Ui::new(overlay::Overlay::new()?);
        let instance = GetModuleHandleW(null());
        for name in [MAIN, SETTINGS] {
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hIcon: ui.icon,
                lpszClassName: name,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(format!(
                    "Не удалось зарегистрировать окно: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        let h = ui.window(null_mut())?;
        ui.main.set(h);
        ui.controller.replace(Some(App::new(h as isize)));
        if let Err(e) = ui.build(h) {
            DestroyWindow(h);
            return Err(e);
        }
        ShowWindow(h, SW_SHOWNORMAL);
        SetFocus(ctl(h, RECORD));
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                0 => break,
                -1 => {
                    DestroyWindow(h);
                    return Err("Ошибка очереди сообщений Windows.".into());
                }
                _ => {}
            }
            let dialog = if ui.settings.get().is_null() {
                h
            } else {
                ui.settings.get()
            };
            if msg.message == WM_KEYDOWN {
                let focus = GetFocus();
                let id = GetDlgCtrlID(focus);
                let combo = matches!(id, LANGUAGE | THEME | MIC | editor::KEY | editor::THREADS);
                let dropped = combo && SendMessageW(focus, CB_GETDROPPEDSTATE, 0, 0) != 0;
                if msg.wParam == VK_ESCAPE as usize && !dropped {
                    if dialog != h {
                        ui.close_editor();
                    } else if ui.app(|a| !matches!(a.mode, Mode::Idle)) == Some(true) {
                        ui.app(App::cancel);
                    }
                    continue;
                }
                if msg.wParam == VK_RETURN as usize && !dropped && !combo && id != editor::DICT {
                    if focus != h && focus != dialog {
                        SendMessageW(focus, BM_CLICK, 0, 0);
                    }
                    continue;
                }
                if msg.wParam == b'A' as usize
                    && GetKeyState(VK_CONTROL as i32) < 0
                    && matches!(id, TEXT | editor::DICT)
                {
                    SendMessageW(focus, EM_SETSEL, 0, -1);
                    continue;
                }
            }
            if IsDialogMessageW(dialog, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        ui.controller.take();
        for name in [MAIN, SETTINGS] {
            UnregisterClassW(name, instance);
        }
        if !ui.icon.is_null() {
            DestroyIcon(ui.icon);
        }
        Ok(())
    }
}

unsafe fn dialog(h: HWND, save: bool) -> Result<Option<PathBuf>, String> {
    let mut buf = vec![0u16; 32768];
    if save {
        let name = wide("Расшифровка.txt");
        buf[..name.len()].copy_from_slice(&name);
    }
    let mut d = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: h,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrFilter: if save {
            w!("Текст UTF-8 (*.txt)\0*.txt\0")
        } else {
            w!(
                "Аудио и видео\0*.wav;*.mp3;*.flac;*.m4a;*.aac;*.ogg;*.opus;*.mp4;*.mkv;*.webm;*.mov;*.mka;*.oga\0Все файлы\0*.*\0"
            )
        },
        lpstrDefExt: if save { w!("txt") } else { null() },
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_PATHMUSTEXIST
            | OFN_DONTADDTORECENT
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    let ok = if save {
        GetSaveFileNameW(&mut d)
    } else {
        GetOpenFileNameW(&mut d)
    };
    if ok == 0 {
        let code = CommDlgExtendedError();
        return if code == 0 {
            Ok(None)
        } else {
            Err(format!("Ошибка диалога выбора файла: {code}"))
        };
    }
    let n = buf
        .iter()
        .position(|c| *c == 0)
        .ok_or("Слишком длинное имя файла.")?;
    Ok(Some(PathBuf::from(OsString::from_wide(&buf[..n]))))
}
unsafe fn clipboard(h: HWND, s: &str) -> bool {
    const UNICODE_TEXT: u32 = 13;
    let data = wide(s);
    let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
    if mem.is_null() {
        return false;
    }
    let dst = GlobalLock(mem).cast::<u16>();
    if dst.is_null() {
        GlobalFree(mem);
        return false;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
    GlobalUnlock(mem);
    if OpenClipboard(h) == 0 {
        GlobalFree(mem);
        return false;
    }
    let ok = EmptyClipboard() != 0 && !SetClipboardData(UNICODE_TEXT, mem).is_null();
    CloseClipboard();
    if !ok {
        GlobalFree(mem);
    }
    ok
}
