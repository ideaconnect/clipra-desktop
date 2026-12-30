//! The mobile project format (ADR 0003): documents written by the mobile `ProjectJson`
//! (kotlinx.serialization, `encodeDefaults = true`, `explicitNulls = false`) read here, and
//! documents written here are the same JSON trees.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use clipra_model::*;
use serde_json::Value;

/// Version 1 named the project "title"; version 2 calls it "name" (a test-only schema).
fn rename_title(mut document: serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    let title = document.remove("title").unwrap();
    document.insert("name".into(), title);
    document
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The project of the mobile `ProjectJsonTest`.
fn lisbon() -> Project {
    let mut video = Clip::new("c1", ClipType::Video, 0, 9_200_000);
    video.source = Some(MediaRef::new("sha256-abc", 500_000, 9_700_000));
    video.opacity = Keyframed::with_keyframes(
        1.0,
        vec![
            Keyframe::new(0, 0.0),
            Keyframe::with_easing(400_000, 1.0, Easing::Linear),
        ],
    );
    video.blend = BlendMode::Screen;
    video.effects = vec![Effect::new("warm", 0.8)];
    video.audio = AudioSettings {
        volume: 1.2,
        loudness_target: Some(-14),
        ..Default::default()
    };

    let mut text = Clip::new("t1", ClipType::Text, 1_000_000, 3_000_000);
    text.text = Some(TextSpec::new("Day one"));
    text.transform = Keyframed::new(Transform {
        y: -0.3,
        scale: 0.8,
        ..Default::default()
    });

    let mut asset = MediaAsset::new(
        "sha256-abc",
        "content://media/picker/0/video/42",
        MediaKind::Video,
    );
    asset.display_name = "sunset.mp4".into();
    asset.duration_us = 12_000_000;
    asset.width = 1080;
    asset.height = 1920;
    asset.has_audio = true;

    let mut l1 = Layer::new("L1");
    l1.clips.push(Arc::new(video));
    let mut l2 = Layer::new("L2");
    l2.muted = true;
    l2.clips.push(Arc::new(text));

    Project {
        format: Format {
            ratio: AspectRatio::Portrait9x16,
            resolution: Resolution::Fhd,
            frame_rate: FrameRate::Fps30,
            ..Default::default()
        },
        created_at_millis: 1_761_600_000_000,
        media: vec![asset],
        layers: vec![l1, l2],
        transitions: vec![Transition::new("tr1", "L1", 9_200_000, "dissolve")],
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["c1".into(), "t1".into()],
        })],
        transcripts: vec![Arc::new(Transcript::new(
            "c1",
            "en",
            vec![
                Word::new("We", 0, 200_000),
                Word::with("um", 200_000, 500_000, 0.6, WordKind::Filler),
            ],
        ))],
        ..Project::new("p1", "Lisbon weekend")
    }
}

