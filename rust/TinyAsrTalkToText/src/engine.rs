use flate2::read::MultiGzDecoder;
use sha2::{Digest, Sha256};
use std::io::Read;
use tinyasr::{DEFAULT_BEAM, Event, Files, Models, SAMPLE_RATE, Session, Transcription, Word, lid};

const RATE: usize = SAMPLE_RATE as usize;
const PROBE: usize = 4 * RATE;
const OVERLAP: usize = RATE;
const LANGUAGES: [&str; 3] = ["en", "ru", "uk"];

pub struct Engine {
    models: Models,
    lid: lid::Model,
}

#[derive(Default, Debug)]
pub struct ResultText {
    pub text: String,
    pub words: Vec<(String, f32, f32)>,
}

// Ограничение относится к распакованным данным, а не к недоверенному размеру из gzip.
fn unpack(name: &str, gz: &[u8], size: usize, sha256: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(size + 1);
    MultiGzDecoder::new(gz)
        .take(size as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Не удалось распаковать модель {name}: {e}"))?;
    if bytes.len() != size || format!("{:x}", Sha256::digest(&bytes)) != sha256 {
        return Err(format!("Повреждена модель {name}."));
    }
    Ok(bytes)
}

impl Engine {
    pub fn load(threads: u32) -> Result<Self, String> {
        if !(1..=64).contains(&threads) {
            return Err("Допустимо от 1 до 64 потоков.".into());
        }
        let vad = unpack(
            "Silero VAD",
            include_bytes!("../../../assets/models/silero_vad.onnx.gz"),
            2_204_103,
            "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
        )?;
        let asr = unpack(
            "TinyASR",
            include_bytes!("../../../assets/models/en-ru-uk.tzf.gz"),
            38_257_705,
            "78ab8bfdf294829dcc804ec9403283bb9ce4e69483ea59812c49ea5934b7ee69",
        )?;
        let mut models = Models::load(Files {
            asr: &asr,
            vad: &vad,
        })
        .map_err(|e| format!("TinyASR: {e}"))?;
        drop(asr);
        models.set_threads(threads as usize);

        let bytes = unpack(
            "TinyLID",
            include_bytes!("../../../assets/models/tinylid.bin.gz"),
            4_443_098,
            "fd4535843d26625a3267b5ca269e145007c62188da718672930bb409653e64bc",
        )?;
        let mut lid = lid::Model::from_bytes(&bytes).map_err(|e| format!("TinyLID: {e}"))?;
        lid.set_vad(&vad).map_err(|e| format!("TinyLID: {e}"))?;
        lid.set_threads(threads as usize);
        Ok(Self { models, lid })
    }

    /// Моно PCM 16 кГц. В partial передаётся весь текущий текст, а не только новые слова.
    pub fn run(
        &self,
        file: bool,
        lang: &str,
        blocks: impl Iterator<Item = Result<Vec<f32>, String>>,
        mut partial: impl FnMut(String),
        cancelled: impl Fn() -> bool,
    ) -> Result<ResultText, String> {
        let check = || {
            if cancelled() {
                Err(String::from("Распознавание отменено."))
            } else {
                Ok(())
            }
        };
        check()?;
        if lang != "auto" && !LANGUAGES.contains(&lang) {
            return Err("Выберите язык ru, en, uk или auto.".into());
        }
        let mut input = blocks.fuse().map(|block| {
            let mut block = block?;
            for chunk in block.chunks_mut(RATE) {
                check()?;
                for sample in chunk {
                    if !sample.is_finite() {
                        return Err("PCM содержит NaN или бесконечность.".to_string());
                    }
                    *sample = sample.clamp(-1.0, 1.0);
                }
            }
            Ok(block)
        });

        let mut probe = Vec::new();
        let mut rest = Vec::new().into_iter();
        let mut offset = 0.0;
        let detected;
        let lang = if lang == "auto" {
            probe.reserve(PROBE);
            loop {
                check()?;
                probe.extend(rest.by_ref().take(PROBE - probe.len()));
                if probe.len() < PROBE
                    && let Some(block) = input.next()
                {
                    rest = block?.into_iter();
                    continue;
                }
                // Silero в TinyLID не выбирает язык на тишине. Последняя проба может быть короткой.
                if let Some((code, _)) = self.lid.detect(&probe, &LANGUAGES) {
                    detected = code;
                    break &detected;
                }
                check()?;
                if probe.len() < PROBE {
                    return Ok(ResultText::default());
                }
                // Не теряем начало фразы на границе проб и не сдвигаем время к началу речи.
                probe.drain(..PROBE - OVERLAP);
                offset += (PROBE - OVERLAP) as f32 / RATE as f32;
            }
        } else {
            lang
        };

        // Передаём исходную пробу (включая паузы), остаток блока, затем читаем по мере надобности.
        let mut blocks = [Ok(probe), Ok(rest.collect())].into_iter().chain(input);
        let mut next_block = || {
            check()?;
            blocks.next().transpose()
        };
        let mut result = ResultText::default();
        if file {
            let mut reader = Transcription::new(&self.models, lang, DEFAULT_BEAM)?;
            // До finish() конец итератора означает, что нужно подать ещё звук.
            let mut drain = |reader: &mut Transcription<'_>| -> Result<(), String> {
                for piece in reader {
                    check()?;
                    result.commit(piece, offset)?;
                    partial(result.text.clone());
                    check()?;
                }
                Ok(())
            };
            while let Some(block) = next_block()? {
                for chunk in block.chunks(RATE) {
                    check()?;
                    reader.push(chunk);
                    drain(&mut reader)?;
                }
            }
            check()?;
            reader.finish();
            drain(&mut reader)?;
        } else {
            let mut session = Session::new(&self.models, lang, Default::default())?;
            while let Some(block) = next_block()? {
                for chunk in block.chunks(RATE) {
                    check()?;
                    let events = session.push(chunk);
                    check()?;
                    result.events(events, offset, &mut partial)?;
                }
            }
            check()?;
            let events = session.finish();
            check()?;
            result.events(events, offset, &mut partial)?;
        }
        check()?;
        Ok(result)
    }
}

