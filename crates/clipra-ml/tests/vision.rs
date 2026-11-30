//! The converted MediaPipe models on ONNX Runtime, as mobile's `SelfieSegmenterTest` and
//! `FaceDetectorTest` check them on LiteRT: MediaPipe's own test portrait (public domain, from
//! its model storage, checked with SHA-256) and flat pictures with nothing in them.
//!
//! The portrait is kept in the dev cache (`$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`,
//! then `mediapipe/portrait.jpg`, where `cargo xtask models` also puts it); with
//! `CLIPRA_FETCH_MODELS=1` the test downloads it there. Without it the portrait tests skip; the
//! flat pictures need nothing. Without ONNX Runtime (`cargo xtask onnxruntime`) everything skips
//! with a message. Every check runs on the GPU path and on the CPU.

use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use clipra_ml::onnx::{Device, ModelOptions, OnnxRuntime, dev_caches};
use clipra_ml::vision::{Face, FaceDetector, Picture, PixelRect, Range, SelfieSegmenter, resize};
use sha2::{Digest, Sha256};

const PORTRAIT_URL: &str = "https://storage.googleapis.com/mediapipe-assets/portrait.jpg";
const PORTRAIT_SHA256: &str = "a6f11efaa834706db23f275b6115058fa87fc7f14362681e6abe14e82749de3e";
const WIDTH: usize = 820;
const HEIGHT: usize = 1024;
const SIZE: usize = SelfieSegmenter::SIZE;

static GPU: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock().unwrap_or_else(|e| e.into_inner())
}

