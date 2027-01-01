//! Person cutout (#50): the job runs the selfie segmenter over a media's frames and writes the
//! mobile CLPM mask file the compositor reads, through the resolver.
//!
//! - a video: one mask per frame at its time, made on a background job, made once;
//! - stopped: no file is left;
//! - a photo of MediaPipe's test portrait (from the dev cache, `mediapipe/portrait.jpg`, where
//!   `cargo xtask models` and the `clipra-ml` vision test put it): the person is found where
//!   they are; a flat wall shows nobody;
//! - the masks a job made reach an export: the portrait exported with a colour behind the
//!   person keeps the person and shows the colour where the curtain was.
//!
//! Without ONNX Runtime (`cargo xtask onnxruntime`) the tests skip with a message, and the
//! export without a GPU or an H.264 encoder.

// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use clipra_engine::cache::MediaCache;
use clipra_engine::cutouts::{CutoutError, CutoutFailure, Cutouts};
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::import::{file_uri, inspect};
use clipra_engine::jobs::{Jobs, Priority};
use clipra_engine::render::media::{CutoutMasks, MASK_SIZE};
use clipra_engine::render::project_render::{MediaResolver, ProjectRender};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::{FrameImporter, TimelineCompositor};
use clipra_gpu::SharedDevice;
use clipra_media::{HwDevice, RgbaImage};
use clipra_ml::onnx::{ModelOptions, OnnxError, OnnxRuntime, dev_caches};
use clipra_ml::vision::DEFAULT_DEVICE;
use clipra_model::export::VideoCodec;
use clipra_model::{
    Behind, Clip, ClipType, Cutout, Layer, MediaAsset, MediaKind, MediaRef, Project, TextColors,
};
use wrong_time::{unfinished, written};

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
    MediaAsset::new(id, file_uri(path), kind)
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

/// The progress goes from 0 towards 1 with every picture, also over a video that names no length,
/// one that starts late and one whose sound outlasts its picture (#453).
#[test]
fn the_progress_rises_to_the_end_of_the_picture() {
    if !available() {
        return;
    }
    let cache = cache("progress");
    let cutouts = cutouts(&cache);
    let media = root().join("tests/media");
    let unfinished_file = written(unfinished(&media.join("frame-numbers.mkv")));

    // One value for each picture, the first of them 0.
    for (path, values) in [
        (unfinished_file.clone(), 180),
        (media.join("late-100s.mkv"), 180),
        (media.join("bursts-gap.mp4"), 30),
    ] {
        let asset = inspect(&path).unwrap();
        let seen = RefCell::new(Vec::new());
        let made = cutouts.prepare(&asset, &path, &|| {
            seen.borrow_mut().push(cutouts.progress()[&asset.id]);
            false
        });
        assert!(made.unwrap());
        let mut seen = seen.into_inner();
        seen.dedup();
        println!(
            "{}: {} values, {:?} to {:?}",
            asset.display_name,
            seen.len(),
            seen.first(),
            seen.last()
        );
        assert_eq!(seen.len(), values, "{path:?}: {seen:?}");
        assert_eq!(seen[0], 0.0, "{path:?}");
        assert!(seen.windows(2).all(|p| p[0] < p[1]), "{path:?}: {seen:?}");
        assert!(
            (0.9..=1.0).contains(&seen[values - 1]),
            "{path:?}: {seen:?}"
        );
    }
    std::fs::remove_file(unfinished_file).ok();
    std::fs::remove_dir_all(cache.root()).ok();
}

