//! An unowned status window: minimizing the main HWND must not hide this one.
use super::*;

const CLASS: *const u16 = w!("TinyAsrTalkToText.RecognitionOverlay");
const FLAGS: u32 =
    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;

// Only an integer presentation state goes in GWLP_USERDATA, never an App/Ui pointer.
#[derive(Clone, Copy)]
#[repr(isize)]
enum Phase {
    Listening = 1,
    Finalizing,
    File,
}
impl Phase {
    fn caption(self) -> *const u16 {
        match self {
            Self::Listening => w!("Слушаю"),
            Self::Finalizing => w!("Завершаю диктовку"),
            Self::File => w!("Распознаю файл"),
        }
    }
}

pub(super) struct Overlay {
    window: Cell<HWND>,
    bounds: Cell<Option<(i32, i32, i32, i32)>>,
}
impl Overlay {
    pub(super) unsafe fn new() -> Result<Self, String> {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "Не удалось зарегистрировать индикатор: {}",
                std::io::Error::last_os_error()
            ));
        }
        let h = CreateWindowExW(
            FLAGS,
            CLASS,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        // WS_EX_TRANSPARENT on a layered window passes mouse input through even to other processes.
        if h.is_null() || SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA) == 0 {
            let e = std::io::Error::last_os_error();
            if !h.is_null() {
                DestroyWindow(h);
            }
            UnregisterClassW(CLASS, instance);
            return Err(format!("Не удалось создать индикатор: {e}"));
        }
        Ok(Self {
            window: Cell::new(h),
            bounds: Cell::default(),
        })
    }

    pub(super) unsafe fn sync(&self, mode: Option<Mode>, dark: bool) {
        let h = self.window.get();
        if h.is_null() {
            return;
        }
        let phase = match mode {
            Some(Mode::Dictation) => Phase::Listening,
            Some(Mode::Finishing) => Phase::Finalizing,
            Some(Mode::File) => Phase::File,
            _ => {
                if self.bounds.take().is_some() {
                    ShowWindow(h, SW_HIDE);
                }
                return;
            }
        };
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let r = info.rcWork;
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let px = |n| (n * dpi + 48) / 96;
        let width = px(208).min(r.right - r.left);
        let height = px(42).min(r.bottom - r.top);
        let x = (r.right - px(16) - width).max(r.left);
        let y = (r.bottom - px(16) - height).max(r.top);
        let bounds = (x, y, width, height);
        let first = self.bounds.get().is_none();
        if self.bounds.get() != Some(bounds) {
            if SetWindowPos(
                h,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            ) == 0
            {
                return;
            }
            self.bounds.set(Some(bounds));
        }
        let state = phase as isize | ((dark as isize) << 4);
        if state != GetWindowLongPtrW(h, GWLP_USERDATA) {
            SetWindowLongPtrW(h, GWLP_USERDATA, state);
            SetWindowTextW(h, phase.caption());
            InvalidateRect(h, null(), 0);
        }
        if first {
            ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }

    pub(super) unsafe fn close(&self) {
        let h = self.window.replace(null_mut());
        if !h.is_null() {
            DestroyWindow(h);
            UnregisterClassW(CLASS, GetModuleHandleW(null()));
        }
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            self.close();
        }
    }
}

