//! Golden images for the 24 filters (#25), masks (#27) and the effect stack (#29), ported from
//! the mobile `FilterGoldenTest`, `MaskGoldenTest` and `EffectStackGoldenTest`. Each filter, at
//! full strength, draws the design's sunset scene; the frame must match the mobile golden in
//! tests/golden/filters. Filters with random parts draw another pattern on every GPU, so they
//! must only look like their golden: the same colours in each part of the frame (#200).

mod common;

use clipra_gpu::compositor::{Draw, Look};
use clipra_gpu::filter_recipes::FilterRecipes;
use clipra_model::filters::Filters;
use clipra_model::{Effect, Mask, MaskShape, Transform};
use common::*;

const WIDTH: u32 = 270;
const HEIGHT: u32 = 480;
const TIME: f32 = 0.5;

// GPUs differ a little in rounding.
const TOLERANCE: i32 = 8;
const SHARE: f64 = 0.98;

/// Film and Grain add grain noise and Glitch moves random bands, in a pattern that depends on
/// the GPU.
fn randomness(r#type: &str) -> Option<Likeness> {
    match r#type {
        "film" | "grain" => Some(Likeness::FINE),
        "glitch" => Some(Likeness::COARSE),
        _ => None,
    }
}

/// The scene with `effects` and `mask`, drawn.
fn render_scene(gpu: &Gpu, scene: &Texture, effects: &[Effect], mask: Option<&Mask>) -> Image {
    let mut clip = placed(scene, [WIDTH, HEIGHT], &Transform::default());
    clip.look = Look {
        effects,
        mask,
        ..Default::default()
    };
    render(
        gpu,
        WIDTH,
        HEIGHT,
        &frame(TIME, vec![layer(Draw::Clip(clip))]),
    )
}

