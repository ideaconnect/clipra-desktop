//! The MediaPipe vision models, converted to ONNX and built into the app (ADR 0005), ported
//! from mobile `ml:vision`: the selfie segmenter for Cutout (#50) and the BlazeFace detectors
//! for Follow face (#52) and Reframe's Face mode (#182), with their pre- and post-processing.
//!
//! The ONNX files are in `assets/models/`, made from the pinned official `.tflite` files by
//! `cargo xtask models`; their provenance is `assets/models/PROVENANCE.md`.

use crate::onnx::{Device, Input, ModelOptions, OnnxError, OnnxModel};

/// The selfie segmenter (`image_segmenter/selfie_segmenter/float16/1`), as ONNX.
pub const SELFIE_SEGMENTER: &[u8] = include_bytes!("../../../assets/models/selfie_segmenter.onnx");
/// BlazeFace short range (`face_detector/blaze_face_short_range/float16/1`), as ONNX.
pub const BLAZE_FACE_SHORT_RANGE: &[u8] =
    include_bytes!("../../../assets/models/blaze_face_short_range.onnx");
/// BlazeFace full range (`face_detection_full_range_sparse.tflite`), as ONNX.
pub const BLAZE_FACE_FULL_RANGE: &[u8] =
    include_bytes!("../../../assets/models/face_detection_full_range_sparse.onnx");

/// Where the vision models run by default: the CPU, a recorded exception to "GPU first" (ADR
/// 0005). On the reference machine one frame takes 0.8 ms (segmenter), 0.5 ms (BlazeFace short
/// range) and 0.9 ms (full range) on four CPU threads, and 1.2, 0.9 and 1.9 ms on the WebGPU
/// provider, where uploading the picture and reading the answer back cost more than the
/// network. `cargo run --release -p clipra-ml --example onnx_bench` measures it again.
pub const DEFAULT_DEVICE: Device = Device::Cpu;

/// An RGBA picture in memory: `width * height * 4` bytes, rows top to bottom.
#[derive(Clone, Copy, Debug)]
pub struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    pub rgba: &'a [u8],
}

impl<'a> Picture<'a> {
    pub fn new(width: usize, height: usize, rgba: &'a [u8]) -> Self {
        assert_eq!(rgba.len(), width * height * 4, "RGBA, {width} x {height}");
        Self {
            width,
            height,
            rgba,
        }
    }

    /// The colour at `(x, y)`, clamped to the picture, as 0 to 255.
    fn texel(&self, x: i64, y: i64) -> [f32; 3] {
        let x = x.clamp(0, self.width as i64 - 1) as usize;
        let y = y.clamp(0, self.height as i64 - 1) as usize;
        let i = (y * self.width + x) * 4;
        [
            f32::from(self.rgba[i]),
            f32::from(self.rgba[i + 1]),
            f32::from(self.rgba[i + 2]),
        ]
    }

    /// The bilinear sample at `(x, y)` in pixels (pixel centres at `.5`), as a filtered
    /// bitmap draw samples it.
    fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let fx = x - 0.5;
        let fy = y - 0.5;
        let x0 = fx.floor();
        let y0 = fy.floor();
        let tx = fx - x0;
        let ty = fy - y0;
        let (x0, y0) = (x0 as i64, y0 as i64);
        let a = self.texel(x0, y0);
        let b = self.texel(x0 + 1, y0);
        let c = self.texel(x0, y0 + 1);
        let d = self.texel(x0 + 1, y0 + 1);
        std::array::from_fn(|k| {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bottom = c[k] + (d[k] - c[k]) * tx;
            top + (bottom - top) * ty
        })
    }
}

/// A rectangle in pixels of a picture, as Android's `Rect`: `left` and `top` inside, `right`
/// and `bottom` just outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// `picture` scaled to `width` × `height` RGBA with bilinear filtering, as Android's
/// `Bitmap.createScaledBitmap(…, filter = true)` that mobile squeezes pictures with.
pub fn resize(picture: &Picture<'_>, width: usize, height: usize) -> Vec<u8> {
    let mut rgb = vec![0f32; width * height * 3];
    let sx = picture.width as f32 / width as f32;
    let sy = picture.height as f32 / height as f32;
    for y in 0..height {
        let py = (y as f32 + 0.5) * sy;
        for x in 0..width {
            let px = (x as f32 + 0.5) * sx;
            rgb[(y * width + x) * 3..][..3].copy_from_slice(&picture.sample(px, py));
        }
    }
    rgb.as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| {
            let c = |v: f32| v.round().clamp(0.0, 255.0) as u8;
            [c(p[0]), c(p[1]), c(p[2]), 255]
        })
        .collect()
}