unsafe extern "system" fn procedure(h: HWND, m: u32, w: usize, l: isize) -> isize {
    match m {
        WM_NCHITTEST => HTTRANSPARENT as isize,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_CLOSE => 0, // Only the UI thread's Overlay owns this HWND's lifetime.
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let state = GetWindowLongPtrW(h, GWLP_USERDATA);
            let dark = state & 16 != 0;
            let phase = match state & 15 {
                2 => Phase::Finalizing,
                3 => Phase::File,
                _ => Phase::Listening,
            };
            let dpi = GetDpiForWindow(h).max(96) as i32;
            let px = |n| (n * dpi + 48) / 96;
            let mut r = client(h);
            let brush = GetStockObject(DC_BRUSH);
            SetDCBrushColor(dc, if dark { 0x332e22 } else { 0xffffff });
            FillRect(dc, &r, brush);
            let accent = match phase {
                Phase::Listening => {
                    if dark {
                        0xcfe172
                    } else {
                        0x656b09
                    }
                }
                Phase::Finalizing => {
                    if dark {
                        0x78c5ff
                    } else {
                        0x005d93
                    }
                }
                Phase::File => {
                    if dark {
                        0xffc799
                    } else {
                        0xa35c2c
                    }
                }
            };
            SetDCBrushColor(dc, accent);
            FrameRect(dc, &r, brush);
            FillRect(
                dc,
                &RECT {
                    left: px(12),
                    top: px(12),
                    right: px(17),
                    bottom: r.bottom - px(12),
                },
                brush,
            );
            let font = CreateFontW(
                -px(16),
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(dc, font);
            SetTextColor(dc, if dark { 0xf5f6ed } else { 0x302a18 });
            SetBkMode(dc, TRANSPARENT as i32);
            r.left += px(28);
            r.right -= px(8);
            DrawTextW(
                dc,
                phase.caption(),
                -1,
                &mut r,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(dc, old);
            DeleteObject(font);
            EndPaint(h, &ps);
            0
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId};

    #[test]
    fn overlay_lifecycle_preserves_focus_on_private_desktop() {
        // Do not switch the input desktop, send keyboard input, enumerate devices, or start App.
        unsafe {
            let name = wide(&format!(
                "TinyAsrTalkToTextOverlayTest_{}_{}",
                std::process::id(),
                GetCurrentThreadId()
            ));
            let desk = CreateDesktopW(
                name.as_ptr(),
                null(),
                null(),
                0,
                DESKTOP_READOBJECTS
                    | DESKTOP_WRITEOBJECTS
                    | DESKTOP_CREATEWINDOW
                    | DESKTOP_CREATEMENU,
                null(),
            );
            assert!(!desk.is_null(), "{}", std::io::Error::last_os_error());
            let id = desk as usize;
            let result = std::thread::spawn(move || {
                assert_ne!(SetThreadDesktop(id as HDESK), 0);
                let make = |class, style, parent| {
                    let h = CreateWindowExW(
                        0,
                        class,
                        w!(""),
                        style,
                        20,
                        20,
                        220,
                        60,
                        parent,
                        null_mut(),
                        GetModuleHandleW(null()),
                        null(),
                    );
                    assert!(!h.is_null());
                    h
                };
                let main = make(w!("STATIC"), WS_OVERLAPPEDWINDOW, null_mut());
                ShowWindow(main, SW_SHOWMINNOACTIVE);
                assert_ne!(IsIconic(main), 0);
                let target = make(w!("STATIC"), WS_OVERLAPPEDWINDOW, null_mut());
                let edit = make(w!("EDIT"), WS_CHILD | WS_VISIBLE, target);
                ShowWindow(target, SW_SHOWNORMAL);
                SetActiveWindow(target);
                SetFocus(edit);
                let foreground = GetForegroundWindow(); // May be null on a non-input desktop.
                let overlay = Overlay::new().unwrap();
                let h = overlay.window.get();
                assert_eq!(IsWindowVisible(h), 0);
                assert_eq!(GetWindow(h, GW_OWNER), null_mut());
                assert_eq!(GetWindowLongW(h, GWL_EXSTYLE) as u32 & FLAGS, FLAGS);
                for (mode, dark, label) in [
                    (Some(Mode::Dictation), false, Some("Слушаю")),
                    (Some(Mode::Finishing), true, Some("Завершаю диктовку")),
                    (None, true, None), // Finished or cancelled job.
                    (Some(Mode::Test), false, None),
                    (Some(Mode::File), true, Some("Распознаю файл")),
                    (None, false, None),
                ] {
                    overlay.sync(mode, dark);
                    assert_eq!(IsWindowVisible(h) != 0, label.is_some());
                    if let Some(label) = label {
                        UpdateWindow(h);
                        assert_eq!(text(h), label);
                        assert_eq!(SendMessageW(h, WM_NCHITTEST, 0, 0), HTTRANSPARENT as isize);
                        assert_eq!(
                            SendMessageW(h, WM_MOUSEACTIVATE, 0, 0),
                            MA_NOACTIVATE as isize
                        );
                    }
                    assert_eq!(GetActiveWindow(), target);
                    assert_eq!(GetFocus(), edit);
                    assert_eq!(GetForegroundWindow(), foreground);
                    assert_ne!(IsIconic(main), 0);
                }
                overlay.sync(Some(Mode::Dictation), false);
                drop(overlay);
                assert_eq!(IsWindow(h), 0);
                assert_eq!(GetFocus(), edit);
                DestroyWindow(target);
                DestroyWindow(main);
            })
            .join();
            assert_ne!(CloseDesktop(desk), 0);
            result.unwrap();
        }
    }
}
