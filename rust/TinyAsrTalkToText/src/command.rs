use crate::{engine::Engine, media};
use std::{ffi::OsString, fs::OpenOptions, io::Write, path::PathBuf, sync::mpsc};

pub fn run(args: Vec<OsString>) -> Result<(), String> {
    let flag = args.first().and_then(|s| s.to_str());
    match flag {
        Some("--licenses") if args.len()==2=>write_new(PathBuf::from(&args[1]),include_str!("../licenses/NOTICES.txt")),
        Some("--transcribe") if args.len()==4=>{
            let path=PathBuf::from(&args[1]);let language=args[2].to_str().ok_or("Укажите язык ru/en/uk/auto.")?;
            let engine=Engine::load(2)?;let (tx,rx)=mpsc::sync_channel(16);
            let worker=std::thread::spawn(move||{if let Err(e)=media::decode(&path,|b|tx.send(Ok(b)).map_err(|_|"Отменено.".into()),|_|{},||false){let _=tx.send(Err(e));}});
            let result=engine.run(true,language,crate::packets::for_recognition(rx.into_iter(),true),|_|{},||false);
            worker.join().map_err(|_|"Ошибка декодирования.")?;
            write_new(PathBuf::from(&args[3]),&result?.text)
        },
        _=>Err("TinyAsrTalkToText.exe --licenses новый-файл.txt\nTinyAsrTalkToText.exe --transcribe запись.wav ru новый-файл.txt".into())
    }
}
fn write_new(path: PathBuf, text: &str) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| "Не удалось создать файл. Укажите новый путь.")?;
    file.write_all(text.as_bytes())
        .map_err(|_| "Не удалось записать файл.".into())
}
