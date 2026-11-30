//! What a [`ColorGrade`] does to one pixel (#28), in the order the grade shader does it:
//! exposure, white balance (temperature and tint), contrast, saturation, the HSL ranges, the LUT
//! at its strength, then the vignette. Colours are 0 to 1 as stored (sRGB). The grade shader is a
//! line-by-line port of [`ColorMath::apply`], and the golden test holds the two together, so the
//! maths here stays in `f32`, as the mobile `Float` maths does.
//!
//! Also [`ColorStats`] and [`AutoColor`], the Auto button. Ported from the mobile `ColorMath.kt`.

use crate::clip::{ColorGrade, HueRange};
use crate::cube_lut::CubeLut;
use crate::kotlin::coerce_in;

pub struct ColorMath;

impl ColorMath {
    pub const GAMMA: f32 = 2.2;
    pub const TEMPERATURE: f32 = 0.2;
    pub const TINT: f32 = 0.15;
    pub const CONTRAST: f32 = 0.8;
    pub const HUE_DEGREES: f32 = 30.0;
    pub const LUMINANCE: f32 = 0.5;
    pub const CHROMA_WEIGHT: f32 = 4.0;
    pub const VIGNETTE_DARK: f32 = 0.75;
    pub const VIGNETTE_LIGHT: f32 = 0.5;

    /// The colour `rgb` at (`u`, `v`) of the picture (0 to 1 from a corner) once graded.
    pub fn apply(
        rgb: [f32; 3],
        u: f32,
        v: f32,
        grade: &ColorGrade,
        lut: Option<&CubeLut>,
    ) -> [f32; 3] {
        let mut c = rgb;
        // Exposure in stops, as light: a sRGB value scales by 2^(stops / 2.2).
        let gain = pow(2.0, grade.exposure / 100.0 / Self::GAMMA);
        c = c.map(|x| x * gain);
        // White balance: warmer adds red and takes blue; tint takes green toward magenta.
        let t = grade.temperature / 100.0;
        let tint = grade.tint / 100.0;
        c[0] *= 1.0 + Self::TEMPERATURE * t;
        c[2] *= 1.0 - Self::TEMPERATURE * t;
        c[1] *= 1.0 - Self::TINT * tint;
        let k = 1.0 + Self::CONTRAST * grade.contrast / 100.0;
        c = c.map(|x| (x - 0.5) * k + 0.5);
        let s = 1.0 + grade.saturation / 100.0;
        let luma = Self::luma(c);
        c = c.map(|x| coerce_in(luma + (x - luma) * s, 0.0, 1.0));
        if grade.hsl.values().any(|shift| !shift.is_neutral()) {
            c = hsl(c, &Self::shifts(grade));
        }
        if let Some(lut) = lut
            && grade.lut_strength > 0.0
        {
            let looked = lut.sample(c);
            c = [0, 1, 2].map(|i| c[i] + (looked[i] - c[i]) * grade.lut_strength);
        }
        let vignette = grade.vignette / 100.0;
        if vignette != 0.0 {
            let dx = (u - 0.5) * 2.0;
            let dy = (v - 0.5) * 2.0;
            let f = smoothstep(0.3, 1.0, (dx * dx + dy * dy).sqrt() / 2f32.sqrt());
            c = if vignette > 0.0 {
                c.map(|x| x * (1.0 - Self::VIGNETTE_DARK * vignette * f))
            } else {
                c.map(|x| x + (1.0 - x) * -vignette * Self::VIGNETTE_LIGHT * f)
            };
        }
        c.map(|x| coerce_in(x, 0.0, 1.0))
    }

    /// The eight ranges' shifts as hue, saturation and luminance (-1 to 1), in range order.
    pub fn shifts(grade: &ColorGrade) -> [f32; HueRange::ALL.len() * 3] {
        let mut shifts = [0.0; HueRange::ALL.len() * 3];
        for (i, range) in HueRange::ALL.iter().enumerate() {
            let Some(shift) = grade.hsl.get(range) else {
                continue;
            };
            shifts[i * 3] = shift.hue / 100.0;
            shifts[i * 3 + 1] = shift.saturation / 100.0;
            shifts[i * 3 + 2] = shift.luminance / 100.0;
        }
        shifts
    }

    /// The shader's HSL to RGB: hue in degrees, saturation and lightness 0 to 1.
    pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
        let offsets = [0.0f32, 4.0, 2.0];
        offsets.map(|offset| {
            let k = coerce_in((modulo(h / 60.0 + offset, 6.0) - 3.0).abs() - 1.0, 0.0, 1.0);
            l + s * (k - 0.5) * (1.0 - (2.0 * l - 1.0).abs())
        })
    }

    pub fn luma(c: [f32; 3]) -> f32 {
        0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
    }

    /// log2, for Auto.
    pub(crate) fn log2(x: f32) -> f32 {
        ((x as f64).ln() / 2f64.ln()) as f32
    }
}

