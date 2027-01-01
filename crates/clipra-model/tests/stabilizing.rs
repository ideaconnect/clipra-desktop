//! The mobile `StabilizingTest`: video stabilization's arithmetic (#54), steadier, pans kept and
//! never an edge showing, and `SetStabilize`.

use std::sync::Arc;

use clipra_model::face_tracking::FaceBox;
use clipra_model::stabilizing::{CameraStep, Correction, Stabilized, Stabilizing};

const ASPECT: f32 = 16.0 / 9.0;
const FRAME_US: i64 = 33_333;

/// Kotlin's `Random(seed)` (`XorWowRandom`), so the walks are the mobile test's own.
struct KotlinRandom {
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    v: i32,
    addend: i32,
}

impl KotlinRandom {
    fn new(seed: i32) -> Self {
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
        // Kotlin discards the first 64 values, as some trivial seeds start with zeroes.
        for _ in 0..64 {
            random.next_int();
        }
        random
    }

    fn next_int(&mut self) -> i32 {
        let mut t = self.x;
        t ^= ((t as u32) >> 2) as i32;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362437);
        t.wrapping_add(self.addend)
    }

    fn next_float(&mut self) -> f32 {
        // The upper 24 bits, over 2^24.
        let bits = ((self.next_int() as u32) >> 8) as i32;
        bits as f32 / (1 << 24) as f32
    }
}

fn sin(x: f32) -> f32 {
    (x as f64).sin() as f32
}

/// A handheld walk with a slow pan: per-frame steps of a pan plus shake.
fn walk(frames: i32, pan: f32, shake: f32) -> Vec<CameraStep> {
    let mut random = KotlinRandom::new(54);
    let mut last_x = 0.0f32;
    let mut last_y = 0.0f32;
    (0..frames)
        .map(|i| {
            let x = pan * i as f32
                + shake * sin(i as f32 * 1.7)
                + shake * 0.5 * (random.next_float() - 0.5);
            let y = shake * sin(i as f32 * 1.1 + 0.5);
            let step = CameraStep::new(
                i as i64 * FRAME_US,
                x - last_x,
                y - last_y,
                0.002 * sin(i as f32 * 0.9),
                1.0,
            );
            last_x = x;
            last_y = y;
            if i == 0 {
                CameraStep {
                    dx: 0.0,
                    dy: 0.0,
                    angle: 0.0,
                    ..step
                }
            } else {
                step
            }
        })
        .collect()
}

fn handheld(frames: i32) -> Vec<CameraStep> {
    walk(frames, 0.002, 0.006)
}

/// Where the camera has got to at each frame.
fn path(steps: &[CameraStep]) -> Vec<f32> {
    let mut x = 0.0f32;
    steps
        .iter()
        .map(|step| {
            x += step.dx;
            x
        })
        .collect()
}

fn assert_close(expected: f32, actual: f32, delta: f32) {
    assert!(
        (expected - actual).abs() <= delta,
        "expected {expected}, got {actual} (delta {delta})"
    );
}

#[test]
fn shake_goes_and_the_pan_stays() {
    let steps = handheld(200);
    let stabilized = Stabilizing::stabilize(&steps, 50, ASPECT);
    let before = path(&steps);
    let after: Vec<f32> = before
        .iter()
        .enumerate()
        .map(|(i, x)| x + stabilized.corrections[i].dx)
        .collect();
    // Frame-to-frame jumps beyond the pan's own steady step.
    let jitter = |xs: &[f32]| {
        let jumps: Vec<f64> = xs
            .windows(2)
            .map(|w| (w[1] - w[0] - 0.002).abs() as f64)
            .collect();
        jumps.iter().sum::<f64>() / jumps.len() as f64
    };
    assert!(
        jitter(&after) < jitter(&before) * 0.2,
        "jitter {} vs {}",
        jitter(&after),
        jitter(&before)
    );
    // The pan is still there: most of the way across, end to end.
    let panned = after[150] - after[50];
    assert_close(0.2, panned, 0.03);
}

/// Every corner of the picture reads from inside the frame.
fn assert_covers(correction: &Correction, zoom: f32) {
    let hw = 0.5f32;
    let hh = 0.5 / ASPECT;
    for (qx, qy) in [(-hw, -hh), (hw, -hh), (-hw, hh), (hw, hh)] {
        let (px, py) = Stabilizing::source(correction, zoom, qx, qy);
        assert!(px.abs() <= hw + 1e-4, "{correction:?} at {zoom}: {px}");
        assert!(py.abs() <= hh + 1e-4, "{correction:?} at {zoom}: {py}");
    }
}

#[test]
fn the_zoom_always_covers_the_frame() {
    let mut random = KotlinRandom::new(1);
    for _ in 0..50 {
        let corrections: Vec<Correction> = (0..20)
            .map(|_| {
                let dx = (random.next_float() - 0.5) * 0.1;
                let dy = (random.next_float() - 0.5) * 0.06;
                let angle = (random.next_float() - 0.5) * 0.06;
                let scale = 1.0 + (random.next_float() - 0.5) * 0.04;
                Correction::new(dx, dy, angle, scale)
            })
            .collect();
        let zoom = Stabilizing::zoom_for(&corrections, ASPECT);
        for c in &corrections {
            assert_covers(c, zoom);
        }
    }
    // And at every strength, on a real-looking walk.
    let steps = handheld(150);
    for strength in [1, 25, 50, 75, 100] {
        let stabilized = Stabilizing::stabilize(&steps, strength, ASPECT);
        assert!(stabilized.zoom >= 1.0);
        for c in &stabilized.corrections {
            assert_covers(c, stabilized.zoom);
        }
    }
}

