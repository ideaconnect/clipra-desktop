//! The mobile `KeyframesTest` (#21): interpolation, and `ToggleKeyframe`, `SetTransform`,
//! `SetBlend`, `MoveKeyframe`, `SetKeyframeEasing`, `SetMask`, `SplitClip` and `TrimClip` on
//! keyframed clips.

use std::sync::Arc;

use clipra_model::keyframes::Keyframes;
use clipra_model::*;

fn near(expected: f32, actual: f32) -> bool {
    (expected - actual).abs() <= 1e-6
}

#[test]
fn values_move_between_keyframes_and_hold_outside() {
    let keyed = Keyframed::with_keyframes(
        0.0f32,
        vec![
            Keyframe::with_easing(1_000_000, 0.0, Easing::Linear),
            Keyframe::new(3_000_000, 1.0),
        ],
    );
    assert_eq!(0.0, keyed.at(0, Keyframes::opacity));
    assert!(near(0.5, keyed.at(2_000_000, Keyframes::opacity)));
    assert!(near(0.25, keyed.at(1_500_000, Keyframes::opacity)));
    assert_eq!(1.0, keyed.at(5_000_000, Keyframes::opacity));

    // Ease in-out: slow at the ends, the same in the middle.
    let eased = Keyframed::with_keyframes(
        keyed.value,
        keyed
            .keyframes
            .iter()
            .map(|k| Keyframe {
                easing: Easing::EaseInOut,
                ..k.clone()
            })
            .collect(),
    );
    assert!(near(0.5, eased.at(2_000_000, Keyframes::opacity)));
    assert!(near(0.15625, eased.at(1_500_000, Keyframes::opacity)));

    // Without keyframes, the plain value.
    assert_eq!(
        0.7,
        Keyframed::new(0.7f32).at(2_000_000, Keyframes::opacity)
    );
}

// Not in the mobile tests, which check these through the edit commands.

fn opacity_keyed() -> Keyframed<f32> {
    Keyframed::with_keyframes(
        1.0,
        vec![
            Keyframe::new(0, 0.0),
            Keyframe::with_easing(1_000_000, 1.0, Easing::Linear),
        ],
    )
}

#[test]
fn a_keyframe_counts_as_at_a_time_within_a_frame() {
    let keyed = opacity_keyed();
    assert_eq!(1_000_000, keyed.keyframe_at(1_015_000).unwrap().time_us);
    assert!(keyed.keyframe_at(1_030_000).is_none());
    // Setting the value there changes that keyframe and keeps its easing.
    let set = keyed.set(1_010_000, 0.5);
    assert_eq!(2, set.keyframes.len());
    assert_eq!(
        Keyframe::with_easing(1_000_000, 0.5, Easing::Linear),
        set.keyframes[1]
    );
    // Elsewhere it adds one, in time order.
    let added = keyed.set(500_000, 0.2);
    assert_eq!(
        vec![0, 500_000, 1_000_000],
        added
            .keyframes
            .iter()
            .map(|k| k.time_us)
            .collect::<Vec<_>>()
    );
    // Without keyframes it sets the plain value.
    assert_eq!(Keyframed::new(0.3), Keyframed::new(1.0).set(500_000, 0.3));
}

