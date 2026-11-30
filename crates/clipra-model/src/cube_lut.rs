//! 3D colour lookup tables (#28): the `.cube` parser ([`CubeLut::parse`]) and the LUTs Clipra
//! ships ([`Luts`]).
//!
//! Ported from the mobile `CubeLut.kt`.

use std::sync::OnceLock;

use crate::kotlin::coerce_in;

/// A 3D colour lookup table (#28): `size` points per side, red changing fastest, as a `.cube`
/// file lists them. `values` holds red, green and blue for each point. Colours are looked up
/// between `domain_min` and `domain_max` (0 to 1 unless the file says otherwise) and blended
/// between the eight nearest points.
#[derive(Clone, Debug, PartialEq)]
pub struct CubeLut {
    size: i32,
    values: Vec<f32>,
    title: Option<String>,
    domain_min: [f32; 3],
    domain_max: [f32; 3],
}

/// A `.cube` file that can't be used, and why.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CubeError(pub String);

impl CubeError {
    fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }
}

impl CubeLut {
    pub const MIN_SIZE: i32 = 2;
    pub const MAX_SIZE: i32 = 129;

    /// A table of `size` points a side, `values` (size³ colours) in `.cube` order, with the
    /// mobile defaults of no title and a 0 to 1 domain.
    ///
    /// # Panics
    ///
    /// When `size` is outside [`Self::MIN_SIZE`] to [`Self::MAX_SIZE`] or `values` doesn't hold
    /// size³ colours, as the mobile constructor's `require` throws.
    pub fn new(size: i32, values: Vec<f32>) -> Self {
        Self::with_domain(size, values, None, [0.0; 3], [1.0; 3])
    }

    /// A table with a `title` and a domain.
    ///
    /// # Panics
    ///
    /// As [`Self::new`].
    pub fn with_domain(
        size: i32,
        values: Vec<f32>,
        title: Option<String>,
        domain_min: [f32; 3],
        domain_max: [f32; 3],
    ) -> Self {
        assert!(
            (Self::MIN_SIZE..=Self::MAX_SIZE).contains(&size),
            "A LUT has {} to {} points a side",
            Self::MIN_SIZE,
            Self::MAX_SIZE
        );
        assert!(
            values.len() == (size * size * size * 3) as usize,
            "A LUT needs size³ colours"
        );
        Self {
            size,
            values,
            title,
            domain_min,
            domain_max,
        }
    }

    pub fn size(&self) -> i32 {
        self.size
    }

    pub fn values(&self) -> &[f32] {
        &self.values
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn domain_min(&self) -> [f32; 3] {
        self.domain_min
    }

    pub fn domain_max(&self) -> [f32; 3] {
        self.domain_max
    }

    /// The colour at point (`r`, `g`, `b`), as an index into [`Self::values`].
    pub fn index(&self, r: i32, g: i32, b: i32) -> usize {
        (((b * self.size + g) * self.size + r) * 3) as usize
    }

    /// `rgb` (0 to 1 each) looked up in the table.
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size - 1;
        let position = [0, 1, 2].map(|channel| {
            let span = self.domain_max[channel] - self.domain_min[channel];
            coerce_in((rgb[channel] - self.domain_min[channel]) / span, 0.0, 1.0) * n as f32
        });
        let low = position.map(|p| (p.floor() as i32).min(n - 1).max(0));
        let t = [0, 1, 2].map(|i| position[i] - low[i] as f32);
        let mut out = [0.0f32; 3];
        for corner in 0..8 {
            let dr = corner & 1;
            let dg = (corner >> 1) & 1;
            let db = (corner >> 2) & 1;
            let weight = (if dr == 1 { t[0] } else { 1.0 - t[0] })
                * (if dg == 1 { t[1] } else { 1.0 - t[1] })
                * (if db == 1 { t[2] } else { 1.0 - t[2] });
            if weight == 0.0 {
                continue;
            }
            let i = self.index(low[0] + dr, low[1] + dg, low[2] + db);
            for c in 0..3 {
                out[c] += self.values[i + c] * weight;
            }
        }
        out
    }

    /// A table that changes nothing (33 points a side on mobile by default).
    pub fn identity(size: i32) -> CubeLut {
        Self::of(size, |c| c)
    }

