//! Camera motion between frames (#54), the classical way, with no model: Shi-Tomasi corners in
//! the earlier frame, followed into the later one by pyramidal Lucas-Kanade optical flow, and a
//! shift, turn and scale fitted to them by RANSAC, so that people and things moving across the
//! picture don't count. Plain Rust on small grey pictures; one estimator per thread.
//!
//! A faithful port of the mobile `MotionEstimator.kt` (same constants, same order of arithmetic,
//! Kotlin's `Float` as `f32` and its `Random(54)` as [`KotlinRandom`]), so it gives the mobile
//! numbers; it is the reference the GPU estimator (`crate::motion_gpu`) is checked against.
//!
//! One deliberate difference: where a pyramid level is too small to hold a tracking window
//! (pictures more than about six times wider than tall), the point is lost; mobile throws from
//! `coerceIn` and the whole analysis fails.

use std::sync::OnceLock;

use clipra_model::kotlin::{coerce_in, hypot, round_to_int_f32};

/// The most corners followed from one frame.
pub const MAX_CORNERS: usize = 120;
/// Fewer corners or tracked points than this give no estimate.
pub const MIN_POINTS: usize = 8;
/// Pyramid levels, the picture included.
pub const LEVELS: usize = 3;
/// A level is halved again only while it is at least twice this wide.
pub const MIN_LEVEL_SIDE: usize = 24;
/// Half the side of the tracking window (11 x 11).
pub const WINDOW: i32 = 5;
/// Half the side of the corner window (5 x 5).
pub const CORNER_WINDOW: i32 = 2;
/// The side of the grid cells, each giving at most one corner.
pub const CELL: usize = 16;
/// Corners weaker than this share of the strongest are left out.
pub const QUALITY: f32 = 0.001;
/// Lucas-Kanade iterations per level, at most.
pub const ITERATIONS: usize = 10;
/// An iteration that moves less than this (pixels) ends the level.
pub const EPSILON: f32 = 0.005;
/// A window whose structure is flatter than this is not trackable.
pub const MIN_DET: f32 = 1e-7;
/// RANSAC rounds.
pub const RANSAC_ROUNDS: usize = 120;
/// A pair agrees with a model when it lands within this many pixels of it.
pub const INLIER_PX: f32 = 1.5;
/// The seed of the estimator's random numbers (mobile `Random(54)`).
pub const SEED: i32 = 54;

/// A grey picture: `values` from 0 to 1, row by row from the top-left.
#[derive(Clone, Debug, PartialEq)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub values: Vec<f32>,
}

impl Gray {
    pub fn new(width: usize, height: usize, values: Vec<f32>) -> Self {
        assert_eq!(values.len(), width * height, "a value per pixel");
        Self {
            width,
            height,
            values,
        }
    }

    /// The value at (`x`, `y`), between pixels by bilinear interpolation, held at the edges.
    pub fn at(&self, x: f32, y: f32) -> f32 {
        Self::bilinear(&self.values, self.width, self.height, x, y)
    }

    /// Half the size, each pixel the mean of four.
    pub fn half(&self) -> Gray {
        let w = self.width / 2;
        let h = self.height / 2;
        let v = &self.values;
        let mut out = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = 2 * y * self.width + 2 * x;
                let sum = v[i] + v[i + 1] + v[i + self.width] + v[i + self.width + 1];
                out[y * w + x] = sum / 4.0;
            }
        }
        Gray::new(w, h, out)
    }

    /// `values` (row by row, `width` x `height`) at (`x`, `y`), held at the edges.
    pub fn bilinear(values: &[f32], width: usize, height: usize, x: f32, y: f32) -> f32 {
        let cx = coerce_in(x, 0.0, width as f32 - 1.001);
        let cy = coerce_in(y, 0.0, height as f32 - 1.001);
        let x0 = cx as i32 as usize;
        let y0 = cy as i32 as usize;
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;
        let i = y0 * width + x0;
        let top = values[i] + (values[i + 1] - values[i]) * fx;
        let bottom = values[i + width] + (values[i + width + 1] - values[i + width]) * fx;
        top + (bottom - top) * fy
    }

    /// `pixels` (RGBA bytes, row by row) as grey, by luma (mobile `Gray.of`, which takes ARGB).
    pub fn from_rgba(pixels: &[u8], width: usize, height: usize) -> Gray {
        let values = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .take(width * height)
            .map(|p| {
                let (r, g, b) = (f32::from(p[0]), f32::from(p[1]), f32::from(p[2]));
                (0.299 * r + 0.587 * g + 0.114 * b) / 255.0
            })
            .collect();
        Gray::new(width, height, values)
    }
}