fn append(text: &mut String, word: &Word) {
    if !text.is_empty() && !word.join {
        text.push(' ');
    }
    text.push_str(&word.text);
}

impl ResultText {
    fn commit(&mut self, words: Vec<Word>, offset: f32) -> Result<(), String> {
        for word in words {
            if !word.start.is_finite()
                || !word.end.is_finite()
                || word.start < 0.0
                || word.end < word.start
            {
                return Err("Некорректные таймкоды TinyASR.".into());
            }
            append(&mut self.text, &word);
            self.words
                .push((word.text, offset + word.start, offset + word.end));
        }
        Ok(())
    }

    fn events(
        &mut self,
        events: Vec<Event>,
        offset: f32,
        partial: &mut impl FnMut(String),
    ) -> Result<(), String> {
        // Partial заменяет предыдущую гипотезу и никогда не попадает в итоговые таймкоды.
        for event in events {
            match event {
                Event::Partial { open, tail } => {
                    let mut text = self.text.clone();
                    for word in open.iter().chain(&tail) {
                        append(&mut text, word);
                    }
                    partial(text);
                    continue;
                }
                Event::Replace(words) => {
                    *self = Self::default();
                    self.commit(words, offset)?;
                }
                Event::Commit(words) => self.commit(words, offset)?,
                Event::Eou { .. } => continue,
            }
            partial(self.text.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::OnceLock;

    fn engine() -> &'static Engine {
        static ENGINE: OnceLock<Engine> = OnceLock::new();
        ENGINE.get_or_init(|| Engine::load(2).unwrap())
    }

    fn pcm(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks_exact(2)
            .map(|x| i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.0)
            .collect()
    }

    #[test]
    fn unpack_rejects_wrong_size_hash_or_truncation() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(b"model").unwrap();
        let data = encoder.finish().unwrap();
        let hash = format!("{:x}", Sha256::digest(b"model"));
        assert_eq!(unpack("test", &data, 5, &hash).unwrap(), b"model");
        assert!(unpack("test", &data, 4, &hash).is_err());
        assert!(unpack("test", &data, 6, &hash).is_err());
        assert!(unpack("test", &data, 5, "wrong").is_err());
        assert!(unpack("test", &data[..data.len() - 1], 5, &hash).is_err());
    }

    #[test]
    fn english_after_silence_preserves_absolute_times() {
        let speech = pcm(include_bytes!("../../../native/testdata/english.pcm"));
        for (file, lang) in [(false, "auto"), (true, "en")] {
            let blocks = std::iter::once(Ok(vec![0.0; 7 * RATE]))
                .chain(speech.chunks(1703).map(|x| Ok(x.to_vec())));
            let mut updates = Vec::new();
            let result = engine()
                .run(file, lang, blocks, |s| updates.push(s), || false)
                .unwrap();
            let text = result.text.to_lowercase();
            assert!(
                text.contains("weather") && text.contains("window"),
                "{text}"
            );
            assert_eq!(updates.last(), Some(&result.text));
            if !file {
                assert!(updates.iter().any(|s| !s.is_empty() && *s != result.text));
            }
            assert!(result.words.len() >= 5);
            let mut previous = 6.5;
            for (_, start, end) in result.words {
                assert!((previous..=11.32).contains(&start) && end >= start);
                previous = start;
            }
        }
    }

    #[test]
    fn russian_wav_in_one_block_replays_the_probe_and_its_remainder() {
        let wav = include_bytes!("../../../assets/examples/ru-test.wav");
        // Фикстура: 16 кГц, mono s16le, fmt размером 18 байт.
        assert_eq!(&wav[38..42], b"data");
        for (file, lang) in [(false, "ru"), (true, "auto")] {
            let blocks = std::iter::once(Ok(pcm(&wav[46..])));
            let result = engine().run(file, lang, blocks, |_| {}, || false).unwrap();
            let text = result.text.to_lowercase();
            assert!(
                text.contains("погода") && text.contains("микрофон"),
                "{text}"
            );
            assert_eq!(
                result
                    .words
                    .iter()
                    .map(|w| w.0.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                result.text
            );
        }
    }

    #[test]
    fn silent_audio_errors_and_cancellation() {
        assert!(Engine::load(0).is_err() && Engine::load(65).is_err());
        let run = |lang, block| engine().run(false, lang, std::iter::once(block), |_| {}, || false);
        for lang in ["uk", "auto"] {
            let result = run(lang, Ok(vec![0.0; RATE])).unwrap();
            assert!(result.words.is_empty() && result.text.is_empty());
        }
        assert!(run("fr", Ok(vec![])).is_err());
        assert!(run("auto", Ok(vec![f32::NAN])).is_err());
        assert_eq!(
            run("ru", Err("ошибка чтения".into())).unwrap_err(),
            "ошибка чтения"
        );
        let cancelled = Cell::new(false);
        let blocks = std::iter::from_fn(|| {
            assert!(!cancelled.replace(true), "чтение после отмены");
            Some(Ok(vec![0.0; RATE]))
        });
        assert!(
            engine()
                .run(true, "auto", blocks, |_| panic!(), || cancelled.get())
                .is_err()
        );
    }

    #[test]
    fn only_final_words_survive_partials_and_replacements() {
        let word = |text: &str, join| Word {
            text: text.into(),
            start: 0.25,
            end: 0.5,
            join,
        };
        let events = vec![
            Event::Commit(vec![word("Вот", false)]),
            Event::Partial {
                open: vec![word("текст", false)],
                tail: vec![word("?", true)],
            },
            Event::Eou { at: 0.5, p: 0.8 },
            Event::Commit(vec![word("текст.", false)]),
            Event::Replace(vec![word("Текст", false), word("!", true)]),
        ];
        let mut result = ResultText::default();
        let mut updates = Vec::new();
        result
            .events(events, 3.0, &mut |s| updates.push(s))
            .unwrap();
        assert_eq!(updates, ["Вот", "Вот текст?", "Вот текст.", "Текст!"]);
        assert_eq!(result.text, "Текст!");
        assert_eq!(
            result.words,
            [("Текст".into(), 3.25, 3.5), ("!".into(), 3.25, 3.5)]
        );
    }
}
