//! Animations (#33): what clips and text do at each moment. Ported from the mobile
//! `AnimationsTest`; its edit test (`clipsAreAnimatedAndSplitKeepsEachEnd`) comes with the edit
//! commands.

use clipra_model::Animation;
use clipra_model::Transform;
use clipra_model::animations::{Animations, Motion, TextMotion};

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
