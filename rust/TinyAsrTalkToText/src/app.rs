use crate::{
    audio, cleanup,
    engine::{Engine, ResultText},
    media,
    settings::Settings,
    windows_input::{Action, Input, Target},
};
use std::{
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Idle,
    Test,
    Dictation,
    File,
    Finishing,
}

fn recognition_phase(source: Mode, current: Mode, cancelled: bool) -> Option<Mode> {
    if cancelled || !matches!(source, Mode::Dictation | Mode::File) {
        return None;
    }
    match current {
        Mode::Dictation | Mode::File | Mode::Finishing => Some(current),
        Mode::Test | Mode::Idle => None,
    }
}

enum Source {
    Mic(String),
    Test(String),
    File(PathBuf),
    Demo,
}
enum Event {
    Partial(String),
    Done(Result<Option<ResultText>, String>),
    Pasted(Result<bool, String>),
}
#[derive(Default)]
struct Signals {
    stop: AtomicBool,
    cancel: AtomicBool,
    level: AtomicU32,
    progress: AtomicU32,
}
impl Signals {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.cancelled()
    }
}
struct Job {
    source_mode: Mode,
    requested_insertion: bool,
    signals: Arc<Signals>,
    events: Receiver<Event>,
    started: Instant,
    target: Option<Target>,
    notifier: Sender<Event>,
}