/// Auto-reframe on a short clip of a long video: masks of only the frames it looks at, kept in
/// memory, in time order whatever order they were asked in; past the end, the last frame's.
#[test]
fn a_few_frames_get_masks_in_memory_only() {
    if !available() {
        return;
    }
    let cache = cache("sampled");
    let video = root().join("tests/media/small-h264.mp4");
    let cutouts = cutouts(&cache);
    let progress = std::sync::Mutex::new(Vec::new());
    let masks = cutouts
        .masks_at(
            &video,
            &[700_000, 100_000, 400_000, 5_000_000, 400_000],
            &|p| progress.lock().unwrap().push(p),
            &|| false,
        )
        .unwrap()
        .expect("not stopped");
    assert_eq!(&[100_000, 400_000, 700_000, 5_000_000], masks.times_us());
    let (mut last, mut past) = (
        vec![0u8; MASK_SIZE * MASK_SIZE],
        vec![1u8; MASK_SIZE * MASK_SIZE],
    );
    assert_eq!(2, masks.frame_at(700_000, &mut last));
    assert_eq!(3, masks.frame_at(9_000_000, &mut past));
    assert_eq!(last, past);
    assert_eq!(Some(&1.0), progress.lock().unwrap().last());
    // Nothing is kept: Cutout still makes the whole video's masks when it is asked.
    assert!(cutouts.masks("sampled").is_none());
    // Stopped: none.
    let stopped = cutouts
        .masks_at(&video, &[0, 500_000], &|_| {}, &|| true)
        .unwrap();
    assert!(stopped.is_none());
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

/// MediaPipe's test portrait, where the dev cache has it.
fn portrait() -> Option<PathBuf> {
    dev_caches()
        .into_iter()
        .map(|c| c.join("mediapipe").join("portrait.jpg"))
        .find(|p| p.is_file())
}

/// Without ONNX Runtime the masks can't be made, and the failure says so; the media is left
/// alone until it is asked for again.
#[test]
fn a_missing_runtime_is_a_failure_of_its_own() {
    let missing = CutoutError::Model(OnnxError::Unavailable("no library".into()));
    assert_eq!(CutoutFailure::Unavailable, missing.failure());
    let broken = CutoutError::Picture("no picture".into());
    assert_eq!(CutoutFailure::Failed, broken.failure());

    let cache = cache("unreadable");
    let cutouts = cutouts(&cache);
    let nowhere = cache.root().join("nowhere.mp4");
    let media = asset("unreadable", &nowhere, MediaKind::Video);
    assert!(cutouts.prepare(&media, &nowhere, &|| false).is_err());
    assert!(cutouts.failure("unreadable").is_some());
    let jobs = Jobs::new(1);
    assert!(cutouts.request(&jobs, &media, nowhere));
    // Asking again forgets the failure until the job fails again.
    jobs.wait_idle();
    assert!(cutouts.failure("unreadable").is_some());
    assert!(cutouts.masks("unreadable").is_none());
    std::fs::remove_dir_all(cache.root()).ok();
}

/// A fresh cache, a project with one cut-out clip of the video "m", and the path of its
/// original, not written yet.
fn one_clip(name: &str) -> (MediaCache, Project, PathBuf) {
    let cache = cache(name);
    std::fs::create_dir_all(cache.root()).unwrap();
    let original = cache.root().join("m.mp4");
    let mut clip = Clip::new("c", ClipType::Video, 0, 1_000_000);
    clip.source = Some(MediaRef::new("m", 0, 1_000_000));
    clip.cutout = Some(Cutout::default());
    let mut layer = Layer::new("L1");
    layer.clips = vec![Arc::new(clip)];
    let mut project = Project::new("p", "One clip");
    project.media = vec![asset("m", &original, MediaKind::Video)];
    project.layers = vec![layer];
    (cache, project, original)
}

/// Writes a file that is no video to `path`: an attempt on it fails.
fn unreadable(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"not a video").unwrap();
}

/// `small-h264.mp4` with the contents of its `mdat` box set to 0: it opens, and decoding it
/// fails.
fn undecodable(path: &Path) {
    let mut bytes = std::fs::read(root().join("tests/media/small-h264.mp4")).unwrap();
    let name = bytes.windows(4).position(|w| w == b"mdat").unwrap();
    let size = u32::from_be_bytes(bytes[name - 4..name].try_into().unwrap()) as usize;
    bytes[name + 4..name - 4 + size].fill(0);
    std::fs::write(path, bytes).unwrap();
}

