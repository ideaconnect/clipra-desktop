//! Video stabilization's arithmetic (#54), the classical way: the camera's path is the sum of its
//! steps; a Gaussian smooths it (wider with more strength), so shake goes and pans stay; each
//! frame moves by the difference; one zoom per clip hides the edges. Strength trades smoothness
//! against crop: when the zoom would go past [`Stabilizing::MAX_ZOOM`], the corrections are
//! scaled back.
//!
//! Ported from the mobile `Stabilizing.kt`. Kotlin's `Float` `sin`, `cos`, `exp` and `ln` work in
//! `Double`, so they do here too (`crate::kotlin`).

use std::ops::Range;

use crate::face_tracking::FaceBox;
use crate::kotlin::{cos, exp, ln, sin};

/// The camera's motion into the frame at `time_us` (media time) from the one before (#54): moved
/// by `dx`, `dy` (fractions of the picture's width, for both, so turns stay true), turned by
/// `angle` (radians) and scaled by `scale`, about the picture's centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraStep {
    pub time_us: i64,
    pub dx: f32,
    pub dy: f32,
    pub angle: f32,
    pub scale: f32,
}

impl CameraStep {
    pub const fn new(time_us: i64, dx: f32, dy: f32, angle: f32, scale: f32) -> Self {
        Self {
            time_us,
            dx,
            dy,
            angle,
            scale,
        }
    }
}

/// How a frame is moved onto the steadied path (#54): moved by `dx`, `dy` (fractions of the
/// picture's width), turned by `angle` and scaled by `scale` about its centre, then zoomed by
/// the clip's one zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Correction {
    pub dx: f32,
    pub dy: f32,
    pub angle: f32,
    pub scale: f32,
}

impl Correction {
    pub const NONE: Correction = Correction::new(0.0, 0.0, 0.0, 1.0);

    pub const fn new(dx: f32, dy: f32, angle: f32, scale: f32) -> Self {
        Self {
            dx,
            dy,
            angle,
            scale,
        }
    }

    fn scaled(&self, share: f32) -> Correction {
        Correction::new(
            self.dx * share,
            self.dy * share,
            self.angle * share,
            exp(ln(self.scale) * share),
        )
    }
}

/// A clip's stabilization, worked out (#54): a correction per frame of its media, and the one
/// zoom that keeps every corrected frame covering the picture, so no edge ever shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Stabilized {
    pub times_us: Vec<i64>,
    pub corrections: Vec<Correction>,
    pub zoom: f32,
}

impl Stabilized {
    /// The share of the picture the zoom crops away, as the Stabilize sheet shows it.
    pub fn crop(&self) -> f32 {
        1.0 - 1.0 / self.zoom
    }

    /// The correction at `media_us`: the frame's, or between frames by straight lines.
    pub fn at(&self, media_us: i64) -> Correction {
        if self.times_us.is_empty() {
            return Correction::NONE;
        }
        let after = match self.times_us.binary_search(&media_us) {
            Ok(i) => return self.corrections[i],
            Err(after) => after,
        };
        if after == 0 {
            return self.corrections[0];
        }
        if after == self.times_us.len() {
            return self.corrections[self.corrections.len() - 1];
        }
        let t = (media_us - self.times_us[after - 1]) as f32
            / (self.times_us[after] - self.times_us[after - 1]) as f32;
        let a = self.corrections[after - 1];
        let b = self.corrections[after];
        Correction::new(
            a.dx + (b.dx - a.dx) * t,
            a.dy + (b.dy - a.dy) * t,
            a.angle + (b.angle - a.angle) * t,
            a.scale + (b.scale - a.scale) * t,
        )
    }
}

pub struct Stabilizing;

impl Stabilizing {
    /// The most a clip is zoomed in (crops a third of the picture's width at most).
    pub const MAX_ZOOM: f32 = 1.5;

    const MIN_SCALE: f32 = 0.5;

