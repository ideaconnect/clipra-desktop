//! The cutout's arithmetic (#50, #51), shared by the mask cache and the compositor's shader
//! (the cutout shader ports [`CutoutMath::alpha`], [`CutoutMath::key_alpha`] and
//! [`CutoutMath::despill`] line by line):
//! - the segmentation model gives each pixel a confidence that it belongs to a person;
//! - [`CutoutMath::smooth`] steadies it from frame to frame, so edges don't flicker, while
//!   following motion;
//! - [`CutoutMath::alpha`] turns it into how much of the pixel is kept;
//! - a chroma key instead keeps a pixel by how far its colour is from the key's
//!   ([`CutoutMath::key_alpha`]) and takes the key's tint off what stays
//!   ([`CutoutMath::despill`]).
//!
//! Ported from the mobile `CutoutMath.kt`.

use crate::kotlin::coerce_in;

pub struct CutoutMath;

impl CutoutMath {
    /// The side of the square masks, as the selfie segmenter outputs them.
    pub const MASK_SIZE: i32 = 256;

    /// The share of the last frame kept where nothing moves.
    const KEEP: f32 = 0.7;

    /// A change this large (in confidence) is motion, not wavering, and is taken at once.
    const MOTION: f32 = 0.35;

    const FRINGE_FROM: f32 = 0.08;
    const FRINGE_TO: f32 = 0.6;

    pub const LUMA_R: f32 = 0.2126;
    pub const LUMA_G: f32 = 0.7152;
    pub const LUMA_B: f32 = 0.0722;

    /// BT.709's chroma scales: Cb and Cr each span about -0.5 to 0.5.
    pub const CB_SCALE: f32 = 0.5389;
    pub const CR_SCALE: f32 = 0.6350;

    /// Similarity 1 keys out every colour within this chroma distance of the key.
    pub const KEY_REACH: f32 = 0.4;

    /// The soft edge after it: at least this, up to this plus [`Self::KEY_SOFT`] at
    /// Smoothness 1.
    pub const KEY_SOFT_MIN: f32 = 0.01;
    pub const KEY_SOFT: f32 = 0.25;

    /// How far past the edge the key's tint is still taken off.
    pub const SPILL_REACH: f32 = 0.12;

    /// The edges [`Self::guess_key`] looks at: a tenth of the short side.
    const BORDER: i32 = 10;

    /// Colours with a spread (max minus min of 0 to 255) under this are too grey to key.
    const STRONG: i32 = 60;

    /// Hue buckets of 15 degrees.
    const HUES: i32 = 24;

    /// How much of a pixel is kept for the model's confidence `m` (0 to 1). The firm edge sits a
    /// little inside the model's 50 % line and narrows as `edge_refine` goes up (a soft 0.3
    /// either side at 0, a crisp 0.08 at 1). The soft fringe, where the model is unsure (hair,
    /// fingers, motion blur), is kept partly see-through by `hair_detail`.
    pub fn alpha(m: f32, edge_refine: f32, hair_detail: f32) -> f32 {
        let center = 0.5 + 0.15 * edge_refine;
        let width = 0.3 - 0.22 * edge_refine;
        let firm = Self::smoothstep(center - width, center + width, m);
        let soft = Self::smoothstep(Self::FRINGE_FROM, Self::FRINGE_TO, m);
        firm.max(soft * hair_detail)
    }

    /// This frame's confidence, steadied by the last frame's: small changes (the model wavering
    /// on a still edge) mostly keep the last value, large ones (real motion) take the new one at
    /// once. `previous`, `current` and `out` are masks of the same size; to write over
    /// `previous`, as the mobile code may, use [`Self::smooth_in_place`].
    pub fn smooth(previous: &[f32], current: &[f32], out: &mut [f32]) {
        for (i, c) in current.iter().enumerate() {
            out[i] = Self::steadied(previous[i], *c);
        }
    }

    /// [`Self::smooth`] with `previous` as its `out`, as the mask cache uses it.
    pub fn smooth_in_place(previous: &mut [f32], current: &[f32]) {
        for (i, c) in current.iter().enumerate() {
            previous[i] = Self::steadied(previous[i], *c);
        }
    }

    fn steadied(previous: f32, current: f32) -> f32 {
        let change = (current - previous).abs();
        let keep = Self::KEEP * coerce_in(1.0 - change / Self::MOTION, 0.0, 1.0);
        current + keep * (previous - current)
    }

