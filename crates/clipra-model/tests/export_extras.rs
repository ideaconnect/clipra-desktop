//! The mobile `ExportExtrasTest`: export extras (#59), which files an export saves, and the
//! project as OpenTimelineIO.

use std::collections::BTreeSet;
use std::sync::Arc;

use clipra_model::export::otio::Otio;
use clipra_model::export::*;
use clipra_model::*;
use serde_json::Value;

const SEC: i64 = 1_000_000;

fn asset(
    id: &str,
    uri: &str,
    kind: MediaKind,
    name: &str,
    duration: i64,
    audio: bool,
) -> MediaAsset {
    MediaAsset {
        display_name: name.into(),
        duration_us: duration,
        has_audio: audio,
        ..MediaAsset::new(id, uri, kind)
    }
}

fn media_clip(id: &str, r#type: ClipType, start: i64, duration: i64, source: MediaRef) -> Clip {
    let mut clip = Clip::new(id, r#type, start, duration);
    clip.source = Some(source);
    clip
}

/// Lisbon in short: two shots with a dissolve, a title, a caption and a voiceover.
fn project() -> Project {
    let tram = asset(
        "tram",
        "content://media/external/video/media/41",
        MediaKind::Video,
        "Tram 28.mp4",
        12 * SEC,
        true,
    );
    let view = asset(
        "view",
        "content://media/external/video/media/42",
        MediaKind::Video,
        "Miradouro.mp4",
        8 * SEC,
        false,
    );
    let voice = MediaAsset {
        recorded: true,
        ..asset(
            "voice",
            "/data/user/0/tech.idct.clipra/files/voiceovers/take 1.m4a",
            MediaKind::Audio,
            "Voiceover 1",
            5 * SEC,
            true,
        )
    };
    let mut caption = Clip::new("cap", ClipType::Caption, 3_500_000, 2 * SEC);
    caption.caption = Some(CaptionSpec::new(vec![
        Word::new("We", SEC, 1_400_000),
        Word::new("made", 1_400_000, 2_000_000),
    ]));
    let mut b = media_clip(
        "b",
        ClipType::Video,
        4 * SEC,
        2 * SEC,
        MediaRef::new("view", 0, 4 * SEC),
    );
    b.speed.rate = 2.0;
    let mut title = Clip::new("title", ClipType::Text, SEC, 2 * SEC);
    title.text = Some(TextSpec::new("DAY ONE"));
    let mut vo = media_clip(
        "vo",
        ClipType::Audio,
        500_000,
        5 * SEC,
        MediaRef::new("voice", 0, 5 * SEC),
    );
    vo.audio.volume = 0.8;

    let mut project = Project::new("lisbon", "Lisbon weekend");
    project.format.ratio = AspectRatio::Landscape16x9;
    project.media = vec![tram, view, voice];
    project.layers = vec![
        Layer {
            clips: vec![
                Arc::new(media_clip(
                    "a",
                    ClipType::Video,
                    0,
                    4 * SEC,
                    MediaRef::new("tram", 2 * SEC, 6 * SEC),
                )),
                Arc::new(b),
            ],
            ..Layer::new("base")
        },
        Layer {
            clips: vec![Arc::new(title), Arc::new(caption)],
            ..Layer::new("words")
        },
        Layer {
            muted: true,
            clips: vec![Arc::new(vo)],
            ..Layer::new("voice")
        },
    ];
    project.transitions = vec![Transition {
        duration_us: 600_000,
        ..Transition::new("t", "base", 4 * SEC, "dissolve")
    }];
    project
}

fn settings(captions: CaptionMode, extras: &[ExportExtra]) -> ExportSettings {
    ExportSettings {
        captions,
        extras: extras.iter().copied().collect(),
        ..ExportSettings::default()
    }
}

fn set(extras: &[ExportExtra]) -> BTreeSet<ExportExtra> {
    extras.iter().copied().collect()
}

fn otio(project: &Project) -> Value {
    serde_json::from_str(&Otio::write(project)).unwrap()
}

fn schema(item: &Value) -> &str {
    item["OTIO_SCHEMA"].as_str().unwrap()
}

fn name(item: &Value) -> &str {
    item["name"].as_str().unwrap()
}

fn children(item: &Value) -> &Vec<Value> {
    item["children"].as_array().unwrap()
}

/// A RationalTime's value, in frames.
fn frames(item: &Value, key: &str) -> f64 {
    item[key]["value"].as_f64().unwrap()
}

fn range(item: &Value, key: &str) -> (f64, f64) {
    (
        frames(&item[key], "start_time"),
        frames(&item[key], "duration"),
    )
}

fn clip_id(item: &Value) -> &str {
    item["metadata"]["clipra"]["id"].as_str().unwrap()
}

#[test]
fn captions_are_saved_when_they_are_a_separate_file_or_asked() {
    let with_captions = project();
    assert_eq!(
        set(&[]),
        ExportSettings::default().saved_extras(&with_captions)
    );
    assert_eq!(
        set(&[ExportExtra::Captions]),
        settings(CaptionMode::Srt, &[]).saved_extras(&with_captions)
    );
    // Burned in and saved as .srt too.
    assert_eq!(
        set(&[ExportExtra::Captions, ExportExtra::Cover]),
        settings(
            CaptionMode::BurnIn,
            &[ExportExtra::Captions, ExportExtra::Cover]
        )
        .saved_extras(&with_captions)
    );
    // No captions, no .srt.
    let mut no_captions = project();
    no_captions.layers.truncate(1);
    assert_eq!(
        set(&[]),
        settings(CaptionMode::Srt, &[]).saved_extras(&no_captions)
    );
}

#[test]
fn sound_is_saved_only_when_something_plays_some() {
    let project = project();
    let audio = settings(CaptionMode::BurnIn, &[ExportExtra::Audio]);
    assert!(project.has_sound());
    assert_eq!(set(&[ExportExtra::Audio]), audio.saved_extras(&project));
    // The view has no sound track, and the title plays none.
    let mut silent = project.clone();
    silent.layers.truncate(2);
    silent.layers[0].clips.remove(0);
    assert!(!silent.has_sound());
    assert_eq!(set(&[]), audio.saved_extras(&silent));
}

#[test]
fn captions_are_drawn_only_when_burned_in() {
    let project = project();
    let captions = |p: &Project| {
        p.layers
            .iter()
            .flat_map(|l| &l.clips)
            .filter(|c| c.r#type == ClipType::Caption)
            .count()
    };
    assert_eq!(1, captions(&ExportSettings::default().drawn(&project)));
    assert_eq!(
        0,
        captions(&settings(CaptionMode::Srt, &[]).drawn(&project))
    );
    assert_eq!(
        0,
        captions(&settings(CaptionMode::Off, &[]).drawn(&project))
    );
    // Everything else stays.
    assert_eq!(
        vec!["a", "b", "title", "vo"],
        settings(CaptionMode::Off, &[])
            .drawn(&project)
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(|c| c.id.clone()))
            .collect::<Vec<_>>()
    );
}

/// Tracks are named as Clipra shows the layers, whatever their ids.
#[test]
fn the_timeline_has_a_track_per_layer_and_kind_with_l1_at_the_bottom() {
    let timeline = otio(&project());
    assert_eq!("Timeline.1", schema(&timeline));
    assert_eq!("Lisbon weekend", name(&timeline));
    let tracks = children(&timeline["tracks"]);
    assert_eq!(
        vec![
            ("L1", "Video"),
            ("L1", "Audio"),
            ("L2", "Video"),
            ("L3", "Audio")
        ],
        tracks
            .iter()
            .map(|t| (name(t), t["kind"].as_str().unwrap()))
            .collect::<Vec<_>>()
    );
    // A muted layer's sound track is off.
    assert_eq!(Some(false), tracks[3]["enabled"].as_bool());
    assert_eq!(Some(true), tracks[0]["enabled"].as_bool());
}

#[test]
fn clips_keep_their_timings_in_frames_with_gaps_and_transitions() {
    let timeline = otio(&project());
    let tracks = children(&timeline["tracks"]);
    let l1 = children(&tracks[0]);
    assert_eq!(
        vec!["Clip.1", "Transition.1", "Clip.1"],
        l1.iter().map(schema).collect::<Vec<_>>()
    );
    // a plays seconds 2 to 6 of the tram for 4 s, at 30 fps.
    assert_eq!((60.0, 120.0), range(&l1[0], "source_range"));
    assert_eq!("Tram 28.mp4", name(&l1[0]));
    let reference = &l1[0]["media_reference"];
    assert_eq!("ExternalReference.1", schema(reference));
    assert_eq!(
        "content://media/external/video/media/41",
        reference["target_url"].as_str().unwrap()
    );
    assert_eq!((0.0, 360.0), range(reference, "available_range"));
    // The dissolve, 0.6 s around the cut.
    assert_eq!("SMPTE_Dissolve", l1[1]["transition_type"].as_str().unwrap());
    assert_eq!(9.0, frames(&l1[1], "in_offset"));
    assert_eq!(9.0, frames(&l1[1], "out_offset"));
    // b at double speed: 2 s on the timeline, a LinearTimeWarp of 2.
    assert_eq!((0.0, 60.0), range(&l1[2], "source_range"));
    let effects = l1[2]["effects"].as_array().unwrap();
    assert_eq!(1, effects.len());
    assert_eq!("LinearTimeWarp.1", schema(&effects[0]));
    assert_eq!(2.0, effects[0]["time_scalar"].as_f64().unwrap());

    // Only the tram has sound, so L1's sound track has a 4 s clip then nothing.
    assert_eq!(
        vec!["a"],
        children(&tracks[1]).iter().map(clip_id).collect::<Vec<_>>()
    );

    // L2: a second's gap, the title, half a second's gap, the caption.
    let l2 = children(&tracks[2]);
    assert_eq!(
        vec!["Gap.1", "Clip.1", "Gap.1", "Clip.1"],
        l2.iter().map(schema).collect::<Vec<_>>()
    );
    assert_eq!((0.0, 30.0), range(&l2[0], "source_range"));
    assert_eq!("DAY ONE", name(&l2[1]));
    assert_eq!("MissingReference.1", schema(&l2[1]["media_reference"]));
    assert_eq!((0.0, 15.0), range(&l2[2], "source_range"));
    assert_eq!("We made", name(&l2[3]));

    // L3: half a second, then the voiceover, a file of the app's own as a file URL.
    let l3 = children(&tracks[3]);
    assert_eq!(15.0, range(&l3[0], "source_range").1);
    assert_eq!(
        "file:///data/user/0/tech.idct.clipra/files/voiceovers/take%201.m4a",
        l3[1]["media_reference"]["target_url"].as_str().unwrap()
    );
}

#[test]
fn overlapping_transitions_are_saved_as_the_render_plays_them() {
    // 0.6 s on each cut of a 0.4 s clip, saved by a version that fitted each to its own
    // cut alone (#318, mobile #516).
    fn shot(id: &str, start: i64, length: i64) -> Clip {
        media_clip(
            id,
            ClipType::Video,
            start,
            length,
            MediaRef::new("tram", 0, length),
        )
    }
    let transition = |id: &str, cut_us: i64| Transition {
        duration_us: 600_000,
        ..Transition::new(id, "base", cut_us, "dissolve")
    };
    let saved = Project {
        layers: vec![Layer {
            clips: shared(vec![
                shot("a", 0, 3 * SEC),
                shot("b", 3 * SEC, 400_000),
                shot("c", 3_400_000, 3 * SEC),
            ]),
            ..Layer::new("base")
        }],
        transitions: vec![transition("t1", 3 * SEC), transition("t2", 3_400_000)],
        ..project()
    };
    let timeline = otio(&saved);
    let offsets: Vec<(f64, f64)> = children(&children(&timeline["tracks"])[0])
        .iter()
        .filter(|item| schema(item) == "Transition.1")
        .map(|item| (frames(item, "in_offset"), frames(item, "out_offset")))
        .collect();
    // 0.2 s on each side of both cuts, 6 frames at 30 fps.
    assert_eq!(vec![(6.0, 6.0), (6.0, 6.0)], offsets);
}

#[test]
fn a_sample_opens_in_open_timeline_io() {
    // Written for a check with the OpenTimelineIO library, outside the build.
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("otio");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lisbon.otio"), Otio::write(&project())).unwrap();
}

// Not in the mobile tests.

#[test]
fn keys_keep_the_order_they_are_written_in() {
    // As kotlinx.serialization writes them: the schema first, then the item's fields.
    let text = Otio::write(&project());
    let at = |key: &str| text.find(&format!("\"{key}\"")).unwrap();
    assert!(at("OTIO_SCHEMA") < at("name"));
    assert!(at("name") < at("global_start_time"));
    assert!(at("global_start_time") < at("metadata"));
    assert!(text.starts_with("{\n    \"OTIO_SCHEMA\": \"Timeline.1\","));
}
