//! Follow face (#52): from the face found in frames along a clip to a mask that follows it.
//! - [`FaceTracking::track`] fills the frames without a face and smooths the path, so the mask
//!   doesn't jitter;
//! - [`FaceTracking::mask_over`] puts the mask over the whole head, not just the face's box;
//! - [`FaceTracking::keyframes`] turns the path into mask keyframes, which stay editable.

use crate::clip::{Keyframe, Mask, MaskShape};
use crate::kotlin::{coerce_in, round_to_int_f32};
use crate::project::Easing;

/// A face's box in a clip's picture: its centre and size, in fractions of the picture.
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

/// What was found at `time_us` of a clip (clip time): a face, or `None` where there was none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceSample {
    pub time_us: i64,
    pub r#box: Option<FaceBox>,
}

impl FaceSample {
    pub const fn new(time_us: i64, r#box: Option<FaceBox>) -> Self {
        Self { time_us, r#box }
    }
}

/// A square of a picture, in pixels, to look for a small face in (#182).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tile {
    pub x: i32,
    pub y: i32,
    pub side: i32,
}

impl Tile {
    pub const fn new(x: i32, y: i32, side: i32) -> Self {
        Self { x, y, side }
    }
}

pub struct FaceTracking;

impl FaceTracking {
    /// How often the tracker looks: ten times a second of the clip.
    pub const SAMPLE_US: i64 = 100_000;

    /// Keyframes go in five times a second.
    pub const KEYFRAME_US: i64 = 200_000;

    const SMOOTH_SAMPLES: i32 = 3;
    const SIGMA: f32 = 1.5;
    const WIDER: f32 = 1.5;
    const TALLER: f32 = 1.9;
    const RAISE: f32 = 0.15;
    const MIN_SIZE: f32 = 0.02;

    const REACH_FACES: f32 = 2.5;
    const MIN_REACH: f32 = 0.05;
    const REACH_GROWTH: f32 = 0.1;
    const MAX_REACH: f32 = 1.5;

    /// A face seen again is at most this much bigger or smaller (#182).
    const SIZE_CHANGE: f32 = 2.0;

    /// The face detector's input side, and how wide a face it finds well (#182).
    const DETECTOR_SIDE: i32 = 128;
    const FACE_PX: i32 = 20;

    /// Tiles are at least a quarter of the long side: 15 at most in 16:9, 25 in a square.
    const MAX_TILES_ACROSS: i32 = 4;

    /// A tile starts at most three quarters of its side after the one before.
    const TILE_STEP: f32 = 0.75;

    /// The face to follow among the faces seen at each sample (`seen`, in order; the surest
    /// first): from sample `anchor`, the face nearest `near` (where the mask was put, so putting
    /// it on a face picks that face; without it, the surest there), then from sample to sample
    /// the face nearest the one before, forwards to the end and back to the start. `None` where
    /// no face was seen, or only faces too far from it (`reach`) or too unlike it in size
    /// (`SIZE_CHANGE`) to be the same one.
    pub fn follow(
        seen: &[Vec<FaceBox>],
        anchor: usize,
        near: Option<FaceBox>,
    ) -> Vec<Option<FaceBox>> {
        let mut picked: Vec<Option<FaceBox>> = vec![None; seen.len()];
        if seen.is_empty() {
            return picked;
        }
        let start = anchor.min(seen.len() - 1);
        Self::along(seen, &mut picked, start..seen.len(), near, false);
        let first = picked[start];
        Self::along(
            seen,
            &mut picked,
            (0..start).rev(),
            first.or(near),
            first.is_some(),
        );
        picked
    }

