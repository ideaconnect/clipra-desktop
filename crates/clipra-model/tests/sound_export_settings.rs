//! The mobile `SoundExportSettingsTest`: the sound file's settings (#326), which the phone stores
//! under the same names.

use std::collections::BTreeSet;

use clipra_model::export::*;
use clipra_model::*;
use serde_json::{Value, json};

fn read(block: Value) -> ExportSettings {
    let mut document: Value =
        serde_json::from_str(&ProjectJson::new().encode(&Project::new("p", "p"))).unwrap();
    document["exportSettings"] = block;
    let project = ProjectJson::new().decode(&document.to_string()).unwrap();
    project.export_settings.unwrap()
}

fn write(settings: ExportSettings) -> Value {
    let project = Project {
        export_settings: Some(settings),
        ..Project::new("p", "p")
    };
    let document: Value = serde_json::from_str(&ProjectJson::new().encode(&project)).unwrap();
    document["exportSettings"].clone()
}

#[test]
fn a_sound_is_wav_at_48_kilohertz_unless_chosen_otherwise() {
    assert_eq!(ExportSettings::default().sound_format, SoundFormat::Wav);
    assert_eq!(ExportSettings::default().sound_rate, 48_000);
}

/// Sample rate × 4 bytes × duration: 42 s are 8.1 MB at 48 kHz and 7.4 MB at 44.1 kHz.
#[test]
fn the_estimate_is_the_size_of_the_samples() {
    let at = |sound_rate| ExportSettings {
        sound_rate,
        ..ExportSettings::default()
    };
    let megabytes = |rate| at(rate).estimated_sound_megabytes(42_000_000);
    assert!((megabytes(48_000) - 8.064).abs() < 1e-9);
    assert_eq!(format_estimate(megabytes(48_000), '.'), "~8.1");
    assert!((megabytes(44_100) - 7.4088).abs() < 1e-9);
    assert!((at(48_000).sound_mbps() - 1.536).abs() < 1e-9);
}

#[test]
fn a_project_from_before_reads_with_the_defaults() {
    let settings = read(json!({"resolution": "UHD", "codec": "HEVC", "captions": "Off"}));
    assert_eq!(settings.sound_format, SoundFormat::Wav);
    assert_eq!(settings.sound_rate, 48_000);
    assert_eq!(settings.codec, VideoCodec::Hevc);
}

/// A project that asks for MP3, or for a rate this version doesn't offer, opens and keeps what it
/// says. Only the export falls back.
#[test]
fn what_cant_be_written_yet_is_kept_and_exports_as_wav() {
    let mp3 = read(json!({"soundFormat": "Mp3", "soundRate": 96_000}));
    assert_eq!(mp3.sound_format, SoundFormat::Mp3);
    assert_eq!(mp3.sound_rate, 96_000);
    let written = write(mp3.clone());
    assert_eq!(written["soundFormat"], "Mp3");
    assert_eq!(written["soundRate"], 96_000);

    let exported = mp3.with_writable_sound();
    assert_eq!(exported.sound_format, SoundFormat::Wav);
    assert_eq!(exported.sound_rate, 48_000);
    // What can be written stays as chosen, and so does everything else.
    let chosen = ExportSettings {
        quality: ExportQuality::High,
        sound_rate: 44_100,
        ..ExportSettings::default()
    };
    assert_eq!(chosen.with_writable_sound(), chosen);
}

/// Next to a sound file only the project is saved, whatever a video export had chosen.
#[test]
fn only_the_project_is_saved_next_to_a_sound() {
    let mut music = MediaAsset::new("music", "content://1", MediaKind::Audio);
    music.has_audio = true;
    let sound = Clip {
        source: Some(MediaRef::new("music", 0, 1_000_000)),
        ..Clip::new("a", ClipType::Audio, 0, 1_000_000)
    };
    let caption = Clip {
        caption: Some(CaptionSpec::new(vec![Word::new("Lisbon", 0, 1_000_000)])),
        ..Clip::new("c", ClipType::Caption, 0, 1_000_000)
    };
    let project = Project {
        media: vec![music],
        layers: vec![
            Layer {
                clips: shared([sound]),
                ..Layer::new("L1")
            },
            Layer {
                hidden: true,
                clips: shared([caption]),
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "p")
    };
    let separate = ExportSettings {
        captions: CaptionMode::Srt,
        ..ExportSettings::default()
    };
    let everything = ExportSettings {
        extras: [
            ExportExtra::Captions,
            ExportExtra::Audio,
            ExportExtra::Cover,
            ExportExtra::Project,
        ]
        .into(),
        ..separate.clone()
    };
    assert_eq!(
        everything.saved_extras(&project),
        BTreeSet::from([ExportExtra::Project])
    );
    assert_eq!(separate.saved_extras(&project), BTreeSet::new());
}