fn available() -> bool {
    match OnnxRuntime::get() {
        Ok(_) => true,
        Err(e) => {
            println!("Skipped: {e}");
            false
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An RGBA picture we own.
struct Owned {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Owned {
    fn filled(width: usize, height: usize, rgb: [u8; 3]) -> Self {
        let rgba = (0..width * height)
            .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
            .collect();
        Self {
            width,
            height,
            rgba,
        }
    }

    fn picture(&self) -> Picture<'_> {
        Picture::new(self.width, self.height, &self.rgba)
    }

    /// The part at `left`, `top`, `width` × `height` (Android's `Bitmap.createBitmap(…, x, y,
    /// w, h)`).
    fn crop(&self, left: usize, top: usize, width: usize, height: usize) -> Self {
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in top..top + height {
            let row = (y * self.width + left) * 4;
            rgba.extend_from_slice(&self.rgba[row..row + width * 4]);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Draws `picture` scaled into `at`, filtered (Android's `Canvas.drawBitmap(…, null, at,
    /// FILTER_BITMAP_FLAG)`).
    fn draw(&mut self, picture: &Owned, at: PixelRect) {
        let (w, h) = (at.width() as usize, at.height() as usize);
        let scaled = resize(&picture.picture(), w, h);
        for y in 0..h {
            let to = ((at.top as usize + y) * self.width + at.left as usize) * 4;
            self.rgba[to..to + w * 4].copy_from_slice(&scaled[y * w * 4..(y + 1) * w * 4]);
        }
    }
}

/// MediaPipe's test portrait (820 × 1024), or `None` (with a message) when it is not in the dev
/// cache and may not be fetched.
fn portrait() -> Option<Owned> {
    let cache = dev_caches().into_iter().next()?;
    let file: PathBuf = cache.join("mediapipe").join("portrait.jpg");
    let fetch = std::env::var("CLIPRA_FETCH_MODELS").is_ok_and(|v| !v.is_empty() && v != "0");
    let good = |bytes: &[u8]| sha256(bytes) == PORTRAIT_SHA256;
    let bytes = match std::fs::read(&file) {
        Ok(bytes) if good(&bytes) => bytes,
        _ if fetch => {
            let mut bytes = Vec::new();
            ureq::get(PORTRAIT_URL)
                .call()
                .expect("fetch the portrait")
                .into_body()
                .into_reader()
                .read_to_end(&mut bytes)
                .expect("read the portrait");
            assert!(good(&bytes), "{PORTRAIT_URL} does not match its SHA-256");
            std::fs::create_dir_all(file.parent()?).ok()?;
            std::fs::write(&file, &bytes).ok()?;
            bytes
        }
        _ => {
            println!(
                "Skipped: no portrait at {}; set CLIPRA_FETCH_MODELS=1 to download it",
                file.display()
            );
            return None;
        }
    };
    let image = image::load_from_memory(&bytes)
        .expect("decode the portrait")
        .to_rgba8();
    assert_eq!((WIDTH as u32, HEIGHT as u32), image.dimensions());
    Some(Owned {
        width: WIDTH,
        height: HEIGHT,
        rgba: image.into_raw(),
    })
}

fn devices() -> [Device; 2] {
    [Device::Gpu, Device::Cpu]
}

fn segment(segmenter: &mut SelfieSegmenter, picture: &Owned) -> Vec<f32> {
    let square = resize(&picture.picture(), SIZE, SIZE);
    let mut out = vec![0f32; SIZE * SIZE];
    segmenter.segment(&square, &mut out).expect("segment");
    out
}

#[test]
fn the_segmenter_finds_nothing_in_an_empty_picture() {
    let _gpu = one_at_a_time();
    if !available() {
        return;
    }
    for device in devices() {
        let mut segmenter = SelfieSegmenter::new(ModelOptions::new(device)).unwrap();
        assert_eq!(
            vec![1, SIZE as i64, SIZE as i64, 3],
            segmenter.input_shape()
        );
        assert_eq!(
            vec![1, SIZE as i64, SIZE as i64, 1],
            segmenter.output_shape()
        );
        let empty = segment(&mut segmenter, &Owned::filled(SIZE, SIZE, [120, 60, 50]));
        let average = empty.iter().map(|&v| f64::from(v)).sum::<f64>() / empty.len() as f64;
        println!("{} wall: {average:.4}", segmenter.device().name());
        assert!(average < 0.05, "{average}");
    }
}

#[test]
fn the_segmenter_finds_the_person_and_not_the_background() {
    let _gpu = one_at_a_time();
    if !available() {
        return;
    }
    let Some(portrait) = portrait() else {
        return;
    };
    // The portrait's pixel (x, y) in the squeezed picture.
    let at = |x: usize, y: usize| (y * SIZE / HEIGHT) * SIZE + x * SIZE / WIDTH;
    let mut masks = Vec::new();
    for device in devices() {
        let mut segmenter = SelfieSegmenter::new(ModelOptions::new(device)).unwrap();
        let person = segment(&mut segmenter, &portrait);
        let started = Instant::now();
        for _ in 0..10 {
            segment(&mut segmenter, &portrait);
        }
        let ms = started.elapsed().as_secs_f64() * 100.0;
        assert!(person.iter().all(|v| (0.0..=1.0).contains(v)));
        // The face, the tie, and the curtain and flag on either side, in the 820 × 1024
        // portrait squeezed to 256 × 256.
        let face = person[at(400, 200)];
        let tie = person[at(360, 520)];
        let curtain = person[at(160, 160)];
        let flag = person[at(760, 300)];
        println!(
            "{}: face {face} tie {tie} curtain {curtain} flag {flag}, {ms:.2} ms a frame",
            segmenter.device().name()
        );
        assert!(face > 0.9, "face {face}");
        assert!(tie > 0.9, "tie {tie}");
        assert!(curtain < 0.1, "curtain {curtain}");
        assert!(flag < 0.1, "flag {flag}");
        masks.push(person);
    }
    let worst = masks[0]
        .iter()
        .zip(&masks[1])
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    println!("GPU against CPU: largest difference {worst:.2e}");
    assert!(worst < 1e-3, "{worst}");
}

fn single(faces: Vec<Face>) -> Face {
    assert_eq!(1, faces.len(), "{faces:?}");
    faces[0]
}

fn assert_near(expected: f32, actual: f32, tolerance: f32) {
    assert!(
        (expected - actual).abs() <= tolerance,
        "expected {expected} ± {tolerance}, got {actual}"
    );
}

#[test]
fn the_face_detector_finds_the_face_where_it_is() {
    let _gpu = one_at_a_time();
    if !available() {
        return;
    }
    let wall = Owned::filled(300, 400, [120, 60, 50]);
    let portrait = portrait();
    for device in devices() {
        let mut detector = FaceDetector::new(Range::Short, ModelOptions::new(device)).unwrap();
        assert!(detector.detect(&wall.picture()).unwrap().is_empty());
        let Some(portrait) = &portrait else {
            continue;
        };
        let faces = detector.detect(&portrait.picture()).unwrap();
        println!("{} faces {faces:?}", detector.device().name());
        let face = single(faces).bounds;
        // The face is around (400, 200) of the 820 × 1024 portrait.
        assert_near(400.0 / 820.0, face.center_x(), 0.05);
        assert_near(200.0 / 1024.0, face.center_y(), 0.05);
        assert!(
            (0.15..=0.4).contains(&face.width()),
            "width {}",
            face.width()
        );

        // The right part of the picture: the face is now further left.
        let crop = portrait.crop(250, 0, 570, 700);
        let moved = single(detector.detect(&crop.picture()).unwrap()).bounds;
        assert_near(150.0 / 570.0, moved.center_x(), 0.05);
        assert_near(200.0 / 700.0, moved.center_y(), 0.05);
    }
}

/// The portrait drawn small into a 1280 × 720 frame, and where.
fn small_face_frame(portrait: &Owned) -> (Owned, PixelRect) {
    let mut frame = Owned::filled(1280, 720, [90, 100, 110]);
    let at = PixelRect::new(800, 300, 800 + 287, 300 + 358);
    frame.draw(portrait, at);
    (frame, at)
}

/// A face about 70 px wide in a 1280 × 720 frame (#182): too small in all of it, found in a
/// region around it, and boxed in fractions of the whole frame.
#[test]
fn the_face_detector_finds_a_small_face_in_a_region() {
    let _gpu = one_at_a_time();
    if !available() {
        return;
    }
    let Some(portrait) = portrait() else {
        return;
    };
    let (frame, at) = small_face_frame(&portrait);
    for device in devices() {
        let mut detector = FaceDetector::new(Range::Short, ModelOptions::new(device)).unwrap();
        let face = single(detector.detect(&portrait.picture()).unwrap()).bounds;
        assert!(detector.detect(&frame.picture()).unwrap().is_empty());

        let region = PixelRect::new(760, 200, 1120, 560);
        let found = detector
            .detect_with(&frame.picture(), Range::Short.min_score(), Some(region))
            .unwrap();
        println!("{} small {found:?}", detector.device().name());
        let small = single(found).bounds;
        let (w, h) = (at.width() as f32, at.height() as f32);
        assert_near(
            (at.left as f32 + face.center_x() * w) / 1280.0,
            small.center_x(),
            0.01,
        );
        assert_near(
            (at.top as f32 + face.center_y() * h) / 720.0,
            small.center_y(),
            0.015,
        );
        assert_near(face.width() * w / 1280.0, small.width(), 0.01);
    }
}

/// The full-range detector (#182) finds the close face and, in all of the frame, the face about
/// 80 px wide that the short-range one finds only in a region.
#[test]
fn full_range_finds_faces_further_away() {
    let _gpu = one_at_a_time();
    if !available() {
        return;
    }
    let Some(portrait) = portrait() else {
        return;
    };
    let (frame, at) = small_face_frame(&portrait);
    for device in devices() {
        let mut short = FaceDetector::new(Range::Short, ModelOptions::new(device)).unwrap();
        let near = single(short.detect(&portrait.picture()).unwrap()).bounds;
        assert!(short.detect(&frame.picture()).unwrap().is_empty());

        let mut full = FaceDetector::new(Range::Full, ModelOptions::new(device)).unwrap();
        let close = single(full.detect(&portrait.picture()).unwrap()).bounds;
        assert_near(near.center_x(), close.center_x(), 0.03);
        assert_near(near.center_y(), close.center_y(), 0.03);

        let found = full.detect(&frame.picture()).unwrap();
        println!("{} full range {found:?}", full.device().name());
        let far = single(found).bounds;
        let (w, h) = (at.width() as f32, at.height() as f32);
        assert_near(
            (at.left as f32 + near.center_x() * w) / 1280.0,
            far.center_x(),
            0.01,
        );
        assert_near(
            (at.top as f32 + near.center_y() * h) / 720.0,
            far.center_y(),
            0.015,
        );
    }
}
