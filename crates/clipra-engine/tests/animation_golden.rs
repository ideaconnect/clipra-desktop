//! Animations on the GPU (#33), through the compositor that preview and export share, ported
//! from the mobile `AnimationGoldenTest`: an animated clip renders, at any moment, exactly as a
//! still clip holding the animation's values, and looks the same at preview size as at export
//! size. So animations play identically in preview and export. Every clip preset is checked.
//!
//! The mobile test's text animations (`textComesInAsItsRendererDrawsIt`,
//! `everyTextAnimationIsDrawnAsItsRendererDrawsIt`) come with the text renderer (M5).

mod common;

use clipra_engine::render::{RenderClip, RenderLayer, RenderTimeline};
use clipra_model::animations::Animations;
use clipra_model::{Animation, Transform};
use common::*;

const DURATION: i64 = 2_000_000;

fn animation() -> Animation {
    Animation {
        enter: Some("zoom_in".into()),
        exit: Some("slide_down".into()),
        r#loop: Some("pulse".into()),
        ..Animation::default()
    }
}

/// The pattern over black for 2 s, held still at `transform` or animated.
fn clip(
    transform: Transform,
    opacity: f32,
    animation: Option<Animation>,
    width: i32,
    height: i32,
) -> RenderTimeline {
    let clip = RenderClip {
        transform,
        opacity,
        animation,
        ..still("clip", 0, DURATION, &scenes::quadrants())
    };
    timeline(width, height, DURATION, vec![RenderLayer::new(vec![clip])])
}

fn animated(animation: &Animation, width: i32, height: i32) -> RenderTimeline {
    clip(
        Transform::default(),
        1.0,
        Some(animation.clone()),
        width,
        height,
    )
}

/// The animated frame at `time` against the still clip where the animation puts it.
fn check(offscreen: &mut Offscreen, name: &str, animation: &Animation, time: i64) -> Image {
    let motion = Animations::motion(Some(animation), Transform::default(), time, DURATION);
    let frame = offscreen.render(&animated(animation, 540, 960), time);
    let still = offscreen.render(
        &clip(motion.transform, motion.opacity, None, 540, 960),
        time,
    );
    assert_similar(&format!("{name} at {time}"), &still, &frame, 4, 0.999);
    frame
}

#[test]
fn each_frame_of_an_animated_clip_is_the_clip_where_its_animation_puts_it() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    let animation = animation();
    for time in [0, 200_000, 450_000, 1_000_000, 1_700_000, 1_966_000] {
        check(&mut offscreen, "animation", &animation, time);
    }
    // The animation moves things, so the comparison can tell frames apart.
    let start = offscreen.render(&animated(&animation, 540, 960), 100_000);
    let middle = offscreen.render(&animated(&animation, 540, 960), 1_000_000);
    assert!(matched(&start, &middle, 16) < 0.9);
}

#[test]
fn an_animated_clip_looks_the_same_at_preview_and_export_size() {
    let Some(gpu) = gpu() else { return };
    let animation = animation();
    for time in [300_000, 1_800_000] {
        let export = render_once(gpu, &animated(&animation, 1080, 1920), time);
        let preview = render_once(gpu, &animated(&animation, 540, 960), time);
        assert_similar(
            &format!("animation preview vs export at {time}"),
            &export.scaled(540, 960),
            &preview,
            24,
            0.99,
        );
    }
}

/// Every clip animation (#33), in, out and loop, at two moments of its run.
#[test]
fn every_clip_animation_is_the_clip_where_its_animation_puts_it() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    let mut cases: Vec<(Animation, [i64; 2])> = Vec::new();
    for id in Animations::CLIP_IN {
        let enter = Animation {
            enter: Some(id.into()),
            ..Default::default()
        };
        cases.push((enter, [200_000, 400_000]));
    }
    for id in Animations::CLIP_OUT {
        let exit = Animation {
            exit: Some(id.into()),
            ..Default::default()
        };
        cases.push((exit, [DURATION - 400_000, DURATION - 200_000]));
    }
    for id in Animations::CLIP_LOOP {
        let looped = Animation {
            r#loop: Some(id.into()),
            ..Default::default()
        };
        cases.push((looped, [700_000, 1_300_000]));
    }
    for (animation, times) in cases {
        let name = animation
            .enter
            .clone()
            .or(animation.exit.clone())
            .or(animation.r#loop.clone())
            .unwrap();
        let frames = times.map(|time| check(&mut offscreen, &name, &animation, time));
        assert!(matched(&frames[0], &frames[1], 16) < 0.999, "{name} moves");
    }
}
