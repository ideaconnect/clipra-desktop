//! Golden-image tests for the 16 blend modes (#20), ported from the mobile `BlendGoldenTest`. A
//! clip with gradients in every channel is blended at 75% opacity over a backdrop with other
//! gradients; the compositor's frame must match a reference computed here, pixel by pixel, from
//! the W3C Compositing and Blending formulas (a separate implementation from the shader). The
//! frame is as large as the pictures, so each pixel samples exactly one texel.

mod common;

use clipra_gpu::compositor::Draw;
use clipra_model::kotlin::round_to_int;
use clipra_model::{BlendMode, Transform};
use common::*;

const SIZE: u32 = 64;
const OPACITY: f32 = 0.75;

// 8-bit canvases round each step, so a few levels apart still match.
const TOLERANCE: i32 = 3;
const SHARE: f64 = 0.995;

fn level(step: u32) -> u8 {
    (step * 255 / (SIZE - 1)) as u8
}

fn backdrop() -> Image {
    Image::from_fn(SIZE, SIZE, |x, y| {
        [level(x), level(y), ((x + y) * 255 / 126) as u8]
    })
}

// Smooth gradients: Dodge and Burn divide by the clip's values, so sharp steps between
// neighbouring pixels would magnify sub-texel sampling differences.
fn source() -> Image {
    Image::from_fn(SIZE, SIZE, |x, y| {
        [
            level(SIZE - 1 - x),
            ((x + 2 * y) * 255 / 189) as u8,
            level(SIZE - 1 - y) / 2 + 64,
        ]
    })
}

struct Pictures {
    backdrop: Texture,
    source: Texture,
}

fn pictures(gpu: &Gpu) -> Pictures {
    Pictures {
        backdrop: upload(gpu, &backdrop()),
        source: upload(gpu, &source()),
    }
}

fn render_mode(gpu: &Gpu, pictures: &Pictures, mode: BlendMode, width: u32, height: u32) -> Image {
    let size = [width, height];
    let below = placed(&pictures.backdrop, size, &Transform::default());
    let mut clip = placed(&pictures.source, size, &Transform::default());
    clip.blend = mode;
    clip.opacity = OPACITY;
    render(
        gpu,
        width,
        height,
        &frame(0.5, vec![layer(Draw::Clip(below)), layer(Draw::Clip(clip))]),
    )
}

#[test]
fn every_mode_matches_the_reference() {
    let Some(gpu) = gpu() else { return };
    let pictures = pictures(gpu);
    let mut failures = Vec::new();
    for mode in BlendMode::ALL {
        let rendered = render_mode(gpu, &pictures, mode, SIZE, SIZE);
        let expected = reference(mode);
        let m = matched(&expected, &rendered, TOLERANCE);
        println!("{mode:?}: {m:.4} of pixels match");
        if m < SHARE {
            save(&format!("blend-{mode:?}-expected"), &expected);
            save(&format!("blend-{mode:?}-actual"), &rendered);
            failures.push(format!("{mode:?} ({m:.4})"));
        }
    }
    assert!(failures.is_empty(), "modes off the reference: {failures:?}");
}

#[test]
fn preview_size_matches_export_size() {
    let Some(gpu) = gpu() else { return };
    let pictures = pictures(gpu);
    // The same stack at export size (1080 x 1920) and preview size (540 x 960).
    for mode in [BlendMode::Overlay, BlendMode::Burn, BlendMode::Hue] {
        let export = render_mode(gpu, &pictures, mode, 1080, 1920);
        let preview = render_mode(gpu, &pictures, mode, 540, 960);
        let m = matched(&export.scaled(540, 960), &preview, 6);
        println!("{mode:?} preview vs export: {m:.4}");
        assert!(m >= 0.99, "{mode:?} preview vs export: {m}");
    }
}

