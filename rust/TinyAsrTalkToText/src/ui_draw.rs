//! Drawing for standard owner-drawn buttons, lists, and the level meter.
use super::*;

const fn rgb(hex: u32) -> COLORREF {
    (hex & 0xff00) | ((hex & 0xff) << 16) | (hex >> 16)
}
#[derive(Clone, Copy)]
struct Palette {
    background: u32,
    card: u32,
    text: u32,
    muted: u32,
    line: u32,
    accent: u32,
    on_accent: u32,
    active: u32,
}
const LIGHT: Palette = Palette {
    background: rgb(0xf4f7f7),
    card: rgb(0xffffff),
    text: rgb(0x182a30),
    muted: rgb(0x50636b),
    line: rgb(0xcbd7d9),
    accent: rgb(0x096b65),
    on_accent: rgb(0xffffff),
    active: rgb(0xd5efeb),
};
const DARK: Palette = Palette {
    background: rgb(0x182125),
    card: rgb(0x222e33),
    text: rgb(0xedf6f5),
    muted: rgb(0xb0c3c8),
    line: rgb(0x40555b),
    accent: rgb(0x72dcd0),
    on_accent: rgb(0x102e2e),
    active: rgb(0x254b4d),
};

pub(super) struct Style {
    dpi: i32,
    dark: Cell<bool>,
    background: Cell<HBRUSH>,
    card: Cell<HBRUSH>,
    regular: HFONT,
    small: HFONT,
    heading: HFONT,
    title: HFONT,
    transcript: HFONT,
    icon: HFONT,
}
impl Style {
    pub(super) unsafe fn new() -> Self {
        let dpi = GetDpiForSystem() as i32;
        let font = |size, weight, name| {
            CreateFontW(
                -(size * dpi + 48) / 96,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                name,
            )
        };
        Self {
            dpi,
            dark: Cell::new(false),
            background: Cell::new(CreateSolidBrush(LIGHT.background)),
            card: Cell::new(CreateSolidBrush(LIGHT.card)),
            regular: font(15, 400, w!("Segoe UI")),
            small: font(14, 400, w!("Segoe UI")),
            heading: font(17, 600, w!("Segoe UI")),
            title: font(28, 600, w!("Segoe UI")),
            transcript: font(17, 400, w!("Segoe UI")),
            icon: font(20, 400, w!("Segoe MDL2 Assets")),
        }
    }
    pub(super) fn px(&self, n: i32) -> i32 {
        (n * self.dpi + 48) / 96
    }
    pub(super) unsafe fn size(&self, h: HWND) -> (i32, i32) {
        let r = client(h);
        (
            (r.right * 96 + self.dpi / 2) / self.dpi,
            (r.bottom * 96 + self.dpi / 2) / self.dpi,
        )
    }
    pub(super) fn is_dark(&self) -> bool {
        self.dark.get()
    }
    fn palette(&self) -> Palette {
        if self.dark.get() { DARK } else { LIGHT }
    }
    pub(super) fn font(&self, id: i32) -> HFONT {
        match id {
            GEAR | REFRESH => self.icon,
            ELAPSED | RECORD | OPEN => self.heading,
            TEXT => self.transcript,
            STATUS | HINT | COUNT | PROGRESS => self.small,
            _ => self.regular,
        }
    }
    pub(super) unsafe fn theme(&self, h: HWND, theme: &str) {
        let dark = match theme {
            "light" => false,
            "dark" => true,
            _ => {
                // Read the current user's preference only; never change Windows settings.
                let mut light = 1u32;
                let result = RegGetValueW(
                    HKEY_CURRENT_USER,
                    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                    w!("AppsUseLightTheme"),
                    RRF_RT_REG_DWORD,
                    null_mut(),
                    (&mut light as *mut u32).cast(),
                    &mut 4u32,
                );
                result == ERROR_SUCCESS && light == 0
            }
        };
        if self.dark.replace(dark) != dark {
            let p = self.palette();
            DeleteObject(self.background.replace(CreateSolidBrush(p.background)));
            DeleteObject(self.card.replace(CreateSolidBrush(p.card)));
        }
        self.apply_theme(h);
    }
    pub(super) unsafe fn apply_theme(&self, h: HWND) {
        let dark = i32::from(self.dark.get());
        DwmSetWindowAttribute(
            h,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(),
            4,
        );
        let theme = if dark != 0 {
            w!("DarkMode_Explorer")
        } else {
            w!("Explorer")
        };
        let mut c = GetWindow(h, GW_CHILD);
        while !c.is_null() {
            let id = GetDlgCtrlID(c);
            if matches!(
                id,
                MIC | THEME | LANGUAGE | TEXT | editor::DICT | editor::KEY | editor::THREADS
            ) {
                SetWindowTheme(c, theme, null());
            }
            if editor::CHECKS.contains(&id) {
                SetWindowTheme(c, w!(""), w!(""));
            }
            c = GetWindow(c, GW_HWNDNEXT);
        }
        RedrawWindow(
            h,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
    pub(super) unsafe fn colors(&self, dc: HDC, c: HWND) -> isize {
        let p = self.palette();
        let id = GetDlgCtrlID(c);
        let card = matches!(
            id,
            TEXT | COUNT
                | PLACEHOLDER
                | editor::DICT
                | THEME
                | LANGUAGE
                | MIC
                | editor::KEY
                | editor::THREADS
        );
        let muted = matches!(id, HINT | STATUS | COUNT | PROGRESS | PLACEHOLDER);
        SetTextColor(dc, if muted { p.muted } else { p.text });
        SetBkColor(dc, if card { p.card } else { p.background });
        if card {
            self.card.get() as isize
        } else {
            self.background.get() as isize
        }
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }
    pub(super) unsafe fn redraw_meter(&self, h: HWND) {
        let (w, _) = self.size(h);
        InvalidateRect(h, &self.rect(24, 161, w - 143, 35), 0);
    }
    unsafe fn panel(&self, dc: HDC, r: RECT, bg: u32, border: u32, radius: i32) {
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        let pen = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, bg);
        SetDCPenColor(dc, border);
        RoundRect(
            dc,
            r.left,
            r.top,
            r.right,
            r.bottom,
            self.px(radius),
            self.px(radius),
        );
        SelectObject(dc, brush);
        SelectObject(dc, pen);
    }
    unsafe fn line(&self, dc: HDC, mut r: RECT, s: &str, font: HFONT, color: u32, align: u32) {
        let old = SelectObject(dc, font);
        SetTextColor(dc, color);
        SetBkMode(dc, TRANSPARENT as i32);
        DrawTextW(
            dc,
            wide(s).as_ptr(),
            -1,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
        );
        SelectObject(dc, old);
    }
}
impl Drop for Style {
    fn drop(&mut self) {
        unsafe {
            for item in [
                self.regular,
                self.small,
                self.heading,
                self.title,
                self.transcript,
                self.icon,
                self.card.get(),
                self.background.get(),
            ] {
                DeleteObject(item);
            }
        }
    }
}

impl Ui {
    pub(super) unsafe fn paint(&self, h: HWND) {
        let s = &self.style;
        let p = s.palette();
        let (w, b) = s.size(h);
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        FillRect(dc, &ps.rcPaint, s.background.get());
        if h == self.main.get() {
            s.line(
                dc,
                s.rect(24, 9, w - 266, 46),
                "TinyAsrTalkToText",
                s.title,
                p.text,
                DT_LEFT,
            );
            if self.page.get() == FILES {
                s.line(
                    dc,
                    s.rect(24, 119, w - 48, 32),
                    "Перетащите сюда аудио или видео",
                    s.heading,
                    p.text,
                    DT_CENTER,
                );
                s.line(
                    dc,
                    s.rect(24, 153, w - 48, 25),
                    "WAV, MP3, M4A, MP4, MKV и другие форматы",
                    s.regular,
                    p.muted,
                    DT_CENTER,
                );
            } else {
                let width = w - 143;
                let level = self.level.get();
                for i in 0..48 {
                    let x = i * width / 48;
                    let next = (i + 1) * width / 48;
                    let color = if i < level { p.accent } else { p.line };
                    s.panel(dc, s.rect(24 + x, 167, next - x - 3, 22), color, color, 5);
                }
            }
            s.panel(dc, s.rect(24, 293, w - 48, b - 357), p.card, p.line, 18);
            s.line(
                dc,
                s.rect(42, 303, w - 450, 36),
                "Результат",
                s.heading,
                p.text,
                DT_LEFT,
            );
        } else {
            s.line(
                dc,
                s.rect(24, 12, w - 48, 32),
                "Горячая клавиша диктовки",
                s.heading,
                p.text,
                DT_LEFT,
            );
            s.line(
                dc,
                s.rect(24, 217, w - 180, 35),
                "Потоки процессора",
                s.regular,
                p.text,
                DT_LEFT,
            );
            s.line(
                dc,
                s.rect(24, 265, w - 48, 32),
                "Очистка текста",
                s.heading,
                p.text,
                DT_LEFT,
            );
            s.line(
                dc,
                s.rect(24, 360, w - 48, 28),
                "Словарь слов-паразитов · одна фраза в строке",
                s.small,
                p.muted,
                DT_LEFT,
            );
            s.panel(dc, s.rect(24, 394, w - 48, b - 473), p.card, p.line, 12);
        }
        EndPaint(h, &ps);
    }
    pub(super) unsafe fn draw_item(&self, item: &DRAWITEMSTRUCT) {
        let s = &self.style;
        let p = s.palette();
        let dc = item.hDC;
        let id = item.CtlID as i32;
        let state = item.itemState;
        let mut rect = item.rcItem;
        let saved = SaveDC(dc);
        let pressed = state & ODS_SELECTED != 0;
        let disabled = state & ODS_DISABLED != 0;
        if item.CtlType == ODT_COMBOBOX {
            let idx = item.itemID as usize;
            let n = SendMessageW(item.hwndItem, CB_GETLBTEXTLEN, idx, 0);
            let mut buf = vec![0; n.max(0) as usize + 1];
            let name = if n >= 0 {
                SendMessageW(item.hwndItem, CB_GETLBTEXT, idx, buf.as_mut_ptr() as isize);
                String::from_utf16_lossy(&buf[..n as usize])
            } else {
                String::new()
            };
            SetDCBrushColor(dc, if pressed { p.active } else { p.card });
            FillRect(dc, &rect, GetStockObject(DC_BRUSH));
            rect.left += s.px(7);
            rect.right -= s.px(2);
            s.line(
                dc,
                rect,
                &name,
                s.regular,
                if disabled { p.muted } else { p.text },
                DT_LEFT,
            );
        } else {
            let primary = matches!(id, OPEN | RECORD | editor::APPLY);
            let active = id == self.page.get() || id == self.view.get();
            let card = matches!(id, ORIGINAL | CLEANED | TIMES | COPY | SAVE);
            FillRect(
                dc,
                &rect,
                if card {
                    s.card.get()
                } else {
                    s.background.get()
                },
            );
            let (bg, line, fg) = if disabled {
                (p.background, p.line, p.muted)
            } else if pressed {
                (p.active, p.accent, p.accent)
            } else if primary {
                (p.accent, p.accent, p.on_accent)
            } else if active {
                (p.active, p.accent, p.accent)
            } else {
                (p.card, p.line, p.text)
            };
            s.panel(dc, rect, bg, line, 12);
            let name = match id {
                GEAR => "\u{e713}".into(),
                REFRESH => "\u{e72c}".into(),
                _ => text(item.hwndItem),
            };
            s.line(dc, rect, &name, s.font(id), fg, DT_CENTER);
            if state & ODS_FOCUS != 0 && state & ODS_NOFOCUSRECT == 0 {
                let inset = s.px(4);
                rect.left += inset;
                rect.top += inset;
                rect.right -= inset;
                rect.bottom -= inset;
                DrawFocusRect(dc, &rect);
            }
        }
        RestoreDC(dc, saved);
    }
}
