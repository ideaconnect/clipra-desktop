//! Noise reduction (#38), ported from mobile's `SpectralGateTest`: on a recording of 50 Hz hum
//! with its harmonics and broadband hiss, with a tone coming and going over it, the gate at its
//! default strength takes the hum and the hiss well down and leaves the tone as it was.

mod common;

use std::f64::consts::PI;
use std::ops::Range;

use clipra_audio::{NoiseProfile, SpectralGate};
use common::{JavaRandom, assert_near};

const RATE: usize = 48_000;
const SECONDS: usize = 6;
const DEFAULT: f32 = 0.4;

/// 50 Hz hum and hiss throughout; a 1 kHz tone in every other half second.
fn recording() -> (Vec<f32>, Vec<f32>) {
    let mut random = JavaRandom::new(7);
    let mut noisy = vec![0f32; RATE * SECONDS];
    let mut tone = vec![0f32; RATE * SECONDS];
    for i in 0..noisy.len() {
        let t = i as f64 / RATE as f64;
        let hum = 0.04 * (2.0 * PI * 50.0 * t).sin()
            + 0.02 * (2.0 * PI * 100.0 * t).sin()
            + 0.01 * (2.0 * PI * 150.0 * t).sin();
        let hiss = 0.015 * random.next_gaussian();
        let on = (t * 2.0) as i32 % 2 == 1;
        tone[i] = if on {
            (0.3 * (2.0 * PI * 1000.0 * t).sin()) as f32
        } else {
            0.0
        };
        noisy[i] = (hum + hiss) as f32 + tone[i];
    }
    (noisy, tone)
}

fn gate(input: &[f32], strength: f32) -> Vec<f32> {
    let mut profile = NoiseProfile::default();
    for block in input.chunks(4096) {
        profile.add(block);
    }
    let mut gate = SpectralGate::new(&profile.floor(), strength);
    let mut out = Vec::with_capacity(input.len());
    for block in input.chunks(1000) {
        gate.process(block, |gated| out.extend_from_slice(gated));
    }
    gate.finish(|gated| out.extend_from_slice(gated));
    out
}

#[test]
fn hum_and_hiss_go_down_and_the_tone_stays() {
    let (noisy, tone) = recording();
    let gated = gate(&noisy, DEFAULT);
    assert_eq!(noisy.len(), gated.len());
    // In the pauses (the tone off), skipping the edges of each half second.
    let pauses: Vec<_> = (0..SECONDS * 2)
        .step_by(2)
        .map(|half| span(half, 0.1, 0.4))
        .collect();
    let tones: Vec<_> = (1..SECONDS * 2)
        .step_by(2)
        .map(|half| span(half, 0.1, 0.4))
        .collect();
    let hum_before = average(pauses.iter().map(|r| goertzel(&noisy, r.clone(), 50.0)));
    let hum_after = average(pauses.iter().map(|r| goertzel(&gated, r.clone(), 50.0)));
    let noise_before = average(pauses.iter().map(|r| rms(&noisy, r.clone())));
    let noise_after = average(pauses.iter().map(|r| rms(&gated, r.clone())));
    let tone_before = average(tones.iter().map(|r| goertzel(&noisy, r.clone(), 1000.0)));
    let tone_after = average(tones.iter().map(|r| goertzel(&gated, r.clone(), 1000.0)));
    let hum_db = db(hum_after / hum_before);
    let noise_db = db(noise_after / noise_before);
    let tone_db = db(tone_after / tone_before);
    println!("hum {hum_db} dB, noise in pauses {noise_db} dB, tone {tone_db} dB");
    assert!(hum_db < -10.0, "hum down {hum_db} dB");
    assert!(noise_db < -10.0, "noise down {noise_db} dB");
    assert_near(0.0, tone_db, 1.0);
    // No clicks: no jump between samples larger than the recording's own.
    fn jump(x: &[f32]) -> f32 {
        x.windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(f32::NEG_INFINITY, f32::max)
    }
    assert!(
        jump(&gated) <= jump(&noisy) * 1.05,
        "jumps {} vs {}",
        jump(&gated),
        jump(&noisy)
    );
    // No clipping, and the tone is where it was (the output is lined up).
    assert!(gated.iter().all(|x| (-1.0..=1.0).contains(x)));
    let tone_part = tones[0].clone();
    let correlation = tone_part
        .clone()
        .map(|i| f64::from(gated[i] * tone[i]))
        .sum::<f64>()
        / tone_part.map(|i| f64::from(tone[i] * tone[i])).sum::<f64>();
    assert_near(1.0, correlation, 0.1);
}

#[test]
fn strength_sets_how_far_the_noise_goes_down() {
    let (noisy, _) = recording();
    let pauses: Vec<_> = (0..SECONDS * 2)
        .step_by(2)
        .map(|half| span(half, 0.1, 0.4))
        .collect();
    // Kotlin gates the recording again for every pause; once per strength gives the same.
    let noise_after = |strength: f32| {
        let gated = gate(&noisy, strength);
        average(pauses.iter().map(|r| rms(&gated, r.clone())))
    };
    let light = noise_after(0.2);
    let strong = noise_after(1.0);
    assert!(strong < light * 0.5, "light {light}, strong {strong}");
    // At zero strength, the sound comes back as it went in.
    let untouched = gate(&noisy, 0.0);
    let worst = noisy
        .iter()
        .zip(&untouched)
        .map(|(a, b)| (a - b).abs())
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(worst < 1e-3, "off by {worst}");
}

/// Samples of half second `half` from `from` to `to` of it.
fn span(half: usize, from: f64, to: f64) -> Range<usize> {
    let start = ((half as f64 * 0.5 + from) * RATE as f64) as usize;
    let end = ((half as f64 * 0.5 + to) * RATE as f64) as usize;
    start..end
}

fn rms(x: &[f32], range: Range<usize>) -> f64 {
    let count = range.len();
    (range.map(|i| f64::from(x[i] * x[i])).sum::<f64>() / count as f64).sqrt()
}

/// The amplitude of `hz` in `range` of `x`.
fn goertzel(x: &[f32], range: Range<usize>, hz: f64) -> f64 {
    let count = range.len();
    let mut re = 0.0;
    let mut im = 0.0;
    for i in range {
        let phase = 2.0 * PI * hz * i as f64 / RATE as f64;
        re += f64::from(x[i]) * phase.cos();
        im += f64::from(x[i]) * phase.sin();
    }
    2.0 * (re * re + im * im).sqrt() / count as f64
}

fn average(values: impl Iterator<Item = f64>) -> f64 {
    let mut sum = 0.0;
    let mut count = 0;
    for v in values {
        sum += v;
        count += 1;
    }
    sum / f64::from(count)
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}
