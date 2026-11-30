//! Keyframes (#21), from the mobile `KeyframesTest`: interpolation. Its other tests drive
//! `ToggleKeyframe`, `SetTransform`, `SetBlend`, `MoveKeyframe`, `SetKeyframeEasing`, `SetMask`,
//! `SplitClip` and `TrimClip` and are ported with the edit commands.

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
