//! The mobile `ColorTest`: colour (#28), `.cube` files, what a grade does to a pixel, Auto,
//! and `SetColor` and `PasteColor`.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Arc;

use clipra_model::color_math::{AutoColor, ColorMath, ColorStats};
use clipra_model::cube_lut::{CubeLut, Luts};
use clipra_model::{
    Clip, ClipType, ColorGrade, EditCommand, HslShift, HueRange, Layer, MediaRef, PasteColor,
    Project, ProjectJson, SetColor,
};

const ORANGE: [f32; 3] = [0.9, 0.55, 0.2];
const BLUE: [f32; 3] = [0.2, 0.35, 0.85];
const GREY: [f32; 3] = [0.5, 0.5, 0.5];

fn assert_close(expected: f32, actual: f32, delta: f32) {
    assert!(
        (expected - actual).abs() <= delta,
        "expected {expected}, got {actual} (delta {delta})"
    );
}

fn assert_all_close(expected: [f32; 3], actual: [f32; 3], delta: f32) {
    for i in 0..3 {
        assert!(
            (expected[i] - actual[i]).abs() <= delta,
            "expected {expected:?}, got {actual:?} (delta {delta})"
        );
    }
}

/// A `.cube` file of `size` points a side, from `map`.
fn cube(size: i32, header: bool, map: impl Fn([f32; 3]) -> [f32; 3]) -> String {
    let n = (size - 1) as f32;
    let mut text = String::new();
    if header {
        write!(
            text,
            "# Created by a test\nTITLE \"Swap\"\n\nLUT_3D_SIZE {size}\n"
        )
        .unwrap();
    } else {
        writeln!(text, "LUT_3D_SIZE {size}").unwrap();
    }
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                let out = map([r as f32 / n, g as f32 / n, b as f32 / n]);
                writeln!(text, "{:.6} {:.6} {:.6}", out[0], out[1], out[2]).unwrap();
            }
        }
    }
    text
}

fn hsl(range: HueRange, shift: HslShift) -> BTreeMap<HueRange, HslShift> {
    BTreeMap::from([(range, shift)])
}

fn graded(grade: &ColorGrade, c: [f32; 3], u: f32, v: f32) -> [f32; 3] {
    ColorMath::apply(c, u, v, grade, None)
}

/// The test's own `Float.pow`, through `Double`.
fn pow(x: f32, y: f32) -> f32 {
    (x as f64).powf(y as f64) as f32
}

#[test]
fn a_standard_33_point_cube_file_reads() {
    // Red and blue swapped, written as most tools write it.
    let text = cube(33, true, |c| [c[2], c[1], c[0]]);
    let lut = CubeLut::parse(&text).unwrap();
    assert_eq!(33, lut.size());
    assert_eq!(Some("Swap"), lut.title());
    assert_all_close([0.85, 0.35, 0.2], lut.sample(BLUE), 1e-4);
    // Between points too: the table is linear, so blending is exact.
    assert_all_close([0.2, 0.55, 0.9], lut.sample(ORANGE), 1e-4);
    assert_all_close(ORANGE, CubeLut::identity(33).sample(ORANGE), 1e-5);
}

#[test]
fn broken_or_unsupported_cube_files_are_refused() {
    assert!(CubeLut::parse("LUT_1D_SIZE 4\n0 0 0\n").is_err());
    assert!(CubeLut::parse("LUT_3D_SIZE 2\n0 0 0\n1 1 1\n").is_err());
    assert!(CubeLut::parse("LUT_3D_SIZE 2\n0 0\n").is_err());
    assert!(CubeLut::parse("not a lut").is_err());
    // A domain other than 0 to 1 is honoured.
    let wide = CubeLut::parse(&format!(
        "DOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n{}",
        cube(2, false, |c| c)
    ))
    .unwrap();
    assert_all_close([0.25, 0.25, 0.25], wide.sample(GREY), 1e-5);
}

#[test]
fn a_neutral_grade_changes_nothing() {
    for c in [ORANGE, BLUE, GREY] {
        assert_all_close(
            c,
            ColorMath::apply(c, 0.1, 0.9, &ColorGrade::default(), None),
            1e-5,
        );
    }
    let blues = ColorGrade {
        hsl: hsl(HueRange::Blues, HslShift::default()),
        ..ColorGrade::default()
    };
    assert!(blues.is_neutral());
}

