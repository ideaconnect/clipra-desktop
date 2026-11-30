//! Person cutout (#50): the job runs the selfie segmenter over a media's frames and writes the
//! mobile CLPM mask file the compositor reads, through the resolver.
//!
//! - a video: one mask per frame at its time, made on a background job, made once;
//! - stopped: no file is left;
//! - a photo of MediaPipe's test portrait (from the dev cache, `mediapipe/portrait.jpg`, where
//!   `cargo xtask models` and the `clipra-ml` vision test put it): the person is found where
//!   they are; a flat wall shows nobody.
//!
//! Without ONNX Runtime (`cargo xtask onnxruntime`) the tests skip with a message.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::cache::MediaCache;
use clipra_engine::cutouts::Cutouts;
use clipra_engine::jobs::Jobs;
use clipra_engine::render::media::{CutoutMasks, MASK_SIZE};
use clipra_engine::render::project_render::MediaResolver;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_ml::onnx::{ModelOptions, OnnxRuntime, dev_caches};
use clipra_ml::vision::DEFAULT_DEVICE;
use clipra_model::{MediaAsset, MediaKind};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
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

/// A fresh cache folder for one test.
fn cache(name: &str) -> MediaCache {
    let dir = std::env::temp_dir().join(format!(
        "clipra-cutouts-{name}-{}",
        clipra_engine::library::new_id()
    ));
    MediaCache::new(dir)
}

fn asset(id: &str, path: &Path, kind: MediaKind) -> MediaAsset {
    MediaAsset::new(id, format!("file://{}", path.display()), kind)
}

fn cutouts(cache: &MediaCache) -> Arc<Cutouts> {
    Arc::new(Cutouts::new(
        cache.clone(),
        ModelOptions::new(DEFAULT_DEVICE),
    ))
}

#[test]
fn a_video_gets_one_mask_per_frame_on_a_job_once() {
    if !available() {
        return;
    }
    let cache = cache("video");
    let video = root().join("tests/media/small-h264.mp4");
    let media = asset("video", &video, MediaKind::Video);
    let cutouts = cutouts(&cache);
    let jobs = Jobs::new(2);
    assert!(cutouts.request(&jobs, &media, video.clone()));
    jobs.wait_idle();
    assert!(cutouts.progress().is_empty());

    let masks = cutouts.masks("video").expect("the masks are made");
    // 30 frames at 30 fps, in time order from the first.
    let times = masks.times_us();
    assert_eq!(30, times.len());
    assert_eq!(0, times[0]);
    assert!(times.windows(2).all(|t| t[1] > t[0]));
    assert!((times[29] - 29 * 33_333).abs() < 1_000, "{}", times[29]);
    let mut mask = vec![0u8; MASK_SIZE * MASK_SIZE];
    assert_eq!(15, masks.frame_at(500_000, &mut mask));

    // Made once: asking again adds nothing, and the resolver hands the masks to the compositor.
    assert!(!cutouts.request(&jobs, &media, video));
    let resolver = DesktopResolver::new(
        cache.clone(),
        cache.root().join("luts"),
        Purpose::Preview { proxies: true },
    );
    let shown = resolver.cutout(&media).expect("the resolver opens them");
    assert_eq!(30, shown.times_us().len());
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_stopped_run_leaves_no_file() {
    if !available() {
        return;
    }
    let cache = cache("stopped");
    let video = root().join("tests/media/small-h264.mp4");
    let media = asset("stopped", &video, MediaKind::Video);
    let cutouts = cutouts(&cache);
    let asked = std::cell::Cell::new(0);
    let made = cutouts
        .prepare(&media, &video, &|| {
            asked.set(asked.get() + 1);
            asked.get() > 5
        })
        .unwrap();
    assert!(!made);
    assert!(cutouts.masks("stopped").is_none());
    let folder = cache.cutout("stopped");
    let left: Vec<_> = std::fs::read_dir(folder.parent().unwrap())
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_photo_shows_the_person_where_they_are_and_a_wall_nobody() {
    if !available() {
        return;
    }
    let cache = cache("photo");
    let cutouts = cutouts(&cache);
    std::fs::create_dir_all(cache.root()).unwrap();

    let wall = cache.root().join("wall.png");
    image::RgbaImage::from_pixel(640, 480, image::Rgba([120, 60, 50, 255]))
        .save(&wall)
        .unwrap();
    assert!(
        cutouts
            .prepare(&asset("wall", &wall, MediaKind::Photo), &wall, &|| false)
            .unwrap()
    );
    let masks = cutouts.masks("wall").unwrap();
    assert_eq!([0], masks.times_us());
    assert!(!masks.found(), "nobody on a wall");

    let portrait = dev_caches()
        .into_iter()
        .map(|c| c.join("mediapipe").join("portrait.jpg"))
        .find(|p| p.is_file());
    let Some(portrait) = portrait else {
        println!("Skipped the portrait: not in the dev cache (cargo xtask models)");
        return;
    };
    let media = asset("portrait", &portrait, MediaKind::Photo);
    assert!(cutouts.prepare(&media, &portrait, &|| false).unwrap());
    let masks = cutouts.masks("portrait").unwrap();
    assert!(masks.found());
    let mut mask = vec![0u8; MASK_SIZE * MASK_SIZE];
    masks.frame(0, &mut mask);
    // The face, the tie, the curtain and the flag of the 820 x 1024 portrait, in the mask.
    let at = |x: usize, y: usize| mask[(y * MASK_SIZE / 1024) * MASK_SIZE + x * MASK_SIZE / 820];
    println!(
        "face {} tie {} curtain {} flag {}",
        at(400, 200),
        at(360, 520),
        at(160, 160),
        at(760, 300)
    );
    assert!(at(400, 200) > 230 && at(360, 520) > 230);
    assert!(at(160, 160) < 25 && at(760, 300) < 25);
    std::fs::remove_dir_all(cache.root()).ok();
}