fn tree(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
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

#[test]
fn reads_a_mobile_document() {
    let project = ProjectJson::new()
        .decode(&fixture("mobile-lisbon.json"))
        .unwrap();
    assert_eq!(project, lisbon());
}

#[test]
fn writes_what_the_mobile_app_writes() {
    let written = ProjectJson::new().encode(&lisbon());
    assert_eq!(tree(&written), tree(&fixture("mobile-lisbon.json")));
}

#[test]
fn every_field_round_trips() {
    let json = ProjectJson::new();
    let text = fixture("mobile-everything.json");
    let project = json.decode(&text).unwrap();
    assert_eq!(tree(&json.encode(&project)), tree(&text));

    let v1 = &project.layers[0].clips[0];
    assert_eq!(v1.speed.custom.as_deref(), Some(&[0.5, 1.0, 2.0][..]));
    assert_eq!(v1.cell, Some(3));
    assert_eq!(v1.audio.voice_cleanup.unwrap().engine, VoiceEngine::RnNoise);
    assert_eq!(
        v1.color.as_ref().unwrap().hsl[&HueRange::Reds].luminance,
        -10.0
    );
    assert_eq!(v1.cutout.as_ref().unwrap().key.unwrap().similarity, 0.42);
    assert_eq!(
        v1.frozen_from,
        Some(MediaRef::new("m1", 1_000_000, 4_000_000))
    );
    let settings = project.export_settings.as_ref().unwrap();
    assert_eq!(settings.codec, export::VideoCodec::Av1);
    assert!(settings.extras.contains(&export::ExportExtra::Project));
    // Neither is the default, so both were read.
    assert_eq!(settings.sound_format, export::SoundFormat::Mp3);
    assert_eq!(settings.sound_rate, 44_100);
    assert_eq!(project.media[0].display_size(), Size::new(2160, 3840));
}

#[test]
fn documents_carry_the_schema_version() {
    let document = tree(&ProjectJson::new().encode(&lisbon()));
    assert_eq!(document["version"], SCHEMA_VERSION);
}

#[test]
fn times_are_microseconds_and_no_cache_paths() {
    let text = ProjectJson::new().encode(&lisbon());
    assert!(text.contains("\"durationUs\":9200000"));
    assert!(!text.contains("/data/"));
    assert!(!text.contains("cache"));
}

#[test]
fn unknown_fields_from_a_newer_build_are_ignored() {
    let mut document = tree(&ProjectJson::new().encode(&lisbon()));
    document["futureField"] = Value::Bool(true);
    document["layers"][0]["clips"][0]["desktopOnly"] = Value::from(3);
    let project = ProjectJson::new().decode(&document.to_string()).unwrap();
    assert_eq!(project, lisbon());
}

#[test]
fn missing_fields_take_the_mobile_defaults() {
    let project = ProjectJson::new()
        .decode(r#"{"id":"p","name":"n","layers":[{"id":"L1","clips":[{"id":"c","type":"Photo","startUs":0,"durationUs":5}]}]}"#)
        .unwrap();
    let clip = &project.layers[0].clips[0];
    assert_eq!(clip.speed.ramp_steps, 32);
    assert_eq!(clip.opacity.value, 1.0);
    assert_eq!(clip.transform.value.scale, 1.0);
    assert!(project.caption_options.highlight_words);
    assert_eq!(project.version, 1);
    assert_eq!(Project::new("e", "Empty").layers[0].id, "L1");
}

#[test]
fn a_freeze_frames_part_round_trips_and_other_clips_write_none() {
    // c1 (media 0.5-9.7 s) frozen at 3.5 s: the still holds media 4 s, steadied over the left
    // part's 0.5-4 s (#143, mobile #318).
    let with_still = FreezeFrame::new("c1", 3_500_000)
        .ids(ids(&["c1-2", "t1-2", "g2", "s1"]))
        .apply(&lisbon())
        .unwrap();
    let json = ProjectJson::new();

    let text = json.encode(&with_still);

    assert_eq!(with_still, json.decode(&text).unwrap());
    let document = tree(&text);
    let clips: Vec<&Value> = document["layers"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|layer| layer["clips"].as_array().unwrap())
        .collect();
    let clip = |id: &str| {
        clips
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .as_object()
            .unwrap()
    };
    assert_eq!(
        Some(&tree(
            r#"{"mediaId":"sha256-abc","inPointUs":500000,"outPointUs":4000000}"#
        )),
        clip("s1").get("frozenFrom")
    );
    for id in ["c1", "c1-2", "t1"] {
        assert!(!clip(id).contains_key("frozenFrom"), "{id}");
    }
}

/// The mobile test: a ramp's window is kept with its digits, and a file saved before it had them
/// opens (#301).
#[test]
fn a_ramps_window_is_kept_and_one_with_fewer_digits_opens() {
    let hero = Speed {
        ramp: Some("hero".into()),
        ..Speed::default()
    };
    let ramped = SetSpeed::new("c1", hero).apply(&lisbon()).unwrap();
    let trimmed = TrimClip::new("c1", Edge::Start, 1_000_000)
        .apply(&ramped)
        .unwrap();
    let json = ProjectJson::new();

    assert_eq!(trimmed, json.decode(&json.encode(&trimmed)).unwrap());

    // As Clipra wrote it while the window was kept in f32.
    let older = r#"{"version":1,"id":"p1","name":"x","layers":[{"id":"L1","clips":[{"id":"c1","type":"Video","startUs":0,"durationUs":34000,"speed":{"ramp":"hero","rampFrom":0.9983153}}]}]}"#;
    let older = json.decode(older).unwrap();
    assert_eq!(older.layers[0].clips[0].speed.ramp_from, 0.9983153);
}

/// A project file whose one clip, on the second layer, has `speed` as written.
fn file_with_speed(speed: &str) -> String {
    format!(
        r#"{{"version":1,"id":"p1","name":"x","layers":[{{"id":"L1"}},{{"id":"L2","clips":[{{"id":"c1","type":"Video","startUs":0,"durationUs":1000000,"speed":{speed}}}]}}]}}"#
    )
}

fn read_speed(speed: &str) -> Speed {
    let project = ProjectJson::new().decode(&file_with_speed(speed)).unwrap();
    project.layers[1].clips[0].speed.clone()
}

/// A file can have a speed that Clipra never writes. It is read within the app's limits (#389).
#[test]
fn a_speed_beyond_the_limits_is_read_as_the_nearest_within_them() {
    for (written, read) in [
        ("1e-50", SpeedCurve::MIN_SPEED),
        ("0.000001", SpeedCurve::MIN_SPEED),
        ("0.0001", SpeedCurve::MIN_SPEED),
        ("4.5", SpeedCurve::MAX_SPEED),
        ("1e300", SpeedCurve::MAX_SPEED),
    ] {
        let speed = read_speed(&format!(r#"{{"rate":{written}}}"#));
        assert_eq!(speed.rate as f32, read, "rate {written}");
    }

    let json = ProjectJson::new();
    let text = file_with_speed(r#"{"ramp":"custom","custom":[1e39,1.0,0.0,-1e39]}"#);
    let project = json.decode(&text).unwrap();
    let speed = &project.layers[1].clips[0].speed;
    assert_eq!(speed.custom.as_deref(), Some(&[4.0, 1.0, 0.1, 0.1][..]));
    // An infinite speed would be saved as `null`, and the file would not open again.
    assert_eq!(json.decode(&json.encode(&project)).unwrap(), project);
}

/// An empty custom ramp plays as a missing one does (#389).
#[test]
fn an_empty_custom_ramp_has_the_default_speeds() {
    let speed = read_speed(r#"{"ramp":"custom","custom":[]}"#);
    assert_eq!(
        SpeedCurve::points(&speed),
        Some(&SpeedCurve::CUSTOM_DEFAULT[..])
    );
}

/// The limits change nothing that the app writes: not a frozen frame's rate of 0, and not 0.1,
/// which as an `f64` is below the `f32` limit (#389).
#[test]
fn a_speed_the_app_writes_is_saved_again_byte_for_byte() {
    let ramp = |name: &str, custom: Option<Vec<f32>>| Speed {
        ramp: Some(name.into()),
        custom,
        ..Speed::default()
    };
    let speeds = SpeedCurve::CONSTANTS
        .into_iter()
        .chain([0.1, 1.0 / 3.0, 0.0, -1.0])
        .map(|rate| Speed {
            rate,
            ..Speed::default()
        })
        .chain(SpeedCurve::RAMPS.iter().map(|(name, _)| ramp(name, None)))
        .chain([
            ramp(SpeedCurve::CUSTOM, None),
            ramp(SpeedCurve::CUSTOM, Some(vec![0.1, 4.0, 0.7])),
        ]);
    let json = ProjectJson::new();

    for speed in speeds {
        let mut project = lisbon();
        Arc::make_mut(&mut project.layers[0].clips[0]).speed = speed.clone();
        let text = json.encode(&project);

        assert_eq!(json.encode(&json.decode(&text).unwrap()), text, "{speed:?}");
    }
}

#[test]
fn migrations_run_in_order_up_to_the_current_version() {
    let migrating = ProjectJson::with_migrations(vec![rename_title]);
    let v1 = r#"{"version":1,"id":"p1","title":"Old project","format":{"ratio":"Square1x1"}}"#;
    let migrated = migrating.decode(v1).unwrap();
    assert_eq!(migrated.name, "Old project");
    assert_eq!(migrated.format.ratio, AspectRatio::Square1x1);
    assert_eq!(migrated.version, 2);
}

#[test]
fn a_document_from_a_newer_version_is_refused() {
    let future = format!(
        r#"{{"version":{},"id":"p1","name":"x"}}"#,
        SCHEMA_VERSION + 1
    );
    assert!(matches!(
        ProjectJson::new().decode(&future),
        Err(ProjectJsonError::NewerVersion(2))
    ));
}

#[test]
fn a_document_below_version_1_is_refused() {
    for v in [0i64, -1, i64::MIN] {
        let document = format!(r#"{{"version":{v},"id":"p1","name":"x"}}"#);
        assert!(
            matches!(
                ProjectJson::new().decode(&document),
                Err(ProjectJsonError::UnknownVersion(found)) if found == v
            ),
            "version {v}"
        );
    }
}

#[test]
fn a_migrating_schema_refuses_version_0_too() {
    let migrating = ProjectJson::with_migrations(vec![rename_title]);
    assert!(matches!(
        migrating.decode(r#"{"version":0,"id":"p1","name":"x"}"#),
        Err(ProjectJsonError::UnknownVersion(0))
    ));
}

#[test]
fn duration_is_where_the_last_clip_ends() {
    assert_eq!(lisbon().duration_us(), 9_200_000);
    assert_eq!(Project::new("empty", "Empty").duration_us(), 0);
}
