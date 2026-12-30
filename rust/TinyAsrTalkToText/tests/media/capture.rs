use super::*;

fn convert(input: &[f32], rate: u32, block: usize) -> Vec<f32> {
    let mut converter = Mono16k::new(rate).unwrap();
    let mut out = Vec::new();
    for part in input.chunks(block) {
        out.extend(converter.push(part.iter().copied()));
    }
    out.extend(converter.finish());
    out
}

#[test]
fn chunk_boundaries_do_not_change_duration_phase_or_filter() {
    for rate in [8000u32, 16000, 44100, 48000, 96000] {
        let input: Vec<_> = (0..rate)
            .map(|t| (std::f32::consts::TAU * 330. * t as f32 / rate as f32).sin())
            .collect();
        let whole = convert(&input, rate, input.len());
        assert_eq!(whole.len(), 16000, "{rate}");
        assert_eq!(whole, convert(&input, rate, 53), "{rate}");
        assert!((whole[7800..8200].iter().map(|x| x * x).sum::<f32>() / 400.).sqrt() > 0.6);
    }
}

#[test]
fn filters_out_of_band_input_before_decimation() {
    let input: Vec<_> = (0..48000)
        .map(|t| (std::f32::consts::TAU * 12000. * t as f32 / 48000.).sin())
        .collect();
    let out = convert(&input, 48000, 127);
    assert!(out[100..15900].iter().all(|x| x.abs() < 0.03));
}

#[test]
fn handles_invalid_rates_and_normalizes_pcm_before_mixing() {
    assert!(Mono16k::new(0).is_err());
    assert!(Mono16k::new(u32::MAX).is_err());
    assert_eq!(mono(&[16_384_i16, 0]), 0.25);
    assert_eq!(mono(&[128_u8]), 0.);
    assert_eq!(mono(&[f32::NAN, f32::INFINITY, 1.5, 0.]), 0.25);
}

#[test]
fn pre_stopped_capture_never_opens_a_device() {
    assert_eq!(
        capture("not-a-device", |_| panic!("unexpected PCM"), || true),
        Ok(())
    );
}
