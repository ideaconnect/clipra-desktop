//! The preview mixer sums the clips of unmuted layers, each at its gain, and leaves gaps silent.
//! Every sound is heard where its picture shows, in blocks of any length and on a speed ramp (#290).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::render::{MediaResolver, Picture, ProjectRender};
use clipra_engine::voiceover::Sink;
use clipra_engine::wav::WavWriter;
use clipra_model::speed_curve::SpeedCurve;
use clipra_model::{
    Clip, ClipType, EditCommand, ExtractAudio, FreezeFrame, Layer, MediaAsset, MediaKind, MediaRef,
    Project, ProjectJson, SetSpeed, Speed, TextSpec,
};

#[path = "common/bursts.rs"]
mod bursts;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use bursts::{GAP_MS, STILL_MS, assert_bursts, starts_ms};
use wrong_time::{
    CLUSTER_MS, LATE_CLUSTERS, late_inside, late_packet, late_stretch, said_length, unfinished,
    written,
};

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

/// A project file with a speed that Clipra never writes is still heard (#389). Keep rates near 0
/// out of this test: were the lower limit to break, mixing one would fill the memory.
#[test]
fn a_file_with_a_damaged_speed_is_heard() {
    let file = made("damaged-speed.wav", sweep);
    let json = ProjectJson::new();
    let written = json.encode(&project_of(video()));
    for speed in [
        r#"{"rate":1e300}"#,
        r#"{"ramp":"custom","custom":[]}"#,
        r#"{"ramp":"custom","custom":[1e39,1e39]}"#,
    ] {
        let mut document: serde_json::Value = serde_json::from_str(&written).unwrap();
        document["layers"][0]["clips"][0]["speed"] = serde_json::from_str(speed).unwrap();
        let project = json.decode(&document.to_string()).unwrap();

        for (mixer, heard) in mixed(&project, &file, 0, 2.0) {
            assert!(sounds(part(&heard, 1.0, 2.0)), "{mixer}: {speed}");
        }
    }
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

/// Where a sound made for a test goes.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch/audio-mix");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Writes a sound for a test, `at` giving its samples by their time in seconds: AAC when `name`
/// ends in `.m4a`, else WAV.
fn made(name: &str, at: impl Fn(f64) -> f64) -> PathBuf {
    let file = scratch(name);
    let samples: Vec<f32> = (0..MADE_S * 48_000)
        .map(|i| at(i as f64 / 48_000.0) as f32)
        .collect();
    if name.ends_with(".m4a") {
        let mut aac = Sink::create(&file).unwrap();
        for chunk in samples.chunks(480) {
            aac.push(chunk).unwrap();
        }
        aac.finish().unwrap();
    } else {
        let mut wav = WavWriter::create(&file, 48_000).unwrap();
        wav.write_samples(&samples).unwrap();
        wav.finish().unwrap();
    }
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
/// `block` frames, as the export mixes it (one side; both are the same). For a reversed clip
/// `file` is the sound made back to front.
fn heard(clip: &Clip, file: &Path, from_us: i64, block: usize) -> Vec<f32> {
    let media = clip.source.as_ref().unwrap();
    let source = RenderSource::audio(file.to_path_buf(), media.in_point_us);
    let mut played = RenderClip::new("c", clip.start_us, clip.duration_us, source);
    played.speed = clip.speed.clone();
    played.source_span_us = media.out_point_us - media.in_point_us;
    played.reversed_sound_path = Some(file.to_path_buf());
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
    let starts = starts_ms(heard);
    let media = clip.source.as_ref().unwrap();
    (0..2 * MADE_S)
        .map(|k| k * SEC / 2)
        .filter(|at| *at > media.in_point_us && at + 40_000 < media.out_point_us)
        // Reversed, a burst starts with its end.
        .map(|at| at + if clip.speed.reverse { 30_000 } else { 0 })
        .map(|at| clip.timeline_at(at).unwrap())
        .filter(|shown| *shown > from_us + 20_000)
        .map(|shown| {
            starts
                .iter()
                .map(|start| start - (shown - from_us) as f64 / 1e3)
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

/// How many ms into the clip a held tone first reaches its full level of 0.3, looked at 5 ms at a
/// time. `heard` starts at 0 on the timeline, the clip at 1 s.
fn whole_after_ms(heard: &[f32]) -> usize {
    let whole = |part: &[f32]| part.iter().any(|s| s.abs() > 0.27);
    5 * heard[48_000..].chunks(240).position(whole).unwrap()
}

/// A clip that starts inside its file begins with the sound of that moment, at its full level. An
/// AAC decoder gives the first packet after a seek half faded in, or not at all (#290).
#[test]
fn a_clip_from_inside_its_file_starts_whole_and_on_time() {
    let tone = made("inside-tone.m4a", |t| sine(440.0, 0.3, t));
    let bursts = made("inside-bursts.m4a", bursts);
    // Close to the start of the file there is less to decode ahead of the clip.
    for in_us in [60_000, 120_000, 5_060_000] {
        let clip = clip_at(Speed::default(), in_us, 5 * SEC);
        let late = late_ms(&clip, &heard(&clip, &bursts, 0, 480), 0);
        assert!(
            late.iter().all(|ms| ms.abs() < 1.0),
            "from {in_us}: {late:.1?} ms late"
        );
        let heard = heard(&clip, &tone, 0, 480);
        assert_eq!(whole_after_ms(&heard), 0, "from {in_us}");
        assert_eq!(whole_after_ms(&heard[240..]), 0, "from {in_us}, 5 ms on");
    }
}

/// The second part of a split clip goes on with the very next sample.
#[test]
fn a_split_clip_goes_on_without_a_step() {
    for name in ["inside-tone.wav", "split-tone.m4a"] {
        let tone = made(name, |t| sine(440.0, 0.3, t));
        let whole = heard(&clip_at(Speed::default(), 0, 6 * SEC), &tone, 0, 480);
        for in_us in (0..50).map(|i| 5 * SEC + i * 1_000) {
            let part = heard(&clip_at(Speed::default(), in_us, SEC / 2), &tone, 0, 480);
            let next = &whole[48_000 + (in_us * 48 / 1000) as usize..];
            // A frame off, the tone differs by up to 0.017.
            let differs = part[48_000..]
                .iter()
                .zip(next)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(differs < 0.005, "{name} from {in_us}: {differs} off");
        }
    }
}

/// A clip can start right after a damaged stretch of its file, which is decoded ahead of it.
#[test]
fn a_clip_after_a_damaged_stretch_is_heard() {
    let file = made("damaged-tone.m4a", |t| sine(440.0, 0.3, t));
    let mut bytes = std::fs::read(&file).unwrap();
    let middle = bytes.len() / 2;
    for (i, byte) in bytes[middle..middle + 600].iter_mut().enumerate() {
        *byte = (i * 37 + 11) as u8;
    }
    std::fs::write(&file, bytes).unwrap();
    // Two or three packets of 21 ms are damaged, from where the tone breaks off.
    let whole = heard(&clip_at(Speed::default(), 0, 20 * SEC), &file, 0, 480);
    let good = whole[48_000..]
        .chunks(240)
        .take_while(|part| part.iter().any(|s| s.abs() > 0.27))
        .count() as i64;
    assert!(
        (1_000..3_000).contains(&good),
        "damaged after {good} x 5 ms"
    );
    let clip = clip_at(Speed::default(), good * 5_000 + 100_000, SEC);
    assert_eq!(whole_after_ms(&heard(&clip, &file, 0, 480)), 0);
}

/// The sound goes on after a damaged stretch, and in step with the picture (#307).
#[test]
fn a_clip_is_in_step_after_a_damaged_stretch() {
    // The hum gives every packet the size of real sound.
    let file = made("damaged-bursts.m4a", |t| bursts(t) + sine(140.0, 0.03, t));
    let mut bytes = std::fs::read(&file).unwrap();
    let middle = bytes.len() / 2;
    for (i, byte) in bytes[middle..middle + 1_200].iter_mut().enumerate() {
        *byte = (i * 37 + 11) as u8;
    }
    std::fs::write(&file, bytes).unwrap();
    let clip = clip_at(Speed::default(), 0, 23 * SEC);
    let late = late_ms(&clip, &heard(&clip, &file, 0, 480), 0);
    assert_eq!(late.len(), 45);
    // One burst can be in the damaged stretch itself.
    let off = late.iter().filter(|ms| ms.abs() > 1.0).count();
    assert!(off <= 1, "{late:.1?} ms late");
}

/// Where a part of its sound is missing a clip is silent, and what follows is heard when its
/// picture shows (#307): 0.6 s in this one, with the burst at 1 s.
#[test]
fn a_clip_is_in_step_after_a_gap_in_its_sound() {
    let file = tone().with_file_name("bursts-gap.mp4");
    // From before the gap, and from inside it.
    for (in_us, bursts) in [(0, &GAP_MS[..]), (900_000, &GAP_MS[2..])] {
        let clip = clip_at(Speed::default(), in_us, 2_900_000 - in_us);
        let want: Vec<f64> = bursts
            .iter()
            .map(|at| 1_000.0 + at - in_us as f64 / 1e3)
            .collect();
        let heard = heard(&clip, &file, 0, 480);
        assert_bursts(&format!("the mixer from {in_us}"), &heard, &want);
    }
}

/// A file whose packets all have the time 0 is heard from its start (#334), and by a clip from
/// inside it (#359).
#[test]
fn a_clip_of_a_sound_whose_times_stand_still_is_heard() {
    let file = tone().with_file_name("bursts-still.mov");
    for (in_us, bursts) in [(0, &STILL_MS[..]), (600_000, &STILL_MS[2..])] {
        let clip = clip_at(Speed::default(), in_us, 1_400_000 - in_us);
        let want: Vec<f64> = bursts
            .iter()
            .map(|at| 1_000.0 + at - in_us as f64 / 1e3)
            .collect();
        let heard = heard(&clip, &file, 0, 480);
        assert_bursts(&format!("the mixer from {in_us}"), &heard, &want);
    }
}

/// Sound that starts later than its file's picture is heard later as well: 0.3 s in this one.
#[test]
fn a_sound_that_starts_late_in_its_file_is_heard_late() {
    let file = tone().with_file_name("tone-late.mp4");
    // From before the sound, and from inside it.
    for in_us in [0, 60_000, 350_000] {
        let clip = clip_at(Speed::default(), in_us, SEC / 2);
        let heard = heard(&clip, &file, 0, 480);
        let first = heard.iter().position(|s| s.abs() > 0.05).unwrap();
        let late_us = first as i64 * 1000 / 48 - (SEC + (300_000 - in_us).max(0));
        assert!(late_us.abs() < 2_000, "from {in_us}: {late_us} us late");
    }
}

/// An MP3 starts with the clip too. The encoder's padding before its first sound is no late start
/// (#305), and at a low bitrate a frame has parts in the ones before it.
#[test]
fn a_clip_of_an_mp3_starts_whole() {
    let file = tone().with_file_name("tone-32k.mp3");
    for in_us in (0..20).map(|i| i * 70_000) {
        let clip = clip_at(Speed::default(), in_us, SEC / 2);
        let heard = heard(&clip, &file, 0, 480);
        assert_eq!(whole_after_ms(&heard), 0, "from {in_us}");
        assert_eq!(whole_after_ms(&heard[240..]), 0, "from {in_us}, 5 ms on");
    }
}

/// A sound file is heard at the same time from any place in it as from its beginning, whatever its
/// own times start with (#305): an MP3's padding, with cover art or without, or 5 s.
#[test]
fn a_sound_file_is_on_time_from_any_place_in_it() {
    for name in ["bursts-16k.mp3", "bursts-cover.mp3", "bursts-from-5s.ogg"] {
        let file = tone().with_file_name(name);
        for in_us in [0, 60_000, 250_000, 700_000, 1_100_000] {
            let clip = clip_at(Speed::default(), in_us, 1_900_000 - in_us);
            let late = late_ms(&clip, &heard(&clip, &file, 0, 480), 0);
            assert!(!late.is_empty());
            assert!(
                late.iter().all(|ms| ms.abs() < 0.3),
                "{name} from {in_us}: {late:.2?} ms late"
            );
        }
    }
}

/// A WMA decoder gives nothing for the first packet. That is a late start and no padding, so the
/// sound is as late from the file's beginning as from inside it (#305).
#[test]
fn a_wma_is_as_late_from_its_beginning_as_from_inside() {
    let file = tone().with_file_name("bursts.wma");
    let last = |in_us: i64| {
        let clip = clip_at(Speed::default(), in_us, 1_900_000 - in_us);
        let late = late_ms(&clip, &heard(&clip, &file, 0, 480), 0);
        *late.last().unwrap()
    };
    let (beginning, inside) = (last(0), last(700_000));
    assert!(
        (beginning - inside).abs() < 1.5,
        "{beginning:.1} ms late from the beginning, {inside:.1} from inside"
    );
}

/// At another rate than the mixer's the resampler holds back a few frames of every chunk. A split
/// clip doesn't repeat them (#305).
#[test]
fn a_split_clip_at_44k_goes_on_without_a_step() {
    let wav = scratch("split-44k.wav");
    let mut writer = WavWriter::create(&wav, 44_100).unwrap();
    let samples: Vec<f32> = (0..2 * 44_100)
        .map(|i| sine(440.0, 0.3, i as f64 / 44_100.0) as f32)
        .collect();
    writer.write_samples(&samples).unwrap();
    writer.finish().unwrap();
    for file in [wav, tone().with_file_name("tone-32k.mp3")] {
        let whole = heard(&clip_at(Speed::default(), 0, 1_900_000), &file, 0, 480);
        for in_us in (0..50).map(|i| 500_000 + i * 1_000) {
            let part = heard(&clip_at(Speed::default(), in_us, SEC / 2), &file, 0, 480);
            let next = &whole[48_000 + (in_us * 48 / 1000) as usize..];
            // Repeated, 16 frames of the tone differ by up to 0.28. One frame off is 0.017.
            let differs = part[48_000..]
                .iter()
                .zip(next)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(
                differs < 0.02,
                "{} from {in_us}: {differs} off",
                file.display()
            );
        }
    }
}

/// A sound at another rate than the mixer's is heard to its last sample, so a loop has no hole
/// where the next copy starts (#357).
#[test]
fn a_44k_sound_placed_twice_has_no_hole_between() {
    let wav = scratch("loop-44k.wav");
    let mut writer = WavWriter::create_stereo(&wav, 44_100).unwrap();
    // Left and right. Each has a whole number of waves in the second, so the copy goes on from
    // where the sound ended.
    let tones = [400.0, 600.0];
    let samples: Vec<f32> = (0..44_100)
        .flat_map(|i| tones.map(|hz| sine(hz, 0.3, f64::from(i) / 44_100.0) as f32))
        .collect();
    writer.write_samples(&samples).unwrap();
    writer.finish().unwrap();

    let clip = |id, at| RenderClip::new(id, at, SEC, RenderSource::audio(wav.clone(), 0));
    let layer = RenderLayer::new(vec![clip("a", 0), clip("b", SEC)]);
    let mut mixer = PreviewMixer::for_export(Arc::new(timeline(vec![layer])), 0);
    let heard: Vec<f32> = (0..200).flat_map(|_| mixer.mix(480)).collect();
    for (side, hz) in tones.into_iter().enumerate() {
        let differs = heard
            .iter()
            .skip(side)
            .step_by(2)
            .enumerate()
            .map(|(i, s)| (s - sine(hz, 0.3, i as f64 / 48_000.0) as f32).abs())
            .fold(0.0, f32::max);
        // The resampler's own error is under 0.001. Without the end of the sound it is 0.23.
        assert!(differs < 0.01, "{hz} Hz: {differs} off");
    }
}

/// Matroska rounds times to milliseconds, so one chunk can seem to begin a little after the one
/// before it ended. That is no silence: a clip split there would click.
#[test]
fn a_clip_has_no_hole_where_the_times_are_rounded() {
    let file = tone().with_file_name("tone-ms.mkv");
    // Three chunks of 21.3 ms, after which the rounding repeats.
    for in_us in (0..192).map(|i| 300_000 + i * 333) {
        let clip = clip_at(Speed::default(), in_us, SEC / 2);
        let heard = heard(&clip, &file, 0, 480);
        let zeros = heard[48_000..].iter().take_while(|s| **s == 0.0).count();
        assert!(zeros <= 1, "from {in_us}: {zeros} frames of 0");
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

/// A seek starts over at the new time, however much was mixed before it.
#[test]
fn a_seek_starts_the_time_over() {
    let empty = || Arc::new(timeline(vec![]));
    let mut mixer = PreviewMixer::for_export(empty(), 0);
    mixer.mix(800);
    mixer.seek(empty(), 3 * SEC);
    assert_eq!(mixer.time_us(), 3 * SEC);
    mixer.mix(480);
    assert_eq!(mixer.time_us(), 3 * SEC + 10_000);
}

fn ramp(name: &str) -> Speed {
    Speed {
        ramp: Some(name.into()),
        ..Speed::default()
    }
}

/// Every ramp preset, and Custom as it starts.
fn ramps() -> impl Iterator<Item = &'static str> {
    let presets = SpeedCurve::RAMPS.iter().map(|(name, _)| *name);
    presets.chain([SpeedCurve::CUSTOM])
}

/// Every burst of `clip` is heard within `most_ms` of its picture.
fn assert_in_step(what: &str, clip: &Clip, file: &Path, from_us: i64, most_ms: f64) {
    let late = late_ms(clip, &heard(clip, file, from_us, 480), from_us);
    assert!(late.len() >= 4, "{what}: only {} bursts", late.len());
    assert!(
        late.iter().all(|ms| ms.abs() <= most_ms),
        "{what}: {late:.0?} ms late"
    );
}

/// The sound of a ramp stays in step with its picture (#290). What is left is Sonic's own: at a
/// constant 0.1x, the slowest there is, a burst in silence is heard up to 41 ms early too.
#[test]
fn a_ramps_sound_is_heard_where_its_picture_shows() {
    for file in ["ramps-bursts.wav", "ramps-bursts.m4a"] {
        let bursts = made(file, bursts);
        for name in ramps() {
            let clip = clip_at(ramp(name), 5_060_000, 5 * SEC);
            assert_in_step(&format!("{name}, {file}"), &clip, &bursts, 0, 45.0);
        }
    }
}

/// The same over a hum: there Sonic finds long pitch periods, and near 1x it copies long stretches
/// between them. In silence it takes its shortest period, which hides both.
#[test]
fn a_ramps_sound_stays_in_step_over_a_hum() {
    for hz in [80.0, 140.0] {
        let hum = made(&format!("ramps-hum-{hz}.wav"), |t| {
            bursts(t) + sine(hz, 0.03, t)
        });
        for name in ramps() {
            let clip = clip_at(ramp(name), 5_060_000, 5 * SEC);
            assert_in_step(&format!("{name}, {hz} Hz"), &clip, &hum, 0, 55.0);
        }
    }
}

/// A change of the speed is no cut in the wave: the tone itself moves by 0.004 from one sample to
/// the next.
#[test]
fn a_held_tone_has_no_jumps_on_a_ramp() {
    let tone = made("ramps-tone.wav", |t| sine(110.0, 0.3, t));
    for name in ["hero", "bullet"] {
        let clip = clip_at(ramp(name), 5_060_000, 5 * SEC);
        let heard = heard(&clip, &tone, 0, 480);
        // Without the clip's own start and end.
        let inside = &heard[49_000..heard.len() - 2_400];
        let jump = inside
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(jump < 0.02, "{name}: a step of {jump}");
    }
}

/// Playing from the middle of a ramp, after a seek.
#[test]
fn a_ramp_started_inside_is_in_step() {
    let bursts = made("ramps-inside.wav", bursts);
    let clip = clip_at(ramp("bullet"), 5_060_000, 5 * SEC);
    // In a step at 0.1x.
    let from_us = clip.timeline_at(7_333_333).unwrap();
    assert_in_step("from inside", &clip, &bursts, from_us, 45.0);
}

/// Reversed, the sound made back to front plays along the ramp the same way.
#[test]
fn a_reversed_ramp_is_in_step() {
    let (in_us, span_us) = (5_060_000, 5 * SEC);
    let out_s = (in_us + span_us) as f64 / 1e6;
    let backwards = made("ramps-reversed.wav", |t| {
        if t < out_s { bursts(out_s - t) } else { 0.0 }
    });
    let speed = Speed {
        reverse: true,
        ..ramp("hero")
    };
    let clip = clip_at(speed, in_us, span_us);
    assert_in_step("reversed", &clip, &backwards, 0, 45.0);
}

/// A file is heard to its end: what Sonic kept back plays when no more comes, a third of a second
/// at 0.1x.
#[test]
fn a_ramp_plays_its_file_to_the_end() {
    let tone = made("ramps-end.wav", |t| sine(110.0, 0.3, t));
    let speed = Speed {
        custom: Some(vec![1.0, 0.5, 0.1]),
        ..ramp(SpeedCurve::CUSTOM)
    };
    let clip = clip_at(speed, (MADE_S - 5) * SEC, 5 * SEC);
    let heard = heard(&clip, &tone, 0, 480);
    let silent = heard.iter().rev().take_while(|s| s.abs() < 0.001).count();
    assert!(silent < 50 * 48, "silent for the last {} ms", silent / 48);
}

/// Where a clip of `file` from every 20 ms of its media on, to 2.9 s, has its bursts: each
/// clip's start in ms and its bursts in ms of the timeline, where it starts at 1 s.
fn bursts_of_clips(file: &Path) -> Vec<(f64, Vec<f64>)> {
    (0..145)
        .map(|i| {
            let in_us = i * 20_000;
            let clip = clip_at(Speed::default(), in_us, 2_900_000 - in_us);
            let heard = heard(&clip, file, 0, 480);
            (in_us as f64 / 1e3, starts_ms(&heard))
        })
        .collect()
}

/// Asserts that each of those clips of a file of `bytes` has its bursts where the clip of the
/// whole `bursts-gap.mkv` has them. A clip that starts inside `late_ms`, a stretch of the media,
/// may miss those of the rest of that stretch.
fn assert_clips_as_whole(what: &str, bytes: Vec<u8>, late_ms: Range<f64>) {
    let file = written(bytes);
    let whole = bursts_of_clips(&tone().with_file_name("bursts-gap.mkv"));
    let near = |all: &[f64], at: f64| all.iter().any(|b| (b - at).abs() < 1.0);
    for ((from_ms, want), (_, heard)) in whole.into_iter().zip(bursts_of_clips(&file)) {
        let may_miss = |at: f64| late_ms.contains(&from_ms) && from_ms + at - 1_000.0 < late_ms.end;
        let as_whole = heard.iter().all(|at| near(&want, *at))
            && want.iter().all(|at| near(&heard, *at) || may_miss(*at));
        assert!(
            as_whole,
            "{what}, from {from_ms} ms: bursts at {heard:.1?} ms, not at {want:.1?}"
        );
    }
    std::fs::remove_file(file).ok();
}

/// A clip from after the end that the file names has only the file's own times to go by (#333).
/// So has every clip of a recording that was never finished, which names none (#448).
#[test]
fn a_file_with_no_length_or_a_short_one_plays_as_the_whole_one() {
    let file = tone().with_file_name("bursts-gap.mkv");
    for ms in [600.0, 0.0] {
        let bytes = said_length(&file, ms);
        assert_clips_as_whole(&format!("length {ms} ms"), bytes, 0.0..0.0);
    }
    assert_clips_as_whole("unfinished", unfinished(&file), 0.0..0.0);
}

/// A time after the file's end makes no silence, from wherever the clip starts (#333). FFmpeg 9.0
/// gives no sound for the first packet after a seek, so there a clip that starts inside the
/// stretch can miss the rest of it.
#[test]
fn a_stretch_with_a_wrong_time_is_heard_in_step() {
    let file = tone().with_file_name("bursts-gap.mkv");
    for cluster in LATE_CLUSTERS {
        let bytes = late_stretch(&file, cluster);
        assert_clips_as_whole(&format!("cluster {cluster}"), bytes, stretch_ms(cluster));
    }
}

/// Where `cluster` of `bursts-gap.mkv` is in it.
fn stretch_ms(cluster: usize) -> Range<f64> {
    let end_ms = CLUSTER_MS.get(cluster + 1).copied().unwrap_or(3_100);
    f64::from(CLUSTER_MS[cluster])..f64::from(end_ms)
}

/// Nor does one inside the file's length (#376), from wherever the clip starts, but for the same.
#[test]
fn a_stretch_late_inside_the_file_is_heard_in_step() {
    let file = tone().with_file_name("bursts-gap.mkv");
    for cluster in [1, 4, 5, 6] {
        let bytes = late_inside(&file, &[(CLUSTER_MS[cluster], 32_768)]);
        assert_clips_as_whole(&format!("cluster {cluster}"), bytes, stretch_ms(cluster));
    }
}

/// Also where the stretch is late by less than it is long (#376). A clip that starts within the
/// time it says it has isn't told from one of a good file.
#[test]
fn a_stretch_late_by_less_than_it_is_long_is_heard_in_step() {
    assert_as_unchanged("bursts-gap.mkv", (CLUSTER_MS[4], 256), &[0, 1_400]);
}

/// Matroska lists where the clusters of a file that is only sound are, so a clip that starts just
/// after the stretch is read from inside it on: its first packet has the wrong time (#376).
#[test]
fn a_clip_read_from_inside_a_late_stretch_goes_on_after_it() {
    assert_as_unchanged("bursts-gap.mka", (CLUSTER_MS[4], 32_768), &[2_100, 2_280]);
}

/// Asserts that clips of the media `name` from each of `from_ms` have their bursts where they are
/// when the cluster of `late` is late.
fn assert_as_unchanged(name: &str, late: (u16, u16), from_ms: &[i64]) {
    let file = tone().with_file_name(name);
    let copy = written(late_inside(&file, &[late]));
    for from_ms in from_ms {
        let clip = clip_at(Speed::default(), from_ms * 1_000, (2_900 - from_ms) * 1_000);
        let want_ms = starts_ms(&heard(&clip, &file, 0, 480));
        assert!(!want_ms.is_empty());
        let who = format!("{name} from {from_ms} ms");
        assert_bursts(&who, &heard(&clip, &copy, 0, 480), &want_ms);
    }
    std::fs::remove_file(copy).ok();
}

#[test]
fn a_first_packet_with_a_wrong_time_costs_no_clip_its_sound() {
    let file = tone().with_file_name("bursts-gap.mkv");
    for packet in [0, 1] {
        let bytes = late_packet(&file, packet);
        assert_clips_as_whole(&format!("packet {packet}"), bytes, 0.0..0.0);
    }
}

/// Gives one sound file for every video and sound asset.
struct Sound(PathBuf);

impl MediaResolver for Sound {
    fn source(&self, _asset: &MediaAsset) -> Option<PathBuf> {
        Some(self.0.clone())
    }

    fn image(&self, _asset: &MediaAsset) -> Option<Picture> {
        None
    }

    fn text(&self, _spec: &Arc<TextSpec>, _card: bool, _w: i32, _h: i32) -> Option<Picture> {
        None
    }
}

/// A sound that never repeats, a sweep upwards from 300 Hz, so that a part played from another
/// place in it differs.
fn sweep(t: f64) -> f64 {
    0.3 * (std::f64::consts::TAU * (300.0 + 25.0 * t) * t).sin()
}

/// `clip` alone on the timeline, its media "m" a video with sound.
fn project_of(clip: Clip) -> Project {
    let asset = MediaAsset {
        has_audio: true,
        duration_us: MADE_S * SEC,
        ..MediaAsset::new("m", "file:///video.mp4", MediaKind::Video)
    };
    let layer = Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new("L1")
    };
    Project {
        media: vec![asset],
        layers: vec![layer],
        ..Project::new("p", "P")
    }
}

/// The first 4 s of that video, from the start of the timeline.
fn video() -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 0, 4 * SEC)),
        ..Clip::new("c", ClipType::Video, 0, 4 * SEC)
    }
}

/// `project` with a frame held from 2 to 4 s, in the middle of the video.
fn frozen(project: &Project) -> Project {
    FreezeFrame::new("c", 2 * SEC).apply(project).unwrap()
}

/// `seconds` of `project` from `from_us` with the sound of `file`, as the preview and as the
/// export mix it.
fn mixed(
    project: &Project,
    file: &Path,
    from_us: i64,
    seconds: f32,
) -> [(&'static str, Vec<f32>); 2] {
    let timeline = || ProjectRender::timeline(project, &Sound(file.to_path_buf()));
    let mut export = PreviewMixer::for_export(Arc::new(timeline()), from_us);
    let blocks = (seconds * 100.0) as usize;
    [
        ("preview", mix(timeline(), from_us, seconds)),
        (
            "export",
            (0..blocks).flat_map(|_| export.mix(480)).collect(),
        ),
    ]
}

/// The samples from `from_s` to `to_s` of a mix, both sides.
fn part(heard: &[f32], from_s: f64, to_s: f64) -> &[f32] {
    let at = |s: f64| (s * 48_000.0).round() as usize * 2;
    &heard[at(from_s)..at(to_s)]
}

/// Whether the sweep is heard at its level. The preview does not wait for its decoder, so look
/// well after a clip's start.
fn sounds(heard: &[f32]) -> bool {
    (rms(heard) - 0.212).abs() < 0.02
}

fn silent(heard: &[f32]) -> bool {
    heard.iter().all(|s| *s == 0.0)
}

/// Asserts that the 6 s of `project`, its video frozen from 2 to 4 s, are silent there and have
/// their sound before and after. The export's mix goes on after the still with exactly what
/// `unfrozen` plays from there.
fn assert_silent_only_in_the_still(project: &Project, unfrozen: &Project, file: &Path) {
    let still = frozen(project);
    for (mixer, heard) in mixed(&still, file, 0, 6.0) {
        assert!(sounds(part(&heard, 1.5, 2.0)), "{mixer}: before the still");
        assert!(silent(part(&heard, 2.0, 4.0)), "{mixer}: in the still");
        assert!(sounds(part(&heard, 5.5, 6.0)), "{mixer}: after the still");
    }
    let [_, (_, with_still)] = mixed(&still, file, 0, 6.0);
    let [_, (_, without)] = mixed(unfrozen, file, 0, 4.0);
    assert!(
        part(&with_still, 4.0, 6.0) == part(&without, 2.0, 4.0),
        "export: after the still the video goes on as without it"
    );
}

/// A frozen frame plays no sound, and the mixer goes on past it (#385).
#[test]
fn a_frozen_frame_of_a_video_with_sound_is_silent() {
    let file = made("freeze-middle.wav", sweep);
    let project = project_of(video());
    assert_silent_only_in_the_still(&project, &project, &file);
}

/// The same at volume 0, and with the sound detached first: the still is at volume 0 then (#385).
#[test]
fn a_frozen_frame_at_volume_0_stops_no_mixer() {
    let file = made("freeze-volume-0.wav", sweep);

    let mut quiet = video();
    quiet.audio.volume = 0.0;
    for (mixer, heard) in mixed(&frozen(&project_of(quiet)), &file, 0, 6.0) {
        assert_eq!(heard.len(), 6 * 48_000 * 2, "{mixer}");
        assert!(silent(&heard), "{mixer}");
    }

    let detached = ExtractAudio::new("c").apply(&project_of(video())).unwrap();
    assert_silent_only_in_the_still(&detached, &detached, &file);
}

#[test]
fn a_mix_that_starts_in_a_frozen_frame_goes_on_to_the_sound_after_it() {
    let file = made("freeze-start-inside.wav", sweep);
    let still = frozen(&project_of(video()));
    for (mixer, heard) in mixed(&still, &file, 3 * SEC, 3.0) {
        assert!(silent(part(&heard, 0.0, 1.0)), "{mixer}: in the still");
        assert!(sounds(part(&heard, 2.5, 3.0)), "{mixer}: after the still");
    }
}

/// A ramp gives a clip its speeds, so its rate, even 0, holds no frame.
#[test]
fn a_clip_on_a_speed_ramp_sounds_whatever_its_rate() {
    let file = made("freeze-ramp.wav", sweep);
    for rate in [1.0, 0.0] {
        let speed = Speed {
            rate,
            ..ramp("hero")
        };
        let duration_us = SpeedCurve::timeline_duration(&speed, 4 * SEC);
        let clip = Clip {
            speed,
            duration_us,
            ..video()
        };
        for (mixer, heard) in mixed(&project_of(clip), &file, 0, 2.0) {
            assert!(sounds(part(&heard, 1.0, 2.0)), "{mixer}: rate {rate}");
        }
    }
}

/// Up to 1.1.0, Detach audio on a frozen frame made an audio clip at speed 0, and projects
/// still have them (#385).
#[test]
fn an_audio_clip_at_speed_0_is_silent() {
    let file = made("freeze-audio-clip.wav", sweep);
    let clip = Clip {
        source: Some(MediaRef::new("m", 2 * SEC, 2 * SEC)),
        speed: Speed {
            rate: 0.0,
            ..Speed::default()
        },
        ..Clip::new("c", ClipType::Audio, 0, 2 * SEC)
    };
    for (mixer, heard) in mixed(&project_of(clip), &file, 0, 2.0) {
        assert_eq!(heard.len(), 2 * 48_000 * 2, "{mixer}");
        assert!(silent(&heard), "{mixer}");
    }
}