/// Draws `area` of `picture` into `out` (`size` × `size` RGB, 0 to 255) over
/// `[left, left + w) × [top, top + h)`, bilinear; the rest stays as it is.
fn draw(picture: &Picture<'_>, area: PixelRect, dst: [f32; 4], size: usize, out: &mut [f32]) {
    let [left, top, w, h] = dst;
    let sx = area.width() as f32 / w;
    let sy = area.height() as f32 / h;
    for y in 0..size {
        let cy = y as f32 + 0.5;
        if cy < top || cy >= top + h {
            continue;
        }
        let py = area.top as f32 + (cy - top) * sy;
        for x in 0..size {
            let cx = x as f32 + 0.5;
            if cx < left || cx >= left + w {
                continue;
            }
            let px = area.left as f32 + (cx - left) * sx;
            let rgb = picture.sample(px, py);
            out[(y * size + x) * 3..][..3].copy_from_slice(&rgb);
        }
    }
}

/// The MediaPipe selfie segmenter (#50): for a [`SelfieSegmenter::SIZE`] ×
/// [`SelfieSegmenter::SIZE`] picture, each pixel's confidence (0 to 1) that it shows a person.
/// Built into the app; nothing leaves the machine. One instance per thread.
#[derive(Debug)]
pub struct SelfieSegmenter {
    model: OnnxModel,
    input: Vec<f32>,
}

impl SelfieSegmenter {
    /// The model's input and output side.
    pub const SIZE: usize = 256;

    pub fn new(options: ModelOptions) -> Result<Self, OnnxError> {
        let model = OnnxModel::from_memory("selfie_segmenter.onnx", SELFIE_SEGMENTER, options)?;
        Ok(Self {
            model,
            input: vec![0.0; Self::SIZE * Self::SIZE * 3],
        })
    }

    /// Where it runs.
    pub fn device(&self) -> Device {
        self.model.device()
    }

    /// The model's input and output shapes, for checks.
    pub fn input_shape(&self) -> Vec<i64> {
        self.model.input_shape(0).unwrap_or_default()
    }

    pub fn output_shape(&self) -> Vec<i64> {
        self.model.output_shape(0).unwrap_or_default()
    }

    /// Finds the people in `rgba` ([`Self::SIZE`] × [`Self::SIZE`] RGBA, top row first) and
    /// writes each pixel's confidence into `out`, in the same layout.
    pub fn segment(&mut self, rgba: &[u8], out: &mut [f32]) -> Result<(), OnnxError> {
        let n = Self::SIZE * Self::SIZE;
        assert!(rgba.len() == n * 4 && out.len() == n);
        for (pixel, rgb) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(self.input.as_chunks_mut::<3>().0)
        {
            for k in 0..3 {
                rgb[k] = f32::from(pixel[k]) / 255.0;
            }
        }
        let shape = [1, Self::SIZE, Self::SIZE, 3];
        let input_name = self.model.input_names()[0].to_owned();
        let mut result = self
            .model
            .run(&[Input::new(&input_name, &shape, &self.input)])?;
        let mask = result.swap_remove(0);
        if mask.data.len() != n {
            return Err(OnnxError::Model(format!(
                "the segmenter gave {} values",
                mask.data.len()
            )));
        }
        out.copy_from_slice(&mask.data);
        Ok(())
    }
}

/// A face found in a picture: its box (fractions of the picture, from the top-left) and score.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub bounds: FaceBox,
    pub score: f32,
}

/// A box in fractions of a picture, as Android's `RectF`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl FaceBox {
    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }

    pub fn center_x(&self) -> f32 {
        (self.left + self.right) / 2.0
    }

    pub fn center_y(&self) -> f32 {
        (self.top + self.bottom) / 2.0
    }
}

/// Which BlazeFace: [`Range::Short`] for faces within a couple of metres (#52), [`Range::Full`]
/// for faces up to five metres, as in street footage (#182). Full range finds a face about a
/// twentieth of a 16:9 frame wide in all of it, where short range needs about a sixth; it is
/// slower.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Range {
    Short,
    Full,
}

impl Range {
    fn model(self) -> (&'static str, &'static [u8]) {
        match self {
            Range::Short => ("blaze_face_short_range.onnx", BLAZE_FACE_SHORT_RANGE),
            Range::Full => (
                "face_detection_full_range_sparse.onnx",
                BLAZE_FACE_FULL_RANGE,
            ),
        }
    }

    /// The model's input side.
    pub fn size(self) -> usize {
        match self {
            Range::Short => 128,
            Range::Full => 192,
        }
    }

