use crate::cleanup::{default_dictionary, parse_dictionary};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub device_id: Option<String>,
    pub language: String,
    pub theme: String,
    pub show_overlay: bool,
    pub threads: u32,
    pub modifiers: u32,
    pub key: u32,
    pub toggle: bool,
    pub paste: bool,
    pub hesitations: bool,
    pub fillers: bool,
    pub dictionary: Vec<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
    #[serde(skip)]
    location: Option<Location>,
    #[serde(skip)]
    load_error: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_id: None,
            language: "ru".into(),
            theme: "system".into(),
            show_overlay: true,
            threads: 2,
            modifiers: 10,
            key: 0,
            toggle: false,
            paste: true,
            hesitations: true,
            fillers: false,
            dictionary: default_dictionary(),
            extra: Default::default(),
            location: None,
            load_error: None,
        }
    }
}

const CURRENT: &str = "TinyAsrTalkToText/settings.json";
const PREVIOUS: &str = "RechRust/settings.json";
const LEGACY: &str = "TinyAsrApp/settings.json";
const MAX_SIZE: usize = 256 * 1024;

#[derive(Clone, Debug)]
struct Location {
    root: PathBuf,
    label: &'static str,
}

impl Location {
    // Показываем, какой путь использовался, не раскрывая имя пользователя или UNC-сервер.
    fn error(&self, action: &str, relative: &str, err: io::Error) -> String {
        format!(
            "{action}: {}/{relative}: {err} (os_error={}).",
            self.label,
            err.raw_os_error()
                .map_or_else(|| "нет".into(), |v| v.to_string())
        )
    }

    fn read(&self, relative: &str) -> Result<Option<Vec<u8>>, String> {
        let file = match File::open(self.root.join(relative)) {
            Ok(f) => f,
            // Если предок — обычный файл, настроек внутри него точно нет.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) || e.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_INVALID_NAME as i32) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(self.error("Не удалось открыть настройки", relative, e)),
        };
        let mut buf = Vec::new();
        file.take(MAX_SIZE as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| self.error("Не удалось прочитать настройки", relative, e))?;
        if buf.len() > MAX_SIZE {
            return Err(format!("Файл {}/{relative} превышает 256 КиБ.", self.label));
        }
        Ok(Some(buf))
    }
}

fn known_folder(id: &windows_sys::core::GUID) -> Result<PathBuf, i32> {
    use windows_sys::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};
    let mut ptr = std::ptr::null_mut();
    // Не создаём системный каталог. Владельцем возвращённой строки становится вызывающий код.
    unsafe {
        let hr = SHGetKnownFolderPath(
            id,
            KF_FLAG_DONT_VERIFY as u32,
            std::ptr::null_mut(),
            &mut ptr,
        );
        let result = if hr >= 0 && !ptr.is_null() {
            let path = windows::core::PCWSTR(ptr);
            let wide = path.as_wide();
            Ok(PathBuf::from(std::ffi::OsString::from_wide(wide)))
        } else {
            Err(hr)
        };
        windows::Win32::System::Com::CoTaskMemFree(Some(ptr.cast()));
        result
    }
}

fn isolated_root(root: PathBuf, label: &'static str) -> Result<Location, String> {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    if let Some(Component::Prefix(p)) = root.components().next()
        && let Prefix::Disk(drive) = p.kind()
        && root.is_absolute()
        && !root.components().any(|c| c == Component::ParentDir)
    {
        let volume = [drive as u16, b':' as u16, b'\\' as u16, 0];
        // DRIVE_REMOVABLE / DRIVE_FIXED. В частности, не принимаем сетевой диск.
        if matches!(unsafe { GetDriveTypeW(volume.as_ptr()) }, 2 | 3) {
            return Ok(Location { root, label });
        }
    }
    Err(format!(
        "{label} должен быть абсолютным путём на локальном диске."
    ))
}

