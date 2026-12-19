//! The mobile `AnimationsTest`: animations (#33), what clips and text do at each moment, and
//! `SetAnimation` and `SplitClip` on animated clips.

use std::sync::Arc;

use clipra_model::animations::{Animations, Motion, TextMotion};
use clipra_model::{
    Animation, Clip, ClipType, EditCommand, Layer, MediaRef, Project, SetAnimation, SplitClip,
    Transform,
};

const SEC: i64 = 1_000_000;

fn base() -> Transform {
    Transform {
        x: 0.1,
        scale: 1.2,
        ..Transform::default()
    }
}

fn animation(enter: Option<&str>, exit: Option<&str>, r#loop: Option<&str>) -> Animation {
    Animation {
        enter: enter.map(str::to_string),
        exit: exit.map(str::to_string),
        r#loop: r#loop.map(str::to_string),
        ..Animation::default()
    }
}

fn motion(animation: &Animation, offset: i64) -> Motion {
    motion_in(animation, offset, 3 * SEC)
}

fn motion_in(animation: &Animation, offset: i64, duration: i64) -> Motion {
    Animations::motion(Some(animation), base(), offset, duration)
}

fn assert_close(expected: f32, actual: f32, delta: f32) {
    assert!(
        (expected - actual).abs() <= delta,
        "expected {expected}, got {actual} (delta {delta})"
    );
}

#[test]
fn clips_come_in_and_go_out() {
    let zoom = animation(Some("zoom_in"), Some("slide_down"), None);
    // In: small and clear at the start, the clip's own place once 0.6 s have passed.
    assert_close(0.0, motion(&zoom, 0).opacity, 0.0);
    assert_close(1.2 * 0.6, motion(&zoom, 0).transform.scale, 1e-5);
    let still = Motion {
        transform: base(),
        opacity: 1.0,
    };
    assert_eq!(still, motion(&zoom, 600_000));
    assert_eq!(still, motion(&zoom, 1_500_000));
    // Out: sliding down over the last 0.6 s.
    assert!(motion(&zoom, 2_900_000).transform.y > 0.3);
    assert_close(0.1, motion(&zoom, 2_900_000).transform.x, 0.0);

    let fade_in = animation(Some("fade"), None, None);
    assert_close(0.5, motion(&fade_in, 300_000).opacity, 1e-5);
    let fade_out = animation(None, Some("fade"), None);
    assert_close(0.5, motion(&fade_out, 2_700_000).opacity, 1e-5);
    let spin = motion(&animation(Some("spin"), None, None), 0).transform;
    assert_close(-180.0, spin.rotation, 0.0);
    assert!(
        motion(&animation(Some("slide_up"), None, None), 0)
            .transform
            .y
            > 0.5
    );
    assert!(
        motion(&animation(None, Some("zoom_out"), None), 3 * SEC)
            .transform
            .scale
            < 1.0
    );
}

#[test]
fn a_short_clip_animates_in_half_its_length() {
    assert_eq!(500_000, Animations::length_us(1_000_000));
    assert_eq!(600_000, Animations::length_us(10 * SEC));
    let fade = animation(Some("fade"), Some("fade"), None);
    assert_close(0.5, motion_in(&fade, 250_000, 1_000_000).opacity, 1e-5);
    assert_close(0.5, motion_in(&fade, 750_000, 1_000_000).opacity, 1e-5);
}

#[test]
fn loops_keep_going() {
    let burns = animation(None, None, Some("ken_burns"));
    assert_eq!(base(), motion(&burns, 0).transform);
    assert_close(1.2 * 1.12, motion(&burns, 3 * SEC).transform.scale, 1e-5);
    let pulse = animation(None, None, Some("pulse"));
    let scales: Vec<f32> = (0..=30)
        .map(|i| motion(&pulse, i * 100_000).transform.scale)
        .collect();
    let max = scales.iter().copied().fold(f32::MIN, f32::max);
    let min = scales.iter().copied().fold(f32::MAX, f32::min);
    assert!(max > 1.2 * 1.03 && min < 1.2 * 0.97);
    let shake = animation(None, None, Some("shake"));
    let xs: Vec<f32> = (0..=30)
        .map(|i| motion(&shake, i * 33_333).transform.x)
        .collect();
    let max = xs.iter().copied().fold(f32::MIN, f32::max);
    let min = xs.iter().copied().fold(f32::MAX, f32::min);
    assert!(max - min > 0.015);
    // Fully opaque throughout.
    assert_close(1.0, motion(&shake, 1_234_567).opacity, 0.0);
}