    /// Cells across, and anchors per cell, of each feature map.
    fn layout(self) -> &'static [(usize, usize)] {
        match self {
            Range::Short => &[(16, 2), (8, 6)],
            Range::Full => &[(48, 1)],
        }
    }

    /// The lowest score kept. Full range: MediaPipe's own threshold for this model; signs and
    /// shirts in a blurred street frame scored up to 0.56, people's faces from 0.64.
    pub fn min_score(self) -> f32 {
        match self {
            Range::Short => 0.5,
            Range::Full => 0.6,
        }
    }
}

/// The MediaPipe face detector (BlazeFace, #52) at a [`Range`]. The picture is fitted into the
/// model's square input (keeping its shape), its anchor boxes are decoded and overlapping ones
/// merged, as MediaPipe's own graph does. Built into the app; nothing leaves the machine. One
/// instance per thread.
#[derive(Debug)]
pub struct FaceDetector {
    range: Range,
    model: OnnxModel,
    anchor_x: Vec<f32>,
    anchor_y: Vec<f32>,
    input: Vec<f32>,
    input_name: String,
    /// The box regressors are the output with 16 values per anchor.
    boxes_output: usize,
}

const COORDS: usize = 16;
const CLIP: f32 = 100.0;
/// Boxes overlapping more than this are one face (MediaPipe's setting).
const OVERLAP: f32 = 0.3;

impl FaceDetector {
    pub fn new(range: Range, options: ModelOptions) -> Result<Self, OnnxError> {
        let (name, bytes) = range.model();
        let model = OnnxModel::from_memory(name, bytes, options)?;
        let mut anchor_x = Vec::new();
        let mut anchor_y = Vec::new();
        for &(cells, per) in range.layout() {
            for y in 0..cells {
                for x in 0..cells {
                    for _ in 0..per {
                        anchor_x.push((x as f32 + 0.5) / cells as f32);
                        anchor_y.push((y as f32 + 0.5) / cells as f32);
                    }
                }
            }
        }
        let boxes_output = (0..model.output_names().len())
            .find(|&i| {
                model
                    .output_shape(i)
                    .is_some_and(|s| s.last() == Some(&(COORDS as i64)))
            })
            .ok_or_else(|| OnnxError::Model(format!("{name} has no box output")))?;
        let size = range.size();
        Ok(Self {
            range,
            input_name: model.input_names()[0].to_owned(),
            model,
            anchor_x,
            anchor_y,
            input: vec![0.0; size * size * 3],
            boxes_output,
        })
    }

    pub fn range(&self) -> Range {
        self.range
    }

    /// Where it runs.
    pub fn device(&self) -> Device {
        self.model.device()
    }

    /// The faces in `picture`, most likely first, with the range's lowest score.
    pub fn detect(&mut self, picture: &Picture<'_>) -> Result<Vec<Face>, OnnxError> {
        self.detect_with(picture, self.range.min_score(), None)
    }