    /// A table of `size` points a side filled from `map`.
    ///
    /// # Panics
    ///
    /// When `size` is outside [`Self::MIN_SIZE`] to [`Self::MAX_SIZE`].
    pub fn of(size: i32, map: impl Fn([f32; 3]) -> [f32; 3]) -> CubeLut {
        assert!(
            (Self::MIN_SIZE..=Self::MAX_SIZE).contains(&size),
            "A LUT has {} to {} points a side",
            Self::MIN_SIZE,
            Self::MAX_SIZE
        );
        let mut values = Vec::with_capacity((size * size * size * 3) as usize);
        let n = (size - 1) as f32;
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    let out = map([r as f32 / n, g as f32 / n, b as f32 / n]);
                    values.extend(out.map(|c| coerce_in(c, 0.0, 1.0)));
                }
            }
        }
        CubeLut::new(size, values)
    }

    /// Reads a `.cube` file (Adobe's format): `LUT_3D_SIZE`, optional `TITLE` and
    /// `DOMAIN_MIN`/`DOMAIN_MAX`, comments after `#`, then size³ lines of three numbers.
    /// One-dimensional tables are refused, as is anything malformed.
    pub fn parse(text: &str) -> Result<CubeLut, CubeError> {
        let mut size = 0i32;
        let mut title: Option<String> = None;
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        let mut values: Option<Vec<f32>> = None;
        let mut count = 0usize;
        // Kotlin's `lineSequence` splits at \n, \r\n and \r; the empty lines this leaves
        // between \r and \n are skipped as every empty line is.
        for raw in text.split(['\n', '\r']) {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some(first) = line.chars().next() else {
                continue;
            };
            if first.is_alphabetic() {
                let (key, rest) = match line.split_once(' ') {
                    Some((key, rest)) => (key, rest.trim()),
                    None => (line, ""),
                };
                match key.to_uppercase().as_str() {
                    "TITLE" => title = Some(rest.trim_matches('"').to_string()),
                    "LUT_3D_SIZE" => {
                        size = rest.parse().map_err(|_| CubeError::new("size"))?;
                    }
                    "LUT_1D_SIZE" => return Err(CubeError::new("one-dimensional")),
                    "DOMAIN_MIN" => domain_min = triple(rest)?,
                    "DOMAIN_MAX" => domain_max = triple(rest)?,
                    // LUT_3D_INPUT_RANGE and other keywords don't change the table.
                    _ => {}
                }
                continue;
            }
            if !(Self::MIN_SIZE..=Self::MAX_SIZE).contains(&size) {
                return Err(CubeError::new("size"));
            }
            let table = values.get_or_insert_with(|| vec![0.0; (size * size * size * 3) as usize]);
            if count * 3 >= table.len() {
                return Err(CubeError::new("too many points"));
            }
            let rgb = triple(line)?;
            table[count * 3..count * 3 + 3].copy_from_slice(&rgb);
            count += 1;
        }
        let table = values.ok_or_else(|| CubeError::new("no points"))?;
        let points = (size * size * size) as usize;
        if count != points {
            return Err(CubeError::new(format!("{count} of {points}")));
        }
        if (0..3).any(|i| domain_max[i] <= domain_min[i]) {
            return Err(CubeError::new("domain"));
        }
        // A size changed after the points began: the mobile constructor refuses it.
        if table.len() != points * 3 {
            return Err(CubeError::new("A LUT needs size³ colours"));
        }
        Ok(CubeLut::with_domain(
            size, table, title, domain_min, domain_max,
        ))
    }
}

fn triple(text: &str) -> Result<[f32; 3], CubeError> {
    let parts: Vec<&str> = text.split([' ', '\t']).filter(|p| !p.is_empty()).collect();
    if parts.len() != 3 {
        return Err(CubeError::new(format!("not three numbers: {text}")));
    }
    let mut rgb = [0.0f32; 3];
    for (i, part) in parts.iter().enumerate() {
        rgb[i] = to_float_or_null(part).ok_or_else(|| CubeError::new(text))?;
    }
    Ok(rgb)
}

