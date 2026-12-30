use super::decode;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(file!()).parent().unwrap().join(name)
}

#[test]
fn decodes_every_container_to_the_same_mono_tone() {
    for file in [
        "tone.wav",
        "tone.mp3",
        "tone.aac",
        "tone.m4a",
        "video-aac.mp4",
        "vorbis.ogg",
        "tone.flac",
        "opus.ogg",
        "opus.webm",
    ] {
        let mut samples = Vec::new();
        let mut updates = Vec::new();
        let mut chunks = 0;
        decode(
            &fixture(file),
            |block| {
                chunks += 1;
                samples.extend(block);
                Ok(())
            },
            |p| updates.push(p),
            || false,
        )
        .unwrap_or_else(|e| panic!("{file}: {e}"));
        // Допуск на priming/padding кодеков без точной длительности в контейнере.
        assert!(
            (6300..=7300).contains(&samples.len()),
            "{file}: {} frames",
            samples.len()
        );
        if matches!(
            file,
            "tone.wav" | "tone.flac" | "tone.m4a" | "video-aac.mp4"
        ) {
            assert_eq!(samples.len(), 6400);
        }
        assert!(chunks > 1, "{file}: whole file was buffered");
        assert!(samples.iter().all(|x| x.is_finite() && x.abs() <= 1.));
        let middle = &samples[1600..4800];
        let crossings = middle
            .windows(2)
            .filter(|w| w[0] < 0. && w[1] >= 0.)
            .count();
        let rms = (middle.iter().map(|x| x * x).sum::<f32>() / middle.len() as f32).sqrt();
        assert!(
            (87..=89).contains(&crossings),
            "{file}: {crossings} crossings"
        );
        assert!((0.14..0.21).contains(&rms), "{file}: {rms} RMS");
        assert_eq!(updates.last(), Some(&1.));
        assert!(updates.windows(2).all(|w| w[0] <= w[1]));
    }
}

#[test]
fn rejects_video_without_audio_and_non_media() {
    for file in ["video-only.mp4", "generate.sh"] {
        assert!(
            decode(
                &fixture(file),
                |_| panic!("unexpected PCM"),
                |_| {},
                || false
            )
            .is_err()
        );
    }
}

#[test]
fn cancellation_and_sink_errors_stop_delivery() {
    let stopped = Cell::new(false);
    let result = decode(
        &fixture("tone.wav"),
        |_| {
            assert!(!stopped.replace(true));
            Ok(())
        },
        |p| assert!(p < 1.),
        || stopped.get(),
    );
    assert!(result.is_err() && stopped.get());
    let result = decode(
        &fixture("tone.wav"),
        |_| Err("sink closed".into()),
        |p| assert!(p < 1.),
        || false,
    );
    assert_eq!(result, Err("sink closed".into()));
}