/// Whether an edit asks for the masks of "m". The only worker is held, and the job is taken
/// out again unrun; asking has forgotten the failure by then.
fn asks(cutouts: &Arc<Cutouts>, project: &Project) -> bool {
    let jobs = Jobs::new(1);
    let (hold, held) = mpsc::channel::<()>();
    jobs.add("hold", Priority::Now, move || {
        held.recv().ok();
    });
    cutouts.request_all(&jobs, project);
    let asked = jobs.remove("cutout-m");
    hold.send(()).unwrap();
    jobs.wait_idle();
    asked
}

#[test]
fn a_media_that_failed_without_a_file_is_asked_for_after_a_relink() {
    let (cache, mut project, original) = one_clip("relinked");
    let cutouts = cutouts(&cache);
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .is_err()
    );
    // A machine without ONNX Runtime says so, also when the file is missing.
    let why = if OnnxRuntime::get().is_ok() {
        CutoutFailure::Failed
    } else {
        CutoutFailure::Unavailable
    };
    assert_eq!(cutouts.failure("m"), Some(why));
    assert!(!asks(&cutouts, &project));

    // The same file in its new place, under the same id.
    let moved = cache.root().join("moved.mp4");
    unreadable(&moved);
    project.media[0].uri = file_uri(&moved);
    assert!(asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_media_that_failed_without_a_file_is_asked_for_once_its_original_is_back() {
    let (cache, project, original) = one_clip("put-back");
    let cutouts = cutouts(&cache);
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .is_err()
    );
    assert!(!asks(&cutouts, &project));
    unreadable(&original);
    assert!(asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_failed_original_is_read_again_only_as_a_proxy() {
    let (cache, project, original) = one_clip("proxy-since");
    let cutouts = cutouts(&cache);
    unreadable(&original);
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .is_err()
    );
    assert!(!asks(&cutouts, &project));
    unreadable(&cache.proxy("m"));
    assert!(asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_proxy_that_failed_is_not_read_again() {
    let (cache, project, original) = one_clip("bad-proxy");
    let cutouts = cutouts(&cache);
    unreadable(&cache.proxy("m"));
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .is_err()
    );
    assert!(!asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_proxy_without_its_original_is_asked_for() {
    let (cache, project, _) = one_clip("proxy-only");
    unreadable(&cache.proxy("m"));
    assert!(asks(&cutouts(&cache), &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn a_proxy_made_during_a_failed_attempt_is_asked_for() {
    if !available() {
        return;
    }
    let (cache, project, original) = one_clip("proxy-meanwhile");
    let cutouts = cutouts(&cache);
    undecodable(&original);
    // The stop check is asked before the frame that fails to decode is read.
    let proxy = cache.proxy("m");
    let made = cutouts.prepare(&project.media[0], &original, &|| {
        unreadable(&proxy);
        false
    });
    assert_eq!(
        cutouts.failure("m"),
        Some(CutoutFailure::Failed),
        "{made:?}"
    );
    assert!(proxy.is_file());
    assert!(asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn an_attempt_that_works_after_a_failure_clears_it() {
    if !available() {
        return;
    }
    let (cache, project, original) = one_clip("works-after");
    let cutouts = cutouts(&cache);
    unreadable(&original);
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .is_err()
    );
    assert!(cutouts.failure("m").is_some());

    std::fs::copy(root().join("tests/media/small-h264.mp4"), &original).unwrap();
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .unwrap()
    );
    assert_eq!(cutouts.failure("m"), None);

    std::fs::remove_file(cache.cutout("m")).unwrap();
    assert!(asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

#[test]
fn masks_found_there_clear_a_failure() {
    let (cache, project, original) = one_clip("found-there");
    let cutouts = cutouts(&cache);
    unreadable(&original);
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .is_err()
    );

    // Made in another process, as by `clipra --mcp`; only that the file is there counts.
    unreadable(&cache.cutout("m"));
    assert!(
        cutouts
            .prepare(&project.media[0], &original, &|| false)
            .unwrap()
    );
    assert_eq!(cutouts.failure("m"), None);

    std::fs::remove_file(cache.cutout("m")).unwrap();
    assert!(asks(&cutouts, &project));
    std::fs::remove_dir_all(cache.root()).ok();
}

/// The first frame of an export of `project`, 320 x 400, with the masks the cache has then;
/// `None` without an H.264 encoder.
fn exported(
    gpu: &Arc<SharedDevice>,
    cache: &MediaCache,
    project: &Project,
    name: &str,
) -> Option<RgbaImage> {
    let hw = HwDevice::vulkan(gpu.clone()).ok().map(Arc::new);
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    let resolver = DesktopResolver::new(cache.clone(), cache.root().join("luts"), Purpose::Export);
    let out = cache.root().join(format!("{name}.mp4"));
    let request = ExportRequest {
        timeline: Arc::new(ProjectRender::timeline_with(
            project, &resolver, 320, 400, 30,
        )),
        codec: VideoCodec::H264,
        bitrate: 8_000_000,
        fps: 30,
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    match export(
        gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    ) {
        Ok(_) => {}
        Err(ExportError::Media(e)) => {
            eprintln!("no H.264 encoder here: {e}");
            return None;
        }
        Err(e) => panic!("{e}"),
    }
    Some(clipra_engine::cache::still(&out, 0, 400).unwrap())
}

fn pixel(image: &RgbaImage, x: u32, y: u32) -> [i32; 3] {
    let i = ((y * image.width + x) * 4) as usize;
    [0, 1, 2].map(|k| image.pixels[i + k] as i32)
}

fn near(a: [i32; 3], b: [i32; 3], tolerance: i32) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tolerance)
}

#[test]
fn the_masks_a_job_made_reach_the_export() {
    if !available() {
        return;
    }
    let Some(portrait) = portrait() else {
        println!("Skipped: no portrait in the dev cache (cargo xtask models)");
        return;
    };
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let cache = cache("export");
    std::fs::create_dir_all(cache.root()).unwrap();
    let mut media = asset("portrait", &portrait, MediaKind::Photo);
    (media.width, media.height) = (820, 1024);
    // The portrait on L1, the person cut out with blue behind.
    let mut clip = Clip::new("person", ClipType::Photo, 0, 400_000);
    clip.source = Some(MediaRef::new("portrait", 0, 400_000));
    clip.cutout = Some(Cutout {
        behind: Behind::Color,
        color: TextColors::BLUE,
        ..Cutout::default()
    });
    let mut project = Project::new("cutout", "Cutout");
    project.media = vec![media.clone()];
    let mut layer = Layer::new("L1");
    layer.clips = vec![Arc::new(clip)];
    project.layers = vec![layer];

    // The 820 x 1024 portrait's face, tie and curtain, in the 320 x 400 export.
    let at = |x: u32, y: u32| (x * 320 / 820, y * 400 / 1024);
    let (face, tie, curtain) = (at(400, 200), at(360, 520), at(160, 160));
    let blue = [0x2F, 0x4F, 0xE0];

    // Before the masks are made the whole picture shows.
    let Some(before) = exported(&gpu, &cache, &project, "before") else {
        return;
    };
    assert!(!near(pixel(&before, curtain.0, curtain.1), blue, 40));

    let cutouts = cutouts(&cache);
    let jobs = Jobs::new(1);
    assert!(cutouts.request(&jobs, &media, portrait.clone()));
    jobs.wait_idle();
    assert!(
        cutouts
            .masks("portrait")
            .expect("the masks are made")
            .found()
    );

    let after = exported(&gpu, &cache, &project, "after").unwrap();
    let shown = |image: &RgbaImage, (x, y): (u32, u32)| pixel(image, x, y);
    println!(
        "face {:?} tie {:?} curtain {:?}",
        shown(&after, face),
        shown(&after, tie),
        shown(&after, curtain)
    );
    assert!(
        near(shown(&after, curtain), blue, 30),
        "the curtain is blue"
    );
    assert!(
        near(shown(&after, face), shown(&before, face), 30),
        "the face stays"
    );
    assert!(
        near(shown(&after, tie), shown(&before, tie), 30),
        "the tie stays"
    );
    std::fs::remove_dir_all(cache.root()).ok();
}
