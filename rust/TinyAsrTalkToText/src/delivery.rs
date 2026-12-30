//! Compatibility path for document controls which do not implement Win32 EM_REPLACESEL.
//! Never force focus, change the clipboard, replace a whole document, or send Enter.
use crate::windows_input::{self, Target};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
};

pub fn deliver(
    mut target: Target,
    text: &str,
    cancelled: impl Fn() -> bool,
) -> Result<bool, String> {
    if cancelled() || text.trim().is_empty() || text.len() > 65536 {
        return Ok(false);
    }
    if !windows_input::safe_text(text) {
        return Err(
            "В тексте есть переносы строк или управляющие символы. Используйте «Копировать»."
                .into(),
        );
    }
    if !target.resolve() {
        return Ok(false);
    }
    // Wait only for physical release. Validate the captured destination again before every delivery.
    for _ in 0..24 {
        if cancelled() {
            return Ok(false);
        }
        if target.keys_released() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    if cancelled() || !target.is_current() {
        return Ok(false);
    }
    if target.is_native() {
        return windows_input::paste(target, text);
    }
    let mut chars = text.chars().peekable();
    let mut started = false;
    while chars.peek().is_some() {
        let mut batch = Vec::with_capacity(128);
        for ch in chars.by_ref().take(32) {
            let mut utf16 = [0; 2];
            for unit in ch.encode_utf16(&mut utf16) {
                for up in [false, true] {
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: 0,
                                wScan: *unit,
                                dwFlags: KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 },
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    });
                }
            }
        }
        // SendInput has no HWND argument. This is a best-effort focus check, not an atomic addressed send.
        if cancelled() || !target.is_current() {
            if !started {
                return Ok(false);
            }
            return Err(
                "Фокус изменился. Часть текста могла попасть в поле; проверьте его перед повтором."
                    .into(),
            );
        }
        let sent = unsafe {
            SendInput(
                batch.len() as u32,
                batch.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent as usize != batch.len() {
            if !started && sent == 0 {
                return Ok(false);
            }
            return Err("Windows прервала ввод. Проверьте уже введённую часть.".into());
        }
        started = true;
    }
    Ok(true)
}
