//! The mobile `VoiceCleanupTest`: AI voice cleanup (#39).

use std::sync::Arc;

use clipra_model::*;

fn clip(id: &str, media: &str, r#type: ClipType) -> Clip {
    Clip {
        source: Some(MediaRef::new(media, 0, 1_000_000)),
        ..Clip::new(id, r#type, 0, 1_000_000)
    }
}

fn asset(id: &str, uri: &str, kind: MediaKind, has_audio: bool) -> MediaAsset {
    MediaAsset {
        has_audio,
        ..MediaAsset::new(id, uri, kind)
    }
}

fn project() -> Project {
    Project {
        media: vec![
            asset("talk", "content://1", MediaKind::Video, true),
            asset("silent", "content://2", MediaKind::Video, false),
            asset("song", "content://3", MediaKind::Audio, true),
        ],
        layers: vec![
            Layer {
                clips: vec![
                    Arc::new(clip("a", "talk", ClipType::Video)),
                    Arc::new(clip("b", "silent", ClipType::Video)),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(clip("c", "song", ClipType::Audio))],
                ..Layer::new("L2")
            },
            Layer {
                locked: true,
                clips: vec![Arc::new(clip("d", "talk", ClipType::Video))],
                ..Layer::new("L3")
            },
        ],
        ..Project::new("p", "p")
    }
}

fn cleanup(strength: f32) -> VoiceCleanup {
    VoiceCleanup {
        strength,
        ..VoiceCleanup::default()
    }
}

#[test]
fn strength_stays_between_zero_and_one() {
    let edited = SetAudio::new(
        "a",
        AudioSettings {
            voice_cleanup: Some(cleanup(1.6)),
            ..AudioSettings::default()
        },
    )
    .apply(&project())
    .unwrap();
    let audio = &edited.find_clip("a").unwrap().1.audio;
    assert_eq!(1.0, audio.voice_cleanup.unwrap().strength);
}

#[test]
fn lower_strengths_mix_back_more_of_the_recording() {
    assert_eq!(0.0, cleanup(1.0).noisy_share());
    assert_eq!(1.0, cleanup(0.0).noisy_share());
    // 70%: noise is held 28 dB down.
    assert!((0.0398 - cleanup(0.7).noisy_share()).abs() <= 0.0001);
    assert_eq!(70, cleanup(0.7).percent());
}

#[test]
fn apply_to_all_reaches_every_video_with_sound_on_unlocked_layers() {
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::RnNoise,
        strength: 0.5,
    };
    let edited = ApplyVoiceCleanupToAll::new(Some(cleanup))
        .apply(&project())
        .unwrap();
    let of = |p: &Project, id: &str| p.find_clip(id).unwrap().1.audio.voice_cleanup;
    assert_eq!(Some(cleanup), of(&edited, "a"));
    assert_eq!(None, of(&edited, "b"));
    assert_eq!(None, of(&edited, "c"));
    assert_eq!(None, of(&edited, "d"));
    let off = ApplyVoiceCleanupToAll::new(None).apply(&edited).unwrap();
    assert_eq!(None, of(&off, "a"));
}