#[test]
fn modes_differ() {
    let Some(gpu) = gpu() else { return };
    let pictures = pictures(gpu);
    // Guards the test itself: each mode draws something of its own.
    let frames: Vec<Image> = BlendMode::ALL
        .iter()
        .map(|m| render_mode(gpu, &pictures, *m, SIZE, SIZE))
        .collect();
    for i in 0..frames.len() {
        for j in i + 1..frames.len() {
            let same = matched(&frames[i], &frames[j], 2);
            assert!(
                same < 0.99,
                "{:?} and {:?} look the same",
                BlendMode::ALL[i],
                BlendMode::ALL[j]
            );
        }
    }
}

fn reference(mode: BlendMode) -> Image {
    let (backdrop, source) = (backdrop(), source());
    let mut output = Image::new(SIZE, SIZE);
    let rgb = |p: [u8; 4]| [p[0], p[1], p[2]].map(|v| v as f64 / 255.0);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let b = rgb(backdrop.get(x, y));
            let s = rgb(source.get(x, y));
            let blended = blend(mode, b, s);
            let mixed: [f64; 3] = std::array::from_fn(|i| {
                b[i] + (blended[i].clamp(0.0, 1.0) - b[i]) * OPACITY as f64
            });
            let [r, g, bl] = mixed.map(|v| round_to_int(v * 255.0) as u8);
            output.set(x, y, [r, g, bl, 255]);
        }
    }
    output
}

fn blend(mode: BlendMode, b: [f64; 3], s: [f64; 3]) -> [f64; 3] {
    let each = |f: fn(f64, f64) -> f64| -> [f64; 3] { std::array::from_fn(|i| f(b[i], s[i])) };
    match mode {
        BlendMode::Normal => s,
        BlendMode::Multiply => each(|cb, cs| cb * cs),
        BlendMode::Screen => each(screen),
        BlendMode::Overlay => each(|cb, cs| hard_light(cs, cb)),
        BlendMode::SoftLight => each(soft_light),
        BlendMode::HardLight => each(hard_light),
        BlendMode::Darken => each(f64::min),
        BlendMode::Lighten => each(f64::max),
        BlendMode::Dodge => each(|cb, cs| {
            if cb == 0.0 {
                0.0
            } else if cs == 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }),
        BlendMode::Burn => each(|cb, cs| {
            if cb == 1.0 {
                1.0
            } else if cs == 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }),
        BlendMode::Add => each(|cb, cs| (cb + cs).min(1.0)),
        BlendMode::Difference => each(|cb, cs| (cb - cs).abs()),
        BlendMode::Exclusion => each(|cb, cs| cb + cs - 2.0 * cb * cs),
        BlendMode::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        BlendMode::Color => set_lum(s, lum(b)),
        BlendMode::Luminosity => set_lum(b, lum(s)),
    }
}

fn screen(b: f64, s: f64) -> f64 {
    b + s - b * s
}

fn hard_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b * 2.0 * s
    } else {
        screen(b, 2.0 * s - 1.0)
    }
}

fn soft_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    let d = if b <= 0.25 {
        ((16.0 * b - 12.0) * b + 4.0) * b
    } else {
        b.sqrt()
    };
    b + (2.0 * s - 1.0) * (d - b)
}

fn lum(c: [f64; 3]) -> f64 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f64; 3]) -> [f64; 3] {
    let l = lum(c);
    let n = c.iter().copied().fold(f64::INFINITY, f64::min);
    let x = c.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut result = c;
    if n < 0.0 {
        result = result.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 {
        result = result.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    result
}

fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

fn sat(c: [f64; 3]) -> f64 {
    c.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - c.iter().copied().fold(f64::INFINITY, f64::min)
}

/// The spec's SetSat: the largest channel becomes `s`, the smallest 0, the middle scales.
fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let mut order = [0usize, 1, 2];
    order.sort_by(|a, b| c[*a].total_cmp(&c[*b]));
    let [low, mid, high] = order;
    let mut result = [0.0; 3];
    if c[high] > c[low] {
        result[mid] = (c[mid] - c[low]) * s / (c[high] - c[low]);
        result[high] = s;
    }
    result
}
