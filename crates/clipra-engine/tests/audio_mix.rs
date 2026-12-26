//! The preview mixer sums the clips of unmuted layers, each at its gain, and leaves gaps silent.
//! Every sound is heard where its picture shows, in blocks of any length (#290).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::wav::WavWriter;
use clipra_model::{Clip, ClipType, EditCommand, Layer, MediaRef, Project, SetSpeed, Speed};

const SEC: i64 = 1_000_000;

/// How long the sounds made for the tests are, in seconds.
const MADE_S: i64 = 24;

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

/// Writes a sound for a test, `at` giving its samples by their time in seconds.
fn made(name: &str, at: impl Fn(f64) -> f64) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch/audio-mix");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(name);
    let samples: Vec<f32> = (0..MADE_S * 48_000)
        .map(|i| at(i as f64 / 48_000.0) as f32)
        .collect();
    let mut wav = WavWriter::create(&file, 48_000).unwrap();
    wav.write_samples(&samples).unwrap();
    wav.finish().unwrap();
    file
}

fn sine(hz: f64, amplitude: f64, t: f64) -> f64 {
    amplitude * (std::f64::consts::TAU * hz * t).sin()
}

/// A 30 ms burst of 1 kHz at every half second, silence between them.
fn bursts(t: f64) -> f64 {
    if t % 0.5 < 0.03 {
        sine(1000.0, 0.5, t)
    } else {
        0.0
    }
}

/// A clip 1 s into the timeline that plays `span_us` of its media from `in_us` on, at `speed`.
fn clip_at(speed: Speed, in_us: i64, span_us: i64) -> Clip {
    let clip = Clip {
        source: Some(MediaRef::new("m", in_us, in_us + span_us)),
        ..Clip::new("c", ClipType::Video, SEC, span_us)
    };
    let layer = Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new("L1")
    };
    let project = Project {
        layers: vec![layer],
        ..Project::new("p", "P")
    };
    let project = SetSpeed::new("c", speed).apply(&project).unwrap();
    project.find_clip("c").unwrap().1.clone()
}

/// What is heard of `clip` with the sound of `file`, from `from_us` to its end, in blocks of
/// `block` frames, as the export mixes it (one side; both are the same).
fn heard(clip: &Clip, file: &Path, from_us: i64, block: usize) -> Vec<f32> {
    let media = clip.source.as_ref().unwrap();
    let source = RenderSource::audio(file.to_path_buf(), media.in_point_us);
    let mut played = RenderClip::new("c", clip.start_us, clip.duration_us, source);
    played.speed = clip.speed.clone();
    played.source_span_us = media.out_point_us - media.in_point_us;
    let mut timeline = timeline(vec![RenderLayer::new(vec![played])]);
    timeline.duration_us = clip.end_us();
    let frames = (clip.end_us() - from_us) * 48 / 1000;
    let mut mixer = PreviewMixer::for_export(Arc::new(timeline), from_us);
    let mut out = Vec::new();
    while (out.len() as i64) < frames {
        out.extend(mixer.mix(block).chunks(2).map(|frame| frame[0]));
    }
    out.truncate(frames as usize);
    out
}

/// How late each burst in the clip's media is heard against the moment its picture shows, in ms;
/// below 0 is early. `heard` starts at `from_us` on the timeline.
fn late_ms(clip: &Clip, heard: &[f32], from_us: i64) -> Vec<f64> {
    let mut starts = Vec::new();
    let mut quiet = usize::MAX;
    for (i, sample) in heard.iter().enumerate() {
        if sample.abs() < 0.05 {
            quiet = quiet.saturating_add(1);
            continue;
        }
        if quiet > 3_840 {
            starts.push(from_us as f64 / 1e3 + i as f64 / 48.0);
        }
        quiet = 0;
    }
    let media = clip.source.as_ref().unwrap();
    (0..2 * MADE_S)
        .map(|k| k * SEC / 2)
        .filter(|at| *at > media.in_point_us && at + 40_000 < media.out_point_us)
        .map(|at| clip.timeline_at(at).unwrap())
        .filter(|shown| *shown > from_us + 20_000)
        .map(|shown| {
            starts
                .iter()
                .map(|start| start - shown as f64 / 1e3)
                .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                .expect("a burst is heard")
        })
        .collect()
}

/// The export asks for a video frame's sound at a time: 1,600 frames at 30 fps and 800 at 60,
/// neither a whole number of microseconds. Each block is full, and nothing gets later (#290).
#[test]
fn blocks_of_any_length_lose_no_frame() {
    let tone = made("blocks-tone.wav", |t| sine(440.0, 0.3, t));
    let bursts = made("blocks-bursts.wav", bursts);
    let clip = clip_at(Speed::default(), 60_000, 20 * SEC);
    for block in [480, 800, 1600] {
        let held = heard(&clip, &tone, 0, block);
        let holes = held
            .windows(3)
            .filter(|w| w[1] == 0.0 && w[0].abs() > 0.05 && w[2].abs() > 0.05)
            .count();
        assert_eq!(holes, 0, "frames of 0 inside the tone, blocks of {block}");

        let late = late_ms(&clip, &heard(&clip, &bursts, 0, block), 0);
        assert_eq!(late.len(), 40);
        assert!(
            late.iter().all(|ms| ms.abs() < 1.0),
            "blocks of {block}: {late:.1?} ms late"
        );
    }
}

/// The mixer's own time is on time as well, so a clip far down the timeline starts where it should.
#[test]
fn the_time_is_counted_in_frames() {
    let mut mixer = PreviewMixer::for_export(Arc::new(timeline(vec![])), 0);
    for _ in 0..600 {
        mixer.mix(800);
    }
    assert_eq!(mixer.time_us(), 10 * SEC);
}