    /// Steadies `steps` (in media order, the first frame's step ignored) at `strength` (0 to
    /// 100) for a picture `aspect` (width over height) wide.
    pub fn stabilize(steps: &[CameraStep], strength: i32, aspect: f32) -> Stabilized {
        let times: Vec<i64> = steps.iter().map(|s| s.time_us).collect();
        if steps.len() < 2 || strength <= 0 {
            return Stabilized {
                times_us: times,
                corrections: vec![Correction::NONE; steps.len()],
                zoom: 1.0,
            };
        }
        let n = steps.len();
        let path = Self::path(steps);
        let sigma = Self::sigma_frames(steps, strength);
        let [sx, sy, sa, ss] = path.each_ref().map(|values| smooth(values, sigma));
        let [x, y, a, s] = path;
        let full: Vec<Correction> = (0..n)
            .map(|i| Correction::new(sx[i] - x[i], sy[i] - y[i], sa[i] - a[i], exp(ss[i] - s[i])))
            .collect();
        // Back off until the zoom it needs is within reach.
        let mut share = 1.0f32;
        let mut corrections = full.clone();
        let mut zoom = Self::zoom_for(&corrections, aspect);
        while zoom > Self::MAX_ZOOM && share > 0.05 {
            share *= 0.85;
            corrections = full.iter().map(|c| c.scaled(share)).collect();
            zoom = Self::zoom_for(&corrections, aspect);
        }
        Stabilized {
            times_us: times,
            corrections,
            zoom: zoom.min(Self::MAX_ZOOM),
        }
    }

    /// [`Self::stabilize`] over `steps[played]`, the frames a clip plays, carried on to the
    /// frames before and after them, which a transition shows (#445). The corrections of the
    /// played frames and the zoom are those of `stabilize`: what is outside changes nothing
    /// inside. A frame outside gets the correction of the played frame at that end, moved by what
    /// smoothing the path of all of `steps` changes from that frame to this one. Where that needs
    /// more than the zoom, it gets the largest share of it that the zoom covers.
    pub fn stabilize_around(
        steps: &[CameraStep],
        played: Range<usize>,
        strength: i32,
        aspect: f32,
    ) -> Stabilized {
        let inside = Self::stabilize(&steps[played.clone()], strength, aspect);
        if played.len() < 2 || strength <= 0 {
            return inside;
        }
        let path = Self::path(steps);
        // As wide as over the played frames.
        let weights = weights(Self::sigma_frames(&steps[played.clone()], strength));
        // How the smoothing of the whole path moves frame `i`.
        let moved = |i: usize| {
            path.each_ref()
                .map(|values| smoothed(values, &weights, i) - values[i])
        };
        let outside = |frames: Range<usize>, end: usize| -> Vec<Correction> {
            let from = inside.corrections[end - played.start];
            let there = moved(end);
            frames
                .map(|i| {
                    let here = moved(i);
                    let correction = Correction::new(
                        from.dx + (here[0] - there[0]),
                        from.dy + (here[1] - there[1]),
                        from.angle + (here[2] - there[2]),
                        from.scale * exp(here[3] - there[3]),
                    );
                    Self::held(correction, inside.zoom, aspect)
                })
                .collect()
        };
        let mut corrections = outside(0..played.start, played.start);
        corrections.extend_from_slice(&inside.corrections);
        corrections.extend(outside(played.end..steps.len(), played.end - 1));
        Stabilized {
            times_us: steps.iter().map(|s| s.time_us).collect(),
            corrections,
            zoom: inside.zoom,
        }
    }

