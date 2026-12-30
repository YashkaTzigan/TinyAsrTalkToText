use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

const RATE: usize = 16_000;
const PHASES: usize = 160;

fn normalized(x: f32) -> f32 {
    if x.is_finite() { x.clamp(-1., 1.) } else { 0. }
}

pub(crate) fn mono<T: SizedSample>(frame: &[T]) -> f32
where
    f32: FromSample<T>,
{
    frame
        .iter()
        .map(|&s| normalized(s.to_sample::<f32>()))
        .sum::<f32>()
        / frame.len() as f32
}

// Полифазный оконный sinc. Фаза в целых долях входного отсчёта (1/16000),
// поэтому на границе пакета нет ни округления длины, ни сброса фильтра.
pub(crate) struct Mono16k {
    pub(crate) rate: u32,
    phase: usize,
    history: Vec<f32>,
    kernels: Vec<Vec<f32>>,
}

impl Mono16k {
    pub(crate) fn new(rate: u32) -> Result<Self, String> {
        if !(1000..=768000).contains(&rate) {
            return Err("Недопустимая частота аудио.".into());
        }
        let mut result = Self {
            rate,
            phase: 0,
            history: Vec::new(),
            kernels: Vec::new(),
        };
        if rate as usize == RATE {
            return Ok(result);
        }
        let ratio = (rate as f64 / RATE as f64).max(1.);
        let radius = (12. * ratio).ceil() as usize;
        result.history.resize(radius - 1, 0.);
        // Частота среза чуть ниже меньшей из двух частот Найквиста.
        let cutoff = 0.90 / ratio;
        for p in 0..PHASES {
            let mut kernel = Vec::with_capacity(2 * radius);
            for i in 0..2 * radius {
                let x = std::f64::consts::PI
                    * (i as f64 + 1. - radius as f64 - p as f64 / PHASES as f64);
                let sinc = if x == 0. {
                    cutoff
                } else {
                    (x * cutoff).sin() / x
                };
                let window = 0.5 + 0.5 * (x / radius as f64).cos();
                kernel.push((sinc * window) as f32);
            }
            let gain = kernel.iter().sum::<f32>();
            for x in &mut kernel {
                *x /= gain;
            }
            result.kernels.push(kernel);
        }
        Ok(result)
    }

    pub(crate) fn push(&mut self, input: impl Iterator<Item = f32>) -> Vec<f32> {
        if self.kernels.is_empty() {
            return input.map(normalized).collect();
        }
        self.history.extend(input);
        let width = self.kernels[0].len();
        let mut output = Vec::new();
        while self.phase / RATE + width <= self.history.len() {
            let start = self.phase / RATE;
            let kernel = &self.kernels[self.phase % RATE * PHASES / RATE];
            let value = self.history[start..start + width]
                .iter()
                .zip(kernel)
                .map(|(x, k)| x * k)
                .sum();
            output.push(normalized(value));
            self.phase += self.rate as usize;
        }
        self.history.drain(..self.phase / RATE);
        self.phase %= RATE;
        output
    }

    pub(crate) fn finish(mut self) -> Vec<f32> {
        let padding = self.kernels.first().map_or(0, |k| k.len() / 2);
        self.push(std::iter::repeat_n(0., padding))
    }
}

pub fn devices() -> Result<Vec<(String, String)>, String> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let mut inputs = Vec::new();
    for device in host
        .input_devices()
        .map_err(|_| "Не удалось получить список микрофонов.")?
    {
        let Ok(id) = device.id() else { continue };
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| id.to_string());
        let item = (id.to_string(), name);
        if default.as_ref() == Some(&id) {
            inputs.insert(0, item);
        } else {
            inputs.push(item);
        }
    }
    Ok(inputs)
}

fn input_stream<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: mpsc::SyncSender<Vec<f32>>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let error = failed.clone();
    // Не ждём распознавания в callback WASAPI. При переполнении не теряем звук молча.
    device.build_input_stream(
        config,
        move |input: &[T], _| {
            let block = input.chunks_exact(channels).map(mono).collect();
            if tx.try_send(block).is_err() {
                failed.store(true, Ordering::Release);
            }
        },
        move |_| error.store(true, Ordering::Release),
        None,
    )
}

pub fn capture(
    id: &str,
    mut emit: impl FnMut(Vec<f32>) -> Result<(), String>,
    stop: impl Fn() -> bool,
) -> Result<(), String> {
    if stop() {
        return Ok(());
    }
    let host = cpal::default_host();
    let device = if id.is_empty() {
        host.default_input_device()
    } else {
        host.input_devices()
            .map_err(|_| "Не удалось получить список микрофонов.")?
            .find(|d| d.id().is_ok_and(|key| key.to_string() == id))
    }
    .ok_or("Выбранный микрофон недоступен.")?;
    let input = device
        .default_input_config()
        .map_err(|_| "Не удалось получить параметры микрофона.")?;
    let config = input.config();
    if config.channels == 0 {
        return Err("Нет входных каналов микрофона.".into());
    }
    let mut converter = Mono16k::new(config.sample_rate)?;
    let (tx, rx) = mpsc::sync_channel(64);
    let failed = Arc::new(AtomicBool::new(false));
    let build = match input.sample_format() {
        SampleFormat::F32 => input_stream::<f32>,
        SampleFormat::I16 => input_stream::<i16>,
        SampleFormat::I24 => input_stream::<cpal::I24>,
        SampleFormat::I32 => input_stream::<i32>,
        SampleFormat::I64 => input_stream::<i64>,
        SampleFormat::U8 => input_stream::<u8>,
        _ => return Err("Формат микрофона не поддерживается.".into()),
    };
    let stream = build(&device, &config, tx, failed.clone())
        .map_err(|_| "Не удалось открыть микрофон. Проверьте разрешение на запись.")?;
    stream
        .play()
        .map_err(|_| "Не удалось запустить микрофон.")?;
    let mut pending = Vec::new();
    while !stop() {
        if failed.load(Ordering::Acquire) {
            return Err("Поток микрофона прерван или переполнен.".into());
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(samples) => {
                pending.extend(converter.push(samples.into_iter()));
                if pending.len() >= RATE / 20 {
                    emit(std::mem::take(&mut pending))?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Микрофон отключён.".into()),
        }
    }
    drop(stream);
    for samples in rx.try_iter() {
        pending.extend(converter.push(samples.into_iter()));
    }
    pending.extend(converter.finish());
    if !pending.is_empty() {
        emit(pending)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/media/capture.rs"]
mod tests;
