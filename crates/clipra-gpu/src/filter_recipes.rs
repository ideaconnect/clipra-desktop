//! What each of the 24 filters (#25) does in the filter pass: its CSS filter functions as one
//! colour matrix, how it samples, and the overlay on top. Ported from the mobile
//! `FilterRecipes.kt`; the recipes follow design/canvas/Filters.dc.html.

use std::collections::HashMap;
use std::sync::OnceLock;

use clipra_model::BlendMode;

/// A colour transform r' = m0 r + m1 g + m2 b + m3 (and so on for g and b), as CSS filter
/// functions define them (Filter Effects Module, "filter functions").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorMatrix {
    rows: [f32; 12],
}

impl ColorMatrix {
    pub const IDENTITY: ColorMatrix = Self::linear([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    pub const fn new(rows: [f32; 12]) -> Self {
        Self { rows }
    }

    /// This matrix, then `next`.
    pub fn then(&self, next: &ColorMatrix) -> ColorMatrix {
        let mut out = [0.0f32; 12];
        for row in 0..3 {
            for col in 0..4 {
                let mut sum = if col == 3 {
                    next.rows[row * 4 + 3]
                } else {
                    0.0
                };
                for k in 0..3 {
                    sum += next.rows[row * 4 + k] * self.rows[k * 4 + col];
                }
                out[row * 4 + col] = sum;
            }
        }
        ColorMatrix { rows: out }
    }

    pub fn apply(&self, r: f32, g: f32, b: f32) -> [f32; 3] {
        std::array::from_fn(|row| {
            self.rows[row * 4] * r
                + self.rows[row * 4 + 1] * g
                + self.rows[row * 4 + 2] * b
                + self.rows[row * 4 + 3]
        })
    }

    /// A column-major 4 x 4 for the shader, applied to vec4(rgb, 1).
    pub fn to_gl(&self) -> [f32; 16] {
        let mut gl = [0.0f32; 16];
        for row in 0..3 {
            for col in 0..4 {
                gl[col * 4 + row] = self.rows[row * 4 + col];
            }
        }
        gl[15] = 1.0;
        gl
    }

    pub fn chain(steps: &[ColorMatrix]) -> ColorMatrix {
        steps
            .iter()
            .fold(Self::IDENTITY, |acc, step| acc.then(step))
    }

    pub fn saturate(s: f32) -> ColorMatrix {
        Self::linear([
            0.213 + 0.787 * s,
            0.715 - 0.715 * s,
            0.072 - 0.072 * s,
            0.213 - 0.213 * s,
            0.715 + 0.285 * s,
            0.072 - 0.072 * s,
            0.213 - 0.213 * s,
            0.715 - 0.715 * s,
            0.072 + 0.928 * s,
        ])
    }

    pub fn grayscale(amount: f32) -> ColorMatrix {
        let a = 1.0 - amount;
        Self::linear([
            0.2126 + 0.7874 * a,
            0.7152 - 0.7152 * a,
            0.0722 - 0.0722 * a,
            0.2126 - 0.2126 * a,
            0.7152 + 0.2848 * a,
            0.0722 - 0.0722 * a,
            0.2126 - 0.2126 * a,
            0.7152 - 0.7152 * a,
            0.0722 + 0.9278 * a,
        ])
    }

    pub fn sepia(amount: f32) -> ColorMatrix {
        let a = 1.0 - amount;
        Self::linear([
            0.393 + 0.607 * a,
            0.769 - 0.769 * a,
            0.189 - 0.189 * a,
            0.349 - 0.349 * a,
            0.686 + 0.314 * a,
            0.168 - 0.168 * a,
            0.272 - 0.272 * a,
            0.534 - 0.534 * a,
            0.131 + 0.869 * a,
        ])
    }

    pub fn hue_rotate(degrees: f32) -> ColorMatrix {
        let radians = (degrees as f64).to_radians();
        let c = radians.cos() as f32;
        let s = radians.sin() as f32;
        Self::linear([
            0.213 + c * 0.787 - s * 0.213,
            0.715 - c * 0.715 - s * 0.715,
            0.072 - c * 0.072 + s * 0.928,
            0.213 - c * 0.213 + s * 0.143,
            0.715 + c * 0.285 + s * 0.140,
            0.072 - c * 0.072 - s * 0.283,
            0.213 - c * 0.213 - s * 0.787,
            0.715 - c * 0.715 + s * 0.715,
            0.072 + c * 0.928 + s * 0.072,
        ])
    }

    pub fn brightness(b: f32) -> ColorMatrix {
        Self::linear([b, 0.0, 0.0, 0.0, b, 0.0, 0.0, 0.0, b])
    }

    pub fn contrast(c: f32) -> ColorMatrix {
        let offset = 0.5 - 0.5 * c;
        ColorMatrix {
            rows: [
                c, 0.0, 0.0, offset, 0.0, c, 0.0, offset, 0.0, 0.0, c, offset,
            ],
        }
    }

    const fn linear(m: [f32; 9]) -> ColorMatrix {
        ColorMatrix {
            rows: [
                m[0], m[1], m[2], 0.0, m[3], m[4], m[5], 0.0, m[6], m[7], m[8], 0.0,
            ],
        }
    }
}

/// How a filter reads its input before the colour pass; the number is the shader's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Sampling {
    #[default]
    Plain = 0,
    Mosaic = 1,
    RgbSplit = 2,
    Glitch = 3,
    Vhs = 4,
}

/// A gradient stop: `position` 0 to 1 along the gradient, colour as straight RGBA, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub position: f32,
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

/// What a filter lays over the picture, and how it blends.
#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    /// CSS linear-gradient at `degrees` (0 up, 90 right, 180 down).
    Linear {
        degrees: f32,
        stops: Vec<Stop>,
        blend: BlendMode,
    },
    /// CSS radial-gradient at (`x`, `y`) in fractions of the picture, reaching its farthest
    /// corner: an ellipse fitted to the picture, or a circle.
    Radial {
        x: f32,
        y: f32,
        ellipse: bool,
        stops: Vec<Stop>,
        blend: BlendMode,
    },
    /// Thin cyan and magenta lines, 16 per picture height.
    GlitchLines,
    /// Dark lines, 80 per picture height.
    Scanlines,
    /// Film grain: noise per pixel that changes every frame.
    Grain,
    /// A grid of dark dots, 30 across the shorter side.
    Halftone,
}

