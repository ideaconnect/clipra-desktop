//! Ducking (#40): the music under a voice goes down while the voice speaks, fully down within
//! 100 ms of the speech starting and back after it, by the voice's depth; the voice itself and
//! its own media are left alone. Ported from the mobile `DuckingRenderTest`.

#![allow(
    clippy::single_range_in_vec_init,
    reason = "speech is a list of ranges, here often of one"
)]

use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::Arc;

use clipra_engine::render::{ClipGain, MediaResolver, Picture, ProjectRender, RenderDuck};
use clipra_engine::render::{RenderClip, RenderTimeline};
use clipra_model::{
    AudioSettings, Clip, ClipType, Ducking, Layer, MediaAsset, MediaKind, MediaRef, Project,
    TextSpec, shared,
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

fn timeline(project: &Project, media: &Media) -> RenderTimeline {
    ProjectRender::timeline_with(project, media, 360, 640, project.format.frame_rate.fps())
}

fn single(timeline: &RenderTimeline, layer: usize) -> &RenderClip {
    let [clip] = timeline.layers[layer].clips.as_slice() else {
        panic!("one clip on layer {layer}");
    };
    clip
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