/// The camera's motion from one frame to the next (#54), about the frame's centre: the earlier
/// frame maps onto the later one by scaling by `scale`, turning by `angle` (radians, clockwise
/// as y goes down) and then moving by `dx`, `dy` (pixels of the analysed picture).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub dx: f32,
    pub dy: f32,
    pub angle: f32,
    pub scale: f32,
}

impl Motion {
    pub const NONE: Motion = Motion::new(0.0, 0.0, 0.0, 1.0);

    pub const fn new(dx: f32, dy: f32, angle: f32, scale: f32) -> Self {
        Self {
            dx,
            dy,
            angle,
            scale,
        }
    }
}

/// A picture made ready for tracking: its pyramid, each level's slopes, and (made when it is
/// first the earlier picture) its corners. Along a clip, each frame is prepared once and is the
/// later picture, then the earlier one.
#[derive(Debug)]
pub struct Prepared {
    /// The picture first, then each half.
    pub levels: Vec<Gray>,
    /// Each level's slopes across and down.
    pub slopes: Vec<(Vec<f32>, Vec<f32>)>,
    corners: OnceLock<Vec<[f32; 3]>>,
}

impl Prepared {
    /// The picture itself.
    pub fn picture(&self) -> &Gray {
        &self.levels[0]
    }

    /// Its corners (x, y, strength), strongest first, found once.
    pub fn corners(&self, max_corners: usize) -> &[[f32; 3]] {
        self.corners.get_or_init(|| corners(self, max_corners))
    }
}

/// Kotlin's `kotlin.random.Random(seed)`: the XorWow generator, so RANSAC draws the pairs the
/// mobile estimator draws.
#[derive(Clone, Debug)]
pub struct KotlinRandom {
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    v: i32,
    addend: i32,
}

impl KotlinRandom {
    pub fn new(seed: i32) -> Self {
        let seed1 = seed;
        let seed2 = seed >> 31;
        let mut random = Self {
            x: seed1,
            y: seed2,
            z: 0,
            w: 0,
            v: !seed1,
            addend: (seed1 << 10) ^ ((seed2 as u32) >> 4) as i32,
        };
        for _ in 0..64 {
            random.next_int();
        }
        random
    }

    pub fn next_int(&mut self) -> i32 {
        let mut t = self.x;
        t ^= ((t as u32) >> 2) as i32;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362_437);
        t.wrapping_add(self.addend)
    }

    /// The upper `bits` bits of the next number (`takeUpperBits`).
    fn next_bits(&mut self, bits: u32) -> i32 {
        let next = self.next_int();
        if bits == 0 {
            0
        } else {
            ((next as u32) >> (32 - bits)) as i32
        }
    }

    /// `nextInt(until)`: from 0 to `until` - 1.
    pub fn next_int_until(&mut self, until: i32) -> i32 {
        assert!(until > 0, "an empty range");
        let n = until;
        if n & n.wrapping_neg() == n {
            return self.next_bits(31 - n.leading_zeros());
        }
        loop {
            let bits = ((self.next_int() as u32) >> 1) as i32;
            let v = bits % n;
            if bits.wrapping_sub(v).wrapping_add(n - 1) >= 0 {
                return v;
            }
        }
    }

    /// `nextFloat()`: from 0 up to 1.
    pub fn next_float(&mut self) -> f32 {
        self.next_bits(24) as f32 / (1u32 << 24) as f32
    }
}

/// Camera motion between frames (see the module). Holds its random numbers, so one per thread.
#[derive(Clone, Debug)]
pub struct MotionEstimator {
    max_corners: usize,
    random: KotlinRandom,
}

impl Default for MotionEstimator {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionEstimator {
    pub fn new() -> Self {
        Self::with(MAX_CORNERS, KotlinRandom::new(SEED))
    }

    pub fn with(max_corners: usize, random: KotlinRandom) -> Self {
        Self {
            max_corners,
            random,
        }
    }