#[test]
fn each_adjustment_does_what_it_says() {
    let grade = |f: fn(&mut ColorGrade)| {
        let mut g = ColorGrade::default();
        f(&mut g);
        g
    };
    // One stop up, as light.
    assert_close(
        0.5 * pow(2.0, 1.0 / 2.2),
        graded(&grade(|g| g.exposure = 100.0), GREY, 0.5, 0.5)[0],
        1e-4,
    );
    let warm = graded(&grade(|g| g.temperature = 50.0), GREY, 0.5, 0.5);
    assert!(warm[0] > 0.5 && warm[2] < 0.5);
    assert!(graded(&grade(|g| g.tint = 50.0), GREY, 0.5, 0.5)[1] < 0.5);
    // No saturation is grey; no contrast flattens toward mid-grey.
    let flat = graded(&grade(|g| g.saturation = -100.0), ORANGE, 0.5, 0.5);
    assert_close(flat[0], flat[2], 1e-5);
    assert!(graded(&grade(|g| g.contrast = 50.0), [0.8, 0.8, 0.8], 0.5, 0.5)[0] > 0.8);
    // The vignette darkens the corners, not the middle.
    let vignette = grade(|g| g.vignette = 100.0);
    assert_close(0.5, graded(&vignette, GREY, 0.5, 0.5)[0], 1e-5);
    assert!(graded(&vignette, GREY, 0.0, 0.0)[0] < 0.2);
    assert!(graded(&grade(|g| g.vignette = -100.0), GREY, 1.0, 1.0)[0] > 0.7);
}

#[test]
fn hsl_moves_only_its_range() {
    let oranges = ColorGrade {
        hsl: hsl(
            HueRange::Oranges,
            HslShift {
                hue: -100.0,
                ..HslShift::default()
            },
        ),
        ..ColorGrade::default()
    };
    let turned = ColorMath::apply(ORANGE, 0.5, 0.5, &oranges, None);
    // Toward red: green falls, blue stays low.
    assert!(turned[1] < ORANGE[1] - 0.1);
    assert_all_close(BLUE, ColorMath::apply(BLUE, 0.5, 0.5, &oranges, None), 1e-4);
    assert_all_close(GREY, ColorMath::apply(GREY, 0.5, 0.5, &oranges, None), 1e-5);
    let darker_blues = ColorGrade {
        hsl: hsl(
            HueRange::Blues,
            HslShift {
                luminance: -100.0,
                ..HslShift::default()
            },
        ),
        ..ColorGrade::default()
    };
    assert!(ColorMath::luma(ColorMath::apply(BLUE, 0.5, 0.5, &darker_blues, None)) < 0.25);
}

#[test]
fn a_lut_shows_at_its_strength() {
    let mono = Luts::built_in(&Luts::built_in_id("silver_mono")).unwrap();
    let with_lut = |strength: f32| ColorGrade {
        lut: Some("x".to_string()),
        lut_strength: strength,
        ..ColorGrade::default()
    };
    let full = ColorMath::apply(ORANGE, 0.5, 0.5, &with_lut(1.0), Some(mono));
    assert_close(full[0], full[2], 1e-3);
    let half = ColorMath::apply(ORANGE, 0.5, 0.5, &with_lut(0.5), Some(mono));
    assert_close((ORANGE[0] + full[0]) / 2.0, half[0], 1e-4);
    // Every built-in look exists and changes the picture.
    for name in Luts::BUILT_IN_NAMES {
        let lut = Luts::built_in(&Luts::built_in_id(name)).unwrap();
        assert!(
            (0..3).any(|i| (lut.sample(ORANGE)[i] - ORANGE[i]).abs() > 0.02),
            "{name}"
        );
    }
    assert!(Luts::built_in("imported:abc").is_none());
}

fn stats(
    red: f32,
    green: f32,
    blue: f32,
    luma: f32,
    low: f32,
    high: f32,
    chroma: f32,
) -> ColorStats {
    ColorStats {
        red,
        green,
        blue,
        luma,
        low,
        high,
        chroma,
    }
}