fn locations() -> Result<Vec<Location>, String> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData};
    // Явный профиль изолирован: даже при ошибке не пишем в системные каталоги.
    for (name, label) in [
        (
            "TINYASRTALKTOTEXT_PROFILE_DIR",
            "%TINYASRTALKTOTEXT_PROFILE_DIR%",
        ),
        ("RECH_PROFILE_DIR", "%RECH_PROFILE_DIR%"),
    ] {
        if let Some(root) = std::env::var_os(name) {
            return Ok(vec![isolated_root(root.into(), label)?]);
        }
    }
    let mut roots = Vec::new();
    let mut add = |root: PathBuf, label| {
        if root.is_absolute() && !roots.iter().any(|v: &Location| v.root == root) {
            roots.push(Location { root, label });
        }
    };
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        add(root.into(), "%LOCALAPPDATA%");
    }
    let mut errors = Vec::new();
    for (id, label) in [
        (FOLDERID_LocalAppData, "KnownFolder(LocalAppData)"),
        (FOLDERID_RoamingAppData, "KnownFolder(RoamingAppData)"),
    ] {
        match known_folder(&id) {
            Ok(root) => add(root, label),
            Err(hr) => errors.push(format!("{label}: HRESULT={hr:#010x}")),
        }
    }
    if roots.is_empty() {
        Err(format!(
            "Недоступен пользовательский каталог настроек. {}",
            errors.join("; ")
        ))
    } else {
        Ok(roots)
    }
}

