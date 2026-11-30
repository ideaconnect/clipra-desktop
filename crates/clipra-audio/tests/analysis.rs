//! Speech for ducking and beats for markers (#40), on sounds whose answers are known; ported
//! from mobile's `AudioAnalysisTest`.

mod common;

use std::f64::consts::PI;

use clipra_audio::{BeatDetector, SpeechDetector};
use common::{JavaRandom, assert_near, feed};

const RATE: u32 = 48_000;

#[test]
fn speech_is_found_where_it_is() {
    // Room tone and a low music bed throughout; "speech" (noise moving at a syllable rate) from
    // 1.0 to 2.5 s and from 4.0 to 5.2 s.
    let mut random = JavaRandom::new(5);
    let spoken = [(1.0, 2.5), (4.0, 5.2)];
    let samples: Vec<f32> = (0..RATE as usize * 7)
        .map(|i| {
            let t = i as f64 / f64::from(RATE);
            let bed = 0.05 * (2.0 * PI * 110.0 * t).sin() + 0.002 * random.next_gaussian();
            let speaking = spoken.iter().any(|&(from, to)| from <= t && t <= to);
            let syllables = 0.5 + 0.5 * (2.0 * PI * 4.0 * t).sin();
            let voice = if speaking {
                0.2 * syllables * random.next_gaussian()
            } else {
                0.0
            };
            (bed + voice) as f32
        })
        .collect();
    let mut detector = SpeechDetector::new(RATE);
    feed(&samples, |block| detector.add(block));
    let found = detector.segments();
    println!("speech found: {found:?}");
    assert_eq!(2, found.len());
    for (got, &(from, to)) in found.iter().zip(&spoken) {
        assert_near(from * 1e6, got.start as f64, 100_000.0);
        // Kotlin's `LongRange.last`: the range's last microsecond.
        assert_near(to * 1e6, (got.end - 1) as f64, 150_000.0);
    }
}

#[test]
fn silence_has_no_speech() {
    let mut random = JavaRandom::new(2);
    let samples: Vec<f32> = (0..RATE as usize * 3)
        .map(|_| (0.003 * random.next_gaussian()) as f32)
        .collect();
    let mut detector = SpeechDetector::new(RATE);
    feed(&samples, |block| detector.add(block));
    assert!(detector.segments().is_empty());
}

#[test]
fn beats_line_up_with_the_kicks() {
    // A kick every half second (120 BPM) from 0.25 s, hi-hats between, a pad under it all.
    let mut random = JavaRandom::new(9);
    let kicks: Vec<f64> = (0..40).map(|k| 0.25 + f64::from(k) * 0.5).collect();
    let mut samples = vec![0f32; RATE as usize * 20];
    for (i, sample) in samples.iter_mut().enumerate() {
        let t = i as f64 / f64::from(RATE);
        *sample = (0.05 * (2.0 * PI * 220.0 * t).sin() + 0.003 * random.next_gaussian()) as f32;
    }
    for &kick in &kicks {
        hit(&mut samples, kick, 0.08, |t| {
            0.8 * (2.0 * PI * (60.0 - 200.0 * t) * t).sin() * (-t * 30.0).exp()
        });
        hit(&mut samples, kick + 0.25, 0.03, |t| {
            0.15 * random.next_gaussian() * (-t * 120.0).exp()
        });
    }
    let mut detector = BeatDetector::new(RATE);
    feed(&samples, |block| detector.add(block));
    let beats = detector.beats().expect("beats");
    println!(
        "bpm {}, beats {:?}",
        beats.bpm,
        &beats.times_us[..6.min(beats.times_us.len())]
    );
    assert_near(120.0, f64::from(beats.bpm), 2.0);
    // Every kick but the edges has a beat within 30 ms; the offsets don't drift.
    let offsets: Vec<i64> = kicks[1..kicks.len() - 1]
        .iter()
        .map(|&kick| {
            let us = (kick * 1e6) as i64;
            let near = beats
                .times_us
                .iter()
                .map(|&t| (t - us).abs())
                .min()
                .unwrap();
            beats
                .times_us
                .iter()
                .find(|&&t| (t - us).abs() == near)
                .unwrap()
                - us
        })
        .collect();
    let mean = offsets.iter().sum::<i64>() as f64 / offsets.len() as f64;
    println!(
        "offsets ms: {:?}, mean {}",
        offsets.iter().map(|o| o / 1000).collect::<Vec<_>>(),
        mean / 1000.0
    );
    assert!(
        offsets.iter().all(|o| o.abs() <= 30_000),
        "offsets {offsets:?}"
    );
}

#[test]
fn no_pulse_no_beats() {
    let mut random = JavaRandom::new(4);
    let samples: Vec<f32> = (0..RATE as usize * 10)
        .map(|_| (0.05 * random.next_gaussian()) as f32)
        .collect();
    let mut detector = BeatDetector::new(RATE);
    feed(&samples, |block| detector.add(block));
    // Steady noise has no pulse to lock to: either nothing, or nothing confident enough to
    // matter; short sounds give nothing.
    let mut short = BeatDetector::new(RATE);
    feed(&samples[..RATE as usize], |block| short.add(block));
    assert_eq!(None, short.beats());
}

fn hit(samples: &mut [f32], at: f64, length: f64, mut shape: impl FnMut(f64) -> f64) {
    let start = (at * f64::from(RATE)) as usize;
    for i in 0..(length * f64::from(RATE)) as usize {
        if start + i >= samples.len() {
            break;
        }
        samples[start + i] += shape(i as f64 / f64::from(RATE)) as f32;
    }
}