#[test]
fn auto_balances_exposure_and_casts() {
    let dark = AutoColor::grade(&stats(0.15, 0.15, 0.15, 0.15, 0.02, 0.4, 0.2));
    assert!(dark.exposure > 30.0);
    assert!(dark.contrast > 0.0);
    let bluish = AutoColor::grade(&stats(0.35, 0.45, 0.6, 0.45, 0.05, 0.9, 0.2));
    assert!(bluish.temperature > 10.0);
    let balanced = AutoColor::grade(&stats(0.45, 0.45, 0.45, 0.45, 0.07, 0.92, 0.2));
    assert_close(0.0, balanced.exposure, 1.0);
    assert_close(0.0, balanced.temperature, 0.0);
    assert_close(0.0, balanced.tint, 0.0);

    let pixels: Vec<i32> = (0..100)
        .map(|i| {
            if i < 50 {
                0xFF102030u32 as i32
            } else {
                0xFF203040u32 as i32
            }
        })
        .collect();
    let stats = ColorStats::of(&pixels);
    assert!(stats.blue > stats.red);
    assert!(stats.low < stats.high);
}

#[test]
fn the_grade_is_set_pasted_and_saved() {
    let clip = |id: &str, r#type: ClipType| Clip {
        source: Some(MediaRef::new(id, 0, 1_000_000)),
        ..Clip::new(id, r#type, 0, 1_000_000)
    };
    let project = Project {
        layers: vec![
            Layer {
                clips: vec![
                    Arc::new(clip("a", ClipType::Video)),
                    Arc::new(clip("b", ClipType::Photo)),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(clip("music", ClipType::Audio))],
                ..Layer::new("L2")
            },
            Layer {
                locked: true,
                clips: vec![Arc::new(clip("c", ClipType::Video))],
                ..Layer::new("L3")
            },
        ],
        ..Project::new("p", "Colour")
    };
    let grade = ColorGrade {
        exposure: 10.0,
        hsl: hsl(
            HueRange::Oranges,
            HslShift {
                hue: -8.0,
                ..HslShift::default()
            },
        ),
        lut: Some(Luts::built_in_id("warm_film")),
        lut_strength: 0.6,
        ..ColorGrade::default()
    };
    let color = |p: &Project, id: &str| p.find_clip(id).unwrap().1.color.clone();
    let graded = SetColor::new("a", Some(grade.clone()))
        .apply(&project)
        .unwrap();
    assert_eq!(Some(grade.clone()), color(&graded, "a"));
    // A neutral grade takes it away; text and sound have no colour.
    let neutral = SetColor::new("a", Some(ColorGrade::default()))
        .apply(&graded)
        .unwrap();
    assert_eq!(None, color(&neutral, "a"));
    assert!(
        SetColor::new("music", Some(grade.clone()))
            .apply(&project)
            .is_err()
    );

    assert_eq!(1, PasteColor::targets(&graded, "a"));
    let pasted = PasteColor::new("a").apply(&graded).unwrap();
    assert_eq!(Some(grade), color(&pasted, "b"));
    assert_eq!(None, color(&pasted, "music"));
    assert_eq!(None, color(&pasted, "c"));

    let json = ProjectJson::new();
    assert_eq!(pasted, json.decode(&json.encode(&pasted)).unwrap());
}

#[test]
fn reset_clears_every_hue_range_and_paste_carries_them() {
    let clip = |id: &str| Clip {
        source: Some(MediaRef::new(id, 0, 1_000_000)),
        ..Clip::new(id, ClipType::Video, 0, 1_000_000)
    };
    let project = Project {
        layers: vec![Layer {
            clips: vec![Arc::new(clip("a")), Arc::new(clip("b"))],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Colour")
    };
    // Every range shifted, and nothing else.
    let grade = ColorGrade {
        hsl: HueRange::ALL
            .iter()
            .enumerate()
            .map(|(i, &range)| {
                let n = i as f32 + 1.0;
                (
                    range,
                    HslShift {
                        hue: n,
                        saturation: -2.0 * n,
                        luminance: 3.0 * n,
                    },
                )
            })
            .collect(),
        ..ColorGrade::default()
    };
    let color = |p: &Project, id: &str| p.find_clip(id).unwrap().1.color.clone();
    let graded = SetColor::new("a", Some(grade.clone()))
        .apply(&project)
        .unwrap();
    assert_eq!(Some(grade.clone()), color(&graded, "a"));

    let pasted = PasteColor::new("a").apply(&graded).unwrap();
    let carried = color(&pasted, "b").unwrap();
    assert_eq!(HueRange::ALL.len(), carried.hsl.len());
    assert_eq!(grade.hsl, carried.hsl);

    // Reset grade (the Color tab's Reset) takes the whole grade away, every range with it.
    let reset = SetColor::new("a", None).apply(&pasted).unwrap();
    assert_eq!(None, color(&reset, "a"));
    assert_eq!(Some(grade), color(&reset, "b"));
}
