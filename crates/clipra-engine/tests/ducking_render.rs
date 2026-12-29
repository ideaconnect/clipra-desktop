//! Ducking (#40): the music under a voice goes down while the voice speaks, fully down within
//! 100 ms of the speech starting and back after it, by the voice's depth; the voice itself and
//! its own media are left alone. Ported from the mobile `DuckingRenderTest`.

#![allow(
    clippy::single_range_in_vec_init,
    reason = "speech is a list of ranges, here often of one"
)]

use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clipra_engine::render::{ClipGain, MediaResolver, Picture, ProjectRender, RenderDuck};
use clipra_engine::render::{RenderClip, RenderTimeline};
use clipra_model::{
    AudioSettings, Clip, ClipType, CutTimeRanges, DeleteClip, Ducking, EditCommand, ExtractAudio,
    Layer, MediaAsset, MediaKind, MediaRef, MoveClip, Project, SetLayerMuted, SplitClip, TextSpec,
    UnlinkClip, shared,
};

const SEC: i64 = 1_000_000;

/// The media as it is, and where the voiceover speaks (unless `quiet`): from 1 s to 3 s.
#[derive(Default)]
struct Media {
    quiet: bool,
}

impl MediaResolver for Media {
    fn source(&self, asset: &MediaAsset) -> Option<PathBuf> {
        Some(PathBuf::from(&asset.uri))
    }

    fn image(&self, _asset: &MediaAsset) -> Option<Picture> {
        None
    }

    fn text(&self, _spec: &Arc<TextSpec>, _card: bool, _w: i32, _h: i32) -> Option<Picture> {
        None
    }

    fn speech(&self, asset: &MediaAsset) -> Option<Vec<RangeInclusive<i64>>> {
        (!self.quiet && asset.id == "vo").then(|| vec![SEC..=3 * SEC])
    }
}

/// The voice (L2) starts 2 s into the timeline and speaks from 1 s to 3 s of its media.
fn voice() -> Clip {
    Clip {
        source: Some(MediaRef::new("vo", 0, 5 * SEC)),
        audio: AudioSettings {
            ducking: Some(12.0),
            ..AudioSettings::default()
        },
        ..Clip::new("voice", ClipType::Audio, 2 * SEC, 5 * SEC)
    }
}

fn music() -> Clip {
    Clip {
        source: Some(MediaRef::new("song", 0, 10 * SEC)),
        ..Clip::new("music", ClipType::Audio, 0, 10 * SEC)
    }
}

fn with_audio(clip: Clip, audio: AudioSettings) -> Clip {
    Clip { audio, ..clip }
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips: shared(clips),
        ..Layer::new(id)
    }
}

fn project() -> Project {
    project_of(music(), voice())
}

fn project_of(music: Clip, voice: Clip) -> Project {
    Project {
        media: vec![
            MediaAsset {
                duration_us: 5 * SEC,
                ..MediaAsset::new("vo", "file://vo", MediaKind::Audio)
            },
            MediaAsset {
                duration_us: 10 * SEC,
                ..MediaAsset::new("song", "file://song", MediaKind::Audio)
            },
        ],
        layers: vec![layer("L1", vec![music]), layer("L2", vec![voice])],
        ..Project::new("duck", "Duck")
    }
}

/// [`project_of`] with the voice as the sound of a video.
fn video_of(music: Clip, voice: Clip) -> Project {
    let voice = Clip {
        r#type: ClipType::Video,
        ..voice
    };
    let mut project = project_of(music, voice);
    project.media[0] = MediaAsset {
        duration_us: 5 * SEC,
        has_audio: true,
        ..MediaAsset::new("vo", "file://vo", MediaKind::Video)
    };
    project
}

/// The music and the voice with ducking asked for on the voice, and with it asked for on the
/// music as Auto-duck under speech.
fn both_ways() -> [(Clip, Clip); 2] {
    let under = AudioSettings {
        duck_under_speech: Some(12.0),
        ..AudioSettings::default()
    };
    [
        (music(), voice()),
        (
            with_audio(music(), under),
            with_audio(voice(), AudioSettings::default()),
        ),
    ]
}

fn ids(values: &[&str]) -> impl Fn() -> String + Send + Sync + 'static {
    let queue = Mutex::new(
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<VecDeque<_>>(),
    );
    move || queue.lock().unwrap().pop_front().expect("an id")
}

fn timeline(project: &Project, media: &Media) -> RenderTimeline {
    ProjectRender::timeline_with(project, media, 360, 640, project.format.frame_rate.fps())
}

fn single(timeline: &RenderTimeline, layer: usize) -> &RenderClip {
    let [clip] = timeline.layers[layer].clips.as_slice() else {
        panic!("one clip on layer {layer}");
    };
    clip
}