#[test]
fn more_strength_is_steadier_and_crops_more() {
    let steps = handheld(200);
    let light = Stabilizing::stabilize(&steps, 20, ASPECT);
    let strong = Stabilizing::stabilize(&steps, 90, ASPECT);
    assert!(strong.crop() >= light.crop());
    let off = Stabilizing::stabilize(&steps, 0, ASPECT);
    assert_close(1.0, off.zoom, 0.0);
    assert!(off.corrections.iter().all(|c| *c == Correction::NONE));
}

#[test]
fn a_violent_shake_is_held_to_the_most_zoom() {
    let steps = walk(120, 0.0, 0.08);
    let stabilized = Stabilizing::stabilize(&steps, 100, ASPECT);
    assert!(stabilized.zoom <= Stabilizing::MAX_ZOOM);
    for c in &stabilized.corrections {
        assert_covers(c, stabilized.zoom);
    }
}

#[test]
fn around_fewer_than_two_played_frames_or_at_no_strength_nothing_is_corrected() {
    // What a clip shows outside its frames (#445) is steadied only where the clip itself is.
    let steps = handheld(60);
    for (played, strength) in [(30..30, 50), (30..31, 50), (10..50, 0)] {
        let around = Stabilizing::stabilize_around(&steps, played, strength, ASPECT);
        assert_eq!(1.0, around.zoom);
        for step in &steps {
            assert_eq!(Correction::NONE, around.at(step.time_us));
        }
    }
}

#[test]
fn between_frames_the_correction_is_in_between() {
    let stabilized = Stabilized {
        times_us: vec![0, 100],
        corrections: vec![
            Correction::new(0.0, 0.0, 0.0, 1.0),
            Correction::new(0.1, -0.2, 0.02, 1.1),
        ],
        zoom: 1.2,
    };
    assert_eq!(Correction::new(0.05, -0.1, 0.01, 1.05), stabilized.at(50));
    assert_eq!(stabilized.corrections[1], stabilized.at(500));
    assert_close(1.0 - 1.0 / 1.2, stabilized.crop(), 1e-6);
}

#[test]
fn a_face_follows_the_frame_onto_the_path() {
    let correction = Correction::new(0.04, -0.02, 0.05, 1.02);
    // Into the steadied picture and back is where it started.
    let (qx, qy) = Stabilizing::picture(&correction, 1.2, 0.1, -0.15);
    let (px, py) = Stabilizing::source(&correction, 1.2, qx, qy);
    assert_close(0.1, px, 1e-5);
    assert_close(-0.15, py, 1e-5);
    // A face in the middle moves with the correction, and grows with the zoom.
    let face = FaceBox::new(0.5, 0.5, 0.2, 0.3);
    let moved = Stabilizing::steady(&face, &Correction::new(0.1, 0.05, 0.0, 1.0), 1.25, ASPECT);
    assert_close(0.5 + 0.125, moved.x, 1e-5);
    assert_close(0.5 + 0.0625 * ASPECT, moved.y, 1e-5);
    assert_close(0.25, moved.width, 1e-5);
    assert_close(0.375, moved.height, 1e-5);
    assert_eq!(
        face,
        Stabilizing::steady(&face, &Correction::NONE, 1.0, ASPECT)
    );
}

#[test]
fn only_video_clips_are_steadied() {
    use clipra_model::{
        Clip, ClipType, EditCommand, Layer, MediaAsset, MediaKind, MediaRef, Project, ReplaceMedia,
        SetStabilize, Stabilization,
    };
    let video = Clip {
        source: Some(MediaRef::new("m", 0, 1_000_000)),
        ..Clip::new("v", ClipType::Video, 0, 1_000_000)
    };
    let photo = Clip {
        source: Some(MediaRef::new("m", 0, 0)),
        ..Clip::new("p", ClipType::Photo, 1_000_000, 1_000_000)
    };
    let project = Project {
        layers: vec![Layer {
            clips: vec![Arc::new(video), Arc::new(photo)],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Shaky")
    };
    let stabilize = |p: &Project| p.find_clip("v").and_then(|(_, c)| c.stabilize);
    let steadied = SetStabilize::new("v", Some(Stabilization { strength: 140 }))
        .apply(&project)
        .unwrap();
    assert_eq!(Some(Stabilization { strength: 100 }), stabilize(&steadied));
    let off = SetStabilize::new("v", None).apply(&steadied).unwrap();
    assert_eq!(None, stabilize(&off));
    assert!(
        SetStabilize::new("p", Some(Stabilization::default()))
            .apply(&project)
            .is_err()
    );
    // A photo put in its place isn't steadied.
    let with_photo = Project {
        media: vec![MediaAsset::new(
            "still",
            "content://still",
            MediaKind::Photo,
        )],
        ..steadied
    };
    let replaced = ReplaceMedia::new("v", "still").apply(&with_photo).unwrap();
    assert_eq!(None, stabilize(&replaced));
}
