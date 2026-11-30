//! AI voice cleanup's lite engine (#39), RNNoise, on mobile's wind and traffic test set
//! (`tests/golden/voice/`, the mobile `VoiceCleanupTest.rnnoiseImprovesWindAndTrafficAndKeepsTime`):
//! 10 s of a public domain LibriVox reading with synthetic wind and traffic at 0 dB SNR. Quality
//! is SI-SDR against the clean speech; a misaligned output would score far below the input. It is
//! built in, so this runs everywhere RNNoise is built (not with `CLIPRA_NO_RNNOISE=1`).

use std::path::{Path, PathBuf};
use std::time::Instant;

use clipra_audio::VoiceDenoiser;
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, StreamKind};
use clipra_ml::RnNoise;

fn voice() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/voice")
}

/// The first channel of a sound file, decoded at 48 kHz.
fn decode(path: &Path) -> Result<Vec<f32>, MediaError> {
    let mut demuxer = Demuxer::open(path)?;
    let stream = demuxer
        .best_stream(StreamKind::Audio)
        .expect("a sound stream");
    let mut decoder = AudioDecoder::new(&demuxer, stream)?;
    let mut out = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read()? {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p))?,
                Some(_) => continue,
                None => {
                    decoder.send(None)?;
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(chunk)) => out.extend(chunk.samples.iter().step_by(CHANNELS)),
            Ok(None) => {}
            Err(MediaError::Eof) => return Ok(out),
            Err(e) => return Err(e),
        }
    }
}

/// Cleans `input` (handed over at most 1000 samples at a time) and gives the output and the
/// seconds it took.
fn clean(denoiser: &mut RnNoise, input: &[f32]) -> (Vec<f32>, f64) {
    let mut position = 0;
    let mut source = |buffer: &mut [f32]| {
        if position >= input.len() {
            return None;
        }
        let n = buffer.len().min(input.len() - position).min(1_000);
        buffer[..n].copy_from_slice(&input[position..position + n]);
        position += n;
        Some(n)
    };
    let mut out = Vec::with_capacity(input.len());
    let started = Instant::now();
    denoiser
        .process(
            &mut source,
            input.len() as u64,
            &mut |samples: &[f32]| out.extend_from_slice(samples),
            &mut |_| {},
            &|| false,
        )
        .expect("clean the sound");
    (out, started.elapsed().as_secs_f64())
}

/// Scale-invariant signal-to-distortion ratio of `estimate` against `reference`, in dB (the
/// mobile test's `siSdr`).
fn si_sdr(estimate: &[f32], reference: &[f32]) -> f64 {
    let n = estimate.len().min(reference.len());
    let mean = |s: &[f32]| s[..n].iter().map(|&v| f64::from(v)).sum::<f64>() / n as f64;
    let (mean_e, mean_r) = (mean(estimate), mean(reference));
    let mut dot = 0.0;
    let mut energy = 0.0;
    for i in 0..n {
        let r = f64::from(reference[i]) - mean_r;
        dot += (f64::from(estimate[i]) - mean_e) * r;
        energy += r * r;
    }
    let a = dot / energy;
    let mut target = 0.0;
    let mut error = 0.0;
    for i in 0..n {
        let t = a * (f64::from(reference[i]) - mean_r);
        target += t * t;
        let e = (f64::from(estimate[i]) - mean_e) - t;
        error += e * e;
    }
    10.0 * (target / error).log10()
}

#[test]
fn rnnoise_improves_wind_and_traffic_and_keeps_time() {
    if !RnNoise::is_available() {
        return println!("Skipped: built without RNNoise");
    }
    let clean_speech = decode(&voice().join("speech.flac")).unwrap();
    for noise in ["wind.flac", "traffic.flac"] {
        let noisy = decode(&voice().join(noise)).unwrap();
        let (out, seconds) = clean(&mut RnNoise::new().unwrap(), &noisy);
        assert_eq!(noisy.len(), out.len());
        let before = si_sdr(&noisy, &clean_speech);
        let after = si_sdr(&out, &clean_speech);
        println!("RNNoise {noise}: {before:.1} -> {after:.1} dB SI-SDR, {seconds:.2} s for 10 s");
        // A misaligned output would score far below the input.
        assert!(
            after - before > 1.0,
            "{noise} improved by {} dB",
            after - before
        );
    }
}
