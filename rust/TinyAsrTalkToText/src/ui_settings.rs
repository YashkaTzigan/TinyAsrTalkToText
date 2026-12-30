//! The editor is an owned window. Edits only reach App::apply on Save.
use super::*;

const MODIFIERS: [(i32, u32, &str); 4] = [
    (200, MOD_CONTROL, "Ctrl"),
    (201, MOD_WIN, "Win"),
    (202, MOD_ALT, "Alt"),
    (203, MOD_SHIFT, "Shift"),
];
pub(super) const KEY: i32 = 204;
const TOGGLE: i32 = 205;
const PASTE: i32 = 206;
pub(super) const THREADS: i32 = 207;
const HESITATIONS: i32 = 208;
const FILLERS: i32 = 209;
pub(super) const DICT: i32 = 210;
pub(super) const APPLY: i32 = 211;
const BACK: i32 = 212;
const OVERLAY: i32 = 213;
pub(super) const CHECKS: [i32; 9] = [
    200,
    201,
    202,
    203,
    TOGGLE,
    PASTE,
    OVERLAY,
    HESITATIONS,
    FILLERS,
];

fn key_name(code: u32) -> String {
    match code {
        0 => "Без дополнительной клавиши".into(),
        0x20 => "Пробел".into(),
        0x30..=0x39 | 0x41..=0x5a => (code as u8 as char).to_string(),
        0x70..=0x87 => format!("F{}", code - 0x6f),
        0x60..=0x69 => format!("Num {}", code - 0x60),
        _ => unsafe {
            let scan = MapVirtualKeyW(code, MAPVK_VK_TO_VSC_EX);
            let mut buf = [0u16; 96];
            let extended = if scan > 255 { 1 << 24 } else { 0 };
            let len = GetKeyNameTextW(
                (((scan & 255) << 16) | extended) as i32,
                buf.as_mut_ptr(),
                buf.len() as i32,
            );
            if len > 0 {
                String::from_utf16_lossy(&buf[..len as usize])
            } else {
                format!("VK {code:02X}")
            }
        },
    }
}
pub(super) fn shortcut(s: &Settings) -> String {
    let mut parts: Vec<_> = MODIFIERS
        .iter()
        .filter(|(_, mask, _)| s.modifiers & mask != 0)
        .map(|(_, _, name)| name.to_string())
        .collect();
    if s.key != 0 {
        parts.push(key_name(s.key));
    }
    parts.join(" + ")
}
impl Ui {
    pub(super) unsafe fn open_editor(&self) -> Result<(), String> {
        let Some(settings) = self.app(|app| app.settings.clone()) else {
            return Ok(());
        };
        let main = self.main.get();
        self.modal(true);
        let h = match self.window(main) {
            Ok(h) => h,
            Err(e) => {
                self.modal(false);
                return Err(e);
            }
        };
        self.settings.set(h);
        if let Err(e) = self.build_editor(h, &settings) {
            self.close_editor();
            return Err(e);
        }
        EnableWindow(main, 0);
        ShowWindow(h, SW_SHOWNORMAL);
        SetFocus(ctl(h, 200));
        Ok(())
    }
    unsafe fn build_editor(&self, h: HWND, s: &Settings) -> Result<(), String> {
        let check = |id, name: &str, value: bool| -> Result<(), String> {
            self.child(
                h,
                id,
                w!("BUTTON"),
                name,
                WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            )?;
            send(h, id, BM_SETCHECK, value as usize, 0);
            Ok(())
        };
        for (id, mask, name) in MODIFIERS {
            check(id, name, s.modifiers & mask != 0)?;
        }
        self.combo(h, KEY, &[])?;
        let mut keys = vec![0, 0x20];
        keys.extend(0x41..=0x5a);
        keys.extend(0x30..=0x39);
        keys.extend(0x70..=0x87);
        keys.extend(0x60..=0x69);
        keys.extend([
            8, 9, 13, 19, 33, 34, 35, 36, 37, 38, 39, 40, 45, 46, 106, 107, 109, 110, 111, 186,
            187, 188, 189, 190, 191, 192, 219, 220, 221, 222,
        ]);
        if !keys.contains(&s.key) {
            keys.push(s.key);
        }
        for &key in &keys {
            add(h, KEY, &key_name(key));
        }
        choose(
            h,
            KEY,
            keys.iter().position(|&key| key == s.key).unwrap_or(0),
        );
        self.keys.replace(keys);
        check(
            TOGGLE,
            "Нажимать для старта и остановки вместо удержания",
            s.toggle,
        )?;
        check(PASTE, "Вставлять текст в исходное окно", s.paste)?;
        check(
            OVERLAY,
            "Показывать индикатор распознавания поверх окон",
            s.show_overlay,
        )?;
        self.combo(h, THREADS, &["1", "2", "3", "4"])?;
        choose(h, THREADS, s.threads.saturating_sub(1) as usize);
        check(
            HESITATIONS,
            "Убирать звуки заминки (э-э, м-м)",
            s.hesitations,
        )?;
        check(FILLERS, "Удалять слова и фразы из словаря", s.fillers)?;
        self.edit(h, DICT, ES_WANTRETURN)?;
        SetWindowTextW(ctl(h, DICT), wide(&s.dictionary.join("\r\n")).as_ptr());
        self.button(h, APPLY, "Сохранить")?;
        self.button(h, BACK, "Отмена")?;
        self.layout_editor(h);
        self.style.apply_theme(h);
        Ok(())
    }
    pub(super) unsafe fn layout_editor(&self, h: HWND) {
        let (w, b) = self.style.size(h);
        let put = |id, x, y, width, height| self.place(h, id, x, y, width, height);
        for (i, (id, _, _)) in MODIFIERS.iter().enumerate() {
            put(*id, 24 + i as i32 * 83, 47, 80, 27);
        }
        put(KEY, 24, 81, w - 48, 260);
        put(TOGGLE, 24, 120, w - 48, 28);
        put(PASTE, 24, 150, w - 48, 28);
        put(OVERLAY, 24, 180, w - 48, 28);
        put(THREADS, w - 122, 219, 98, 156);
        put(HESITATIONS, 24, 299, w - 48, 28);
        put(FILLERS, 24, 329, w - 48, 28);
        put(DICT, 31, 402, w - 62, b - 489);
        put(APPLY, w - 269, b - 61, 129, 38);
        put(BACK, w - 130, b - 61, 106, 38);
        InvalidateRect(h, null(), 1);
    }
    unsafe fn read_editor(&self, h: HWND) -> Result<Settings, String> {
        let mut s = self
            .app(|app| app.settings.clone())
            .ok_or("Настройки пока недоступны.")?;
        let checked = |id| send(h, id, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
        s.modifiers = 0;
        for (id, mask, _) in MODIFIERS {
            if checked(id) {
                s.modifiers |= mask;
            }
        }
        s.key = *self
            .keys
            .borrow()
            .get(index(h, KEY))
            .ok_or("Выберите клавишу.")?;
        s.threads = index(h, THREADS)
            .checked_add(1)
            .ok_or("Выберите число потоков.")? as u32;
        s.toggle = checked(TOGGLE);
        s.paste = checked(PASTE);
        s.show_overlay = checked(OVERLAY);
        s.hesitations = checked(HESITATIONS);
        s.fillers = checked(FILLERS);
        s.dictionary = crate::cleanup::parse_dictionary(&text(ctl(h, DICT)))?;
        Ok(s)
    }
    pub(super) unsafe fn editor_command(&self, h: HWND, id: i32, code: u32) {
        if code != BN_CLICKED {
            return;
        }
        match id {
            BACK | 2 => self.close_editor(),
            APPLY => {
                let result = self.read_editor(h).and_then(|s| {
                    self.app(|a| a.apply(s))
                        .ok_or("Не удалось применить настройки.")?
                });
                if let Err(e) = result {
                    self.error(&e);
                    return;
                }
                self.close_editor();
                self.sync_settings();
                self.notice("Настройки сохранены");
                self.update(false);
            }
            _ => {}
        }
    }
    pub(super) unsafe fn close_editor(&self) {
        let h = self.settings.replace(null_mut());
        if h.is_null() {
            return;
        }
        let main = self.main.get();
        EnableWindow(main, 1);
        DestroyWindow(h);
        self.modal(false);
        SetForegroundWindow(main);
        SetFocus(ctl(main, GEAR));
    }
}
