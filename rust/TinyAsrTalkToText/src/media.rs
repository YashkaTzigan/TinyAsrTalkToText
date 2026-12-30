use crate::audio::{Mono16k, mono};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
};
use symphonia::core::{
    codecs::registry::CodecRegistry,
    formats::{TrackType, probe::Hint},
    io::MediaSourceStream,
};

#[cfg(windows)]
fn local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    if components.any(|p| p.as_os_str().as_encoded_bytes().contains(&b':')) {
        return false;
    }
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_CDROM, DRIVE_RAMDISK. Не открываем сетевые диски и UNC.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 5 | 6)
}

// Symphonia 0.6.1 читает, но не применяет MP4 edit list. Без него у AAC в PCM
// остаются и задержка кодера (часто 1024 отсчёта), и дополнение последнего кадра.
// Ищем только дочерние блоки заданного типа, не читая содержимое mdat в память.
fn atom(file: &mut File, parent: &mut Range<u64>, name: &[u8; 4]) -> Option<Range<u64>> {
    for _ in 0..4096 {
        let start = parent.start;
        if parent.end.checked_sub(start)? < 8 {
            break;
        }
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut header = [0; 8];
        file.read_exact(&mut header).ok()?;
        let size = u32::from_be_bytes(header[..4].try_into().ok()?);
        let (length, prefix) = match size {
            0 => (parent.end - start, 8),
            1 => {
                let mut wide = [0; 8];
                file.read_exact(&mut wide).ok()?;
                (u64::from_be_bytes(wide), 16)
            }
            _ => (size as u64, 8),
        };
        if length < prefix || length > parent.end - start {
            return None;
        }
        parent.start += length;
        if &header[4..] == name {
            return Some(start + prefix..parent.start);
        }
    }
    None
}

fn aac_edit(path: &Path, id: u32, sample_rate: u32, movie_scale: u32) -> Option<Range<u64>> {
    let mut file = File::open(path).ok()?;
    let mut root = 0..file.metadata().ok()?.len();
    let mut movie = atom(&mut file, &mut root, b"moov")?;
    for _ in 0..128 {
        let track = atom(&mut file, &mut movie, b"trak")?;
        let header = atom(&mut file, &mut track.clone(), b"tkhd")?;
        let mut data = [0; 24];
        if header.end - header.start < 24 {
            return None;
        }
        file.read_exact(&mut data).ok()?;
        let pos = match data[0] {
            0 => 12,
            1 => 20,
            _ => continue,
        };
        if data[pos..pos + 4] != id.to_be_bytes() {
            continue;
        }
        let mut edits = atom(&mut file, &mut track.clone(), b"edts")?;
        let list = atom(&mut file, &mut edits, b"elst")?;
        let mut edit = [0; 28];
        let size = usize::try_from(list.end - list.start).ok()?;
        file.read_exact(edit.get_mut(..size)?).ok()?;
        // Только один непрерывный интервал с обычной скоростью. Не угадываем
        // задержку для сложного монтажа, отрицательного media_time либо ADTS.
        if edit[4..8] != 1u32.to_be_bytes()
            || size < 20
            || edit[size - 4..size] != 65536u32.to_be_bytes()
        {
            return None;
        }
        let (length, start) = match (edit[0], size) {
            (0, 20) => (
                u32::from_be_bytes(edit[8..12].try_into().ok()?) as u64,
                i32::from_be_bytes(edit[12..16].try_into().ok()?) as i64,
            ),
            (1, 28) => (
                u64::from_be_bytes(edit[8..16].try_into().ok()?),
                i64::from_be_bytes(edit[16..24].try_into().ok()?),
            ),
            _ => return None,
        };
        let start = u64::try_from(start).ok()?;
        let frames = length
            .checked_mul(sample_rate as u64)?
            .checked_add(movie_scale as u64 / 2)?
            / movie_scale as u64;
        if frames == 0 {
            return None;
        }
        return Some(start..start.checked_add(frames)?);
    }
    None
}