/// The HSL ranges: a colour's hue falls between two range centres and takes their shifts in
/// proportion; greys (little chroma) barely move.
fn hsl(c: [f32; 3], shifts: &[f32]) -> [f32; 3] {
    let max = c[0].max(c[1].max(c[2]));
    let min = c[0].min(c[1].min(c[2]));
    let chroma = max - min;
    if chroma <= 0.0 {
        return c;
    }
    let l = (max + min) / 2.0;
    let s = chroma / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == c[0] {
        60.0 * modulo((c[1] - c[2]) / chroma, 6.0)
    } else if max == c[1] {
        60.0 * ((c[2] - c[0]) / chroma + 2.0)
    } else {
        60.0 * ((c[0] - c[1]) / chroma + 4.0)
    };
    let ranges = HueRange::ALL;
    let mut i = ranges.len() - 1;
    for (j, range) in ranges.iter().enumerate() {
        if h >= range.degrees() {
            i = j;
        }
    }
    let next = (i + 1) % ranges.len();
    let end = if next == 0 {
        360.0
    } else {
        ranges[next].degrees()
    };
    let t = (h - ranges[i].degrees()) / (end - ranges[i].degrees());
    let f = coerce_in(chroma * ColorMath::CHROMA_WEIGHT, 0.0, 1.0);
    let shift = |n: usize| (shifts[i * 3 + n] * (1.0 - t) + shifts[next * 3 + n] * t) * f;
    let hue = modulo(h + shift(0) * ColorMath::HUE_DEGREES, 360.0);
    let sat = coerce_in(s * (1.0 + shift(1)), 0.0, 1.0);
    let lum = coerce_in(l * (1.0 + ColorMath::LUMINANCE * shift(2)), 0.0, 1.0);
    ColorMath::hsl_to_rgb(hue, sat, lum)
}

/// GLSL's `mod`: the remainder of flooring division.
fn modulo(x: f32, y: f32) -> f32 {
    x - y * (x / y).floor()
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = coerce_in((x - edge0) / (edge1 - edge0), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Kotlin's `Float.pow`, which works in `Double`.
fn pow(x: f32, y: f32) -> f32 {
    (x as f64).powf(y as f64) as f32
}

/// What Auto looks at in a frame (#28): the average of each channel, the average lightness, the
/// darkest and lightest 2 percent and how colourful it is, all 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStats {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub luma: f32,
    pub low: f32,
    pub high: f32,
    pub chroma: f32,
}

impl ColorStats {
    /// The statistics of ARGB `pixels` (as the mobile `IntArray` holds them).
    pub fn of(pixels: &[i32]) -> ColorStats {
        let mut histogram = [0i32; 256];
        let mut r = 0.0f64;
        let mut g = 0.0f64;
        let mut b = 0.0f64;
        let mut chroma = 0.0f64;
        for &pixel in pixels {
            let red = ((pixel >> 16) & 0xFF) as f32 / 255.0;
            let green = ((pixel >> 8) & 0xFF) as f32 / 255.0;
            let blue = (pixel & 0xFF) as f32 / 255.0;
            r += red as f64;
            g += green as f64;
            b += blue as f64;
            chroma += (red.max(green.max(blue)) - red.min(green.min(blue))) as f64;
            histogram[(ColorMath::luma([red, green, blue]) * 255.0) as i32 as usize] += 1;
        }
        let n = pixels.len().max(1) as i32;
        let percentile = |p: f32| -> f32 {
            let mut seen = 0i32;
            for (i, count) in histogram.iter().enumerate() {
                seen += count;
                if seen as f32 >= p * n as f32 {
                    return i as f32 / 255.0;
                }
            }
            1.0
        };
        let mean = [r, g, b].map(|sum| (sum / n as f64) as f32);
        ColorStats {
            red: mean[0],
            green: mean[1],
            blue: mean[2],
            luma: ColorMath::luma(mean),
            low: percentile(0.02),
            high: percentile(0.98),
            chroma: (chroma / n as f64) as f32,
        }
    }
}

/// Auto (#28): a grade that brings a frame toward a balanced exposure, a full range of tones and
/// neutral greys, correcting casts by half so the look of the footage stays.
pub struct AutoColor;

impl AutoColor {
    const TARGET_LUMA: f32 = 0.45;
    const TARGET_SPREAD: f32 = 0.85;
    const CAST: f32 = 0.5;
    const MAX_EXPOSURE: f32 = 60.0;
    const MAX_CONTRAST: f32 = 40.0;
    const MAX_CAST: f32 = 50.0;
    const DULL: f32 = 0.12;
    const DULL_BOOST: f32 = 10.0;

    pub fn grade(stats: &ColorStats) -> ColorGrade {
        let luma = stats.luma.max(0.02);
        // Stops that bring the average to mid-grey, as the exposure slider counts them.
        let exposure = coerce_in(
            100.0 * ColorMath::GAMMA * ColorMath::log2(Self::TARGET_LUMA / luma),
            -Self::MAX_EXPOSURE,
            Self::MAX_EXPOSURE,
        );
        let spread = (stats.high - stats.low).max(0.05);
        let contrast = coerce_in(
            (Self::TARGET_SPREAD / spread - 1.0) / ColorMath::CONTRAST * 100.0,
            -Self::MAX_CONTRAST,
            Self::MAX_CONTRAST,
        );
        // Grey world: equal red and blue, and green between them.
        let warm_blue = stats.red + stats.blue;
        let temperature = if warm_blue <= 0.0 {
            0.0
        } else {
            coerce_in(
                Self::CAST * (stats.blue - stats.red) / (ColorMath::TEMPERATURE * warm_blue)
                    * 100.0,
                -Self::MAX_CAST,
                Self::MAX_CAST,
            )
        };
        let tint = if stats.green <= 0.0 {
            0.0
        } else {
            coerce_in(
                Self::CAST * (1.0 - warm_blue / 2.0 / stats.green) / ColorMath::TINT * 100.0,
                -Self::MAX_CAST,
                Self::MAX_CAST,
            )
        };
        let saturation = if stats.chroma < Self::DULL {
            Self::DULL_BOOST
        } else {
            0.0
        };
        // Kotlin's `round` takes ties to the even integer.
        ColorGrade {
            exposure: exposure.round_ties_even(),
            contrast: contrast.round_ties_even(),
            saturation,
            temperature: temperature.round_ties_even(),
            tint: tint.round_ties_even(),
            ..ColorGrade::default()
        }
    }
}