    pub fn max_corners(&self) -> usize {
        self.max_corners
    }

    /// `picture` made ready for [`MotionEstimator::estimate`].
    pub fn prepare(&self, picture: Gray) -> Prepared {
        let mut levels = vec![picture];
        while levels.len() < LEVELS && levels[levels.len() - 1].width >= 2 * MIN_LEVEL_SIDE {
            let half = levels[levels.len() - 1].half();
            levels.push(half);
        }
        let slopes = levels.iter().map(gradients).collect();
        Prepared {
            levels,
            slopes,
            corners: OnceLock::new(),
        }
    }

    /// The motion from `previous` to `next` (the same size); `None` when too little was
    /// trackable.
    pub fn estimate_gray(&mut self, previous: &Gray, next: &Gray) -> Option<Motion> {
        let previous = self.prepare(previous.clone());
        let next = self.prepare(next.clone());
        self.estimate(&previous, &next)
    }

    /// The motion from `previous` to `next`; `None` when too little was trackable.
    pub fn estimate(&mut self, previous: &Prepared, next: &Prepared) -> Option<Motion> {
        let pairs = self.pairs(previous, next)?;
        let picture = previous.picture();
        self.fit(
            &pairs,
            picture.width as f32 / 2.0,
            picture.height as f32 / 2.0,
        )
    }

    /// Each corner of `previous` and where it went in `next` (x, y, x', y'); `None` when too
    /// few corners were found.
    pub fn pairs(&self, previous: &Prepared, next: &Prepared) -> Option<Vec<[f32; 4]>> {
        if previous.picture().width != next.picture().width
            || previous.picture().height != next.picture().height
        {
            return None;
        }
        let corners = previous.corners(self.max_corners);
        if corners.len() < MIN_POINTS {
            return None;
        }
        Some(
            corners
                .iter()
                .filter_map(|c| {
                    track(c, previous, next).map(|moved| [c[0], c[1], moved[0], moved[1]])
                })
                .collect(),
        )
    }

    /// The shift, turn and scale about (`cx`, `cy`) that best maps each pair's first point onto
    /// its second: RANSAC on two pairs at a time, then least squares over the pairs that agree.
    /// `None` with fewer than [`MIN_POINTS`] pairs, or when they don't agree.
    pub fn fit(&mut self, pairs: &[[f32; 4]], cx: f32, cy: f32) -> Option<Motion> {
        if pairs.len() < MIN_POINTS {
            return None;
        }
        let mut best: Vec<[f32; 4]> = Vec::new();
        for _ in 0..RANSAC_ROUNDS {
            let a = self.random.next_int_until(pairs.len() as i32) as usize;
            let b = self.random.next_int_until(pairs.len() as i32) as usize;
            if a == b {
                continue;
            }
            let Some(model) = solve(&[pairs[a], pairs[b]], cx, cy) else {
                continue;
            };
            let inliers: Vec<[f32; 4]> = pairs
                .iter()
                .filter(|p| error(&model, p, cx, cy) < INLIER_PX)
                .copied()
                .collect();
            if inliers.len() > best.len() {
                best = inliers;
            }
        }
        if best.len() < MIN_POINTS {
            return None;
        }
        let [a, b, tx, ty] = solve(&best, cx, cy)?;
        Some(Motion::new(
            tx,
            ty,
            (b as f64).atan2(a as f64) as f32,
            hypot(a, b),
        ))
    }
}

/// The picture's slopes across and down, by central differences.
fn gradients(picture: &Gray) -> (Vec<f32>, Vec<f32>) {
    let w = picture.width;
    let h = picture.height;
    let v = &picture.values;
    let mut gx = vec![0.0f32; w * h];
    let mut gy = vec![0.0f32; w * h];
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let i = y * w + x;
            gx[i] = (v[i + 1] - v[i - 1]) / 2.0;
            gy[i] = (v[i + w] - v[i - w]) / 2.0;
        }
    }
    (gx, gy)
}