pub struct App {
    input: Input,
    job: Option<Job>,
    modal: bool,
    pending_test: bool,
    pub settings: Settings,
    pub mode: Mode,
    pub devices: Vec<(String, String)>,
    pub status: String,
    pub hotkey_error: Option<String>,
    pub partial: String,
    pub level: f32,
    pub elapsed: f64,
    pub progress: f64,
    pub original: String,
    pub cleaned: String,
    pub times: String,
}
impl App {
    pub fn new(hwnd: isize) -> Self {
        let (s, warning) = match Settings::load() {
            Ok(s) => (s, None),
            Err(e) => (Settings::after_load_error(&e), Some(e)),
        };
        let mut app = Self {
            input: Input::new(hwnd),
            job: None,
            modal: false,
            pending_test: false,
            settings: s,
            mode: Mode::Idle,
            devices: vec![],
            status: String::new(),
            hotkey_error: None,
            partial: String::new(),
            level: 0.,
            elapsed: 0.,
            progress: 0.,
            original: String::new(),
            cleaned: String::new(),
            times: String::new(),
        };
        app.refresh_devices();
        let s = &app.settings;
        if let Err(e) = app.input.configure(s.modifiers, s.key, s.toggle) {
            app.hotkey_error = Some(e.clone());
            app.status = e;
        }
        if let Some(e) = warning {
            app.status = format!("{e} {}", app.status);
        }
        app
    }
    pub fn recognition_mode(&self) -> Option<Mode> {
        let job = self.job.as_ref()?;
        recognition_phase(job.source_mode, self.mode, job.signals.cancelled())
    }
    pub fn set_modal(&mut self, open: bool) {
        self.modal = open;
    }
    pub fn refresh_devices(&mut self) {
        if !matches!(self.mode, Mode::Idle | Mode::Test) {
            return;
        }
        match audio::devices() {
            Ok(list) => {
                self.devices = list;
                // Прежний WASAPI ID и CPAL DeviceId иногда отличаются префиксом host API.
                if let Some(old) = self.settings.device_id.as_deref() {
                    if let Some((id, _)) = self.devices.iter().find(|(id, _)| {
                        id.eq_ignore_ascii_case(old)
                            || id
                                .strip_prefix("wasapi:")
                                .is_some_and(|raw| raw.eq_ignore_ascii_case(old))
                    }) {
                        self.settings.device_id = Some(id.clone());
                    }
                }
                self.status = if self.devices.is_empty() {
                    "Микрофон не найден. Расшифровка файлов доступна."
                } else if self.mic().is_err() {
                    "Сохранённый микрофон недоступен. Выберите устройство."
                } else {
                    "Готово к диктовке"
                }
                .into();
            }
            Err(e) => {
                self.devices.clear();
                self.status = e;
            }
        }
    }
    fn mic(&self) -> Result<String, String> {
        match self.settings.device_id.as_ref() {
            Some(id) => self.devices.iter().find(|(k, _)| k == id),
            None => self.devices.first(),
        }
        .map(|v| v.0.clone())
        .ok_or_else(|| "Выберите доступный микрофон.".into())
    }
    pub fn select_device(&mut self, id: String) {
        if !matches!(self.mode, Mode::Idle | Mode::Test) || !self.devices.iter().any(|v| v.0 == id)
        {
            return;
        }
        self.settings.device_id = Some(id);
        if let Err(e) = self.settings.save() {
            self.status = e;
        }
        if self.mode == Mode::Test {
            self.pending_test = true;
            self.stop();
        }
    }
    pub fn apply(&mut self, mut next: Settings) -> Result<(), String> {
        if self.mode != Mode::Idle {
            return Err("Сначала завершите текущую операцию.".into());
        }
        next.validate()?;
        let old = &self.settings;
        let keys_changed =
            (old.modifiers, old.key, old.toggle) != (next.modifiers, next.key, next.toggle);
        // Словарь и оформление можно сохранять, даже если чужая программа заняла хоткей.
        if keys_changed {
            self.input
                .configure(next.modifiers, next.key, next.toggle)?;
            self.hotkey_error = None;
        } else if self.hotkey_error.is_some() {
            self.hotkey_error = self
                .input
                .configure(old.modifiers, old.key, old.toggle)
                .err();
        }
        if let Err(e) = next.save() {
            if keys_changed {
                self.hotkey_error = self
                    .input
                    .configure(old.modifiers, old.key, old.toggle)
                    .err();
            }
            return Err(e);
        }
        self.settings = next;
        self.reclean();
        Ok(())
    }
    fn reclean(&mut self) {
        let s = &self.settings;
        self.cleaned = cleanup::clean(&self.original, s.hesitations, s.fillers, &s.dictionary);
    }
    fn start(&mut self, source: Source, target: Option<Target>) {
        if self.mode != Mode::Idle {
            return;
        }
        self.mode = match &source {
            Source::Test(_) => Mode::Test,
            Source::Mic(_) => Mode::Dictation,
            _ => Mode::File,
        };
        self.status = match self.mode {
            Mode::Test => "Говорите: индикатор показывает сигнал.",
            Mode::Dictation => "Слушаю…",
            _ => "Распознаю запись…",
        }
        .into();
        self.partial.clear();
        self.elapsed = 0.;
        self.level = 0.;
        self.progress = 0.;
        let (tx, rx) = mpsc::channel();
        let signals = Arc::new(Signals::default());
        let config = self.settings.clone();
        let flags = signals.clone();
        let notify = tx.clone();
        self.job = Some(Job {
            source_mode: self.mode,
            requested_insertion: false,
            signals,
            events: rx,
            notifier: tx,
            started: Instant::now(),
            target,
        });
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(source, &config, flags.clone(), &notify)
            }))
            .unwrap_or_else(|_| {
                Err("Ошибка обработки звука. Попробуйте другую запись или устройство.".into())
            });
            let _ = notify.send(Event::Done(result));
        });
    }
    pub fn test(&mut self) {
        if self.mode == Mode::Test {
            self.stop();
        } else if self.mode == Mode::Idle {
            match self.mic() {
                Ok(id) => self.start(Source::Test(id), None),
                Err(e) => self.status = e,
            }
        }
    }
    pub fn dictate(&mut self) {
        if self.mode == Mode::Dictation {
            self.stop();
        } else if self.mode == Mode::Idle {
            self.begin_dictation(None);
        }
    }
    fn begin_dictation(&mut self, target: Option<Target>) {
        match self.mic() {
            Ok(id) => self.start(Source::Mic(id), target),
            Err(e) => {
                self.status = e;
                self.input.reset();
            }
        }
    }
    pub fn file(&mut self, path: PathBuf) {
        self.start(Source::File(path), None)
    }
    pub fn demo(&mut self) {
        self.start(Source::Demo, None)
    }
    pub fn stop(&mut self) {
        if matches!(self.mode, Mode::Test | Mode::Dictation) {
            if let Some(j) = &self.job {
                j.signals.stop.store(true, Ordering::Release);
            }
            self.mode = Mode::Finishing;
            self.status = "Завершаю…".into();
        }
    }
    pub fn cancel(&mut self) {
        self.pending_test = false;
        if let Some(j) = &self.job {
            j.signals.cancel.store(true, Ordering::Release);
            self.mode = Mode::Finishing;
            self.status = "Отмена…".into();
        }
    }
    fn action(&mut self, action: Option<Action>) {
        match action {
            Some(Action::Start) if self.mode == Mode::Idle && !self.modal => {
                let target = self.input.take_target();
                self.begin_dictation(target);
                if let Some(job) = &mut self.job {
                    job.requested_insertion = self.settings.paste;
                }
            }
            Some(Action::Start) => self.input.reset(),
            Some(Action::Stop) if self.mode == Mode::Dictation => self.stop(),
            Some(Action::Cancel) => self.cancel(),
            _ => {}
        }
    }
    pub fn on_message(&mut self, msg: u32, wparam: usize, lparam: isize) {
        let action = self.input.on_message(msg, wparam, lparam);
        self.action(action);
    }
    pub fn tick(&mut self) {
        let action = self.input.poll();
        self.action(action);
        let Some(j) = self.job.as_ref() else { return };
        self.elapsed = j.started.elapsed().as_secs_f64();
        self.level = f32::from_bits(j.signals.level.swap(0, Ordering::Relaxed));
        self.progress = f32::from_bits(j.signals.progress.load(Ordering::Relaxed)) as f64;
        let events: Vec<_> = j.events.try_iter().collect();
        for ev in events {
            match ev {
                Event::Partial(text) => self.partial = text,
                Event::Pasted(result) => {
                    self.status = match result {
                        Ok(true) => "Текст отправлен в исходное поле.".into(),
                        Ok(false) => {
                            "Не удалось подтвердить поле ввода. Результат можно скопировать здесь."
                                .into()
                        }
                        Err(e) => e,
                    };
                    self.finish();
                }
                Event::Done(r) => {
                    let Some(j) = self.job.as_mut() else { continue };
                    if j.signals.cancelled() {
                        self.status = "Отменено.".into();
                        self.finish();
                        continue;
                    }
                    match r {
                        Err(e) => self.status = e,
                        Ok(None) => self.status = "Проверка сигнала завершена.".into(),
                        Ok(Some(r)) => {
                            let target = j.target.take();
                            let missing_field = j.requested_insertion && target.is_none();
                            let tx = j.notifier.clone();
                            let flags = j.signals.clone();
                            self.times = r
                                .words
                                .iter()
                                .map(|(w, a, b)| {
                                    format!("[{} – {}] {w}", timecode(*a), timecode(*b))
                                })
                                .collect::<Vec<_>>()
                                .join("\r\n");
                            self.original = r.text;
                            self.reclean();
                            self.status = if self.original.is_empty() {
                                "Речь не обнаружена."
                            } else if self.cleaned.is_empty() {
                                "После очистки текст пуст. Исходник сохранён в окне."
                            } else if missing_field {
                                "Речь распознана, но исходное поле не подтверждено. Текст можно скопировать здесь."
                            } else {
                                "Готово."
                            }
                            .into();
                            if let Some(t) = target
                                .filter(|_| self.settings.paste && !self.cleaned.trim().is_empty())
                            {
                                let text = self.cleaned.clone();
                                self.partial.clear();
                                self.mode = Mode::Finishing;
                                self.status = "Проверяю исходное поле…".into();
                                thread::spawn(move || {
                                    let r = if flags.cancelled() {
                                        Ok(false)
                                    } else {
                                        crate::delivery::deliver(t, &text, || flags.cancelled())
                                    };
                                    let _ = tx.send(Event::Pasted(r));
                                });
                                continue;
                            }
                        }
                    }
                    self.finish();
                }
            }
        }
    }
    fn finish(&mut self) {
        self.mode = Mode::Idle;
        self.job = None;
        self.level = 0.;
        self.partial.clear();
        self.input.reset();
        if std::mem::take(&mut self.pending_test) {
            self.test();
        }
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.cancel();
    }
}
fn timecode(secs: f32) -> String {
    let n = (secs.max(0.) * 1000.).round() as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        n / 3600000,
        n / 60000 % 60,
        n / 1000 % 60,
        n % 1000
    )
}