impl Overlay {
    pub fn blend(&self) -> BlendMode {
        match self {
            Overlay::Linear { blend, .. } | Overlay::Radial { blend, .. } => *blend,
            Overlay::GlitchLines => BlendMode::Screen,
            Overlay::Scanlines => BlendMode::Normal,
            Overlay::Grain => BlendMode::Overlay,
            Overlay::Halftone => BlendMode::Multiply,
        }
    }
}

/// One filter for the filter shader: its CSS filter functions as one `matrix`, how it samples,
/// the `overlay` on top, and for Blur the blur radius (`blur`, a fraction of the shorter side at
/// full strength).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FilterRecipe {
    pub matrix: ColorMatrix,
    pub sampling: Sampling,
    pub overlay: Option<Overlay>,
    pub blur: f32,
}

impl Default for ColorMatrix {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl FilterRecipe {
    fn of(matrix: ColorMatrix) -> Self {
        Self {
            matrix,
            ..Default::default()
        }
    }

    fn with_overlay(matrix: ColorMatrix, overlay: Overlay) -> Self {
        Self {
            matrix,
            overlay: Some(overlay),
            ..Default::default()
        }
    }
}

pub struct FilterRecipes;

fn rgba(r: u8, g: u8, b: u8, a: f32, at: f32) -> Stop {
    Stop {
        position: at,
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn clear(at: f32) -> Stop {
    Stop {
        position: at,
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    }
}

fn vignette(inner: f32, r: u8, g: u8, b: u8, a: f32) -> Overlay {
    Overlay::Radial {
        x: 0.5,
        y: 0.5,
        ellipse: true,
        stops: vec![clear(inner), rgba(r, g, b, a, 1.0)],
        blend: BlendMode::Normal,
    }
}

fn recipes() -> HashMap<&'static str, FilterRecipe> {
    use ColorMatrix as M;
    let chain = M::chain;
    HashMap::from([
        (
            "vivid",
            FilterRecipe::of(chain(&[M::saturate(1.6), M::contrast(1.1)])),
        ),
        (
            "warm",
            FilterRecipe::of(chain(&[
                M::sepia(0.3),
                M::saturate(1.4),
                M::hue_rotate(-12.0),
            ])),
        ),
        (
            "cool",
            FilterRecipe::of(chain(&[
                M::sepia(0.35),
                M::hue_rotate(170.0),
                M::saturate(1.2),
                M::brightness(1.05),
            ])),
        ),
        (
            "cinematic",
            FilterRecipe::with_overlay(
                chain(&[M::contrast(1.2), M::saturate(1.3)]),
                Overlay::Linear {
                    degrees: 180.0,
                    stops: vec![rgba(0, 150, 160, 0.6, 0.0), rgba(255, 140, 60, 0.4, 1.0)],
                    blend: BlendMode::SoftLight,
                },
            ),
        ),
        (
            "matte",
            FilterRecipe::of(chain(&[
                M::contrast(0.78),
                M::brightness(1.12),
                M::saturate(0.85),
            ])),
        ),
        ("mono", FilterRecipe::of(M::grayscale(1.0))),
        (
            "noir",
            FilterRecipe::with_overlay(
                chain(&[M::grayscale(1.0), M::contrast(1.7), M::brightness(0.9)]),
                vignette(0.4, 0, 0, 0, 0.8),
            ),
        ),
        ("sepia", FilterRecipe::of(M::sepia(0.9))),
        (
            "vintage",
            FilterRecipe::with_overlay(
                chain(&[
                    M::sepia(0.5),
                    M::contrast(0.9),
                    M::brightness(1.05),
                    M::saturate(1.2),
                ]),
                vignette(0.45, 40, 20, 0, 0.65),
            ),
        ),
        (
            "film",
            FilterRecipe::with_overlay(
                chain(&[M::sepia(0.18), M::contrast(1.08), M::saturate(0.9)]),
                Overlay::Grain,
            ),
        ),
        (
            "night",
            FilterRecipe::of(chain(&[
                M::brightness(0.55),
                M::sepia(1.0),
                M::hue_rotate(180.0),
                M::saturate(1.6),
            ])),
        ),
        (
            "neon",
            FilterRecipe::of(chain(&[
                M::hue_rotate(250.0),
                M::saturate(2.0),
                M::contrast(1.15),
            ])),
        ),
        (
            "pastel",
            FilterRecipe::of(chain(&[
                M::saturate(0.6),
                M::brightness(1.2),
                M::contrast(0.85),
            ])),
        ),
        (
            "mosaic",
            FilterRecipe {
                sampling: Sampling::Mosaic,
                ..Default::default()
            },
        ),
        (
            "blur",
            FilterRecipe {
                blur: 0.025,
                ..Default::default()
            },
        ),
        (
            "glitch",
            FilterRecipe {
                matrix: M::saturate(1.3),
                sampling: Sampling::Glitch,
                overlay: Some(Overlay::GlitchLines),
                blur: 0.0,
            },
        ),
        (
            "vhs",
            FilterRecipe {
                matrix: chain(&[M::saturate(1.4), M::contrast(1.1)]),
                sampling: Sampling::Vhs,
                overlay: Some(Overlay::Scanlines),
                blur: 0.0,
            },
        ),
        (
            "grain",
            FilterRecipe::with_overlay(M::contrast(1.05), Overlay::Grain),
        ),
        (
            "vignette",
            FilterRecipe::with_overlay(M::IDENTITY, vignette(0.4, 0, 0, 0, 0.8)),
        ),
        (
            "rgb-split",
            FilterRecipe {
                matrix: M::saturate(1.2),
                sampling: Sampling::RgbSplit,
                overlay: Some(Overlay::Linear {
                    degrees: 90.0,
                    stops: vec![
                        rgba(255, 0, 80, 0.45, 0.0),
                        clear(0.35),
                        clear(0.65),
                        rgba(0, 190, 255, 0.45, 1.0),
                    ],
                    blend: BlendMode::Screen,
                }),
                blur: 0.0,
            },
        ),
        (
            "light-leak",
            FilterRecipe::with_overlay(
                M::brightness(1.05),
                Overlay::Radial {
                    x: 0.85,
                    y: 0.15,
                    ellipse: false,
                    stops: vec![
                        rgba(255, 140, 60, 0.95, 0.0),
                        rgba(255, 80, 120, 0.4, 0.35),
                        clear(0.65),
                    ],
                    blend: BlendMode::Screen,
                },
            ),
        ),
        (
            "halftone",
            FilterRecipe::with_overlay(
                chain(&[M::grayscale(0.3), M::contrast(1.2)]),
                Overlay::Halftone,
            ),
        ),
        (
            "duotone",
            FilterRecipe::with_overlay(
                chain(&[M::grayscale(1.0), M::contrast(1.2)]),
                Overlay::Linear {
                    degrees: 135.0,
                    stops: vec![
                        rgba(0x5B, 0x2A, 0x86, 1.0, 0.0),
                        rgba(0xFF, 0x8A, 0x5B, 1.0, 1.0),
                    ],
                    blend: BlendMode::Color,
                },
            ),
        ),
        (
            "soft-glow",
            FilterRecipe::with_overlay(
                chain(&[M::brightness(1.12), M::saturate(1.15), M::contrast(0.95)]),
                Overlay::Radial {
                    x: 0.65,
                    y: 0.4,
                    ellipse: false,
                    stops: vec![rgba(255, 230, 180, 0.6, 0.0), clear(0.6)],
                    blend: BlendMode::Screen,
                },
            ),
        ),
    ])
}

impl FilterRecipes {
    fn all() -> &'static HashMap<&'static str, FilterRecipe> {
        static RECIPES: OnceLock<HashMap<&'static str, FilterRecipe>> = OnceLock::new();
        RECIPES.get_or_init(recipes)
    }

    /// The recipe of filter `type`, or `None` for an effect that isn't a filter.
    pub fn of(r#type: &str) -> Option<&'static FilterRecipe> {
        Self::all().get(r#type)
    }

    pub fn types() -> impl Iterator<Item = &'static str> {
        Self::all().keys().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::filters::Filters;
    use std::collections::HashSet;

    fn assert_color(expected: [f32; 3], actual: [f32; 3]) {
        for i in 0..3 {
            assert!(
                (expected[i] - actual[i]).abs() <= 1e-3,
                "{expected:?} != {actual:?}"
            );
        }
    }

    #[test]
    fn every_filter_has_a_recipe() {
        let all: HashSet<&str> = Filters::ALL.into_iter().collect();
        let recipes: HashSet<&str> = FilterRecipes::types().collect();
        assert_eq!(all, recipes);
    }

    #[test]
    fn neutral_amounts_change_nothing() {
        let color = [0.2f32, 0.5, 0.9];
        for neutral in [
            ColorMatrix::saturate(1.0),
            ColorMatrix::contrast(1.0),
            ColorMatrix::brightness(1.0),
            ColorMatrix::hue_rotate(0.0),
            ColorMatrix::grayscale(0.0),
            ColorMatrix::sepia(0.0),
        ] {
            assert_color(color, neutral.apply(color[0], color[1], color[2]));
        }
    }

    #[test]
    fn grayscale_evens_the_channels() {
        let [r, g, b] = ColorMatrix::grayscale(1.0).apply(0.9, 0.3, 0.1);
        assert!((r - g).abs() <= 1e-4);
        assert!((g - b).abs() <= 1e-4);
        assert!((0.2126f32 * 0.9 + 0.7152 * 0.3 + 0.0722 * 0.1 - r).abs() <= 1e-4);
    }

    #[test]
    fn chains_apply_in_css_order() {
        // brightness(0.5) contrast(2): 0.5 -> 0.25 -> 0.
        let dark_first =
            ColorMatrix::chain(&[ColorMatrix::brightness(0.5), ColorMatrix::contrast(2.0)]);
        assert_color([0.0, 0.0, 0.0], dark_first.apply(0.5, 0.5, 0.5));
        // contrast(2) brightness(0.5): 0.5 -> 0.5 -> 0.25.
        let contrast_first =
            ColorMatrix::chain(&[ColorMatrix::contrast(2.0), ColorMatrix::brightness(0.5)]);
        assert_color([0.25, 0.25, 0.25], contrast_first.apply(0.5, 0.5, 0.5));
    }

    #[test]
    fn the_gl_matrix_is_column_major_with_the_offset_last() {
        let gl = ColorMatrix::contrast(2.0).to_gl();
        assert_eq!(2.0, gl[0]);
        assert_eq!(-0.5, gl[12]);
        assert_eq!(-0.5, gl[13]);
        assert_eq!(1.0, gl[15]);
    }
}