impl Settings {
    pub fn validate(&mut self) -> Result<(), String> {
        if !matches!(self.language.as_str(), "auto" | "ru" | "en" | "uk")
            || !matches!(self.theme.as_str(), "system" | "light" | "dark")
            || !(1..=4).contains(&self.threads)
        {
            return Err("Недопустимый язык, тема или число потоков.".into());
        }
        if !(1..=15).contains(&self.modifiers)
            || (self.key == 0 && self.modifiers.count_ones() < 2)
            || self.key > 254
            || matches!(self.key,1..=7|16..=18|91|92|160..=165)
        {
            return Err("Выберите два модификатора или модификатор с клавишей.".into());
        }
        if self
            .device_id
            .as_ref()
            .is_some_and(|v| v.len() > 2048 || v.contains('\0'))
        {
            return Err("Некорректный идентификатор микрофона.".into());
        }
        self.dictionary = parse_dictionary(&self.dictionary.join("\n"))?;
        Ok(())
    }
    pub fn after_load_error(reason: &str) -> Self {
        Self {
            load_error: Some(reason.to_owned()),
            ..Self::default()
        }
    }
    pub fn load() -> Result<Self, String> {
        Self::load_from(&locations()?)
    }
    fn decode(loc: &Location, relative: &str, bytes: &[u8]) -> Result<Self, String> {
        let buf = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let mut s: Self = if relative == LEGACY {
            Self::import_legacy(loc, buf)?
        } else {
            serde_json::from_slice(buf).map_err(|e| {
                format!(
                    "Некорректный JSON: {}/{relative}, строка {}, столбец {}.",
                    loc.label,
                    e.line(),
                    e.column()
                )
            })?
        };
        s.validate()
            .map_err(|e| format!("{}/{relative}: {e}", loc.label))?;
        Ok(s)
    }
    fn import_legacy(loc: &Location, buf: &[u8]) -> Result<Self, String> {
        let v: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(buf).map_err(|e| {
                format!(
                    "Не удалось импортировать {}/{LEGACY}, строка {}, столбец {}.",
                    loc.label,
                    e.line(),
                    e.column()
                )
            })?;
        let v = serde_json::Value::Object(v);
        let mut s = Self::default();
        s.device_id = v["DeviceId"].as_str().map(String::from);
        s.language = match v["Language"].as_i64() {
            Some(0) => "auto",
            Some(2) => "en",
            Some(3) => "uk",
            _ => "ru",
        }
        .into();
        s.theme = match v["Theme"].as_i64() {
            Some(1) => "light",
            Some(2) => "dark",
            _ => "system",
        }
        .into();
        s.threads = v["Threads"].as_u64().unwrap_or(2).clamp(1, 4) as u32;
        s.toggle = v["Toggle"].as_bool().unwrap_or(false);
        s.paste = v["Paste"].as_bool().unwrap_or(true);
        let legacy = match v["Shortcut"].as_i64() {
            Some(1) => (6, 0x78),
            Some(2) => (1, 0x79),
            _ => (10, 0),
        };
        (s.modifiers, s.key) = match (v["HotkeyModifiers"].as_u64(), v["HotkeyKey"].as_u64()) {
            (Some(m @ 1..=15), Some(k @ 0..=254)) => (m as u32, k as u32),
            _ => legacy,
        };
        Ok(s)
    }
    fn load_from(roots: &[Location]) -> Result<Self, String> {
        // Сначала ищем действующий профиль во всех местах: восстановление доступа к
        // основному каталогу не должно скрыть ранее сохранённую резервную копию.
        for relative in [CURRENT, PREVIOUS, LEGACY] {
            let mut errors = Vec::new();
            for loc in roots {
                let bytes = match loc.read(relative) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => continue,
                    Err(e) => {
                        errors.push(e);
                        continue;
                    }
                };
                match Self::decode(loc, relative, &bytes) {
                    Ok(mut s) if relative == CURRENT => {
                        s.location = Some(loc.clone());
                        return Ok(s);
                    }
                    // Схема Rust та же. Копируем проверенный файл целиком, без потери
                    // неизвестных полей и без добавления значений по умолчанию.
                    Ok(s) if relative == PREVIOUS => return s.publish(roots, &bytes),
                    Ok(s) => return s.create(roots),
                    Err(e) => errors.push(e),
                }
            }
            // Не подменяем повреждённый профиль старой версией или умолчаниями.
            if !errors.is_empty() {
                return Err(format!(
                    "{}\nЧтобы использовать отдельный профиль, задайте TINYASRTALKTOTEXT_PROFILE_DIR — абсолютный путь к личной папке на локальном диске.",
                    errors.join("\n")
                ));
            }
        }
        Self::default().create(roots)
    }
    fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec_pretty(self).map_err(|_| "Ошибка формирования настроек.".into())
    }
    fn create(self, roots: &[Location]) -> Result<Self, String> {
        let data = self.encode()?;
        self.publish(roots, &data)
    }
    fn publish(mut self, roots: &[Location], data: &[u8]) -> Result<Self, String> {
        let mut failures = Vec::new();
        for loc in roots {
            match Self::write_at(loc, false, data) {
                Ok(()) => {
                    self.location = Some(loc.clone());
                    return Ok(self);
                }
                Err((_, e)) if loc.read(CURRENT)?.is_some() => return Err(e),
                Err((kind, e))
                    if matches!(
                        kind,
                        io::ErrorKind::PermissionDenied
                            | io::ErrorKind::AlreadyExists
                            | io::ErrorKind::NotADirectory
                            | io::ErrorKind::NotFound
                            | io::ErrorKind::InvalidInput
                            | io::ErrorKind::ReadOnlyFilesystem
                    ) =>
                {
                    failures.push(e)
                }
                Err((_, e)) => return Err(e),
            }
        }
        Err(failures.join("\n"))
    }
    pub fn save(&self) -> Result<(), String> {
        // App::new использует Default после ошибки загрузки. Не затираем таким
        // объектом ни недоступный профиль, ни повреждённый JSON.
        let loc = self.location.as_ref().ok_or_else(|| {
            format!(
                "Сохранение отключено: {}",
                self.load_error
                    .as_deref()
                    .unwrap_or("профиль настроек не был загружен.")
            )
        })?;
        // Файл мог стать нечитаемым или повреждённым после запуска программы.
        let existing = loc.read(CURRENT)?;
        if let Some(bytes) = &existing {
            Self::decode(loc, CURRENT, bytes)?;
        }
        Self::write_at(loc, existing.is_some(), &self.encode()?).map_err(|(_, e)| e)
    }
    fn write_at(loc: &Location, replace: bool, data: &[u8]) -> Result<(), (io::ErrorKind, String)> {
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        let err = |action, relative, e: io::Error| {
            let kind = if e.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_INVALID_NAME as i32)
            {
                io::ErrorKind::InvalidInput
            } else {
                e.kind()
            };
            (kind, loc.error(action, relative, e))
        };
        let dir = loc.root.join("TinyAsrTalkToText");
        fs::create_dir_all(&dir)
            .map_err(|e| err("Не удалось создать папку настроек", "TinyAsrTalkToText", e))?;
        if data.len() > MAX_SIZE {
            return Err((
                io::ErrorKind::InvalidData,
                format!("{}/{CURRENT}: настройки превышают 256 КиБ.", loc.label),
            ));
        }
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let (tmp, mut file) = loop {
            let tmp = dir.join(format!(
                "settings-{}-{}.tmp",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(file) => break (tmp, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(err(
                        "Не удалось создать временный файл",
                        "TinyAsrTalkToText/settings-*.tmp",
                        e,
                    ));
                }
            }
        };
        let result = (|| {
            let write = file.write_all(data).and_then(|_| file.sync_all());
            drop(file);
            write.map_err(|e| {
                err(
                    "Не удалось записать временный файл",
                    "TinyAsrTalkToText/settings-*.tmp",
                    e,
                )
            })?;
            let wide = |p: &Path| {
                p.as_os_str()
                    .encode_wide()
                    .chain(Some(0))
                    .collect::<Vec<_>>()
            };
            let src = wide(&tmp);
            let dst = wide(&loc.root.join(CURRENT));
            // Один rename на том же томе. При первой публикации не заменяем файл
            // другого запустившегося процесса; при обычном сохранении не удаляем старый заранее.
            let flags = MOVEFILE_WRITE_THROUGH
                | if replace {
                    MOVEFILE_REPLACE_EXISTING
                } else {
                    0
                };
            if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), flags) } == 0 {
                return Err(err(
                    "Не удалось опубликовать файл настроек",
                    CURRENT,
                    io::Error::last_os_error(),
                ));
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn roots(paths: &[&Path]) -> Vec<Location> {
        paths
            .iter()
            .map(|p| Location {
                root: p.to_path_buf(),
                label: "%TEST_PROFILE%",
            })
            .collect()
    }
    fn load_at(root: &Path) -> Result<Settings, String> {
        Settings::load_from(&roots(&[root]))
    }
    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tinyasrtalktotext-settings-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn seed(root: &Path, relative: &str, data: &[u8]) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }
    #[test]
    fn previous_rust_beats_legacy_across_roots_and_is_copied_once() {
        let a = Sandbox::new();
        let b = Sandbox::new();
        let locations = roots(&[&a.0, &b.0]);
        let legacy = seed(&a.0, LEGACY, br#"{"Language":2}"#);
        let data = r#"{"theme":"light","show_overlay":false,"dictionary":["как бы","да"],
            "key":134,"modifiers":6,"toggle":true,"future":{"x":[1,null,"тест"]}}"#
            .as_bytes();
        let previous = seed(&b.0, "RechRust/settings.json", data);
        let mut s = Settings::load_from(&locations).unwrap();
        let current = a.0.join("TinyAsrTalkToText/settings.json");
        assert_eq!(fs::read(&current).unwrap(), data);
        assert_eq!(s.dictionary, ["как бы", "да"]);
        assert_eq!(
            (s.key, s.modifiers, s.toggle, s.show_overlay),
            (134, 6, true, false)
        );
        assert_eq!(s.theme, "light");
        s.theme = "dark".into();
        s.save().unwrap();
        let again = Settings::load_from(&locations).unwrap();
        assert_eq!(again.theme, "dark");
        assert_eq!(
            again.extra["future"]["x"],
            serde_json::json!([1, null, "тест"])
        );
        assert_eq!(fs::read(previous).unwrap(), data);
        assert_eq!(fs::read(legacy).unwrap(), br#"{"Language":2}"#);
    }
    #[test]
    fn valid_current_in_another_root_beats_corrupt_current_and_previous_rust() {
        let a = Sandbox::new();
        let b = Sandbox::new();
        let locations = roots(&[&a.0, &b.0]);
        seed(&a.0, "RechRust/settings.json", br#"{"language":"en"}"#);
        let new = "TinyAsrTalkToText/settings.json";
        for bad in [b"{".as_slice(), br#"{"theme":"invalid"}"#] {
            let corrupt = seed(&a.0, new, bad);
            assert!(Settings::load_from(&locations).is_err());
            assert!(!b.0.join(new).exists());
            let valid = seed(&b.0, new, br#"{"language":"uk"}"#);
            let s = Settings::load_from(&locations).unwrap();
            assert_eq!(s.language, "uk");
            s.save().unwrap();
            assert_eq!(fs::read(corrupt).unwrap(), bad);
            fs::remove_file(valid).unwrap();
        }
    }
    #[test]
    fn save_does_not_replace_settings_corrupted_after_load() {
        let dir = Sandbox::new();
        let s = load_at(&dir.0).unwrap();
        let file = seed(&dir.0, CURRENT, b"{");
        assert!(s.save().is_err());
        assert_eq!(fs::read(file).unwrap(), b"{");
    }
    #[test]
    fn directory_conflict_reports_path_and_os_error_without_touching_file() {
        let dir = Sandbox::new();
        let conflict = dir.0.join("TinyAsrTalkToText");
        fs::write(&conflict, b"keep").unwrap();
        let error = load_at(&dir.0).unwrap_err();
        assert_eq!(fs::read(conflict).unwrap(), b"keep");
        assert!(
            error.contains("TinyAsrTalkToText") && error.contains("os_error="),
            "{error}"
        );
    }
    #[test]
    fn fallback_imports_legacy_and_relaunch_keeps_profile_after_primary_recovers() {
        let primary = Sandbox::new();
        let fallback = Sandbox::new();
        let locations = roots(&[&primary.0, &fallback.0]);
        fs::write(primary.0.join("TinyAsrTalkToText"), b"conflict").unwrap();
        fs::create_dir(primary.0.join("TinyAsrApp")).unwrap();
        let old = b"\xef\xbb\xbf{\"Language\":2}";
        fs::write(primary.0.join(LEGACY), old).unwrap();
        let mut s = Settings::load_from(&locations).unwrap();
        assert_eq!(s.language, "en");
        s.show_overlay = false;
        s.save().unwrap();
        fs::remove_file(primary.0.join("TinyAsrTalkToText")).unwrap();
        let again = Settings::load_from(&locations).unwrap();
        assert!(!again.show_overlay);
        again.save().unwrap();
        assert!(!primary.0.join(CURRENT).exists());
        assert_eq!(fs::read(primary.0.join(LEGACY)).unwrap(), old);
    }
    #[test]
    fn malformed_primary_path_never_masks_valid_known_folder() {
        let dir = Sandbox::new();
        let bad = dir.0.join("bad|name");
        let valid = dir.0.join("local");
        let s = Settings::load_from(&roots(&[&bad, &valid])).unwrap();
        assert!(s.show_overlay);
        assert!(valid.join(CURRENT).is_file());
    }
    #[test]
    fn locked_existing_profile_is_not_replaced_or_shadowed() {
        use std::os::windows::fs::OpenOptionsExt;
        let primary = Sandbox::new();
        let other = Sandbox::new();
        let file = primary.0.join(CURRENT);
        let mut s = load_at(&primary.0).unwrap();
        let old = fs::read(&file).unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        s.language = "uk".into();
        let error = s.save().unwrap_err();
        assert!(
            (error.contains("os_error=5)") || error.contains("os_error=32)"))
                && error.contains(CURRENT),
            "{error}"
        );
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        let locations = roots(&[&primary.0, &other.0]);
        let error = Settings::load_from(&locations).unwrap_err();
        assert!(
            Settings::after_load_error(&error)
                .clone()
                .save()
                .unwrap_err()
                .contains(&error)
        );
        assert!(!other.0.join(CURRENT).exists());
        let mut known = load_at(&other.0).unwrap();
        known.language = "en".into();
        known.save().unwrap();
        assert_eq!(Settings::load_from(&locations).unwrap().language, "en");
        drop(lock);
        assert_eq!(fs::read(file).unwrap(), old);
    }
    #[test]
    fn corrupt_current_or_legacy_is_not_replaced_with_defaults() {
        for relative in [CURRENT, PREVIOUS, LEGACY] {
            let dir = Sandbox::new();
            let file = dir.0.join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, b"[not-json").unwrap();
            let reason = load_at(&dir.0).unwrap_err();
            assert!(reason.contains(relative));
            assert!(Settings::after_load_error(&reason).save().is_err());
            assert_eq!(fs::read(file).unwrap(), b"[not-json");
            if relative != CURRENT {
                assert!(!dir.0.join(CURRENT).exists());
            }
        }
    }
    #[test]
    fn older_rust_profile_keeps_unknown_fields_and_defaults_overlay_on() {
        let dir = Sandbox::new();
        let path = dir.0.join(CURRENT);
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"theme":"dark","future":{"x":9}}"#).unwrap();
        let mut s = load_at(&dir.0).unwrap();
        assert!(s.show_overlay);
        s.show_overlay = false;
        s.save().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(json["future"]["x"], 9);
        assert_eq!(json["show_overlay"], false);
        assert_eq!(json["theme"], "dark");
    }
    #[test]
    fn explicit_profile_rejects_relative_network_and_device_names() {
        for p in [
            "",
            "relative",
            r"C:relative",
            r"\\host\share\p",
            r"\\.\C:\p",
            r"C:\p\..\q",
        ] {
            assert!(isolated_root(p.into(), "%TEST_PROFILE%").is_err());
        }
        let dir = Sandbox::new();
        assert!(isolated_root(dir.0.clone(), "%TEST_PROFILE%").is_ok());
    }
    #[test]
    fn explicit_profile_survives_process_restart() {
        const STAGE: &str = "TINYASRTALKTOTEXT_SETTINGS_TEST_RELAUNCH_STAGE";
        const NEW: &str = "TINYASRTALKTOTEXT_PROFILE_DIR";
        const OLD: &str = "RECH_PROFILE_DIR";
        if let Ok(stage) = std::env::var(STAGE) {
            assert!(std::env::var_os(OLD).is_some());
            match stage.as_str() {
                "create" => {
                    let mut s = Settings::load().unwrap();
                    s.language = "uk".into();
                    s.save().unwrap();
                }
                "read" => assert_eq!(Settings::load().unwrap().language, "uk"),
                "conflict" => assert!(Settings::load().unwrap_err().contains(NEW)),
                _ => panic!("unexpected test stage"),
            }
            return;
        }
        let dir = Sandbox::new();
        let unused = dir.0.join("unused");
        let profile = dir.0.join("isolated");
        let blocked = dir.0.join("blocked");
        fs::write(&blocked, b"keep").unwrap();
        for (stage, new, old) in [
            ("create", Some(&profile), &unused),
            ("read", None, &profile),
            ("conflict", Some(&blocked), &profile),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.env_remove(NEW);
            if let Some(root) = new {
                child.env(NEW, root);
            }
            let result = child
                .args([
                    "--exact",
                    "settings::tests::explicit_profile_survives_process_restart",
                ])
                .env(STAGE, stage)
                .env(OLD, old)
                .env("LOCALAPPDATA", &unused)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{stage}: {}",
                String::from_utf8_lossy(&result.stdout)
            );
        }
        assert!(profile.join(CURRENT).is_file());
        assert!(!unused.exists());
        assert_eq!(fs::read(blocked).unwrap(), b"keep");
    }
    #[test]
    fn migrate_only_once_without_modifying_previous_profile() {
        let root = std::env::temp_dir().join(format!(
            "tinyasrtalktotext-migration-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old = root.join("TinyAsrApp/settings.json");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        let original=br#"{"DeviceId":"mic", "Language":2,"Theme":2,"HotkeyModifiers":6,"HotkeyKey":134,"Paste":false}"#;
        fs::write(&old, original).unwrap();
        let mut s = load_at(&root).unwrap();
        assert_eq!(
            (&s.language[..], &s.theme[..], s.modifiers, s.key, s.paste),
            ("en", "dark", 6, 134, false)
        );
        s.fillers = true;
        s.dictionary = vec!["короче".into()];
        s.save().unwrap();
        assert_eq!(load_at(&root).unwrap().dictionary, s.dictionary);
        assert_eq!(fs::read(old).unwrap(), original);
        fs::remove_dir_all(root).unwrap();
    }
}
