//! File demuxers emit unrelated packet sizes. Feed file ASR at a consistent cadence;
//! live microphone blocks pass through unchanged to keep partial text responsive.
pub fn for_recognition<I>(
    mut input: I,
    file: bool,
) -> impl Iterator<Item = Result<Vec<f32>, String>>
where
    I: Iterator<Item = Result<Vec<f32>, String>>,
{
    let mut remaining = Vec::new().into_iter();
    let mut eof = false;
    std::iter::from_fn(move || {
        if !file {
            return input.next();
        }
        if eof {
            return None;
        }
        let mut out = Vec::with_capacity(16_000);
        loop {
            out.extend(remaining.by_ref().take(16_000 - out.len()));
            if out.len() == 16_000 {
                return Some(Ok(out));
            }
            match input.next() {
                Some(Ok(samples)) => remaining = samples.into_iter(),
                Some(Err(e)) => {
                    eof = true;
                    return Some(Err(e));
                }
                None => {
                    eof = true;
                    return (!out.is_empty()).then_some(Ok(out));
                }
            }
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_packets_are_independent_of_the_codec_and_keep_the_tail() {
        let samples: Vec<f32> = (0..47001).map(|i| i as f32).collect();
        for size in [1, 576, 1024, 4096, 16000, 17333, 99000] {
            let blocks = for_recognition(samples.chunks(size).map(|s| Ok(s.to_vec())), true)
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                blocks.iter().map(Vec::len).collect::<Vec<_>>(),
                [16000, 16000, 15001]
            );
            assert_eq!(blocks.concat(), samples);
        }
    }
    #[test]
    fn live_samples_are_not_delayed_and_errors_are_not_eof() {
        assert_eq!(
            for_recognition([Ok(vec![0.0; 320])].into_iter(), false)
                .next()
                .unwrap()
                .unwrap()
                .len(),
            320
        );
        let mut broken = for_recognition(
            [Ok(vec![0.0; 1000]), Err("decoder".into())].into_iter(),
            true,
        );
        assert_eq!(broken.next(), Some(Err("decoder".into())));
        assert!(broken.next().is_none());
    }
}
