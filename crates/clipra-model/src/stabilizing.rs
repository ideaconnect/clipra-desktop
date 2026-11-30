//! Video stabilization's arithmetic (#54), the classical way: the camera's path is the sum of its
//! steps; a Gaussian smooths it (wider with more strength), so shake goes and pans stay; each
//! frame moves by the difference; one zoom per clip hides the edges. Strength trades smoothness
//! against crop: when the zoom would go past [`Stabilizing::MAX_ZOOM`], the corrections are
//! scaled back.
//!
//! Ported from the mobile `Stabilizing.kt`. Kotlin's `Float` `sin`, `cos`, `exp` and `ln` work in
//! `Double`, so they do here too.

/// A face's box in a clip's picture: its centre and size, in fractions of the picture.
///
/// Duplicated from the mobile `FaceTracking.kt` until `face_tracking` is ported; then this goes
/// and `crate::face_tracking::FaceBox` is used instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl FaceBox {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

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
        // The path: where the camera has got to at each frame.
        let n = steps.len();
        let mut x = vec![0.0f32; n];
        let mut y = vec![0.0f32; n];
        let mut a = vec![0.0f32; n];
        let mut s = vec![0.0f32; n];
        for i in 1..n {
            x[i] = x[i - 1] + steps[i].dx;
            y[i] = y[i - 1] + steps[i].dy;
            a[i] = a[i - 1] + steps[i].angle;
            s[i] = s[i - 1] + ln(steps[i].scale.max(Self::MIN_SCALE));
        }
        let frame_us = ((times[n - 1] - times[0]) / (n as i64 - 1)).max(1);
        let sigma = Self::sigma_us(strength) / frame_us as f32;
        let sx = smooth(&x, sigma);
        let sy = smooth(&y, sigma);
        let sa = smooth(&a, sigma);
        let ss = smooth(&s, sigma);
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
    if sigma < 0.5 {
        return values.to_vec();
    }
    let radius = ((3.0 * sigma) as i32).max(1);
    let weights: Vec<f32> = (0..2 * radius + 1)
        .map(|k| {
            let d = (k - radius) as f32 / sigma;
            exp(-0.5 * d * d)
        })
        .collect();
    let n = values.len() as i32;
    (0..n)
        .map(|i| {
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
        })
        .collect()
}

fn sin(x: f32) -> f32 {
    (x as f64).sin() as f32
}

fn cos(x: f32) -> f32 {
    (x as f64).cos() as f32
}

fn exp(x: f32) -> f32 {
    (x as f64).exp() as f32
}

fn ln(x: f32) -> f32 {
    (x as f64).ln() as f32
}
