//! Colour (#28) on the GPU, ported from the mobile `ColorGoldenTest` and
//! `AdjustmentRenderTest`: every patch of a test card comes out as `ColorMath` grades it, for
//! the adjustments, the HSL ranges, a built-in look and an imported standard 33-point `.cube`
//! file; the before and after split leaves one side of the card as it was (#15); an adjustment
//! clip greys the layers below it but not those above.

mod common;

use std::collections::BTreeMap;
use std::fmt::Write;

use clipra_gpu::compositor::{AdjustmentDraw, Draw, Grading};
use clipra_gpu::passes::GpuLut;
use clipra_model::color_math::ColorMath;
use clipra_model::cube_lut::{CubeLut, Luts};
use clipra_model::{ColorGrade, HslShift, HueRange, Transform};
use common::*;

const PATCH: u32 = 160;
const COLUMNS: u32 = 4;
const WIDTH: u32 = PATCH * COLUMNS;
const HEIGHT: u32 = PATCH * 2;

const PATCHES: [[u8; 3]; 8] = [
    [230, 140, 50],
    [70, 110, 210],
    [128, 128, 128],
    [224, 172, 140],
    [60, 170, 80],
    [30, 25, 40],
    [235, 230, 220],
    [200, 60, 170],
];

/// Eight solid patches, four across and two down, the size of the frame.
fn card() -> Image {
    Image::from_fn(WIDTH, HEIGHT, |x, y| {
        PATCHES[(y / PATCH * COLUMNS + x / PATCH) as usize]
    })
}

/// Renders the card graded by `grade` and compares every patch with `ColorMath`.
fn check(grade: ColorGrade, tolerance: i32, lut: Option<&CubeLut>) {
    let Some(gpu) = gpu() else { return };
    let card = upload(gpu, &card());
    let gpu_lut = lut.map(|l| GpuLut::new(gpu.device(), gpu.queue(), l));
    let mut clip = placed(&card, [WIDTH, HEIGHT], &Transform::default());
    clip.look.grade = Some(Grading {
        grade: &grade,
        lut: gpu_lut.as_ref(),
        split: None,
    });
    let frame = render(
        gpu,
        WIDTH,
        HEIGHT,
        &frame(0.5, vec![layer(Draw::Clip(clip))]),
    );
    for (i, patch) in PATCHES.iter().enumerate() {
        let i = i as u32;
        let x = i % COLUMNS * PATCH + PATCH / 2;
        let y = i / COLUMNS * PATCH + PATCH / 2;
        let rgb = patch.map(|v| v as f32 / 255.0);
        let expected = ColorMath::apply(
            rgb,
            x as f32 / WIDTH as f32,
            y as f32 / HEIGHT as f32,
            &grade,
            lut,
        );
        let got = frame.rgb(x, y);
        let want = expected.map(|v| (v * 255.0 + 0.5) as i32);
        assert!(
            (0..3).all(|c| (got[c] - want[c]).abs() <= tolerance),
            "patch {i}: expected {want:?}, got {got:?}"
        );
    }
}

#[test]
fn adjustments_render_as_they_are_defined() {
    check(
        ColorGrade {
            exposure: 30.0,
            contrast: 20.0,
            saturation: -25.0,
            temperature: 40.0,
            tint: -20.0,
            vignette: 50.0,
            ..Default::default()
        },
        3,
        None,
    );
}

#[test]
fn hsl_ranges_render_as_they_are_defined() {
    let hsl = BTreeMap::from([
        (
            HueRange::Oranges,
            HslShift {
                hue: -60.0,
                saturation: 30.0,
                ..Default::default()
            },
        ),
        (
            HueRange::Blues,
            HslShift {
                saturation: -50.0,
                luminance: -40.0,
                ..Default::default()
            },
        ),
        (
            HueRange::Magentas,
            HslShift {
                hue: 40.0,
                ..Default::default()
            },
        ),
    ]);
    check(
        ColorGrade {
            hsl,
            ..Default::default()
        },
        3,
        None,
    );
}

