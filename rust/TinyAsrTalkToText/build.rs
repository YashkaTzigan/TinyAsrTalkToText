use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/mic.ico");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("app-resource.o");
    let status = Command::new("windres")
        .args(["-i", "app.rc", "-O", "coff", "-o"])
        .arg(&out)
        .status()
        .expect("Для сборки ресурсов Windows нужен GNU windres.");
    assert!(status.success(), "Не удалось собрать иконку и версию EXE.");
    println!("cargo:rustc-link-arg-bin=TinyAsrTalkToText={}", out.display());
}