/// Where the one clip of the music's layer is ducked, in microseconds from its start.
fn ducked(timeline: &RenderTimeline) -> Vec<RangeInclusive<i64>> {
    let ducks = &single(timeline, 0).ducks;
    ducks.iter().flat_map(|d| d.speech.clone()).collect()
}

/// The music's level `time_us` into the timeline, from whichever part of it plays then.
fn music_level(timeline: &RenderTimeline, time_us: i64) -> f32 {
    let part = timeline.layers[0]
        .clips
        .iter()
        .find(|c| (c.start_us..c.start_us + c.duration_us).contains(&time_us))
        .expect("music there");
    ClipGain::new(1.0, 0, 0, part.duration_us)
        .with_ducks(part.ducks.clone())
        .gain_at(time_us - part.start_us)
}

fn assert_close(expected: f32, actual: f32, delta: f32) {
    assert!(
        (expected - actual).abs() <= delta,
        "expected {expected}, got {actual} (delta {delta})"
    );
}

#[test]
fn the_music_ducks_under_the_voice() {
    let timeline = timeline(&project(), &Media::default());
    let song = single(&timeline, 0);
    let vo = single(&timeline, 1);
    // The voice speaks from 3 s to 5 s of the timeline: 3 s to 5 s into the music clip.
    assert_eq!(
        vec![RenderDuck {
            speech: vec![3 * SEC..=5 * SEC],
            depth_db: 12.0,
        }],
        song.ducks
    );
    assert!(vo.ducks.is_empty());

    let gain = ClipGain::new(1.0, 0, 0, song.duration_us).with_ducks(song.ducks.clone());
    // Full volume until just before the voice, fully down 10 ms into it, back after it.
    assert_close(1.0, gain.gain_at(3 * SEC - 100_000), 1e-6);
    let down = 10f64.powf(-12.0 / 20.0) as f32;
    assert_close(
        down,
        gain.gain_at(3 * SEC + Ducking::ATTACK_US - Ducking::LEAD_US),
        1e-4,
    );
    assert_close(down, gain.gain_at(4 * SEC), 1e-4);
    assert!((down..=1.0).contains(&gain.gain_at(5 * SEC + 150_000)));
    assert_close(1.0, gain.gain_at(5 * SEC + Ducking::RELEASE_US + 1), 1e-6);
}

#[test]
fn following_speech_within_100_ms() {
    // From silence to fully down takes the lead and the attack, ending 10 ms into the
    // speech: well inside 100 ms; half way down already at the speech's start.
    let speech = vec![SEC..=2 * SEC];
    assert_close(1.0, Ducking::weight(SEC + 10_000, &speech), 1e-6);
    assert!(Ducking::weight(SEC, &speech) > 0.5);
    assert_eq!(0.0, Ducking::weight(SEC - Ducking::LEAD_US - 1, &speech));
    assert_eq!(0.0, Ducking::weight(2 * SEC + Ducking::RELEASE_US, &speech));
    const { assert!(Ducking::LEAD_US + Ducking::ATTACK_US - Ducking::LEAD_US <= 100_000) };
}

#[test]
fn without_speech_or_ducking_nothing_changes() {
    let quiet = Media { quiet: true };
    let timeline = timeline(&project(), &quiet);
    assert!(
        timeline
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .all(|c| c.ducks.is_empty())
    );
    let unducked = project_of(music(), with_audio(voice(), AudioSettings::default()));
    let timeline = self::timeline(&unducked, &Media::default());
    assert!(
        timeline
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .all(|c| c.ducks.is_empty())
    );
}

/// Auto-duck under speech (TabletAudio board): the music goes down under every voice.
#[test]
fn music_set_to_duck_under_speech_goes_down_under_any_voice() {
    let under = AudioSettings {
        duck_under_speech: Some(9.0),
        ..AudioSettings::default()
    };
    // This voice ducks nothing itself.
    let quiet = project_of(
        with_audio(music(), under),
        with_audio(voice(), AudioSettings::default()),
    );
    let timeline = timeline(&quiet, &Media::default());

    assert_eq!(
        vec![RenderDuck {
            speech: vec![3 * SEC..=5 * SEC],
            depth_db: 9.0,
        }],
        single(&timeline, 0).ducks
    );
    assert!(single(&timeline, 1).ducks.is_empty());
}

/// A voice that ducks the others and music that ducks under speech: the deeper wins.
#[test]
fn the_deeper_depth_wins() {
    for (under, expected) in [(18.0, 18.0), (6.0, 12.0)] {
        let both = project_of(
            with_audio(
                music(),
                AudioSettings {
                    duck_under_speech: Some(under),
                    ..AudioSettings::default()
                },
            ),
            voice(),
        );
        let timeline = timeline(&both, &Media::default());
        let [duck] = single(&timeline, 0).ducks.as_slice() else {
            panic!("one duck");
        };
        assert_eq!(expected, duck.depth_db);
    }
}

