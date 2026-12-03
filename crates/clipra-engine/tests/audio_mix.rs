//! The preview mixer sums the clips of unmuted layers, each at its gain, and leaves gaps silent.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};

fn tone() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/tone-440-44k.m4a")
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// Mixes `seconds` of the timeline from `start_us`, giving the decode threads time to keep up
/// (a block, then a short wait, as the player's mixer thread does).
fn mix(timeline: RenderTimeline, start_us: i64, seconds: f32) -> Vec<f32> {
    let mut mixer = PreviewMixer::new(Arc::new(timeline), start_us);
    let mut out = Vec::new();
    let blocks = (seconds * 100.0) as usize;
    // Prime: open the sources and let them decode.
    let _ = mixer.mix(0);
    for _ in 0..blocks {
        std::thread::sleep(Duration::from_millis(2));
        out.extend(mixer.mix(480));
    }
    out
}

fn timeline(layers: Vec<RenderLayer>) -> RenderTimeline {
    RenderTimeline {
        width: 1920,
        height: 1080,
        frame_rate: 30,
        duration_us: 2_000_000,
        background: 0,
        blurred_fill: false,
        layers,
    }
}

#[test]
fn layers_add_up_and_muted_ones_are_silent() {
    // L1: the tone from 0 to 1 s at full volume. L2: the same tone from 0 to 1 s at half volume,
    // on a muted layer.
    let full = RenderClip::new("a", 0, 1_000_000, RenderSource::audio(tone(), 0));
    let mut half = RenderClip::new("b", 0, 1_000_000, RenderSource::audio(tone(), 0));
    half.audio.volume = 0.5;
    let mut muted = RenderLayer::new(vec![half.clone()]);
    muted.muted = true;
    let only_full = mix(
        timeline(vec![RenderLayer::new(vec![full.clone()]), muted]),
        0,
        0.9,
    );
    let level_full = rms(&only_full[4_800..]);
    // The tone is a sine of amplitude 1/8: RMS 0.088.
    assert!(
        (level_full - 0.0884).abs() < 0.01,
        "full level {level_full}"
    );

    // Unmuted, the half-volume copy adds half again (same phase).
    let both = mix(
        timeline(vec![
            RenderLayer::new(vec![full]),
            RenderLayer::new(vec![half]),
        ]),
        0,
        0.9,
    );
    let level_both = rms(&both[4_800..]);
    assert!(
        (level_both / level_full - 1.5).abs() < 0.08,
        "{level_both} vs {level_full}"
    );
}

#[test]
fn gaps_are_silent_and_clips_start_on_time() {
    // The tone starts at 0.5 s on the timeline.
    let clip = RenderClip::new("a", 500_000, 500_000, RenderSource::audio(tone(), 0));
    let out = mix(timeline(vec![RenderLayer::new(vec![clip])]), 0, 0.9);
    let at = |s: f32| (s * 48_000.0) as usize * 2;
    assert!(rms(&out[at(0.05)..at(0.45)]) < 1e-4, "gap not silent");
    assert!(
        (rms(&out[at(0.55)..at(0.85)]) - 0.0884).abs() < 0.01,
        "clip not at its level"
    );
}

#[test]
fn double_speed_keeps_the_pitch_and_halves_the_length() {
    // The 1 s tone at 2x: 0.5 s on the timeline, still 440 Hz.
    let mut clip = RenderClip::new("a", 0, 500_000, RenderSource::audio(tone(), 0));
    clip.speed.rate = 2.0;
    clip.source_span_us = 1_000_000;
    let out = mix(timeline(vec![RenderLayer::new(vec![clip])]), 0, 0.9);
    let at = |s: f32| (s * 48_000.0) as usize * 2;
    let left: Vec<f32> = out[at(0.1)..at(0.4)].iter().step_by(2).copied().collect();
    let crossings = left
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count();
    let expected = 880.0 * 0.3;
    assert!(
        (crossings as f32 - expected).abs() < 12.0,
        "{crossings} crossings, expected about {expected}"
    );
    assert!(
        rms(&out[at(0.6)..at(0.85)]) < 1e-4,
        "the clip ends at 0.5 s"
    );
}