#[test]
fn a_built_in_look_renders() {
    let id = Luts::built_in_id("teal_orange");
    let lut = Luts::built_in(&id).expect("the built-in LUT");
    check(
        ColorGrade {
            lut: Some(id),
            ..Default::default()
        },
        4,
        Some(lut),
    );
}

#[test]
fn a_standard_33_point_cube_file_imports_and_renders_correctly() {
    // A table that mixes the channels and bends them, as a grading tool would export it.
    let mut text = String::from("# Made for ColorGoldenTest\nTITLE \"Mix\"\nLUT_3D_SIZE 33\n");
    for b in 0..33 {
        for g in 0..33 {
            for r in 0..33 {
                let red = (g as f32 / 32.0).powf(0.8);
                let green = b as f32 / 32.0;
                let blue = 0.25 + 0.5 * r as f32 / 32.0;
                writeln!(text, "{red:.6} {green:.6} {blue:.6}").unwrap();
            }
        }
    }
    let lut = CubeLut::parse(&text).expect("a valid .cube file");
    check(
        ColorGrade {
            lut: Some("imported:mix".into()),
            lut_strength: 0.8,
            ..Default::default()
        },
        4,
        Some(&lut),
    );
}

// The Color board's before and after split (#15): the grade pass leaves the source as it was left
// of the split's `u`, before the picture is placed.

/// Renders the card graded and split at `split`, placed by `transform`, and compares each patch
/// on screen with the card where `ungraded(column)` (a column of the screen), else with
/// `ColorMath`.
fn check_split(transform: Transform, split: f32, ungraded: impl Fn(u32) -> bool) {
    let Some(gpu) = gpu() else { return };
    let grade = ColorGrade {
        exposure: 30.0,
        contrast: 20.0,
        saturation: -60.0,
        ..Default::default()
    };
    let card = upload(gpu, &card());
    let mut clip = placed(&card, [WIDTH, HEIGHT], &transform);
    clip.look.grade = Some(Grading {
        grade: &grade,
        lut: None,
        split: Some(split),
    });
    let shown = render(
        gpu,
        WIDTH,
        HEIGHT,
        &frame(0.5, vec![layer(Draw::Clip(clip))]),
    );
    for i in 0..PATCHES.len() as u32 {
        let (column, row) = (i % COLUMNS, i / COLUMNS);
        let x = column * PATCH + PATCH / 2;
        let y = row * PATCH + PATCH / 2;
        // A flipped card shows its columns the other way round.
        let source_column = if transform.flip_horizontal {
            COLUMNS - 1 - column
        } else {
            column
        };
        let patch = PATCHES[(row * COLUMNS + source_column) as usize];
        let card_rgb = patch.map(i32::from);
        let graded = ColorMath::apply(
            patch.map(|v| v as f32 / 255.0),
            x as f32 / WIDTH as f32,
            y as f32 / HEIGHT as f32,
            &grade,
            None,
        )
        .map(|v| (v * 255.0 + 0.5) as i32);
        // The grade changes every patch, so each comparison tells the sides apart.
        assert!(
            (0..3).any(|c| (graded[c] - card_rgb[c]).abs() > 12),
            "patch {i}: the grade barely changes {card_rgb:?}"
        );
        let want = if ungraded(column) { card_rgb } else { graded };
        let got = shown.rgb(x, y);
        assert!(
            (0..3).all(|c| (got[c] - want[c]).abs() <= 3),
            "patch {i} (column {column}): expected {want:?}, got {got:?}"
        );
    }
}

#[test]
fn left_of_the_split_the_card_stays_as_it_was() {
    check_split(Transform::default(), 0.5, |column| column < 2);
    check_split(Transform::default(), 0.75, |column| column < 3);
}

#[test]
fn a_flipped_clip_shows_its_ungraded_side_on_the_right() {
    // The source's left half, ungraded, is the right half of the screen.
    let flipped = Transform {
        flip_horizontal: true,
        ..Default::default()
    };
    check_split(flipped, 0.5, |column| column >= 2);
    check_split(flipped, 0.25, |column| column == 3);
}