/// Shi-Tomasi corners: where the smaller eigenvalue of the slopes' structure over a small window
/// is high (window sums from integral images), the best in each cell of a grid, so they spread
/// over the picture.
fn corners(prepared: &Prepared, max_corners: usize) -> Vec<[f32; 3]> {
    let picture = prepared.picture();
    let w = picture.width;
    let h = picture.height;
    let (gx, gy) = &prepared.slopes[0];
    // Integral images of the slopes' products, one row and one column larger.
    let stride = w + 1;
    let mut ixx = vec![0.0f64; stride * (h + 1)];
    let mut iyy = vec![0.0f64; stride * (h + 1)];
    let mut ixy = vec![0.0f64; stride * (h + 1)];
    for y in 0..h {
        let mut rxx = 0.0f64;
        let mut ryy = 0.0f64;
        let mut rxy = 0.0f64;
        for x in 0..w {
            let i = y * w + x;
            rxx += f64::from(gx[i] * gx[i]);
            ryy += f64::from(gy[i] * gy[i]);
            rxy += f64::from(gx[i] * gy[i]);
            let at = (y + 1) * stride + x + 1;
            ixx[at] = ixx[at - stride] + rxx;
            iyy[at] = iyy[at - stride] + ryy;
            ixy[at] = ixy[at - stride] + rxy;
        }
    }
    let window = CORNER_WINDOW as usize;
    let boxed = |sums: &[f64], x: usize, y: usize| -> f32 {
        let x0 = x - window;
        let y0 = y - window;
        let x1 = x + window + 1;
        let y1 = y + window + 1;
        let sum = sums[y1 * stride + x1] - sums[y0 * stride + x1] - sums[y1 * stride + x0]
            + sums[y0 * stride + x0];
        sum as f32
    };
    let margin = WINDOW as usize + 2;
    if w <= 2 * margin || h <= 2 * margin {
        return Vec::new();
    }
    let mut strength = vec![0.0f32; w * h];
    let mut strongest = 0.0f32;
    for y in margin..h - margin {
        for x in margin..w - margin {
            let xx = boxed(&ixx, x, y);
            let yy = boxed(&iyy, x, y);
            let xy = boxed(&ixy, x, y);
            let half = (xx - yy) / 2.0;
            let min = (xx + yy) / 2.0 - (half * half + xy * xy).sqrt();
            strength[y * w + x] = min;
            if min > strongest {
                strongest = min;
            }
        }
    }
    if strongest <= 0.0 {
        return Vec::new();
    }
    let mut best: Vec<[f32; 3]> = Vec::new();
    for cy in (margin..h - margin).step_by(CELL) {
        for cx in (margin..w - margin).step_by(CELL) {
            let mut top = 0.0f32;
            let mut at: Option<usize> = None;
            for y in cy..(cy + CELL).min(h - margin) {
                for x in cx..(cx + CELL).min(w - margin) {
                    let s = strength[y * w + x];
                    if s > top {
                        top = s;
                        at = Some(y * w + x);
                    }
                }
            }
            if let Some(at) = at
                && top > strongest * QUALITY
            {
                best.push([(at % w) as f32, (at / w) as f32, top]);
            }
        }
    }
    // Stable, as Kotlin's `sortedByDescending`.
    best.sort_by(|a, b| b[2].total_cmp(&a[2]));
    best.truncate(max_corners);
    best
}