/// A voice nobody hears ducks nothing (#373): turned all the way down, or on a muted layer. One
/// turned nearly all the way down still does.
#[test]
fn only_a_voice_that_is_heard_ducks() {
    for (music, voice) in both_ways() {
        let down = vec![3 * SEC..=5 * SEC];
        for (volume, muted, expected) in [
            (1.0, false, down.clone()),
            (0.01, false, down.clone()),
            (0.0, false, Vec::new()),
            (1.0, true, Vec::new()),
        ] {
            let audio = AudioSettings {
                volume,
                ..voice.audio.clone()
            };
            let project = project_of(music.clone(), with_audio(voice.clone(), audio));
            let project = SetLayerMuted::new("L2", muted).apply(&project).unwrap();
            assert_eq!(
                expected,
                ducked(&timeline(&project, &Media::default())),
                "volume {volume}, muted {muted}"
            );
        }
    }
}

/// After Detach audio the sound speaks, not the silent video (#373): the music goes down where
/// the sound is now, and not at all once it is deleted or its layer muted.
#[test]
fn detached_sound_ducks_where_it_plays() {
    for (music, voice) in both_ways() {
        let detached = ExtractAudio::new("voice")
            .ids(ids(&["sound", "L3", "link"]))
            .apply(&video_of(music, voice))
            .unwrap();
        let unlinked = UnlinkClip::new("sound").apply(&detached).unwrap();
        let moved = MoveClip::new("sound", 6 * SEC).apply(&unlinked).unwrap();
        let deleted = DeleteClip::new("sound").apply(&unlinked).unwrap();
        let muted = SetLayerMuted::new("L3", true).apply(&detached).unwrap();
        for (case, project, expected) in [
            ("linked", &detached, vec![3 * SEC..=5 * SEC]),
            ("moved", &moved, vec![7 * SEC..=9 * SEC]),
            ("deleted", &deleted, Vec::new()),
            ("muted", &muted, Vec::new()),
        ] {
            assert_eq!(
                expected,
                ducked(&timeline(project, &Media::default())),
                "{case}"
            );
        }
    }
}

/// A cut in the music does not change how far it is down (#372): the part after the cut knows of
/// the voice's release, the part before it of the lead.
#[test]
fn a_cut_in_the_music_keeps_how_far_it_is_down() {
    let whole = timeline(&project(), &Media::default());
    // The voice speaks from 3 s to 5 s: cuts after it, before it and inside it.
    for cut in [5_100_000, 5_240_000, 2_970_000, 4 * SEC] {
        let split = SplitClip::new("music", cut).apply(&project()).unwrap();
        let split = timeline(&split, &Media::default());
        assert_eq!(2, split.layers[0].clips.len());
        for time in (0..10 * SEC).step_by(10_000).chain([cut - 1, cut]) {
            let (expected, actual) = (music_level(&whole, time), music_level(&split, time));
            assert!(
                (expected - actual).abs() <= 1e-6,
                "cut at {cut}, {time} us: expected {expected}, got {actual}"
            );
        }
    }
}

/// Edit by text takes a pause out of the voice and the music together, just after the speech
/// (#372): the music is as far down on both sides of the cut.
#[test]
fn a_pause_cut_out_keeps_how_far_the_music_is_down() {
    // The speech ends at 5 s, the pause taken out starts 0.1 s later.
    let cut = 5_100_000;
    let edited = CutTimeRanges::new(vec![cut..=6 * SEC])
        .apply(&project())
        .unwrap();
    let edited = timeline(&edited, &Media::default());
    assert_eq!(2, edited.layers[0].clips.len());
    let (before, after) = (music_level(&edited, cut - 1), music_level(&edited, cut));
    assert!(before < 0.5, "still on its way back up: {before}");
    assert_close(before, after, 1e-4);
}

/// Speech further off than the lead or the release gives a part of the music no duck.
#[test]
fn a_part_of_the_music_clear_of_the_speech_has_no_duck() {
    // The voice speaks from 3 s to 5 s: the first part ends 50 ms before it, the last starts
    // 300 ms after it.
    let split = SplitClip::new("music", 5_300_000)
        .apply(&project())
        .unwrap();
    let split = SplitClip::new("music", 2_950_000).apply(&split).unwrap();
    let timeline = timeline(&split, &Media::default());
    let mut parts: Vec<&RenderClip> = timeline.layers[0].clips.iter().collect();
    parts.sort_by_key(|c| c.start_us);
    let ducked: Vec<bool> = parts.iter().map(|c| !c.ducks.is_empty()).collect();
    assert_eq!(vec![false, true, false], ducked);
}
