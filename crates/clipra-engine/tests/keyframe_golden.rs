//! Keyframes on the GPU (#21), ported from the mobile `KeyframeGoldenTest`: a keyframed clip
//! renders, at any moment, exactly as a still clip holding the interpolated values, and the same
//! at preview size as at export size. Preview and export draw with this one compositor, so
//! keyframed values move identically in both.

mod common;

use clipra_engine::render::{RenderClip, RenderLayer, RenderTimeline};
use clipra_model::{Easing, Keyframe, Keyframed, Keyframes, Transform};
use common::*;

/// From the left, small and upright, to the right, full size and turned.
fn transforms() -> Vec<Keyframe<Transform>> {
    vec![
        Keyframe::with_easing(
            0,
            Transform {
                x: -0.25,
                scale: 0.5,
                ..Default::default()
            },
            Easing::EaseInOut,
        ),
        Keyframe::with_easing(
            1_000_000,
            Transform {
                x: 0.25,
                y: 0.1,
                scale: 1.0,
                rotation: 90.0,
                ..Default::default()
            },
            Easing::Linear,
        ),
    ]
}

/// Fading in.
fn opacities() -> Vec<Keyframe<f32>> {
    vec![
        Keyframe::with_easing(0, 0.4, Easing::Linear),
        Keyframe::new(1_000_000, 1.0),
    ]
}

/// One clip over black, from 0 to 1 s.
fn single(transform: Transform, opacity: f32, width: i32, height: i32) -> RenderTimeline {
    let clip = RenderClip {
        transform,
        opacity,
        ..still("clip", 0, 1_000_000, &scenes::quadrants())
    };
    timeline(width, height, 1_000_000, vec![RenderLayer::new(vec![clip])])
}

fn keyframed(width: i32, height: i32) -> RenderTimeline {
    let mut timeline = single(Transform::default(), 1.0, width, height);
    let clip = &mut timeline.layers[0].clips[0];
    clip.transform_keyframes = transforms();
    clip.opacity_keyframes = opacities();
    timeline
}

#[test]
fn each_frame_is_the_interpolated_clip() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    // The clip's last frame is just before its end.
    for time in [0, 250_000, 500_000, 800_000, 999_000] {
        let animated = offscreen.render(&keyframed(540, 960), time);
        let still = offscreen.render(
            &single(
                Keyframed::with_keyframes(Transform::default(), transforms())
                    .at(time, Keyframes::transform),
                Keyframed::with_keyframes(1.0, opacities()).at(time, Keyframes::opacity),
                540,
                960,
            ),
            time,
        );
        assert_similar(&format!("keyframe at {time}"), &still, &animated, 4, 0.999);
    }
}

#[test]
fn preview_size_matches_export_size() {
    let Some(gpu) = gpu() else { return };
    let export = render_once(gpu, &keyframed(1080, 1920), 600_000);
    let preview = render_once(gpu, &keyframed(540, 960), 600_000);
    assert_similar(
        "keyframe preview vs export",
        &export.scaled(540, 960),
        &preview,
        24,
        0.99,
    );
}

#[test]
fn the_movement_is_seen() {
    let Some(gpu) = gpu() else { return };
    // The two ends differ, so the comparison above can tell frames apart.
    let start = render_once(gpu, &keyframed(540, 960), 0);
    let end = render_once(gpu, &keyframed(540, 960), 999_000);
    assert!(matched(&start, &end, 16) < 0.9);
}