#[test]
fn text_moves_only_while_it_animates() {
    let typed = animation(Some("typewriter"), Some("fade"), None);
    assert_eq!(
        Some(TextMotion::new("typewriter", 0.5, false)),
        Animations::text_motion(Some(&typed), 300_000, 3 * SEC),
    );
    assert_eq!(
        None,
        Animations::text_motion(Some(&typed), 1_500_000, 3 * SEC)
    );
    assert_eq!(
        Some(TextMotion::new("fade", 0.5, true)),
        Animations::text_motion(Some(&typed), 2_700_000, 3 * SEC),
    );
    assert_eq!(None, Animations::text_motion(None, 0, 3 * SEC));
    assert_close(1.0, Animations::back_out(1.0), 1e-5);
    assert_close(1.0, Animations::bounce_out(1.0), 1e-5);
    assert!((0..=20).any(|i| Animations::back_out(i as f32 / 20.0) > 1.0));
}

#[test]
fn clips_are_animated_and_split_keeps_each_end() {
    let media_clip = |id: &str, r#type: ClipType, duration: i64| Clip {
        source: Some(MediaRef::new(id, 0, duration)),
        ..Clip::new(id, r#type, 0, duration)
    };
    let project = Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(media_clip("v", ClipType::Video, 4 * SEC))],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(media_clip("m", ClipType::Audio, SEC))],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "Animations")
    };
    let all = animation(Some("zoom_in"), Some("fade"), Some("pulse"));
    let animated = SetAnimation::new("v", Some(all.clone()))
        .apply(&project)
        .unwrap();
    assert_eq!(
        Some(&all),
        animated.find_clip("v").unwrap().1.animation.as_ref()
    );
    let cleared = SetAnimation::new("v", Some(Animation::default()))
        .apply(&animated)
        .unwrap();
    assert_eq!(None, cleared.find_clip("v").unwrap().1.animation);
    assert!(SetAnimation::new("m", Some(all)).apply(&project).is_err());

    // The way in stays at the start, the way out at the end; both keep the loop.
    let split = SplitClip::new("v", 2 * SEC)
        .ids(|| "v2".to_string())
        .apply(&animated)
        .unwrap();
    assert_eq!(
        Some(animation(Some("zoom_in"), None, Some("pulse"))),
        split.find_clip("v").unwrap().1.animation
    );
    assert_eq!(
        Some(animation(None, Some("fade"), Some("pulse"))),
        split.find_clip("v2").unwrap().1.animation
    );
}