/// Kotlin's `String.toFloatOrNull` (Java's `Float.parseFloat` grammar) for what a `.cube` file
/// can hold: a decimal with an optional sign, point and exponent, an optional `f`/`F`/`d`/`D`
/// suffix, or `NaN` and `Infinity`. Rust's own `inf` and `nan` spellings are refused, as Java
/// refuses them. Hexadecimal floats, which Java also reads, are refused here.
fn to_float_or_null(text: &str) -> Option<f32> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned == "NaN" || unsigned == "Infinity" {
        return text.parse().ok();
    }
    let number = text.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(text);
    if !number
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
    {
        return None;
    }
    number.parse().ok()
}

/// The LUTs Clipra ships (#28), made from formulas here rather than files, and how LUTs are
/// named in a [`ColorGrade`](crate::clip::ColorGrade): `builtin:<name>` or `imported:<id>` for a
/// `.cube` file the user imported.
pub struct Luts;

impl Luts {
    pub const BUILT_IN: &'static str = "builtin:";
    pub const IMPORTED: &'static str = "imported:";

    /// The built-in looks, in the order the LUT tab lists them.
    pub const BUILT_IN_NAMES: [&'static str; 5] = [
        "teal_orange",
        "warm_film",
        "cool_night",
        "silver_mono",
        "faded",
    ];

    const SIZE: i32 = 33;

    pub fn built_in_id(name: &str) -> String {
        format!("{}{name}", Self::BUILT_IN)
    }

    /// The built-in LUT with `id`, or `None` when `id` isn't one. Each is made once, when first
    /// asked for.
    pub fn built_in(id: &str) -> Option<&'static CubeLut> {
        static CACHE: [OnceLock<CubeLut>; Luts::BUILT_IN_NAMES.len()] =
            [const { OnceLock::new() }; Luts::BUILT_IN_NAMES.len()];
        let name = id.strip_prefix(Self::BUILT_IN)?;
        let index = Self::BUILT_IN_NAMES.iter().position(|n| *n == name)?;
        Some(CACHE[index].get_or_init(|| CubeLut::of(Self::SIZE, |c| look(name, c))))
    }

    /// Fixed points of a ramp from dark to light, for a swatch of the look (2 steps on mobile
    /// by default).
    pub fn swatch(lut: &CubeLut, steps: i32) -> Vec<[f32; 3]> {
        (0..steps)
            .map(|i| {
                let v = 0.15 + 0.7 * i as f32 / (steps - 1).max(1) as f32;
                lut.sample([v * 1.05, v, v * 0.9])
            })
            .collect()
    }
}

fn look(name: &str, c: [f32; 3]) -> [f32; 3] {
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    match name {
        // Shadows toward teal, light toward orange.
        "teal_orange" => {
            let shadow = 1.0 - smooth(0.15, 0.6, luma);
            let light = smooth(0.35, 0.9, luma);
            [
                c[0] - 0.08 * shadow + 0.08 * light,
                c[1] + 0.02 * shadow + 0.02 * light,
                c[2] + 0.1 * shadow - 0.08 * light,
            ]
        }
        // A soft S-curve, lifted blacks and a warm cast.
        "warm_film" => {
            let it = curve(c, 0.06, 0.96, 0.25);
            [it[0] * 1.05 + 0.01, it[1] * 1.0, it[2] * 0.9]
        }
        // Darker and bluer, with cyan shadows.
        "cool_night" => [c[0] * 0.82, c[1] * 0.9 + 0.02, c[2] * 1.05 + 0.05],
        // Black and white with a little contrast.
        "silver_mono" => curve([luma, luma, luma], 0.02, 0.98, 0.35),
        // Washed out: lifted blacks, softer whites, less colour.
        "faded" => c.map(|x| 0.1 + 0.82 * (luma + (x - luma) * 0.7)),
        _ => c,
    }
}

/// From `black` to `white` along an S-curve of `strength`.
fn curve(c: [f32; 3], black: f32, white: f32, strength: f32) -> [f32; 3] {
    c.map(|x| {
        let s = x * x * (3.0 - 2.0 * x);
        black + (white - black) * (x + (s - x) * strength)
    })
}

fn smooth(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = coerce_in((x - edge0) / (edge1 - edge0), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
