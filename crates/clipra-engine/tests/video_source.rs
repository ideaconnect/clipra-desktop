//! A video source seeks and hands out the frame due at a time.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::FrameImporter;
use clipra_engine::render::{RenderClip, RenderLayer, RenderSource};
use clipra_engine::source::{Kept, Playback, VideoSource};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use common::{Offscreen, gpu, timeline};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

#[test]
fn seeks_and_steps_through_frames() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = gpu
        .caps
        .has_video_decode()
        .then(|| Arc::new(HwDevice::vulkan(gpu.clone()).unwrap()));
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // 30 fps, one second: frames at 0, 33 333, 66 667 ... us.
    let source =
        VideoSource::open(media("small-h264.mp4"), 500_000, gpu.clone(), hw, importer).unwrap();
    assert!(
        source.wait_ready(Duration::from_secs(5)),
        "{:?}",
        source.error()
    );
    let at = |t| source.frame_at(t).map(|f| f.pts_us.unwrap());
    // The frame at 0.5 s is the one that started at or before it.
    let first = at(500_000).unwrap();
    assert!((466_000..=500_000).contains(&first), "{first}");
    // Later times step forward.
    std::thread::sleep(Duration::from_millis(200));
    let later = at(600_000).unwrap();
    assert!((566_000..=600_000).contains(&later), "{later}");
    // A seek back goes to the start.
    source.seek(0);
    assert!(source.wait_ready(Duration::from_secs(5)));
    assert_eq!(at(0), Some(0));
}

/// One frame at 30 fps.
const FRAME_US: i64 = 33_334;

/// Whether `pts` is the frame showing at `t`: the last one that started at or before it.
fn due(pts: i64, t: i64) -> bool {
    pts <= t && t - pts < FRAME_US
}

#[test]
fn every_seek_lands_on_the_frame_due() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = gpu
        .caps
        .has_video_decode()
        .then(|| Arc::new(HwDevice::vulkan(gpu.clone()).unwrap()));
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // One second at 30 fps with B-frames, key frames at 0 and 0.5 s: the frames before a seek's
    // that nothing refers to are skipped, steps and short jumps forward decode on.
    for name in ["small-h264.mp4", "small-hevc.mp4"] {
        // Opened deep into a GOP.
        let source = VideoSource::open(
            media(name),
            433_400,
            gpu.clone(),
            hw.clone(),
            importer.clone(),
        )
        .unwrap();
        let shown = |t: i64| {
            assert!(source.wait_for(t, Duration::from_secs(5)), "{name} at {t}");
            source.frame_at(t).and_then(|f| f.pts_us)
        };
        assert!(due(shown(433_400).unwrap(), 433_400), "{name}: open");
        // Frame steps, a jump just past the queue, back, far forward, and back to the start.
        let mut t = 433_400;
        for step in [1, 1, 1, 1, 1, 3, 6, -10, 8, -20, 2, 1] {
            t += step * FRAME_US;
            source.seek(t);
            let pts = shown(t).unwrap();
            assert!(
                due(pts, t),
                "{name}: after a step of {step} to {t}, {pts} shows"
            );
        }
        source.seek(0);
        assert_eq!(shown(0), Some(0), "{name}: back to the start");
        // After a seek, every frame comes: none of the later ones is skipped.
        let from = 266_700;
        source.seek(from);
        for k in 0..20 {
            let at = from + k * FRAME_US;
            let pts = shown(at).unwrap();
            assert!(
                due(pts, at),
                "{name}: frame {k} after the seek: {pts} at {at}"
            );
        }
    }
}

