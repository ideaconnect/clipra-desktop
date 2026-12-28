//! The mobile `SoundOnlyTest`: when a project is only sound, so that Export makes a sound file of
//! it (#326).

use std::sync::Arc;

use clipra_model::*;

const SEC: i64 = 1_000_000;

fn asset(id: &str, kind: MediaKind, has_audio: bool) -> MediaAsset {
    MediaAsset {
        has_audio,
        ..MediaAsset::new(id, format!("content://{id}"), kind)
    }
}

fn clip(r#type: ClipType, media: Option<&str>) -> Clip {
    let text = matches!(r#type, ClipType::Text | ClipType::TextCard);
    let caption = r#type == ClipType::Caption;
    Clip {
        source: media.map(|id| MediaRef::new(id, 0, 4 * SEC)),
        text: text.then(|| TextSpec::new("Lisbon")),
        caption: caption.then(|| CaptionSpec::new(vec![Word::new("Lisbon", 0, SEC)])),
        ..Clip::new(
            format!("{type:?} {}", media.unwrap_or("-")),
            r#type,
            0,
            4 * SEC,
        )
    }
}

fn music() -> Clip {
    clip(ClipType::Audio, Some("fado"))
}

fn layer(id: &str, clip: Clip) -> Layer {
    Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new(id)
    }
}

fn hidden(layer: Layer) -> Layer {
    Layer {
        hidden: true,
        ..layer
    }
}

fn muted(layer: Layer) -> Layer {
    Layer {
        muted: true,
        ..layer
    }
}

fn project(layers: Vec<Layer>) -> Project {
    Project {
        media: vec![
            asset("tram", MediaKind::Video, true),
            asset("silent", MediaKind::Video, false),
            asset("stamp", MediaKind::Photo, false),
            asset("fado", MediaKind::Audio, true),
        ],
        layers,
        ..Project::new("lisbon", "Lisbon weekend")
    }
}

fn with_music(clip: Clip) -> Project {
    project(vec![layer("L1", music()), layer("L2", clip)])
}

/// The issue's own way there: import a video, detach its sound, unlink them, remove it.
#[test]
fn a_videos_detached_sound_is_alone_once_the_video_is_removed() {
    let video = clip(ClipType::Video, Some("tram"));
    let id = video.id.clone();
    let mut history = EditHistory::new(project(vec![layer("L1", video)]));
    assert!(!history.project().is_sound_only(), "imported");

    history.apply(ExtractAudio::new(&id)).unwrap();
    assert!(!history.project().is_sound_only(), "detached");
    history.apply(UnlinkClip::new(&id)).unwrap();
    assert!(!history.project().is_sound_only(), "unlinked");
    history.apply(DeleteClip::new(&id)).unwrap();
    assert!(history.project().is_sound_only(), "video removed");

    history.undo();
    assert!(!history.project().is_sound_only(), "video back");
    history.redo();
    assert!(history.project().is_sound_only(), "removed again");
}

#[test]
fn only_what_is_drawn_makes_it_a_video() {
    let rows = [
        (
            "a hidden video that plays its sound",
            true,
            project(vec![hidden(layer(
                "L1",
                clip(ClipType::Video, Some("tram")),
            ))]),
        ),
        (
            "a hidden photo over music",
            true,
            project(vec![
                layer("L1", music()),
                hidden(layer("L2", clip(ClipType::Photo, Some("stamp")))),
            ]),
        ),
        (
            "an adjustment over music",
            true,
            with_music(clip(ClipType::Adjustment, None)),
        ),
        (
            "a caption over music",
            false,
            with_music(clip(ClipType::Caption, None)),
        ),
        (
            "a text over music",
            false,
            with_music(clip(ClipType::Text, None)),
        ),
        (
            "a text card over music",
            false,
            with_music(clip(ClipType::TextCard, None)),
        ),
        (
            "a photo over music",
            false,
            with_music(clip(ClipType::Photo, Some("stamp"))),
        ),
        (
            "a silent video over music",
            false,
            with_music(clip(ClipType::Video, Some("silent"))),
        ),
    ];
    for (row, sound, project) in rows {
        assert_eq!(project.is_sound_only(), sound, "{row}");
    }
}

/// The clips that add nothing to the mix count as no sound.
#[test]
fn with_nothing_to_hear_it_is_no_sound() {
    let alone = |clip: Clip| project(vec![layer("L1", clip)]);
    let volume = |volume: f32| {
        let mut clip = music();
        clip.audio.volume = volume;
        clip
    };
    let held = |ramp: Option<&str>| Clip {
        speed: Speed {
            rate: 0.0,
            ramp: ramp.map(Into::into),
            ..Speed::default()
        },
        ..music()
    };
    let rows = [
        ("music", true, alone(music())),
        (
            "a muted layer",
            false,
            project(vec![muted(layer("L1", music()))]),
        ),
        ("volume 0", false, alone(volume(0.0))),
        ("a held sound", false, alone(held(None))),
        ("a ramp", true, alone(held(Some(SpeedCurve::CUSTOM)))),
        (
            "media not in the project",
            false,
            alone(clip(ClipType::Audio, Some("gone"))),
        ),
        (
            "a hidden video without sound",
            false,
            project(vec![hidden(layer(
                "L1",
                clip(ClipType::Video, Some("silent")),
            ))]),
        ),
        ("nothing at all", false, project(vec![Layer::new("L1")])),
        (
            "one of two sounds heard",
            true,
            project(vec![muted(layer("L1", music())), layer("L2", music())]),
        ),
    ];
    for (row, sound, project) in rows {
        assert_eq!(project.is_sound_only(), sound, "{row}");
    }
}
