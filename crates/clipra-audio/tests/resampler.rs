//! The voice cleanup's resampler, ported from mobile's
//! `DeepFilterNetTest.theResamplerKeepsPitchAndLevel`.

mod common;

use std::f64::consts::PI;

use clipra_audio::{Resampler, SampleSource};
use common::assert_near;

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

#[test]
fn the_resampler_keeps_pitch_and_level() {
    let rate = 44_100;
    let tone: Vec<f32> = (0..rate)
        .map(|i| (0.5 * (2.0 * PI * 1_000.0 * f64::from(i) / f64::from(rate)).sin()) as f32)
        .collect();
    let mut resampled = Resampler::new(source(&tone), rate, 48_000);
    let mut out = vec![0f32; 60_000];
    let mut n = 0;
    while let Some(read) = resampled.read(&mut out[n..]) {
        n += read;
    }
    assert_near(48_000.0, n as f64, 2.0);
    // Away from the ends, the output is the same tone at 48 kHz.
    let mut worst = 0f64;
    for (i, &sample) in out.iter().enumerate().take(47_000).skip(1_000) {
        let want = 0.5 * (2.0 * PI * 1_000.0 * i as f64 / 48_000.0).sin();
        worst = worst.max((f64::from(sample) - want).abs());
    }
    assert_near(0.0, worst, 2e-3);
    assert_near(
        0.5,
        f64::from(out[12_000]).hypot(f64::from(out[12_012])),
        0.01,
    );
}