/// Where `point` of the earlier picture went in the later one; `None` when it was lost. At each
/// level the window is read at whole pixels around the point (how far it moved doesn't depend
/// on where in the pixel it sits), and the later picture between pixels.
fn track(point: &[f32; 3], from: &Prepared, to: &Prepared) -> Option<[f32; 2]> {
    const N: usize = ((2 * WINDOW + 1) * (2 * WINDOW + 1)) as usize;
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    let mut sx = [0.0f32; N];
    let mut sy = [0.0f32; N];
    let mut values = [0.0f32; N];
    for level in (0..from.levels.len()).rev() {
        let prev = &from.levels[level];
        let next = &to.levels[level];
        let w = prev.width;
        let (lo, hi_x, hi_y) = (
            WINDOW + 1,
            prev.width as i32 - WINDOW - 2,
            prev.height as i32 - WINDOW - 2,
        );
        if hi_x < lo || hi_y < lo {
            // Too small for the window (mobile throws here).
            return None;
        }
        let scale = (1 << level) as f32;
        let cx = round_to_int_f32(point[0] / scale).clamp(lo, hi_x);
        let cy = round_to_int_f32(point[1] / scale).clamp(lo, hi_y);
        let (ix, iy) = &from.slopes[level];
        // The window's structure, from the earlier picture.
        let mut xx = 0.0f32;
        let mut yy = 0.0f32;
        let mut xy = 0.0f32;
        let mut k = 0;
        for oy in -WINDOW..=WINDOW {
            for ox in -WINDOW..=WINDOW {
                let i = ((cy + oy) as usize) * w + (cx + ox) as usize;
                sx[k] = ix[i];
                sy[k] = iy[i];
                values[k] = prev.values[i];
                xx += sx[k] * sx[k];
                yy += sy[k] * sy[k];
                xy += sx[k] * sy[k];
                k += 1;
            }
        }
        let det = xx * yy - xy * xy;
        if det < MIN_DET {
            return None;
        }
        let mut vx = 0.0f32;
        let mut vy = 0.0f32;
        for _ in 0..ITERATIONS {
            let mut bx = 0.0f32;
            let mut by = 0.0f32;
            k = 0;
            let qx = cx as f32 + dx + vx;
            let qy = cy as f32 + dy + vy;
            for oy in -WINDOW..=WINDOW {
                for ox in -WINDOW..=WINDOW {
                    let diff = values[k] - next.at(qx + ox as f32, qy + oy as f32);
                    bx += diff * sx[k];
                    by += diff * sy[k];
                    k += 1;
                }
            }
            let ex = (yy * bx - xy * by) / det;
            let ey = (xx * by - xy * bx) / det;
            vx += ex;
            vy += ey;
            if ex.abs() < EPSILON && ey.abs() < EPSILON {
                break;
            }
        }
        dx += vx;
        dy += vy;
        if level > 0 {
            dx *= 2.0;
            dy *= 2.0;
        }
    }
    let x = point[0] + dx;
    let y = point[1] + dy;
    let last = from.picture();
    if x < 0.0 || y < 0.0 || x > (last.width - 1) as f32 || y > (last.height - 1) as f32 {
        return None;
    }
    Some([x, y])
}

/// Least squares for p' - c = [a -b; b a](p - c) + t; `None` when degenerate.
fn solve(pairs: &[[f32; 4]], cx: f32, cy: f32) -> Option<[f32; 4]> {
    // Normal equations, with centred coordinates.
    let mut n = 0.0f64;
    let mut sx = 0.0f64;
    let mut sy = 0.0f64;
    let mut su = 0.0f64;
    let mut sv = 0.0f64;
    let mut sxx = 0.0f64;
    let mut sxu = 0.0f64;
    let mut syv = 0.0f64;
    let mut sxv = 0.0f64;
    let mut syu = 0.0f64;
    for p in pairs {
        let x = f64::from(p[0] - cx);
        let y = f64::from(p[1] - cy);
        let u = f64::from(p[2] - cx);
        let v = f64::from(p[3] - cy);
        n += 1.0;
        sx += x;
        sy += y;
        su += u;
        sv += v;
        sxx += x * x + y * y;
        sxu += x * u;
        syv += y * v;
        sxv += x * v;
        syu += y * u;
    }
    let mx = sx / n;
    let my = sy / n;
    let mu = su / n;
    let mv = sv / n;
    let spread = sxx / n - mx * mx - my * my;
    if spread < 1e-9 {
        return None;
    }
    let a = ((sxu + syv) / n - (mx * mu + my * mv)) / spread;
    let b = ((sxv - syu) / n - (mx * mv - my * mu)) / spread;
    let tx = mu - (a * mx - b * my);
    let ty = mv - (b * mx + a * my);
    Some([a as f32, b as f32, tx as f32, ty as f32])
}

fn error(model: &[f32; 4], pair: &[f32; 4], cx: f32, cy: f32) -> f32 {
    let [a, b, tx, ty] = *model;
    let x = pair[0] - cx;
    let y = pair[1] - cy;
    let u = a * x - b * y + tx + cx;
    let v = b * x + a * y + ty + cy;
    hypot(u - pair[2], v - pair[3])
}

/// The test scene of the mobile `MotionEstimatorTest` and the shaky footage made from it, shared
/// with the GPU estimator's and the analysis job's tests.
#[cfg(test)]
pub(crate) mod scene {
    use super::*;
    use clipra_model::kotlin::{cos, exp, sin};

