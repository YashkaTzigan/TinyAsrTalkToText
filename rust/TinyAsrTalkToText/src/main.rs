#![windows_subsystem = "windows"]
mod app;
mod audio;
mod cleanup;
mod command;
mod delivery;
mod engine;
mod media;
mod packets;
mod settings;
mod ui;
mod windows_input;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.is_empty() {
        if let Err(e) = command::run(args) { eprintln!("{e}"); std::process::exit(1); }
        return;
    }
    if let Err(error) = ui::run() {
        let message: Vec<u16> = error.encode_utf16().chain([0]).collect();
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
            MessageBoxW(std::ptr::null_mut(), message.as_ptr(), windows_sys::w!("TinyAsrTalkToText"), MB_ICONERROR);
        }
        std::process::exit(1);
    }
}
