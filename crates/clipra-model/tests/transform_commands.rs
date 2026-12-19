//! The mobile `TransformCommandsTest`: where a clip sits (#19), how it blends (#20) and its sound
//! (#36).

use std::sync::Arc;

use clipra_model::*;

fn clip() -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 0, 1_000_000)),
        opacity: Keyframed::with_keyframes(1.0, vec![Keyframe::new(0, 0.5)]),
        ..Clip::new("c", ClipType::Video, 0, 1_000_000)
    }
}

fn project() -> Project {
    Project {
        layers: vec![Layer {
            clips: vec![Arc::new(clip())],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "p")
    }
}

#[test]
fn set_transform_replaces_the_value() {
    let transform = Transform {
        x: 0.1,
        scale: 0.5,
        rotation: 45.0,
        flip_horizontal: true,
        ..Transform::default()
    };
    let edited = SetTransform::new("c", transform).apply(&project()).unwrap();
    assert_eq!(transform, edited.find_clip("c").unwrap().1.transform.value);
}

#[test]
fn set_blend_keeps_keyframes_and_clamps_opacity() {
    let edited = SetBlend::new("c", BlendMode::Screen, 1.4)
        .apply(&project())
        .unwrap();
    let result = edited.find_clip("c").unwrap().1;
    assert_eq!(BlendMode::Screen, result.blend);
    assert_eq!(1.0, result.opacity.value);
    assert_eq!(1, result.opacity.keyframes.len());
}

#[test]
fn locked_layers_refuse() {
    let mut locked = project();
    locked.layers[0].locked = true;
    let error = SetTransform::new(
        "c",
        Transform {
            scale: 2.0,
            ..Transform::default()
        },
    )
    .apply(&locked)
    .unwrap_err();
    assert_eq!(Reason::LayerLocked, error.reason);
    assert!(
        SetBlend::new("c", BlendMode::Multiply, 0.5)
            .apply(&locked)
            .is_err()
    );
}

#[test]
fn unknown_clips_refuse() {
    let error = SetTransform::new("nope", Transform::default())
        .apply(&project())
        .unwrap_err();
    assert_eq!(Reason::ClipNotFound, error.reason);
}

#[test]
fn audio_stays_within_the_clip() {
    let loud = SetAudio::new(
        "c",
        AudioSettings {
            volume: 3.0,
            fade_in_us: 5_000_000,
            fade_out_us: 200_000,
            ..AudioSettings::default()
        },
    )
    .apply(&project())
    .unwrap();
    let audio = &loud.find_clip("c").unwrap().1.audio;
    assert_eq!(2.0, audio.volume);
    assert_eq!(1_000_000, audio.fade_in_us);
    assert_eq!(200_000, audio.fade_out_us);
}