    pub const WIDTH: usize = 320;
    pub const HEIGHT: usize = 180;

    /// A textured scene: soft blobs of all sizes, like the detail of a street.
    pub fn scene() -> &'static Gray {
        static SCENE: OnceLock<Gray> = OnceLock::new();
        SCENE.get_or_init(|| {
            let mut random = KotlinRandom::new(7);
            let (w, h) = (WIDTH as f32, HEIGHT as f32);
            let blobs: Vec<[f32; 4]> = (0..260)
                .map(|_| {
                    let x = random.next_float() * (w + 80.0) - 40.0;
                    let y = random.next_float() * (h + 80.0) - 40.0;
                    let r = 2.0 + random.next_float() * 10.0;
                    let a = random.next_float() * 2.0 - 1.0;
                    [x, y, r, a]
                })
                .collect();
            let values = (0..WIDTH * HEIGHT)
                .map(|i| {
                    let x = (i % WIDTH) as f32;
                    let y = (i / WIDTH) as f32;
                    let mut v = 0.5f32;
                    for &[bx, by, r, a] in &blobs {
                        let d2 = ((x - bx) * (x - bx) + (y - by) * (y - by)) / (r * r);
                        if d2 < 9.0 {
                            v += 0.25 * a * exp(-d2);
                        }
                    }
                    coerce_in(v, 0.0, 1.0)
                })
                .collect();
            Gray::new(WIDTH, HEIGHT, values)
        })
    }

    /// The scene as the camera sees it after it moved by `motion` from the start, with an
    /// optional square of its own at `thing`.
    pub fn frame(motion: Motion, thing: Option<(f32, f32)>) -> Gray {
        let scene = scene();
        let cx = WIDTH as f32 / 2.0;
        let cy = HEIGHT as f32 / 2.0;
        let c = cos(-motion.angle);
        let s = sin(-motion.angle);
        let mut out: Vec<f32> = (0..WIDTH * HEIGHT)
            .map(|i| {
                let u = (i % WIDTH) as f32 - cx - motion.dx;
                let v = (i / WIDTH) as f32 - cy - motion.dy;
                // Back through the motion to the scene.
                let x = (c * u - s * v) / motion.scale + cx;
                let y = (s * u + c * v) / motion.scale + cy;
                scene.at(x, y)
            })
            .collect();
        if let Some((tx, ty)) = thing {
            for y in 0..HEIGHT {
                for x in 0..WIDTH {
                    let (fx, fy) = (x as f32 - tx, y as f32 - ty);
                    if (0.0..=50.0).contains(&fx) && (0.0..=70.0).contains(&fy) {
                        out[y * WIDTH + x] = 0.15 + 0.6 * ((x / 6 + y / 6) % 2) as f32;
                    }
                }
            }
        }
        Gray::new(WIDTH, HEIGHT, out)
    }

    /// Handheld shake: a slow drift and a quick wobble (`aShakePathIsRecovered...`).
    pub fn shake_path() -> Vec<Motion> {
        (0..30)
            .map(|i| {
                let i = i as f32;
                Motion::new(
                    0.6 * i + 2.5 * sin(i * 1.3),
                    -0.3 * i + 1.8 * sin(i * 0.9 + 1.0),
                    0.004 * sin(i * 0.7),
                    1.0,
                )
            })
            .collect()
    }

    /// FNV-1a over the floats' bits, as the golden harness hashes them.
    pub fn hash(values: &[f32]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for v in values {
            for byte in v.to_bits().to_le_bytes() {
                h ^= u64::from(byte);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }
}

/// The mobile `MotionEstimatorTest`, and goldens from the mobile `MotionEstimator.kt` itself
/// (compiled with Kotlin 2.4 and run on the JVM): the port gives the mobile numbers bit for bit.
#[cfg(test)]
mod tests {
    use super::scene::*;
    use super::*;

    /// A quarter of a pixel here is a pixel of the 1280 x 720 proxy.
    const QUARTER: f32 = 0.25;

    #[track_caller]
    fn near(expected: f32, actual: f32, delta: f32, what: &str) {
        assert!(
            (expected - actual).abs() <= delta,
            "{what}: expected {expected} but was {actual}"
        );
    }

    fn bits(m: Option<Motion>) -> Option<[u32; 4]> {
        m.map(|m| {
            [
                m.dx.to_bits(),
                m.dy.to_bits(),
                m.angle.to_bits(),
                m.scale.to_bits(),
            ]
        })
    }

    #[test]
    fn kotlin_random_numbers_are_the_mobile_ones() {
        let mut r = KotlinRandom::new(54);
        let ints: Vec<i32> = (0..6).map(|_| r.next_int_until(117)).collect();
        assert_eq!(ints, [54, 17, 33, 79, 94, 108]);
        let mut r = KotlinRandom::new(7);
        let floats: Vec<u32> = (0..4).map(|_| r.next_float().to_bits()).collect();
        assert_eq!(floats, [0x3f75_2223, 0x3b35_9800, 0x3f0c_47c8, 0x3ebe_c00c]);
        // A power of two draws its upper bits.
        let mut r = KotlinRandom::new(54);
        assert!((0..100).all(|_| (0..64).contains(&r.next_int_until(64))));
    }

    #[test]
    fn the_test_footage_is_the_mobile_one() {
        assert_eq!(hash(&scene().values), 0x97d4_b9c4_be4f_2fc4);
        let turned = frame(Motion::new(-1.25, 0.6, 0.012, 1.0), None);
        assert_eq!(hash(&turned.values), 0x2dca_7547_4bd8_d8da);
        let thing = frame(Motion::NONE, Some((60.0, 60.0)));
        assert_eq!(hash(&thing.values), 0x93b8_6f6c_db3a_73b2);
    }

    #[test]
    fn corners_tracks_and_fit_are_the_mobile_ones() {
        let mut estimator = MotionEstimator::new();
        let a = estimator.prepare(frame(Motion::NONE, None));
        let b = estimator.prepare(frame(Motion::new(3.4, -2.1, 0.0, 1.0), None));
        let sizes: Vec<(usize, usize, u64)> = a
            .levels
            .iter()
            .map(|l| (l.width, l.height, hash(&l.values)))
            .collect();
        assert_eq!(
            sizes,
            [
                (320, 180, 0x365a_7bf7_f405_7446),
                (160, 90, 0x43d2_2f48_defd_c688),
                (80, 45, 0x1edf_1b26_fa92_e7c8),
            ]
        );
        let slopes: Vec<(u64, u64)> = a.slopes.iter().map(|(x, y)| (hash(x), hash(y))).collect();
        assert_eq!(
            slopes,
            [
                (0x3f70_ea0d_1538_72cd, 0x622e_703a_17ca_1e87),
                (0xdc68_91ec_898d_bd28, 0x5f96_83d8_44c8_67cb),
                (0x7283_b9a9_2cca_f774, 0x413d_f21a_a8b7_c7df),
            ]
        );
        let corners = a.corners(MAX_CORNERS);
        assert_eq!(corners.len(), 120);
        assert_eq!(corners[0], [12.0, 12.0, f32::from_bits(0x3d4a_31e8)]);
        assert_eq!(corners[1], [298.0, 123.0, f32::from_bits(0x3d27_1f78)]);
        assert_eq!(hash(corners.as_flattened()), 0xd42f_2f13_344f_1641);
        let pairs = estimator.pairs(&a, &b).unwrap();
        assert_eq!(pairs.len(), 120);
        assert_eq!(
            [pairs[0][2].to_bits(), pairs[0][3].to_bits()],
            [0x4176_6723, 0x411e_66bc]
        );
        let moved: Vec<f32> = pairs.iter().flat_map(|p| [p[2], p[3]]).collect();
        assert_eq!(hash(&moved), 0x80c7_f7de_31fe_f89b);
        let fit = estimator.fit(&pairs, 160.0, 90.0);
        assert_eq!(
            bits(fit),
            Some([0x4059_ca35, 0xc006_94ac, 0xb7fa_de38, 0x3f80_0272])
        );
    }

    #[test]
    fn a_shift_turn_and_scale_are_recovered() {
        let mut estimator = MotionEstimator::new();
        let start = frame(Motion::NONE, None);
        let cases = [
            (
                Motion::new(3.4, -2.1, 0.0, 1.0),
                [0x4059_ca35, 0xc006_94ac, 0xb7fa_de38, 0x3f80_0272],
            ),
            (
                Motion::new(-1.25, 0.6, 0.012, 1.0),
                [0xbf9f_9695, 0x3f19_d648, 0x3c44_29b5, 0x3f80_01e1],
            ),
            (
                Motion::new(0.8, 1.7, -0.008, 1.015),
                [0x3f4c_613e, 0x3fd9_c52e, 0xbc03_8c1f, 0x3f81_eabf],
            ),
        ];
        for (truth, mobile) in cases {
            let found = estimator
                .estimate_gray(&start, &frame(truth, None))
                .unwrap();
            near(truth.dx, found.dx, QUARTER, &format!("dx of {truth:?}"));
            near(truth.dy, found.dy, QUARTER, &format!("dy of {truth:?}"));
            near(
                truth.angle,
                found.angle,
                0.001,
                &format!("angle of {truth:?}"),
            );
            near(
                truth.scale,
                found.scale,
                0.002,
                &format!("scale of {truth:?}"),
            );
            assert_eq!(bits(Some(found)), Some(mobile), "{truth:?}: {found:?}");
        }
    }

    #[test]
    fn a_shake_path_is_recovered_within_a_pixel_of_the_proxy() {
        let mut estimator = MotionEstimator::new();
        let path = shake_path();
        let frames: Vec<Prepared> = path
            .iter()
            .map(|m| estimator.prepare(frame(*m, None)))
            .collect();
        let (mut x, mut y, mut worst) = (0.0f32, 0.0f32, 0.0f32);
        let mut first = None;
        for i in 1..frames.len() {
            let step = estimator.estimate(&frames[i - 1], &frames[i]).unwrap();
            first.get_or_insert(step);
            x += step.dx;
            y += step.dy;
            let dx = x - (path[i].dx - path[0].dx);
            let dy = y - (path[i].dy - path[0].dy);
            worst = worst.max(dx.abs()).max(dy.abs());
        }
        assert!(worst < QUARTER, "worst {worst} px");
        // The mobile numbers: the first step and the worst error.
        assert_eq!(
            bits(first),
            Some([0x4040_f543, 0xbde3_a778, 0x3b29_fd99, 0x3f80_017c])
        );
        assert_eq!(worst.to_bits(), 0x3d8e_3080, "worst {worst}");
    }

    #[test]
    fn something_moving_across_does_not_count() {
        let mut estimator = MotionEstimator::new();
        let camera = Motion::new(1.5, -0.75, 0.0, 1.0);
        // A person-sized thing walking right fast while the camera moves a little.
        let before = frame(Motion::NONE, Some((60.0, 60.0)));
        let after = frame(camera, Some((78.0, 62.0)));
        let found = estimator.estimate_gray(&before, &after).unwrap();
        near(camera.dx, found.dx, QUARTER, "dx");
        near(camera.dy, found.dy, QUARTER, "dy");
        assert_eq!(
            bits(Some(found)),
            Some([0x3fac_151f, 0xbf20_bdcf, 0xba8b_5960, 0x3f80_1f53])
        );
    }

    #[test]
    fn a_flat_picture_has_nothing_to_track() {
        let mut estimator = MotionEstimator::new();
        let flat = Gray::new(WIDTH, HEIGHT, vec![0.4; WIDTH * HEIGHT]);
        assert_eq!(estimator.estimate_gray(&flat, &flat), None);
    }

    #[test]
    fn a_picture_too_thin_for_the_window_loses_its_points() {
        let mut estimator = MotionEstimator::new();
        let wide = Gray::new(
            400,
            40,
            (0..400 * 40)
                .map(|i| ((i % 400) as f32 * 0.37).sin() * ((i / 400) as f32 * 0.51).cos())
                .collect(),
        );
        assert_eq!(estimator.estimate_gray(&wide, &wide), None);
    }

    #[test]
    fn grey_is_the_luma_of_rgb() {
        let gray = Gray::from_rgba(&[255, 255, 255, 255, 255, 0, 0, 255, 0, 0, 0, 0], 3, 1);
        assert!((gray.values[0] - 1.0).abs() < 1e-6);
        assert!((gray.values[1] - 0.299).abs() < 1e-6);
        assert_eq!(gray.values[2], 0.0);
    }
}