#[test]
fn every_filter_matches_its_golden() {
    let Some(gpu) = gpu() else { return };
    let scene = upload(gpu, &scenes::sunset(WIDTH, HEIGHT));
    let mut failures = Vec::new();
    for r#type in Filters::ALL {
        let rendered = render_scene(gpu, &scene, &[Effect::new(r#type, 1.0)], None);
        let golden = golden(&format!("filters/{type}.png"))
            .unwrap_or_else(|| panic!("no golden for {type}"));
        let failure = match randomness(r#type) {
            Some(limit) => {
                let l = likeness(&golden, &rendered);
                println!("{type}: colours {l} levels off");
                (!l.within(limit)).then(|| format!("{type} ({l})"))
            }
            None => {
                let m = matched(&golden, &rendered, TOLERANCE);
                println!("{type}: {m:.4} of pixels match");
                (m < SHARE).then(|| format!("{type} ({m:.4})"))
            }
        };
        if let Some(failure) = failure {
            save(&format!("filter-{type}-actual"), &rendered);
            failures.push(failure);
        }
    }
    assert!(
        failures.is_empty(),
        "filters off their goldens: {failures:?}"
    );
}

#[test]
fn zero_strength_changes_nothing() {
    let Some(gpu) = gpu() else { return };
    let scene = upload(gpu, &scenes::sunset(WIDTH, HEIGHT));
    let plain = render_scene(gpu, &scene, &[], None);
    for r#type in ["noir", "mosaic", "blur", "duotone"] {
        let none = render_scene(gpu, &scene, &[Effect::new(r#type, 0.0)], None);
        assert!(matched(&plain, &none, 1) > 0.999, "{type}");
    }
}

#[test]
fn strength_blends_with_the_original() {
    let Some(gpu) = gpu() else { return };
    let scene = upload(gpu, &scenes::sunset(WIDTH, HEIGHT));
    let plain = render_scene(gpu, &scene, &[], None);
    let full = render_scene(gpu, &scene, &[Effect::new("mono", 1.0)], None);
    let half = render_scene(gpu, &scene, &[Effect::new("mono", 0.5)], None);
    // Half strength sits halfway between the original and the full filter.
    let (x, y) = (30, 400);
    for c in 0..3 {
        let expected = (plain.rgb(x, y)[c] + full.rgb(x, y)[c]) / 2;
        assert!(
            (half.rgb(x, y)[c] - expected).abs() <= 2,
            "channel {c}: {} vs {expected}",
            half.rgb(x, y)[c]
        );
    }
}

/// The Masks board's oval: centred on the face, 34 x 44 of 186 x 330, feathered 12.
fn face_oval() -> Mask {
    Mask {
        shape: MaskShape::Oval,
        x: 0.5,
        y: 0.57,
        width: 68.0 / 186.0,
        height: 88.0 / 330.0,
        feather: 12.0 / 186.0,
        ..Default::default()
    }
}

fn mask_cases() -> Vec<(&'static str, Effect, Mask)> {
    let mut sized = Effect::new("mosaic", 1.0);
    sized.params.insert(Filters::MOSAIC_SIZE.into(), 0.075);
    vec![
        ("mosaic-oval", sized, face_oval()),
        (
            "mosaic-rectangle-inverted",
            Effect::new("mosaic", 1.0),
            Mask {
                shape: MaskShape::Rectangle,
                invert: true,
                feather: 0.0,
                corner_radius: 0.08,
                ..face_oval()
            },
        ),
        (
            "blur-turned",
            Effect::new("blur", 1.0),
            Mask {
                rotation: 30.0,
                width: 0.6,
                ..face_oval()
            },
        ),
    ]
}

#[test]
fn masks_match_their_goldens() {
    let Some(gpu) = gpu() else { return };
    let scene = upload(gpu, &scenes::sunset(WIDTH, HEIGHT));
    let mut failures = Vec::new();
    for (name, effect, mask) in mask_cases() {
        let rendered = render_scene(gpu, &scene, &[effect], Some(&mask));
        let golden =
            golden(&format!("masks/{name}.png")).unwrap_or_else(|| panic!("no golden for {name}"));
        let m = matched(&golden, &rendered, 8);
        println!("{name}: {m:.4} of pixels match");
        if m < 0.98 {
            save(&format!("mask-{name}-actual"), &rendered);
            failures.push(format!("{name} ({m:.4})"));
        }
    }
    assert!(failures.is_empty(), "masks off their goldens: {failures:?}");
}

#[test]
fn outside_the_mask_the_picture_is_untouched() {
    let Some(gpu) = gpu() else { return };
    let scene = upload(gpu, &scenes::sunset(WIDTH, HEIGHT));
    let plain = render_scene(gpu, &scene, &[], None);
    let (_, effect, mask) = mask_cases().remove(0);
    let masked = render_scene(gpu, &scene, &[effect], Some(&mask));
    let crop = |image: &Image, x, y| image.crop(x, y, 20, 20);
    // Far outside the oval and its feather.
    for (x, y) in [(10, 10), (200, 60), (20, 440)] {
        assert!(
            matched(&crop(&plain, x, y), &crop(&masked, x, y), 2) > 0.99,
            "{x},{y}"
        );
    }
    // The face, inside: the mosaic shows.
    let inside = matched(&crop(&plain, 125, 270), &crop(&masked, 125, 270), 2);
    assert!(inside < 0.9, "inside {inside}");
}

// The effect stack (#29): effects apply in the stack's order, so Mono then Sepia is a sepia
// picture and Sepia then Mono a grey one, each as the two colour matrices one after the other
// give it; a disabled effect draws nothing.

const PATCH: u32 = 160;
const STACK_PATCHES: [[u8; 3]; 4] = [
    [230, 140, 50],
    [70, 110, 210],
    [60, 170, 80],
    [200, 60, 170],
];

fn stack_card() -> Image {
    Image::from_fn(PATCH * 4, PATCH, |x, _| STACK_PATCHES[(x / PATCH) as usize])
}

fn render_stack(gpu: &Gpu, card: &Texture, effects: &[Effect]) -> Image {
    let mut clip = placed(card, [PATCH * 4, PATCH], &Transform::default());
    clip.look.effects = effects;
    render(
        gpu,
        PATCH * 4,
        PATCH,
        &frame(TIME, vec![layer(Draw::Clip(clip))]),
    )
}

/// Patch `i` through filter `first`, then `second`, at full strength, on the CPU.
fn expected(i: usize, first: &str, second: &str) -> [i32; 3] {
    let c = STACK_PATCHES[i];
    let mut rgb = c.map(|v| v as f32 / 255.0);
    for r#type in [first, second] {
        rgb = FilterRecipes::of(r#type)
            .unwrap()
            .matrix
            .apply(rgb[0], rgb[1], rgb[2])
            .map(|v| v.clamp(0.0, 1.0));
    }
    rgb.map(|v| (v * 255.0 + 0.5) as i32)
}

fn stack_pixel(frame: &Image, i: usize) -> [i32; 3] {
    frame.rgb(i as u32 * PATCH + PATCH / 2, PATCH / 2)
}

fn assert_near(message: &str, expected: [i32; 3], actual: [i32; 3]) {
    assert!(
        (0..3).all(|c| (expected[c] - actual[c]).abs() <= 3),
        "{message}: expected {expected:?}, got {actual:?}"
    );
}

#[test]
fn the_order_of_effects_changes_the_result_as_expected() {
    let Some(gpu) = gpu() else { return };
    let card = upload(gpu, &stack_card());
    let mono_then_sepia = render_stack(
        gpu,
        &card,
        &[Effect::new("mono", 1.0), Effect::new("sepia", 1.0)],
    );
    let sepia_then_mono = render_stack(
        gpu,
        &card,
        &[Effect::new("sepia", 1.0), Effect::new("mono", 1.0)],
    );
    for i in 0..STACK_PATCHES.len() {
        let a = stack_pixel(&mono_then_sepia, i);
        let b = stack_pixel(&sepia_then_mono, i);
        assert_near(
            &format!("mono, sepia at {i}"),
            expected(i, "mono", "sepia"),
            a,
        );
        assert_near(
            &format!("sepia, mono at {i}"),
            expected(i, "sepia", "mono"),
            b,
        );
        // Sepia last keeps a warm tint; Mono last is grey.
        assert!(a[0] > a[2] + 20, "sepia last is warm at {i}: {a:?}");
        assert!((b[0] - b[2]).abs() <= 3, "mono last is grey at {i}: {b:?}");
    }
}

#[test]
fn a_disabled_effect_draws_nothing() {
    let Some(gpu) = gpu() else { return };
    let card = upload(gpu, &stack_card());
    let mut off = Effect::new("sepia", 1.0);
    off.enabled = false;
    let with_off = render_stack(gpu, &card, &[Effect::new("mono", 1.0), off]);
    let alone = render_stack(gpu, &card, &[Effect::new("mono", 1.0)]);
    for i in 0..STACK_PATCHES.len() {
        assert_near(
            &format!("patch {i}"),
            stack_pixel(&alone, i),
            stack_pixel(&with_off, i),
        );
    }
}