    /// The face's path: gaps between faces filled in a straight line, the ends held, then
    /// smoothed over about `SMOOTH_SAMPLES` samples either side. `None` when no face was found.
    pub fn track(samples: &[FaceSample]) -> Option<Vec<(i64, FaceBox)>> {
        let found: Vec<usize> = (0..samples.len())
            .filter(|&i| samples[i].r#box.is_some())
            .collect();
        if found.is_empty() {
            return None;
        }
        let face = |i: usize| samples[i].r#box.expect("a sample with a face");
        let filled: Vec<FaceBox> = (0..samples.len())
            .map(|i| {
                samples[i].r#box.unwrap_or_else(|| {
                    let before = found.iter().rev().find(|&&f| f < i).copied();
                    let after = found.iter().find(|&&f| f > i).copied();
                    match (before, after) {
                        (None, Some(after)) => face(after),
                        (Some(before), None) => face(before),
                        (Some(before), Some(after)) => lerp(
                            &face(before),
                            &face(after),
                            (i - before) as f32 / (after - before) as f32,
                        ),
                        (None, None) => unreachable!("a face was found"),
                    }
                })
            })
            .collect();
        let path = (0..samples.len())
            .map(|i| {
                let mut weights = 0.0f32;
                let mut x = 0.0f32;
                let mut y = 0.0f32;
                let mut w = 0.0f32;
                let mut h = 0.0f32;
                let i = i as i32;
                for j in i - Self::SMOOTH_SAMPLES..=i + Self::SMOOTH_SAMPLES {
                    if j < 0 || j as usize >= filled.len() {
                        continue;
                    }
                    let d = (j - i) as f32 / Self::SIGMA;
                    let weight = exp(-0.5 * d * d);
                    let face = &filled[j as usize];
                    x += face.x * weight;
                    y += face.y * weight;
                    w += face.width * weight;
                    h += face.height * weight;
                    weights += weight;
                }
                (
                    samples[i as usize].time_us,
                    FaceBox::new(x / weights, y / weights, w / weights, h / weights),
                )
            })
            .collect();
        Some(path)
    }

    /// `mask` over the head around `face`: the face detector's box covers eyes to chin, so the
    /// mask is wider and taller, and a little higher, to take in the forehead and hair. Its
    /// shape and settings stay; a mask without a shape becomes an oval.
    pub fn mask_over(face: &FaceBox, mask: &Mask) -> Mask {
        Mask {
            shape: if mask.shape == MaskShape::None {
                MaskShape::Oval
            } else {
                mask.shape
            },
            follow_face: true,
            x: coerce_in(face.x, 0.0, 1.0),
            y: coerce_in(face.y - Self::RAISE * face.height, 0.0, 1.0),
            width: coerce_in(face.width * Self::WIDER, Self::MIN_SIZE, 1.0),
            height: coerce_in(face.height * Self::TALLER, Self::MIN_SIZE, 1.0),
            rotation: 0.0,
            ..mask.clone()
        }
    }

    /// Follows the face from `from` through `indices` of `seen`, into `picked`.
    fn along(
        seen: &[Vec<FaceBox>],
        picked: &mut [Option<FaceBox>],
        indices: impl Iterator<Item = usize>,
        from: Option<FaceBox>,
        from_face: bool,
    ) {
        let mut last = from;
        // Sizes are compared with a face seen, not with the mask, which can be any size.
        let mut sized = from_face;
        let mut missed = 0;
        for i in indices {
            let faces = &seen[i];
            let found = match last {
                None => faces.first().copied(),
                Some(before) => {
                    let reach = Self::reach(&before, missed);
                    let sizes = 1.0 / Self::SIZE_CHANGE..=Self::SIZE_CHANGE;
                    let mut nearest: Option<(FaceBox, f32)> = None;
                    for face in faces {
                        let distance = hypot(face.x - before.x, face.y - before.y);
                        if distance <= reach
                            && (!sized || sizes.contains(&(face.width / before.width)))
                            && nearest.is_none_or(|(_, d)| distance < d)
                        {
                            nearest = Some((*face, distance));
                        }
                    }
                    nearest.map(|(face, _)| face)
                }
            };
            if let Some(face) = found {
                picked[i] = Some(face);
                last = Some(face);
                sized = true;
                missed = 0;
            } else {
                missed += 1;
            }
        }
    }

    /// How far (in fractions of the picture) the face `last` seen can be from there after
    /// `missed` samples without it: `REACH_FACES` of its widths, a little more for each sample
    /// it was missing, up to `MAX_REACH` times that. Further away it is someone else: in a
    /// street the face detector finds other people, and a lost face mustn't jump to them (#182).
    fn reach(last: &FaceBox, missed: i32) -> f32 {
        let base = (last.width * Self::REACH_FACES).max(Self::MIN_REACH);
        base * (1.0 + missed as f32 * Self::REACH_GROWTH).min(Self::MAX_REACH)
    }

    /// Squares over a `width` × `height` picture in which the face under `mask` (a fraction of
    /// the picture, as wide as the face or `WIDER` when Follow face put it there) is big enough
    /// for the face detector, which sees all it is given at `DETECTOR_SIDE` px: neighbours
    /// overlap by at least a quarter, so a face on an edge is whole in one. None when the face is
    /// big enough in the whole picture. In street footage the faces are a few dozen pixels of a
    /// 720p frame, too small for the whole picture.
    pub fn tiles(width: i32, height: i32, mask: &FaceBox) -> Vec<Tile> {
        let face = mask.width / Self::WIDER * width as f32;
        if face * Self::DETECTOR_SIDE as f32 / width.max(height) as f32 >= Self::FACE_PX as f32 {
            return Vec::new();
        }
        let side = round_to_int_f32(face * Self::DETECTOR_SIDE as f32 / Self::FACE_PX as f32)
            .clamp(
                width.max(height) / Self::MAX_TILES_ACROSS,
                width.min(height),
            );
        let starts = |length: i32| -> Vec<i32> {
            let count =
                ((length - side) as f32 / (side as f32 * Self::TILE_STEP)).ceil() as i32 + 1;
            if count == 1 {
                return vec![0];
            }
            (0..count)
                .map(|i| (i as i64 * (length - side) as i64 / (count - 1) as i64) as i32)
                .collect()
        };
        let xs = starts(width);
        starts(height)
            .into_iter()
            .flat_map(|y| xs.iter().map(move |&x| Tile::new(x, y, side)))
            .collect()
    }

    /// The path as mask keyframes every `KEYFRAME_US`, straight between them.
    pub fn keyframes(path: &[(i64, FaceBox)], mask: &Mask) -> Vec<Keyframe<Mask>> {
        let mut next = i64::MIN;
        let mut keyframes = Vec::new();
        for (time, face) in path {
            if *time < next {
                continue;
            }
            keyframes.push(Keyframe::with_easing(
                *time,
                Self::mask_over(face, mask),
                Easing::Linear,
            ));
            next = time + Self::KEYFRAME_US;
        }
        keyframes
    }
}

fn lerp(a: &FaceBox, b: &FaceBox, t: f32) -> FaceBox {
    FaceBox::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.width + (b.width - a.width) * t,
        a.height + (b.height - a.height) * t,
    )
}

/// Kotlin's `hypot(Float, Float)`, worked out in doubles.
fn hypot(x: f32, y: f32) -> f32 {
    (x as f64).hypot(y as f64) as f32
}

/// Kotlin's `exp(Float)`, worked out in doubles.
fn exp(x: f32) -> f32 {
    (x as f64).exp() as f32
}