#[test]
fn keyframes_go_move_and_shift() {
    let keyed = opacity_keyed();
    let one = keyed.without_keyframe(0);
    assert_eq!(1, one.keyframes.len());
    // The last one leaves its value as the plain value.
    assert_eq!(Keyframed::new(1.0), one.without_keyframe(1_000_000));
    // Moving onto another keyframe takes its place.
    let moved = keyed.moved_keyframe(0, 1_010_000);
    assert_eq!(vec![Keyframe::new(1_010_000, 0.0)], moved.keyframes);
    let shifted = keyed.shifted(-250_000);
    assert_eq!(
        vec![-250_000, 750_000],
        shifted
            .keyframes
            .iter()
            .map(|k| k.time_us)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_clip_draws_with_its_keyframes() {
    let mut clip = Clip::new("c", ClipType::Video, 2_000_000, 4_000_000);
    clip.transform = Keyframed::with_keyframes(
        Transform::default(),
        vec![
            Keyframe::with_easing(0, Transform::default(), Easing::Linear),
            Keyframe::new(
                3_000_000,
                Transform {
                    x: 0.4,
                    scale: 2.0,
                    flip_horizontal: true,
                    ..Transform::default()
                },
            ),
        ],
    );
    clip.opacity = opacity_keyed();
    let oval = Mask {
        shape: MaskShape::Oval,
        x: 0.2,
        ..Mask::default()
    };
    clip.mask = Some(oval.clone());
    clip.mask_keyframes = vec![
        Keyframe::with_easing(0, oval.clone(), Easing::Linear),
        Keyframe::new(4_000_000, Mask { x: 0.8, ..oval }),
    ];
    let halfway = clip.transform_at(1_500_000);
    assert!(near(0.2, halfway.x));
    assert!(near(1.5, halfway.scale));
    // What isn't interpolated comes from the earlier keyframe.
    assert!(!halfway.flip_horizontal);
    assert!(near(0.5, clip.opacity_at(500_000)));
    assert!(near(0.5, clip.mask_at(2_000_000).unwrap().x));
    assert_eq!(
        vec![0, 1_000_000, 3_000_000, 4_000_000],
        clip.keyframe_times()
    );
    clip.mask = None;
    assert_eq!(None, clip.mask_at(2_000_000));
}

fn project() -> Project {
    Project {
        media: vec![MediaAsset {
            duration_us: 10_000_000,
            ..MediaAsset::new("v", "content://v", MediaKind::Video)
        }],
        layers: vec![Layer {
            clips: vec![Arc::new(Clip {
                source: Some(MediaRef::new("v", 0, 4_000_000)),
                ..Clip::new("c", ClipType::Video, 2_000_000, 4_000_000)
            })],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Keyframes")
    }
}

fn c(project: &Project) -> &Clip {
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .find(|c| c.id == "c" || c.start_us == 2_000_000)
        .unwrap()
}

fn at_x(x: f32) -> Transform {
    Transform {
        x,
        ..Transform::default()
    }
}

fn near_within(expected: f32, actual: f32, delta: f32) -> bool {
    (expected - actual).abs() <= delta
}

/// x from 0 at the clip's start to 0.5 at 3 s into it (5 s on the timeline).
fn animated() -> Project {
    let edited = ToggleKeyframe::new("c", 2_000_000, KeyframeTarget::Transform)
        .apply(&project())
        .unwrap();
    SetTransform::new("c", at_x(0.5))
        .at(5_000_000)
        .apply(&edited)
        .unwrap()
}

#[test]
fn the_button_keys_the_clip_at_the_playhead_and_deletes_the_keyframe_there() {
    // At 3 s on the timeline (1 s into the clip): the clip's current place and opacity.
    let mut edited = ToggleKeyframe::new("c", 3_000_000, KeyframeTarget::Transform)
        .apply(&project())
        .unwrap();
    assert_eq!(vec![1_000_000], c(&edited).keyframe_times());

    // Moving the clip at 5 s keys it there and animates between the two.
    edited = SetTransform::new(
        "c",
        Transform {
            x: 0.4,
            scale: 2.0,
            ..Transform::default()
        },
    )
    .at(5_000_000)
    .apply(&edited)
    .unwrap();
    edited = SetBlend::new("c", c(&edited).blend, 0.2)
        .at(5_000_000)
        .apply(&edited)
        .unwrap();
    let animated = c(&edited);
    assert_eq!(vec![1_000_000, 3_000_000], animated.keyframe_times());
    assert_eq!(0.0, animated.transform_at(1_000_000).x);
    assert_eq!(0.4, animated.transform_at(3_000_000).x);
    assert!(near(0.2, animated.transform_at(2_000_000).x));
    assert!(near(1.5, animated.transform_at(2_000_000).scale));
    assert!(near(0.6, animated.opacity_at(2_000_000)));

    // Deleting the first leaves the second; deleting that one keeps its values.
    edited = ToggleKeyframe::new("c", 3_000_000, KeyframeTarget::Transform)
        .apply(&edited)
        .unwrap();
    edited = ToggleKeyframe::new("c", 5_000_000, KeyframeTarget::Transform)
        .apply(&edited)
        .unwrap();
    assert!(c(&edited).keyframe_times().is_empty());
    assert_eq!(0.4, c(&edited).transform.value.x);
    assert_eq!(0.2, c(&edited).opacity.value);
}

#[test]
fn without_keyframes_an_edit_sets_the_plain_value() {
    let edited = SetTransform::new("c", at_x(0.3))
        .at(3_000_000)
        .apply(&project())
        .unwrap();
    assert_eq!(0.3, c(&edited).transform.value.x);
    assert!(c(&edited).keyframe_times().is_empty());
}

#[test]
fn keyframes_move_and_change_their_easing() {
    let mut edited = animated();
    edited = MoveKeyframe::new("c", 3_000_000, 2_000_000)
        .apply(&edited)
        .unwrap();
    assert_eq!(vec![0, 2_000_000], c(&edited).keyframe_times());
    // Kept within the clip.
    edited = MoveKeyframe::new("c", 2_000_000, 9_000_000)
        .apply(&edited)
        .unwrap();
    assert_eq!(vec![0, 4_000_000], c(&edited).keyframe_times());

    edited = SetKeyframeEasing::new("c", 0, Easing::Linear)
        .apply(&edited)
        .unwrap();
    assert_eq!(Easing::Linear, c(&edited).transform.keyframes[0].easing);
    assert!(near(0.25, c(&edited).transform_at(2_000_000).x));
}

#[test]
fn a_sound_has_no_keyframe_times() {
    let video = Clip {
        mask_keyframes: vec![Keyframe::new(
            1_000_000,
            Mask {
                shape: MaskShape::Oval,
                ..Mask::default()
            },
        )],
        ..c(&animated()).clone()
    };
    assert_eq!(vec![0, 1_000_000, 3_000_000], video.keyframe_times());
    // A sound detached up to v1.1.0 still holds its video's keyframes.
    let sound = Clip {
        r#type: ClipType::Audio,
        ..video.clone()
    };
    assert!(sound.keyframe_times().is_empty());
    // Not in the mobile test: every other type keeps its times.
    for r#type in [
        ClipType::Photo,
        ClipType::TextCard,
        ClipType::Text,
        ClipType::Caption,
        ClipType::Adjustment,
    ] {
        let other = Clip {
            r#type,
            ..video.clone()
        };
        assert_eq!(video.keyframe_times(), other.keyframe_times(), "{type:?}");
    }
}

#[test]
fn a_mask_has_its_own_keyframes() {
    let oval = Mask {
        shape: MaskShape::Oval,
        x: 0.2,
        ..Mask::default()
    };
    let mut edited = SetMask::new("c", Some(oval.clone()))
        .apply(&project())
        .unwrap();
    edited = ToggleKeyframe::new("c", 2_000_000, KeyframeTarget::Mask)
        .apply(&edited)
        .unwrap();
    edited = SetMask::new("c", Some(Mask { x: 0.8, ..oval }))
        .at(6_000_000)
        .apply(&edited)
        .unwrap();
    let masked = c(&edited);
    assert_eq!(
        vec![0, 4_000_000],
        masked
            .mask_keyframes
            .iter()
            .map(|k| k.time_us)
            .collect::<Vec<_>>()
    );
    assert!(near(0.5, masked.mask_at(2_000_000).unwrap().x));
    // The transform is not animated by the mask's keyframes.
    assert!(masked.transform.keyframes.is_empty());
    // Without a mask there is nothing to key.
    assert!(
        ToggleKeyframe::new("c", 3_000_000, KeyframeTarget::Mask)
            .apply(&project())
            .is_err()
    );
    // Taking the mask away takes its keyframes.
    let unmasked = SetMask::new("c", None).apply(&edited).unwrap();
    assert!(c(&unmasked).mask_keyframes.is_empty());
    assert!(c(&unmasked).mask.is_none());
}

#[test]
fn split_and_trim_keep_the_animation_on_the_timeline() {
    let edited = animated();
    let before: Vec<(i64, f32)> = (2_000_000..=6_000_000)
        .step_by(250_000)
        .map(|timeline| (timeline, c(&edited).transform_at(timeline - 2_000_000).x))
        .collect();
    // Split at 4 s: each part moves exactly as the whole did.
    let split = SplitClip::new("c", 4_000_000)
        .ids(|| "r".to_string())
        .apply(&edited)
        .unwrap();
    let parts = &split.layers[0].clips;
    for &(timeline, x) in &before {
        let part = parts
            .iter()
            .find(|p| (p.start_us..=p.end_us()).contains(&timeline))
            .unwrap();
        let actual = part.transform_at(timeline - part.start_us).x;
        assert!(near_within(x, actual, 1e-5), "at {timeline}");
    }
    // Trim the start to 3 s: the same.
    let trimmed = TrimClip::new("c", Edge::Start, 3_000_000)
        .apply(&edited)
        .unwrap();
    assert_eq!(1, trimmed.layers[0].clips.len());
    let trimmed = &trimmed.layers[0].clips[0];
    for &(timeline, x) in before.iter().filter(|(t, _)| *t >= 3_000_000) {
        let actual = trimmed.transform_at(timeline - trimmed.start_us).x;
        assert!(near_within(x, actual, 1e-5), "at {timeline}");
    }
}

#[test]
fn outside_the_clip_there_is_no_keyframe_button() {
    assert!(
        ToggleKeyframe::new("c", 7_000_000, KeyframeTarget::Transform)
            .apply(&project())
            .is_err()
    );
}