    /// The colour `r`, `g`, `b` (0 to 1) as BT.709 chroma (blue and red difference, each about
    /// -0.5 to 0.5): brightness left out, so the shadows and highlights of a green screen stay
    /// close to its colour.
    pub fn chroma(r: f32, g: f32, b: f32) -> [f32; 2] {
        let y = Self::LUMA_R * r + Self::LUMA_G * g + Self::LUMA_B * b;
        [(b - y) * Self::CB_SCALE, (r - y) * Self::CR_SCALE]
    }

    /// How far apart two colours' chroma are.
    pub fn chroma_distance(r: f32, g: f32, b: f32, key: [f32; 2]) -> f32 {
        let c = Self::chroma(r, g, b);
        let db = c[0] - key[0];
        let dr = c[1] - key[1];
        (db * db + dr * dr).sqrt()
    }

    /// How much of a pixel a chroma key (#51) keeps, from its chroma's `distance` to the key's:
    /// nothing within the similarity, all of it past the soft edge after it.
    pub fn key_alpha(distance: f32, similarity: f32, smoothness: f32) -> f32 {
        let near = similarity * Self::KEY_REACH;
        Self::smoothstep(
            near,
            near + Self::KEY_SOFT_MIN + smoothness * Self::KEY_SOFT,
            distance,
        )
    }

    /// What is left of the key's tint on a kept pixel: up to `spill` of it is taken off, by
    /// moving the colour towards its own grey, most where the colour is nearest the key.
    pub fn despill(
        rgb: [f32; 3],
        distance: f32,
        similarity: f32,
        smoothness: f32,
        spill: f32,
    ) -> [f32; 3] {
        let near = similarity * Self::KEY_REACH;
        let tint = 1.0
            - Self::smoothstep(
                near,
                near + smoothness * Self::KEY_SOFT + Self::SPILL_REACH,
                distance,
            );
        let amount = spill * tint;
        let y = Self::LUMA_R * rgb[0] + Self::LUMA_G * rgb[1] + Self::LUMA_B * rgb[2];
        rgb.map(|c| c + (y - c) * amount)
    }

    /// The colour a chroma key should take out of a picture (`pixels`, ARGB as the mobile
    /// `IntArray` holds them, `width` × `height`): the commonest strong colour around its edges,
    /// where a green or blue screen shows behind the subject; `None` when the edges have no
    /// strong colour.
    pub fn guess_key(pixels: &[i32], width: i32, height: i32) -> Option<i64> {
        let band = (width.min(height) / Self::BORDER).max(1);
        let mut buckets = [[0i64; 4]; Self::HUES as usize];
        for y in 0..height {
            for x in 0..width {
                if x >= band && x < width - band && y >= band && y < height - band {
                    continue;
                }
                let p = pixels[(y * width + x) as usize];
                let r = (p >> 16) & 0xFF;
                let g = (p >> 8) & 0xFF;
                let b = p & 0xFF;
                let max = r.max(g.max(b));
                let min = r.min(g.min(b));
                if max - min < Self::STRONG {
                    continue;
                }
                let spread = (max - min) as f32;
                let hue = if max == r {
                    60.0 * ((g - b) as f32 / spread).rem_euclid(6.0)
                } else if max == g {
                    60.0 * ((b - r) as f32 / spread + 2.0)
                } else {
                    60.0 * ((r - g) as f32 / spread + 4.0)
                };
                let index =
                    ((hue / 360.0 * Self::HUES as f32) as i32).clamp(0, Self::HUES - 1) as usize;
                let bucket = &mut buckets[index];
                bucket[0] += 1;
                bucket[1] += r as i64;
                bucket[2] += g as i64;
                bucket[3] += b as i64;
            }
        }
        // The first of the commonest, as Kotlin's `maxBy` picks it.
        let mut best = &buckets[0];
        for bucket in &buckets[1..] {
            if bucket[0] > best[0] {
                best = bucket;
            }
        }
        if best[0] == 0 {
            return None;
        }
        let n = best[0];
        Some(0xFF000000 | ((best[1] / n) << 16) | ((best[2] / n) << 8) | (best[3] / n))
    }

    pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = coerce_in((x - edge0) / (edge1 - edge0), 0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}
