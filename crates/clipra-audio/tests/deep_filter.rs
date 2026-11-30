//! The DeepFilterNet port against libDF, ported from mobile's `DeepFilterNetTest`: the ERB
//! bands, the features (values from the Python prototype of libDF's pipeline), and a lossless
//! round trip through the streaming STFT, chunks included. (The FFT and resampler cases are in
//! `fft.rs` and `resampler.rs`.)

mod common;

use std::convert::Infallible;
use std::f64::consts::PI;

use clipra_audio::deep_filter::WIDTHS;
use clipra_audio::{DeepFilterModel, DeepFilterNet, Estimate, VoiceDenoiser};
use common::{KotlinRandom, assert_near};

/// A network made of one function from the features to the estimate, as Kotlin's
/// `DeepFilterModel { erb, spec, frames -> ... }`.
struct FnModel<F>(F);

impl<F: FnMut(&[f32], &[f32], usize) -> Estimate> DeepFilterModel for FnModel<F> {
    type Encoding = Estimate;
    type Error = Infallible;

    fn encode(&mut self, erb: &[f32], spec: &[f32], frames: usize) -> Result<Estimate, Infallible> {
        Ok((self.0)(erb, spec, frames))
    }

    fn decode_erb(&mut self, encoding: &Estimate) -> Result<Vec<f32>, Infallible> {
        Ok(encoding.gains.clone())
    }

    fn decode_df(&mut self, encoding: &Estimate) -> Result<Vec<f32>, Infallible> {
        Ok(encoding.coefs.clone())
    }
}

fn denoise<F: FnMut(&[f32], &[f32], usize) -> Estimate>(
    model: F,
    input: &[f32],
    mut sink: impl FnMut(&[f32]),
) {
    DeepFilterNet::new(FnModel(model))
        .process(
            &mut source(input),
            input.len() as u64,
            &mut |samples: &[f32]| sink(samples),
            &mut |_| {},
            &|| false,
        )
        .unwrap();
}

#[test]
fn erb_bands_match_lib_df() {
    let expected = [
        2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 5, 5, 7, 7, 8, 10, 12, 13, 15, 18, 20, 24, 28, 31,
        37, 42, 50, 56, 67,
    ];
    assert_eq!(expected, *WIDTHS);
    assert_eq!(481, WIDTHS.iter().sum::<usize>());
}

#[test]
fn features_match_lib_df() {
    // A 440 Hz sine at half scale, 0.1 s. The network sees frame t at row t - 2.
    let sine: Vec<f32> = (0..4_800)
        .map(|i| ((2.0 * PI * 440.0 * f64::from(i) / 48_000.0).sin() * 0.5) as f32)
        .collect();
    let mut erb = Vec::new();
    let mut spec = Vec::new();
    let mut rows = 0;
    denoise(
        |e: &[f32], s: &[f32], frames: usize| {
            erb = e.to_vec();
            spec = s.to_vec();
            rows = frames;
            identity(frames)
        },
        &sine,
        |_| {},
    );
    assert_eq!(12, rows);
    let expected = [-0.74102324f32, -0.3968913, -0.05709667, 0.44443846];
    for (b, &want) in expected.iter().enumerate() {
        assert_near(f64::from(want), f64::from(erb[3 * 32 + b]), 1e-4);
    }
    assert_near(f64::from(-0.22654971f32), f64::from(erb[7 * 32 + 31]), 1e-4);
    assert_near(
        f64::from(-0.0010194705f32),
        f64::from(spec[3 * 96 + 9]),
        1e-4,
    );
    assert_near(
        f64::from(1.5637875f32),
        f64::from(spec[rows * 96 + 3 * 96 + 9]),
        1e-4,
    );
}

#[test]
fn a_network_that_changes_nothing_gives_the_input_back() {
    // 21 s crosses two chunk boundaries; an odd length checks the end.
    let mut random = KotlinRandom::new(9);
    let input: Vec<f32> = (0..21 * 48_000 + 123)
        .map(|i| {
            (0.3 * (2.0 * PI * 220.0 * f64::from(i) / 48_000.0).sin()
                + 0.1 * random.next_double_in(-1.0, 1.0)) as f32
        })
        .collect();
    let mut output = Vec::with_capacity(input.len());
    let mut chunks = 0;
    denoise(
        |_: &[f32], _: &[f32], frames: usize| {
            chunks += 1;
            identity(frames)
        },
        &input,
        |samples| output.extend_from_slice(samples),
    );
    assert_eq!(input.len(), output.len());
    assert_eq!(3, chunks);
    let worst = input
        .iter()
        .zip(&output)
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    assert_near(0.0, f64::from(worst), 1e-5);
}

#[test]
fn a_mask_of_zeros_silences_the_upper_bands_and_the_deep_filter_the_lower_ones() {
    let input: Vec<f32> = (0..48_000)
        .map(|i| ((2.0 * PI * 5_000.0 * f64::from(i) / 48_000.0).sin() * 0.5) as f32)
        .collect();
    let mut peak = 0f32;
    denoise(
        |_: &[f32], _: &[f32], frames: usize| Estimate {
            gains: vec![0.0; frames * 32],
            coefs: vec![0.0; frames * 96 * 10],
        },
        &input,
        |samples| {
            for s in samples {
                peak = peak.max(s.abs());
            }
        },
    );
    assert_near(0.0, f64::from(peak), 1e-6);
}

fn identity(frames: usize) -> Estimate {
    let mut coefs = vec![0f32; frames * 96 * 10];
    // The deep filter's tap for the frame itself: k = order - 1 - lookahead = 2.
    for row in 0..frames {
        for f in 0..96 {
            coefs[(row * 96 + f) * 10 + 2 * 2] = 1.0;
        }
    }
    Estimate {
        gains: vec![1.0; frames * 32],
        coefs,
    }
}

/// Gives `samples` at most 1000 at a time, then the end.
fn source(samples: &[f32]) -> impl FnMut(&mut [f32]) -> Option<usize> + '_ {
    let mut position = 0;
    move |buffer: &mut [f32]| {
        if position >= samples.len() {
            return None;
        }
        let n = buffer.len().min(samples.len() - position).min(1_000);
        buffer[..n].copy_from_slice(&samples[position..position + n]);
        position += n;
        Some(n)
    }
}