/// `field-pictures.mp4` stores each picture as two fields in packets of their own, as AVCHD cameras
/// do (#328; `scripts/goldens/field_pictures.py` makes it): 26 pictures, 25 a second. Picture n is
/// one grey, luma 20 + 8n.
#[test]
fn a_jump_shows_both_fields_of_the_picture_due() {
    const PICTURE_US: i64 = 40_000;
    const LENGTH_US: i64 = 26 * PICTURE_US;
    let Some(gpu) = gpu() else { return };
    let video = RenderSource::Video {
        path: media("field-pictures.mp4"),
        in_point_us: 0,
        duration_us: LENGTH_US,
        has_audio: false,
    };
    let clip = RenderClip::new("fields", 0, LENGTH_US, video);
    let timeline = timeline(16, 32, LENGTH_US, vec![RenderLayer::new(vec![clip])]);
    let mut wrong = Vec::new();
    // At both ends and in the middle of each field.
    for offset_us in [0, 10_000, 19_990, 20_000, 30_000, 39_990] {
        // The first one opens the file there and each of the others is earlier, so all are jumps.
        let mut offscreen = Offscreen::new(gpu);
        for picture in (0..25).rev() {
            let image = offscreen.render(&timeline, picture * PICTURE_US + offset_us);
            let grey = (4 + 8 * picture as i32) * 255 / 219;
            // A row of the top field and one of the bottom field.
            let rows = [16, 17].map(|row| image.rgb(8, row)[1]);
            if rows.iter().any(|row| (row - grey).abs() > 3) {
                wrong.push(format!(
                    "picture {picture} + {offset_us} us: {rows:?}, not {grey}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// On the way to a jump's picture, those before it that no other refers to are not decoded: 6 of
/// the 57 before 958 ms in `frame-numbers.mp4`, which has a key frame at 0 and B-frames.
#[test]
fn a_jump_leaves_out_pictures_that_no_other_needs() {
    let Some(gpu) = gpu() else { return };
    let source = VideoSource::open(
        common::media("frame-numbers.mp4"),
        958_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    assert!(source.wait_for(958_000, Duration::from_secs(30)));
    let shown = source.frame_at(958_000).and_then(|f| f.pts_us);
    assert_eq!(shown, Some(950_000));
    // Until it has decoded as far ahead as it does.
    let mut decoded = source.decoded_frames();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let now = source.decoded_frames();
        if now == decoded {
            break;
        }
        decoded = now;
    }
    // 61 with every picture decoded.
    assert!(decoded <= 57, "decoded {decoded}");
}

/// Opens `frame-numbers.mp4` at 958 ms, some 50 pictures after its key frame, and checks that
/// few of them are still held once the one due is there. Nothing draws meanwhile, as while the
/// export waits for a clip's first picture (#347).
fn assert_pictures_on_the_way_are_freed(playback: Playback) {
    // A device of its own: on a shared one, other tests' submissions free the pictures.
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // No hardware decoder: each picture is uploaded to textures of its own.
    let source = VideoSource::open_as(
        common::media("frame-numbers.mp4"),
        playback,
        958_000,
        gpu.clone(),
        None,
        importer,
    )
    .unwrap();
    assert!(source.wait_for(958_000, Duration::from_secs(30)));
    // Counted before anything else submits or polls, which would free them.
    let report = gpu.device.generate_allocator_report().unwrap();
    let held = report
        .allocations
        .iter()
        .filter(|a| a.name == "luma")
        .count();
    // More than 50 when all are held; none would mean the uploads are named otherwise.
    assert!((1..25).contains(&held), "{held} pictures held");
    let decoded = source.decoded_frames();
    assert!(decoded >= 50, "decoded {decoded}");
}

#[test]
fn a_jump_frees_the_pictures_on_the_way() {
    assert_pictures_on_the_way_are_freed(Playback::Forwards);
}

#[test]
fn a_reversed_jump_frees_the_pictures_on_the_way() {
    // Four pictures at their own size: a scaled one is copied with a submission, which would
    // free the others without a poll.
    assert_pictures_on_the_way_are_freed(Playback::Backwards(Kept {
        frame_side: 0,
        budget_bytes: 4 * 160 * 96 * 4,
    }));
}
