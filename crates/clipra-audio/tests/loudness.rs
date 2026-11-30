//! The loudness meter (#37), ported from mobile's `LoudnessMeterTest`.

mod common;

use std::f64::consts::PI;

use clipra_audio::LoudnessMeter;
use common::{assert_near, round_to_int};

const RATE: u32 = 48_000;

/// Stereo, both channels a `hz` sine peaking at `dbfs`, for `seconds`.
fn sine(hz: f64, dbfs: f64, seconds: f64, phase: f64) -> Vec<i16> {
    let amplitude = 10f64.powf(dbfs / 20.0) * 32767.0;
    let frames = (f64::from(RATE) * seconds) as usize;
    (0..frames * 2)
        .map(|i| {
            let t = (i / 2) as f64 / f64::from(RATE);
            round_to_int(amplitude * (2.0 * PI * hz * t + phase).sin()) as i16
        })
        .collect()
}

fn measure(parts: &[&[i16]]) -> LoudnessMeter {
    let mut meter = LoudnessMeter::new(RATE, 2);
    for part in parts {
        meter.add(part);
    }
    meter
}

#[test]
fn a_reference_tone_reads_its_level() {
    // EBU Tech 3341: a stereo 1 kHz sine at -23 dBFS reads -23 LUFS.
    let tone = sine(1000.0, -23.0, 20.0, 0.0);
    assert_near(-23.0, measure(&[&tone]).integrated_lufs().unwrap(), 0.1);
    let tone = sine(1000.0, -14.0, 20.0, 0.0);
    assert_near(-14.0, measure(&[&tone]).integrated_lufs().unwrap(), 0.1);
}

#[test]
fn silence_is_gated_out() {
    let tone = sine(1000.0, -20.0, 10.0, 0.0);
    let silence = vec![0i16; RATE as usize * 2 * 10];
    assert_near(
        -20.0,
        measure(&[&tone, &silence]).integrated_lufs().unwrap(),
        0.1,
    );
    assert_eq!(measure(&[&silence]).integrated_lufs(), None);
}

#[test]
fn the_k_weighting_cuts_low_bass() {
    // 40 Hz sits on the high-pass slope: it reads quieter than 1 kHz at the same level.
    let bass = measure(&[&sine(40.0, -20.0, 10.0, 0.0)])
        .integrated_lufs()
        .unwrap();
    assert!(bass < -20.5, "bass {bass}");
}

#[test]
fn true_peak_finds_peaks_between_samples() {
    // A quarter of the sample rate, 45 degrees off: samples reach 0.707, the wave reaches 1.
    let meter = measure(&[&sine(f64::from(RATE) / 4.0, -1.0, 1.0, PI / 4.0)]);
    assert_near(-1.0, meter.true_peak_db(), 0.6);
}