    /// The path of `steps`: where the camera has got to at each frame, across, down, turned, and
    /// the logarithm of its scale.
    fn path(steps: &[CameraStep]) -> [Vec<f32>; 4] {
        let mut path: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; steps.len()]);
        let [x, y, a, s] = &mut path;
        for i in 1..steps.len() {
            x[i] = x[i - 1] + steps[i].dx;
            y[i] = y[i - 1] + steps[i].dy;
            a[i] = a[i - 1] + steps[i].angle;
            s[i] = s[i - 1] + ln(steps[i].scale.max(Self::MIN_SCALE));
        }
        path
    }

    /// How many of the frames of `steps` (at least 2) the smoothing at `strength` is wide.
    fn sigma_frames(steps: &[CameraStep], strength: i32) -> f32 {
        let n = steps.len();
        let frame_us = ((steps[n - 1].time_us - steps[0].time_us) / (n as i64 - 1)).max(1);
        Self::sigma_us(strength) / frame_us as f32
    }

    /// `correction`, or the largest share of it that `zoom` covers.
    fn held(correction: Correction, zoom: f32, aspect: f32) -> Correction {
        let covered = |c: Correction| Self::zoom_for(&[c], aspect) <= zoom;
        if covered(correction) {
            return correction;
        }
        // No correction at all is covered, so the share is between none and all.
        let (mut within, mut past) = (0.0f32, 1.0f32);
        for _ in 0..24 {
            let share = (within + past) / 2.0;
            if covered(correction.scaled(share)) {
                within = share;
            } else {
                past = share;
            }
        }
        correction.scaled(within)
    }

    /// How wide the smoothing is at `strength`: a tenth of a second up to two seconds.
    pub fn sigma_us(strength: i32) -> f32 {
        100_000.0 + strength.clamp(0, 100) as f32 / 100.0 * 1_900_000.0
    }

    /// Where the output point (`qx`, `qy`) (fractions of the width from the centre, y down)
    /// reads from in the frame, under `correction` and `zoom`: the inverse of moving the frame.
    pub fn source(correction: &Correction, zoom: f32, qx: f32, qy: f32) -> (f32, f32) {
        let ux = qx / zoom - correction.dx;
        let uy = qy / zoom - correction.dy;
        let c = cos(-correction.angle);
        let sn = sin(-correction.angle);
        (
            (c * ux - sn * uy) / correction.scale,
            (sn * ux + c * uy) / correction.scale,
        )
    }

    /// Where the frame's point (`px`, `py`) shows in the steadied picture, the other way from
    /// [`Self::source`]: turned and scaled, moved, then zoomed.
    pub fn picture(correction: &Correction, zoom: f32, px: f32, py: f32) -> (f32, f32) {
        let c = cos(correction.angle);
        let sn = sin(correction.angle);
        let ux = (c * px - sn * py) * correction.scale + correction.dx;
        let uy = (sn * px + c * py) * correction.scale + correction.dy;
        (ux * zoom, uy * zoom)
    }

    /// A face found in the frame as shot (#52), where it shows once the clip is steadied, for a
    /// picture `aspect` wide.
    pub fn steady(face: &FaceBox, correction: &Correction, zoom: f32, aspect: f32) -> FaceBox {
        let (qx, qy) = Self::picture(correction, zoom, face.x - 0.5, (face.y - 0.5) / aspect);
        let grown = zoom * correction.scale;
        FaceBox::new(
            qx + 0.5,
            qy * aspect + 0.5,
            face.width * grown,
            face.height * grown,
        )
    }

    /// The least zoom at which every corrected frame still covers the whole picture: each corner
    /// of the picture must read from inside the frame.
    pub fn zoom_for(corrections: &[Correction], aspect: f32) -> f32 {
        let hw = 0.5f32;
        let hh = 0.5 / aspect;
        let mut zoom = 1.0f32;
        for correction in corrections {
            // Where the centre reads from, and where each corner does at zoom 1, past it.
            let (ax, ay) = Self::source(correction, f32::INFINITY, 0.0, 0.0);
            for (qx, qy) in [(-hw, -hh), (hw, -hh), (-hw, hh), (hw, hh)] {
                let (px, py) = Self::source(correction, 1.0, qx, qy);
                let bx = px - ax;
                let by = py - ay;
                zoom = zoom.max(needed(ax, bx, hw).max(needed(ay, by, hh)));
            }
        }
        zoom
    }
}

/// The zoom at which a + b / zoom stays within ±`half`.
fn needed(a: f32, b: f32, half: f32) -> f32 {
    if b > 0.0 {
        if half - a <= 0.0 {
            f32::MAX
        } else {
            b / (half - a)
        }
    } else if b < 0.0 {
        if half + a <= 0.0 {
            f32::MAX
        } else {
            -b / (half + a)
        }
    } else {
        1.0
    }
}

/// `values` smoothed by a Gaussian `sigma` samples wide, the ends mirrored.
fn smooth(values: &[f32], sigma: f32) -> Vec<f32> {
    let weights = weights(sigma);
    (0..values.len())
        .map(|i| smoothed(values, &weights, i))
        .collect()
}

/// The weights of a Gaussian `sigma` samples wide; under half a sample it smooths nothing.
fn weights(sigma: f32) -> Vec<f32> {
    if sigma < 0.5 {
        return vec![1.0];
    }
    let radius = ((3.0 * sigma) as i32).max(1);
    (0..2 * radius + 1)
        .map(|k| {
            let d = (k - radius) as f32 / sigma;
            exp(-0.5 * d * d)
        })
        .collect()
}

/// `values[i]` smoothed by `weights`, the ends mirrored.
fn smoothed(values: &[f32], weights: &[f32], i: usize) -> f32 {
    let radius = weights.len() as i32 / 2;
    let (i, n) = (i as i32, values.len() as i32);
    let mut sum = 0.0f32;
    let mut total = 0.0f32;
    for k in -radius..=radius {
        let mut j = i + k;
        // Mirrored about the ends, so the path keeps its direction there.
        if j < 0 {
            j = -j;
        }
        if j >= n {
            j = 2 * (n - 1) - j;
        }
        let j = j.clamp(0, n - 1) as usize;
        let w = weights[(k + radius) as usize];
        let mirrored = if i + k < 0 {
            2.0 * values[0] - values[j]
        } else if i + k >= n {
            2.0 * values[n as usize - 1] - values[j]
        } else {
            values[j]
        };
        sum += mirrored * w;
        total += w;
    }
    sum / total
}
