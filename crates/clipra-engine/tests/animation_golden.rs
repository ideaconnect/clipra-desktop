//! Animations on the GPU (#33), through the compositor that preview and export share, ported
//! from the mobile `AnimationGoldenTest`: an animated clip renders, at any moment, exactly as a
//! still clip holding the animation's values; text in renders as the text renderer draws it at
//! that moment; and both look the same at preview size as at export size. So animations play
//! identically in preview and export. Every preset is checked, clips' and text's alike.

mod common;

use std::path::Path;
use std::sync::Arc;

use clipra_engine::cache::MediaCache;
use clipra_engine::read_rgba;
use clipra_engine::render::{ProjectRender, RenderClip, RenderLayer, RenderTimeline};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_model::animations::Animations;
use clipra_model::{Animation, Clip, ClipType, Project, TextColors, TextSpec, Transform};
use clipra_text::TextRenderer;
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

/// The words of the text card: white on black.
fn words() -> TextSpec {
    let mut spec = TextSpec::new("Day two");
    spec.size = 0.1;
    spec.color = TextColors::WHITE;
    spec.background = Some(TextColors::BLACK);
    spec
}

/// The render timeline of a project whose one clip is a 2 s text card of `spec` with
/// `animation`, as an export makes it. `scratch` is the resolver's folder.
fn text_card(
    spec: &TextSpec,
    animation: &Animation,
    scratch: &Path,
    width: i32,
    height: i32,
) -> RenderTimeline {
    let mut card = Clip::new("card", ClipType::TextCard, 0, DURATION);
    card.text = Some(spec.clone());
    card.animation = Some(animation.clone());
    let mut project = Project::new("text", "Text");
    project.layers[0].clips.push(Arc::new(card));
    let resolver = DesktopResolver::new(
        MediaCache::new(scratch.join("cache")),
        scratch.join("luts"),
        Purpose::Export,
    );
    ProjectRender::timeline_with(&project, &resolver, width, height, 30)
}

/// The card at `time` as the text renderer draws it on its own, at 540 x 960.
fn drawn(
    gpu: &Gpu,
    renderer: &mut TextRenderer,
    spec: &TextSpec,
    animation: &Animation,
    time: i64,
) -> Image {
    let motion = Animations::text_motion(Some(animation), time, DURATION);
    let texture = renderer
        .render_text(spec, true, 540, 960, motion.as_ref())
        .expect("the text is drawn");
    Image {
        width: 540,
        height: 960,
        data: read_rgba(&gpu.shared, &texture),
    }
}

/// How many of every other pixel of every other line are lit, going by their red.
fn lit(image: &Image) -> usize {
    (0..image.height)
        .step_by(2)
        .flat_map(|y| (0..image.width).step_by(2).map(move |x| image.get(x, y)))
        .filter(|pixel| pixel[0] > 128)
        .count()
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

#[test]
fn text_comes_in_as_its_renderer_draws_it() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    let mut renderer = TextRenderer::new(&gpu.shared).expect("a text renderer");
    let spec = words();
    let animation = Animation {
        enter: Some("typewriter".into()),
        exit: Some("fade".into()),
        ..Animation::default()
    };
    let scratch = std::env::temp_dir().join(format!("clipra-text-comes-in-{}", std::process::id()));
    let preview = text_card(&spec, &animation, &scratch, 540, 960);
    let export = text_card(&spec, &animation, &scratch, 1080, 1920);

    // Frames of the 30 fps grid inside the way in and the way out, and one between.
    let frame = |k: i64| k * 1_000_000 / 30;
    for time in [frame(5), frame(12), frame(30), frame(55)] {
        let small = offscreen.render(&preview, time);
        let large = offscreen.render(&export, time);
        let expected = drawn(gpu, &mut renderer, &spec, &animation, time);
        assert_similar(&format!("text at {time}"), &expected, &small, 8, 0.995);
        assert_similar(
            &format!("text preview vs export at {time}"),
            &large.scaled(540, 960),
            &small,
            40,
            0.99,
        );
    }
    // Typing shows more letters as it goes.
    let early = offscreen.render(&preview, frame(5));
    let later = offscreen.render(&preview, frame(15));
    assert!(lit(&early) < lit(&later));
    std::fs::remove_dir_all(&scratch).ok();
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

/// Every text animation (#33), in and out, drawn as the text renderer draws its moment.
#[test]
fn every_text_animation_is_drawn_as_its_renderer_draws_it() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    let mut renderer = TextRenderer::new(&gpu.shared).expect("a text renderer");
    let spec = words();
    let mut cases: Vec<(&str, Animation, [i64; 2])> = Vec::new();
    for id in Animations::TEXT_IN {
        let enter = Animation {
            enter: Some(id.into()),
            ..Default::default()
        };
        cases.push((id, enter, [200_000, 400_000]));
    }
    for id in Animations::TEXT_OUT {
        let exit = Animation {
            exit: Some(id.into()),
            ..Default::default()
        };
        cases.push((id, exit, [DURATION - 400_000, DURATION - 200_000]));
    }
    let scratch =
        std::env::temp_dir().join(format!("clipra-text-animations-{}", std::process::id()));
    for (name, animation, times) in cases {
        let card = text_card(&spec, &animation, &scratch, 540, 960);
        for time in times {
            let frame = offscreen.render(&card, time);
            let expected = drawn(gpu, &mut renderer, &spec, &animation, time);
            assert_similar(&format!("{name} at {time}"), &expected, &frame, 8, 0.995);
        }
    }
    std::fs::remove_dir_all(&scratch).ok();
}