pub fn decode(
    path: &Path,
    mut emit: impl FnMut(Vec<f32>) -> Result<(), String>,
    mut progress: impl FnMut(f64),
    cancelled: impl Fn() -> bool,
) -> Result<(), String> {
    let check = || {
        if cancelled() {
            Err("Отменено.")
        } else {
            Ok(())
        }
    };
    check()?;
    #[cfg(windows)]
    if !local_path(path) {
        return Err("Допускаются только локальные файлы.".into());
    }
    let file = File::open(path).map_err(|_| "Не удалось открыть файл для чтения.")?;
    let metadata = file
        .metadata()
        .map_err(|_| "Не удалось получить размер файла.")?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("Пустой или недоступный файл.".into());
    }
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut reader = symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())
        .map_err(|_| "Файл повреждён или его формат не поддерживается.")?;
    check()?;
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder::<symphonia_opus::OpusDecoder>();
    let track = reader
        .default_track(TrackType::Audio)
        .ok_or("В файле нет звуковой дорожки.")?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or("Неизвестный формат звуковой дорожки.")?;
    let mut decoder = codecs
        .make_audio_decoder(params, &Default::default())
        .map_err(|_| "Аудиокодек не поддерживается.")?;
    let id = track.id;
    let start = track.start_ts.get();
    let duration = track.duration.map(|d| d.get()).filter(|&d| d > 0);
    let edit = match (
        params.sample_rate,
        track.time_base,
        reader.media_info().time_base,
    ) {
        (Some(rate), Some(track_time), Some(movie_time))
            if params.codec == symphonia::core::codecs::audio::well_known::CODEC_ID_AAC
                && reader.format_info().format
                    == symphonia::core::formats::well_known::FORMAT_ID_ISOMP4
                && track_time.numer.get() == 1
                && track_time.denom.get() == rate
                && movie_time.numer.get() == 1 =>
        {
            aac_edit(path, id, rate, movie_time.denom.get())
        }
        _ => None,
    }
    .unwrap_or(0..u64::MAX);
    let mut position = 0_u64;
    let mut bytes = 0_u64;
    let mut last = 0.;
    let mut converter: Option<Mono16k> = None;
    let mut interleaved = Vec::<f32>::new();
    let mut delivered = false;
    let mut send = |block: Vec<f32>| -> Result<(), String> {
        check()?;
        if !block.is_empty() {
            emit(block)?;
            delivered = true;
            check()?;
        }
        Ok(())
    };
    progress(0.);
    loop {
        check()?;
        let Some(packet) = reader
            .next_packet()
            .map_err(|_| "Ошибка чтения медиаданных.")?
        else {
            break;
        };
        bytes = bytes.saturating_add(packet.data.len() as u64);
        if packet.track_id != id {
            continue;
        }
        let buf = decoder
            .decode(&packet)
            .map_err(|_| "Ошибка декодирования звуковой дорожки.")?;
        let rate = buf.spec().rate();
        let channels = buf.spec().channels().count();
        if channels == 0 {
            return Err("В записи нет звуковых каналов.".into());
        }
        if converter.as_ref().is_none_or(|c| c.rate != rate) {
            if let Some(previous) = converter.take() {
                send(previous.finish())?;
            }
            converter = Some(Mono16k::new(rate)?);
        }
        interleaved.resize(buf.samples_interleaved(), 0.);
        buf.copy_to_slice_interleaved(&mut interleaved);
        let converter = converter.as_mut().unwrap();
        let frames = (interleaved.len() / channels) as u64;
        let first = edit.start.saturating_sub(position).min(frames) as usize;
        let end = edit.end.saturating_sub(position).min(frames) as usize;
        position = position.saturating_add(frames);
        for part in interleaved[first * channels..end * channels].chunks(4096 * channels) {
            send(converter.push(part.chunks_exact(channels).map(mono)))?;
        }
        // Для ADTS и других контейнеров без длительности — нижняя оценка по данным пакетов.
        let fraction = match duration {
            Some(total) => {
                (packet.pts.get().saturating_sub(start) as f64 + packet.dur.get() as f64)
                    / total as f64
            }
            None => bytes as f64 / metadata.len() as f64,
        }
        .min(0.999);
        if fraction > last {
            last = fraction;
            progress(fraction);
        }
    }
    if let Some(converter) = converter {
        send(converter.finish())?;
    }
    check()?;
    if !delivered {
        return Err("В файле нет декодируемого звука.".into());
    }
    progress(1.);
    Ok(())
}

#[cfg(test)]
#[path = "../tests/media/decode.rs"]
mod tests;