fn run(
    source: Source,
    settings: &Settings,
    flags: Arc<Signals>,
    events: &Sender<Event>,
) -> Result<Option<ResultText>, String> {
    if let Source::Test(id) = &source {
        return audio::capture(
            id,
            |block| {
                meter(&flags, &block);
                Ok(())
            },
            || flags.stopped(),
        )
        .map(|_| None);
    }
    let file = matches!(source, Source::File(_) | Source::Demo);
    let demo = matches!(source, Source::Demo);
    let lang = if demo { "ru" } else { &settings.language };
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<f32>, String>>(256);
    let producer_flags = flags.clone();
    let producer = thread::spawn(move || {
        let f = producer_flags;
        let send = |b| tx.send(Ok(b)).map_err(|_| "Отменено.".to_string());
        let progress = |p: f64| {
            f.progress
                .store((p.clamp(0., 1.) as f32).to_bits(), Ordering::Relaxed)
        };
        let decode = |path: &std::path::Path| media::decode(path, send, progress, || f.stopped());
        let res = match source {
            Source::File(path) => decode(&path),
            Source::Demo => demo_file(decode),
            Source::Mic(id) => audio::capture(
                &id,
                |b: Vec<f32>| {
                    meter(&f, &b);
                    tx.try_send(Ok(b)).map_err(|_| {
                        "Очередь звука заполнена. Проверьте нагрузку компьютера.".into()
                    })
                },
                || f.stopped(),
            ),
            Source::Test(_) => unreachable!(),
        };
        if let Err(e) = res {
            let _ = tx.send(Err(e));
        }
    });
    let result = (|| {
        let engine = Engine::load(settings.threads)?;
        engine.run(
            file,
            lang,
            crate::packets::for_recognition(rx.into_iter(), file),
            |s| {
                let _ = events.send(Event::Partial(s));
            },
            || flags.cancelled(),
        )
    })();
    flags.stop.store(true, Ordering::Release);
    producer.join().map_err(|_| "Сбой при чтении звука.")?;
    result.map(Some)
}
fn meter(flags: &Signals, b: &[f32]) {
    let peak = b
        .iter()
        .copied()
        .map(f32::abs)
        .fold(0., f32::max)
        .clamp(0., 1.);
    flags.level.fetch_max(peak.to_bits(), Ordering::Relaxed);
}
fn demo_file<T>(work: impl FnOnce(&std::path::Path) -> Result<T, String>) -> Result<T, String> {
    // Только встроенный синтезированный пример. Микрофон и пользовательские файлы на диск не копируются.
    let path = std::env::temp_dir().join(format!(
        "TinyAsrTalkToText-demo-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|_| "Не удалось открыть встроенный пример.")?;
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let guard = Remove(path);
    let res = f.write_all(include_bytes!("../../../assets/examples/ru-test.wav"));
    drop(f);
    res.map_err(|_| "Не удалось подготовить тестовую запись.")?;
    work(&guard.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indicator_only_covers_real_recognition() {
        for source in [Mode::Dictation, Mode::File] {
            assert_eq!(recognition_phase(source, source, false), Some(source));
            assert_eq!(
                recognition_phase(source, Mode::Finishing, false),
                Some(Mode::Finishing)
            );
            assert_eq!(recognition_phase(source, Mode::Finishing, true), None);
            assert_eq!(recognition_phase(source, Mode::Idle, false), None);
        }
        assert_eq!(recognition_phase(Mode::Test, Mode::Test, false), None);
        assert_eq!(recognition_phase(Mode::Test, Mode::Finishing, false), None);
    }
    #[test]
    fn absolute_times_include_milliseconds() {
        assert_eq!(timecode(3605.125), "01:00:05.125");
    }
}