    /// The faces in `picture`, most likely first; none scores under `min_score`. With a
    /// `region` (pixels of `picture`) only that part is looked at, so faces too small to find in
    /// the whole picture are big enough (#182); the boxes are still fractions of the whole
    /// picture.
    pub fn detect_with(
        &mut self,
        picture: &Picture<'_>,
        min_score: f32,
        region: Option<PixelRect>,
    ) -> Result<Vec<Face>, OnnxError> {
        let size = self.range.size();
        let area = region
            .unwrap_or_else(|| PixelRect::new(0, 0, picture.width as i32, picture.height as i32));
        // Fitted into the square, centred, with black around it.
        let scale = (size as f32 / area.width() as f32).min(size as f32 / area.height() as f32);
        let w = area.width() as f32 * scale;
        let h = area.height() as f32 * scale;
        let left = (size as f32 - w) / 2.0;
        let top = (size as f32 - h) / 2.0;
        self.input.fill(0.0);
        draw(picture, area, [left, top, w, h], size, &mut self.input);
        for v in &mut self.input {
            *v = *v / 127.5 - 1.0;
        }
        let shape = [1, size, size, 3];
        let outputs = self
            .model
            .run(&[Input::new(&self.input_name, &shape, &self.input)])?;
        let boxes = &outputs[self.boxes_output].data;
        let scores = &outputs[1 - self.boxes_output].data;
        let anchors = self.anchor_x.len();
        if boxes.len() != anchors * COORDS || scores.len() != anchors {
            return Err(OnnxError::Model(format!(
                "{} boxes and {} scores for {anchors} anchors",
                boxes.len(),
                scores.len()
            )));
        }
        let (pw, ph) = (picture.width as f32, picture.height as f32);
        let size = size as f32;
        let mut found = Vec::new();
        for i in 0..anchors {
            let score = sigmoid(scores[i].clamp(-CLIP, CLIP));
            if score < min_score {
                continue;
            }
            let raw = &boxes[i * COORDS..][..4];
            let cx = raw[0] / size + self.anchor_x[i];
            let cy = raw[1] / size + self.anchor_y[i];
            let bw = raw[2] / size;
            let bh = raw[3] / size;
            // Back from the square to the area, in pixels, then to fractions of the picture.
            let bounds = FaceBox {
                left: (area.left as f32 + ((cx - bw / 2.0) * size - left) / scale) / pw,
                top: (area.top as f32 + ((cy - bh / 2.0) * size - top) / scale) / ph,
                right: (area.left as f32 + ((cx + bw / 2.0) * size - left) / scale) / pw,
                bottom: (area.top as f32 + ((cy + bh / 2.0) * size - top) / scale) / ph,
            };
            found.push(Face { bounds, score });
        }
        Ok(merge(&found))
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Overlapping boxes as one face each: the best box of a group, moved to the score-weighted
/// mean of the group (MediaPipe's weighted non-maximum suppression).
pub fn merge(faces: &[Face]) -> Vec<Face> {
    let mut left: Vec<Face> = faces.to_vec();
    // Stable, as Kotlin's sortedByDescending.
    left.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut merged = Vec::new();
    while let Some(&best) = left.first() {
        let (group, rest): (Vec<Face>, Vec<Face>) = left
            .into_iter()
            .partition(|f| overlap(&f.bounds, &best.bounds) > OVERLAP);
        left = rest;
        let total = group.iter().map(|f| f64::from(f.score)).sum::<f64>() as f32;
        let mean = |side: fn(&FaceBox) -> f32| {
            group
                .iter()
                .map(|f| f64::from(side(&f.bounds) * f.score))
                .sum::<f64>() as f32
                / total
        };
        merged.push(Face {
            bounds: FaceBox {
                left: mean(|b| b.left),
                top: mean(|b| b.top),
                right: mean(|b| b.right),
                bottom: mean(|b| b.bottom),
            },
            score: best.score,
        });
    }
    merged
}

/// Intersection over union.
fn overlap(a: &FaceBox, b: &FaceBox) -> f32 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0.0);
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0.0);
    let shared = w * h;
    let union = a.width() * a.height() + b.width() * b.height() - shared;
    if union <= 0.0 { 0.0 } else { shared / union }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(left: f32, top: f32, right: f32, bottom: f32, score: f32) -> Face {
        Face {
            bounds: FaceBox {
                left,
                top,
                right,
                bottom,
            },
            score,
        }
    }

    #[test]
    fn overlapping_boxes_merge_to_their_weighted_mean() {
        let faces = [
            face(0.1, 0.1, 0.3, 0.3, 0.6),
            face(0.12, 0.1, 0.32, 0.3, 0.9),
            face(0.7, 0.7, 0.8, 0.8, 0.7),
        ];
        let merged = merge(&faces);
        assert_eq!(2, merged.len());
        // The best first, keeping its score, moved to the mean weighted by score.
        assert_eq!(0.9, merged[0].score);
        let left = (0.1 * 0.6 + 0.12 * 0.9) / 1.5;
        assert!((merged[0].bounds.left - left).abs() < 1e-6);
        assert_eq!(face(0.7, 0.7, 0.8, 0.8, 0.7), merged[1]);
        assert!(merge(&[]).is_empty());
    }

    #[test]
    fn overlap_is_intersection_over_union() {
        let a = FaceBox {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        let b = FaceBox {
            left: 0.5,
            top: 0.0,
            right: 1.5,
            bottom: 1.0,
        };
        assert!((overlap(&a, &b) - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(1.0, overlap(&a, &a));
        let empty = FaceBox { right: 0.0, ..a };
        assert_eq!(0.0, overlap(&empty, &empty));
    }

    #[test]
    fn a_fitted_picture_is_centred_with_black_around_it() {
        // A 4 x 2 white picture into an 8 x 8 square: rows 2 to 5 are white.
        let rgba = vec![255u8; 4 * 2 * 4];
        let picture = Picture::new(4, 2, &rgba);
        let mut out = vec![0.0f32; 8 * 8 * 3];
        draw(
            &picture,
            PixelRect::new(0, 0, 4, 2),
            [0.0, 2.0, 8.0, 4.0],
            8,
            &mut out,
        );
        for y in 0..8 {
            let white = (2..6).contains(&y);
            for x in 0..8 {
                let v = out[(y * 8 + x) * 3];
                assert_eq!(if white { 255.0 } else { 0.0 }, v, "({x}, {y})");
            }
        }
    }

    #[test]
    fn the_anchors_cover_each_feature_map() {
        let count = |range: Range| {
            range
                .layout()
                .iter()
                .map(|(cells, per)| cells * cells * per)
                .sum::<usize>()
        };
        assert_eq!(896, count(Range::Short));
        assert_eq!(2304, count(Range::Full));
    }
}