/// In and Out last as long as they are set to, at most half the clip when it goes both ways and
/// at most the whole clip when it goes one way; unset, they last the default 0.6 s. Mobile does
/// the same since ideaconnect/clipra#332.
#[test]
fn in_and_out_last_as_long_as_they_are_set_to() {
    let fade = Animation {
        enter_us: Some(2 * SEC),
        exit_us: Some(SEC),
        ..animation(Some("fade"), Some("fade"), None)
    };
    assert_eq!(2 * SEC, Animations::enter_length_us(&fade, 10 * SEC));
    assert_eq!(SEC, Animations::exit_length_us(&fade, 10 * SEC));
    // Halfway through a 2 s fade in, and through a 1 s fade out.
    assert_close(0.5, motion_in(&fade, SEC, 10 * SEC).opacity, 1e-5);
    assert_close(1.0, motion_in(&fade, 2 * SEC, 10 * SEC).opacity, 1e-5);
    assert_close(1.0, motion_in(&fade, 9 * SEC, 10 * SEC).opacity, 1e-5);
    assert_close(0.5, motion_in(&fade, 9_500_000, 10 * SEC).opacity, 1e-5);
    // Going both ways, each is at most half the clip.
    assert_eq!(1_500_000, Animations::enter_length_us(&fade, 3 * SEC));
    // Going one way, In can take the whole clip.
    let slow_in = Animation {
        enter_us: Some(5 * SEC),
        ..animation(Some("fade"), None, None)
    };
    assert_eq!(4 * SEC, Animations::enter_length_us(&slow_in, 4 * SEC));
    assert_close(0.5, motion_in(&slow_in, 2 * SEC, 4 * SEC).opacity, 1e-5);
    // Unset is mobile's length; set, at least 0.1 s.
    let plain = animation(Some("fade"), Some("fade"), None);
    assert_eq!(600_000, Animations::enter_length_us(&plain, 10 * SEC));
    assert_eq!(500_000, Animations::exit_length_us(&plain, SEC));
    let blink = Animation {
        exit_us: Some(10_000),
        ..plain.clone()
    };
    assert_eq!(100_000, Animations::exit_length_us(&blink, 10 * SEC));
    // Text moves over the length set too.
    let typed = Animation {
        enter_us: Some(2 * SEC),
        ..animation(Some("typewriter"), Some("fade"), None)
    };
    assert_eq!(
        Some(TextMotion::new("typewriter", 0.5, false)),
        Animations::text_motion(Some(&typed), SEC, 10 * SEC),
    );
    assert_eq!(
        Some(TextMotion::new("fade", 0.5, true)),
        Animations::text_motion(Some(&typed), 9_700_000, 10 * SEC),
    );
}

#[test]
fn a_length_is_kept_to_what_the_clip_has_room_for() {
    let fade = animation(Some("fade"), Some("fade"), None);
    let longer = Animations::with_length(&fade, false, 3 * SEC, 10 * SEC);
    assert_eq!(Some(3 * SEC), longer.enter_us);
    assert_eq!(None, longer.exit_us);
    let too_long = Animations::with_length(&fade, true, 8 * SEC, 10 * SEC);
    assert_eq!(Some(5 * SEC), too_long.exit_us);
    let too_short = Animations::with_length(&fade, true, 0, 10 * SEC);
    assert_eq!(Some(100_000), too_short.exit_us);
}

/// The lengths are written only when set, as on mobile since ideaconnect/clipra#332, so a
/// project without them reads and writes as it did.
#[test]
fn lengths_are_saved_only_when_set() {
    let plain = animation(Some("fade"), None, None);
    let json = serde_json::to_value(&plain).unwrap();
    assert_eq!(json, serde_json::json!({ "enter": "fade" }));
    let set = Animation {
        enter_us: Some(1_500_000),
        ..plain
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "enter": "fade", "enterUs": 1_500_000 })
    );
    assert_eq!(set, serde_json::from_value::<Animation>(json).unwrap());
}

/// A split part keeps the length of the end it keeps.
#[test]
fn a_split_keeps_each_ends_length() {
    let clip = Clip {
        source: Some(MediaRef::new("v", 0, 4 * SEC)),
        animation: Some(Animation {
            enter_us: Some(SEC),
            exit_us: Some(2 * SEC),
            ..animation(Some("fade"), Some("zoom_out"), None)
        }),
        ..Clip::new("v", ClipType::Video, 0, 4 * SEC)
    };
    let project = Project {
        layers: vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Lengths")
    };
    let split = SplitClip::new("v", 2 * SEC)
        .ids(|| "v2".to_string())
        .apply(&project)
        .unwrap();
    assert_eq!(
        Some(Animation {
            enter_us: Some(SEC),
            ..animation(Some("fade"), None, None)
        }),
        split.find_clip("v").unwrap().1.animation
    );
    assert_eq!(
        Some(Animation {
            exit_us: Some(2 * SEC),
            ..animation(None, Some("zoom_out"), None)
        }),
        split.find_clip("v2").unwrap().1.animation
    );
}