// Adjustment clips (#23).

const SIDE: u32 = 64;
const RED: [u8; 3] = [229, 72, 46];
const GREEN: [u8; 3] = [23, 181, 90];
const BLUE: [u8; 3] = [47, 79, 224];
const YELLOW: [u8; 3] = [250, 210, 60];
const MAGENTA: [u8; 3] = [220, 60, 200];

/// L1 red fills the frame; L2 to L4 green, blue and yellow in three quarters; the adjustment
/// on L5; L6 magenta in the last quarter, above it.
fn adjusted_frame(gpu: &Gpu, adjustment: Option<AdjustmentDraw<'_>>) -> Image {
    let solids: Vec<Texture> = [RED, GREEN, BLUE, YELLOW, MAGENTA]
        .iter()
        .map(|c| upload(gpu, &Image::solid(SIDE, SIDE, *c)))
        .collect();
    let size = [SIDE, SIDE];
    let quarter = |i: usize, x: f32, y: f32| {
        Draw::Clip(placed(
            &solids[i],
            size,
            &Transform {
                x,
                y,
                scale: 0.5,
                ..Default::default()
            },
        ))
    };
    let mut layers = vec![
        layer(Draw::Clip(placed(&solids[0], size, &Transform::default()))),
        layer(quarter(1, -0.25, -0.25)),
        layer(quarter(2, 0.25, -0.25)),
        layer(quarter(3, -0.25, 0.25)),
    ];
    if let Some(a) = adjustment {
        layers.push(layer(Draw::Adjustment(a)));
    }
    layers.push(layer(quarter(4, 0.25, 0.25)));
    render(gpu, SIDE, SIDE, &frame(0.5, layers))
}

fn grey(c: [i32; 3]) -> bool {
    (c[0] - c[1]).abs() <= 6 && (c[1] - c[2]).abs() <= 6 && (c[0] - c[2]).abs() <= 6
}

fn desaturate() -> ColorGrade {
    ColorGrade {
        saturation: -100.0,
        ..Default::default()
    }
}

#[test]
fn an_adjustment_on_l5_greys_the_layers_below_it_but_not_l6() {
    let Some(gpu) = gpu() else { return };
    let before = adjusted_frame(gpu, None);
    let grade = desaturate();
    let after = adjusted_frame(
        gpu,
        Some(AdjustmentDraw {
            opacity: 1.0,
            grade: Some(Grading {
                grade: &grade,
                lut: None,
                split: None,
            }),
            effects: &[],
            mask: None,
            cell: None,
        }),
    );
    // The four quarters' middles: L2, L3, L4 below the adjustment, L6 above it.
    for (x, y) in [
        (SIDE / 4, SIDE / 4),
        (SIDE * 3 / 4, SIDE / 4),
        (SIDE / 4, SIDE * 3 / 4),
    ] {
        assert!(!grey(before.rgb(x, y)), "before {x},{y}");
        assert!(
            grey(after.rgb(x, y)),
            "after {x},{y}: {:?}",
            after.rgb(x, y)
        );
    }
    // L6, above the adjustment, keeps its colour.
    let top = after.rgb(SIDE * 3 / 4, SIDE * 3 / 4);
    assert!(!grey(top), "L6 {top:?}");
    assert!((top[0] - MAGENTA[0] as i32).abs() <= 8);
    assert!((top[2] - MAGENTA[2] as i32).abs() <= 8);
}

#[test]
fn a_half_faded_adjustment_greys_half_way() {
    let Some(gpu) = gpu() else { return };
    let grade = desaturate();
    let half = adjusted_frame(
        gpu,
        Some(AdjustmentDraw {
            opacity: 0.5,
            grade: Some(Grading {
                grade: &grade,
                lut: None,
                split: None,
            }),
            effects: &[],
            mask: None,
            cell: None,
        }),
    );
    let c = half.rgb(SIDE / 4, SIDE / 4);
    // Green, halfway to its grey: still green, less so.
    assert!(c[1] > c[0] + 40, "{c:?}");
    assert!(c[0] > 40, "{c:?}");
}
