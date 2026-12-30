//! Run with `edit`, `qt5`, `qt6` or `brave`. Only ever test windows created by this invocation.
#[path = "../../../rust/TinyAsrTalkToText/src/delivery.rs"]
mod delivery;
#[path = "../../../rust/TinyAsrTalkToText/src/windows_input.rs"]
mod windows_input;
use std::{
    env,
    process::{Child, Command},
    ptr::{null, null_mut},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_input::{Action, Input};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const TEXT: &str = "Диктовка №7";
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn window(class: &str, parent: HWND, style: u32) -> HWND {
    unsafe {
        CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide("").as_ptr(),
            style,
            10,
            10,
            400,
            100,
            parent,
            null_mut(),
            null_mut(),
            null(),
        )
    }
}
fn pump() {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
fn child(name: &str) -> i32 {
    unsafe {
        let root = window("STATIC", null_mut(), WS_OVERLAPPEDWINDOW | WS_VISIBLE);
        if root.is_null() {
            return 10;
        }
        let edit = window("EDIT", root, WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32);
        if edit.is_null() {
            return 11;
        }
        ShowWindow(root, SW_SHOW);
        SetFocus(edit);
        SetWindowTextW(edit, wide("до[]после").as_ptr());
        SendMessageW(edit, 0xb1 /* EM_SETSEL */, 3, 3);
        let title = SetWindowTextW(root, wide(name).as_ptr());
        eprintln!(
            "native child: foreground={}, title={title}, ready={}",
            GetForegroundWindow() == root,
            root_for(std::process::id(), name).is_some()
        );
        for _ in 0..1600 {
            pump();
            let mut value = [0; 64];
            let n = GetWindowTextW(edit, value.as_mut_ptr(), 64);
            if value[..n as usize]
                == format!("до[{TEXT}]после")
                    .encode_utf16()
                    .collect::<Vec<_>>()
            {
                return 0;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        12
    }
}
fn root_for(pid: u32, name: &str) -> Option<HWND> {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut owner = 0;
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut owner) == 0 || owner != pid {
            return None;
        }
        let mut title = [0; 256];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), 256);
        String::from_utf16_lossy(&title[..n as usize])
            .starts_with(name)
            .then_some(hwnd)
    }
}
fn wait_action(input: &mut Input, owner: HWND) -> Option<Action> {
    for _ in 0..80 {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if m.hwnd == owner
                    && let Some(a) = input.on_message(m.message, m.wParam, m.lParam)
                {
                    return Some(a);
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if let Some(a) = input.poll() {
            return Some(a);
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    None
}
// Restore only the newly spawned fixture, matched by both PID and per-run token.
// Never steer focus during capture or delivery.
fn restore_fixture(pid: u32, name: &str) {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        let (pid, token) = unsafe { &*(data as *const (u32, &str)) };
        let mut owner = 0;
        unsafe {
            if GetWindowThreadProcessId(hwnd, &mut owner) != 0
                && owner == *pid
                && IsWindowVisible(hwnd) != 0
            {
                let mut title = [0; 256];
                let n = GetWindowTextW(hwnd, title.as_mut_ptr(), 256);
                if String::from_utf16_lossy(&title[..n as usize]).starts_with(token) {
                    ShowWindowAsync(hwnd, SW_MINIMIZE);
                    ShowWindowAsync(hwnd, SW_RESTORE);
                    return 0;
                }
            }
        }
        1
    }
    unsafe {
        EnumWindows(Some(visit), &(pid, name) as *const _ as LPARAM);
    }
}
fn run(name: &str, ch: &mut Child, browser: bool) -> i32 {
    let pid = ch.id();
    let ready = format!("{name}-ready");
    let mut root = None;
    for i in 0..500 {
        if i == 90 && root_for(pid, name).is_none() && ch.try_wait().ok() == Some(None) {
            restore_fixture(pid, name);
        }
        pump();
        root = root_for(pid, &ready);
        if root.is_some() {
            std::thread::sleep(Duration::from_millis(350));
            if root_for(pid, &ready) == root {
                break;
            }
            root = None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let Some(root) = root else { return 20 };
    let owner = window("STATIC", HWND_MESSAGE, 0);
    let mut input = Input::new(owner as isize);
    // Avoid generating global modifier keystrokes or sharing the user's shortcut lease.
    let direct = env::var_os("RECH_SMOKE_DIRECT").is_some();
    let setup = if direct {
        input.configure(MOD_ALT | MOD_SHIFT, VK_F24 as u32, true)
    } else {
        input.configure(MOD_CONTROL | MOD_WIN, 0, false)
    };
    if let Err(e) = setup {
        eprintln!("registration: {e}");
        return 21;
    }
    pump();
    // Refuse if an unrelated window or a pre-existing modifier is active.
    if root_for(pid, &ready) != Some(root)
        || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(|k| unsafe { GetAsyncKeyState(k as i32) < 0 })
    {
        return 22;
    }
    let case = env::var("RECH_SMOKE_CASE").unwrap_or_default();
    if case == "esc-busy" && unsafe { RegisterHotKey(owner, 901, 0, VK_ESCAPE as u32) } == 0 {
        return 30;
    }
    if case == "mutex" {
        let mut other = Input::new(window("STATIC", HWND_MESSAGE, 0) as isize);
        if other.configure(MOD_CONTROL | MOD_WIN, 0, false).is_ok() {
            return 31;
        }
    }
    let hotkey = |input: &mut Input| {
        if direct {
            input.on_message(
                WM_HOTKEY,
                0x4150,
                ((VK_F24 as u32) << 16 | MOD_ALT | MOD_SHIFT) as isize,
            )
        } else {
            wait_action(input, owner)
        }
    };
    let send = |vk, up| {
        if direct {
            return true;
        }
        let e = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    ..Default::default()
                },
            },
        };
        unsafe { SendInput(1, &e, std::mem::size_of::<INPUT>() as i32) == 1 }
    };
    let keys = if env::var_os("RECH_SMOKE_WIN_FIRST").is_some() {
        [VK_LWIN, VK_LCONTROL]
    } else {
        [VK_LCONTROL, VK_LWIN]
    };
    if !send(keys[0], false) {
        return 22;
    }
    if root_for(pid, &ready) != Some(root) || !send(keys[1], false) {
        send(keys[0], true);
        return 22;
    }
    let press_time = std::time::Instant::now();
    let started = hotkey(&mut input) == Some(Action::Start);
    let elapsed = press_time.elapsed();
    let target = input.take_target();
    if case == "noise" {
        unsafe {
            windows_sys::Win32::UI::Accessibility::NotifyWinEvent(
                EVENT_OBJECT_FOCUS,
                owner,
                OBJID_CLIENT,
                0,
            );
        }
    }

    // Release only our two key-downs, including on failure. Never type text here.
    let released = send(keys[1], true) & send(keys[0], true);
    let stopped = hotkey(&mut input) == Some(Action::Stop);
    for _ in 0..20 {
        pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    let Some(mut target) = target else { return 24 };
    if matches!(case.as_str(), "switch" | "back") {
        // A refusal counts only if a valid anchor existed before the second field took focus.
        let worker = std::thread::spawn(move || target.resolve().then_some(target));
        while !worker.is_finished() {
            pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(anchor) = worker.join().ok().flatten() else {
            return 34;
        };
        target = anchor;
        if root_for(pid, &format!("{name}-ready-switched")).is_some() {
            return 35;
        }
        for _ in 0..250 {
            pump();
            if root_for(pid, &format!("{name}-ready-switched")) == Some(root) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if root_for(pid, &format!("{name}-ready-switched")) != Some(root) {
            return 32;
        }
    }
    let retained = root_for(pid, &ready) == Some(root);
    eprintln!(
        "press={started} latency={elapsed:?} release={stopped} target=true foreground_retained={retained}"
    );
    if !started || !stopped || !released || !retained {
        return 23;
    }
    if target.is_native() == browser {
        return 25;
    }
    let root = root as isize;
    let worker = std::thread::spawn(move || {
        delivery::deliver(target, TEXT, || root_for(pid, &ready) != Some(root as HWND))
    });
    while !worker.is_finished() {
        pump();
        let _ = input.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let refused = matches!(
        case.as_str(),
        "switch" | "back" | "readonly" | "password" | "window"
    );
    if worker.join().ok().and_then(Result::ok) != Some(!refused) {
        return 26;
    }
    println!("delivery={} case={case}", !refused);
    if refused {
        return if root_for(pid, &format!("{name}-ready")).is_some() {
            0
        } else {
            33
        };
    }
    if !browser {
        return if ch.wait().is_ok_and(|s| s.success()) {
            0
        } else {
            27
        };
    }
    let passed = format!("{name}-pass");
    for _ in 0..150 {
        if root_for(pid, &passed).is_some() {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    28
}
fn main() {
    let args: Vec<_> = env::args().collect();
    let name = format!(
        "RechSmoke{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let dir = env::temp_dir().join(&name);
    let browser = match args.get(1).map(String::as_str) {
        Some("child") => std::process::exit(child(&args[2])),
        Some("edit") => false,
        Some("brave" | "qt5" | "qt6") => true,
        _ => panic!("edit | brave | qt5/qt6 <python.exe> [site-packages]"),
    };
    let mut ch = if !browser {
        Command::new(env::current_exe().unwrap())
            .args(["child", &format!("{name}-ready")])
            .spawn()
            .unwrap()
    } else if args[1].starts_with("qt") {
        // A fresh interpreter, not an existing Qt/Telegram session.
        let mut c = Command::new(&args[2]);
        c.arg("-I")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/qt_field.py"))
            .args([&args[1], &name]);
        if let Some(site) = args.get(3) {
            c.arg(site);
        }
        c.spawn().unwrap()
    } else {
        std::fs::create_dir(&dir).unwrap();
        let page = dir.join("test.html");
        let case = env::var("RECH_SMOKE_CASE").unwrap_or_default();
        assert!(case.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
        let html = if matches!(case.as_str(), "lexical" | "empty") {
            include_str!("../lexical-test/lexical_field.html")
        } else {
            include_str!("../web_field.html")
        };
        std::fs::write(
            &page,
            html.replace("@NAME@", &name)
                .replace("@CASE@", &case)
                .replace("@TEXT@", TEXT),
        )
        .unwrap();
        let mut app = Command::new(env::var_os("RECH_SMOKE_ELECTRON_FIXTURE").unwrap_or_else(
            || r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe".into(),
        ));
        app.env("RECH_PAGE", &page);
        if env::var_os("RECH_SMOKE_WARM").is_some() {
            app.arg("--force-renderer-accessibility");
        }
        app.arg(format!("--user-data-dir={}", dir.join("profile").display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                "--disable-background-networking",
                "--disable-background-mode",
                "--disable-extensions",
                "--disable-component-update",
                "--disable-logging",
                "--host-resolver-rules=MAP * ~NOTFOUND",
            ])
            .arg(format!(
                "--app=file:///{}",
                page.display().to_string().replace('\\', "/")
            ))
            .spawn()
            .unwrap()
    };
    let code = run(&name, &mut ch, browser);
    if let Some(h) = root_for(ch.id(), &name) {
        unsafe {
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
    }
    for _ in 0..60 {
        if ch.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if ch.try_wait().unwrap().is_none() {
        let _ = ch.kill();
    }
    let _ = ch.wait();
    if args[1] == "brave" {
        for _ in 0..20 {
            if std::fs::remove_dir_all(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!dir.exists(), "Disposable profile still locked");
    }
    println!("{} smoke: result {}", args[1], code);
    std::process::exit(code);
}
