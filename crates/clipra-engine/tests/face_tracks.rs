//! Follow face (#52) and Auto-reframe (#53) on clips made from MediaPipe's test portrait (public
//! domain), ported from mobile `FaceTracksTest` and `ReframerTest`: the portrait is moved by
//! keyframes and exported by Clipra, then followed in the video.
//!
//! - Follow face: the tracked path stays on the face as the head moves, and a face too small to
//!   find in all of the frame is followed from the mask put on it (#182). A second look takes
//!   the faces from the cache.
//! - Auto-reframe: the portrait walking across a 16:9 frame, reframed to 9:16 following the face
//!   and following the person, stays inside the new frame, near its middle.
//!
//! The portrait comes from the dev cache (`mediapipe/portrait.jpg`, where `cargo xtask models`
//! and the `clipra-ml` vision test with `CLIPRA_FETCH_MODELS=1` put it). Without it, ONNX
//! Runtime (`cargo xtask onnxruntime`), a GPU or an H.264 encoder the tests skip with a message.
//! The test of a video with no picture uses the repo's test videos and needs ONNX Runtime alone.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use clipra_engine::TimelineCompositor;
use clipra_engine::cache::MediaCache;
use clipra_engine::cutouts::Cutouts;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::face_tracks::{FaceOutcome, FaceQuery, FaceTracks};
use clipra_engine::frame_builder::video_time_us;
use clipra_engine::import::inspect;
use clipra_engine::jobs::Jobs;
use clipra_engine::reframer::Reframer;
use clipra_engine::render::CameraMotion;
use clipra_engine::render::project_render::ProjectRender;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::stabilize;
use clipra_ml::onnx::{ModelOptions, OnnxRuntime, dev_caches};
use clipra_ml::vision::{DEFAULT_DEVICE, Range};
use clipra_model::export::VideoCodec;
use clipra_model::reframe::{Follow, Reframe};
use clipra_model::stabilizing::{CameraStep, Stabilizing};
use clipra_model::{
    AspectRatio, Clip, ClipGeometry, ClipType, Easing, FaceBox, FaceTracking, Fit, Format,
    Keyframe, Keyframed, Layer, Mask, MediaAsset, MediaRef, Project, Size, Speed, Stabilization,
    Transform,
};

/// The face in the portrait, as the detector finds it on the still.
const FACE_U: f32 = 0.487;
const FACE_V: f32 = 0.226;
/// The portrait's size.
const SOURCE: Size = Size::new(820, 1024);

/// One export at a time, and one test on the GPU at a time.
static ONE: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The tests' folder: the exported clips stay for the next run (made again each run), the
/// caches go when each test ends.
fn root() -> PathBuf {
    std::env::temp_dir().join("clipra-face-tracks-test")
}

/// A fresh cache for one test, removed when it ends.
struct TestCache(PathBuf);

impl TestCache {
    fn new(name: &str) -> Self {
        let dir = root().join(name);
        std::fs::remove_dir_all(&dir).ok();
        Self(dir)
    }

    fn cache(&self) -> MediaCache {
        MediaCache::new(&self.0)
    }
}

impl Drop for TestCache {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// MediaPipe's test portrait, or `None` (with a message) when it is not in the dev cache.
fn portrait() -> Option<PathBuf> {
    let found = dev_caches()
        .into_iter()
        .map(|c| c.join("mediapipe").join("portrait.jpg"))
        .find(|p| p.is_file());
    if found.is_none() {
        println!(
            "Skipped: no portrait in the dev cache (cargo xtask models, or CLIPRA_FETCH_MODELS=1 \
             cargo test -p clipra-ml --test vision)"
        );
    }
    found
}

/// Whether everything the tests need is here: ONNX Runtime, the portrait and a GPU.
fn ready() -> Option<PathBuf> {
    if let Err(e) = OnnxRuntime::get() {
        println!("Skipped: {e}");
        return None;
    }
    common::gpu()?;
    portrait()
}

fn walk(from: Transform, to: Transform) -> Keyframed<Transform> {
    Keyframed::with_keyframes(
        from,
        vec![
            Keyframe::with_easing(0, from, Easing::Linear),
            Keyframe::with_easing(3_000_000, to, Easing::Linear),
        ],
    )
}

fn moved(x: f32, y: f32, scale: f32) -> Transform {
    Transform {
        x,
        y,
        scale,
        ..Transform::default()
    }
}

/// A 3 s clip of the portrait moved by `transform`.
fn photo_clip(transform: Keyframed<Transform>) -> Clip {
    Clip {
        source: Some(MediaRef::new("portrait", 0, 0)),
        transform,
        ..Clip::new("p", ClipType::Photo, 0, 3_000_000)
    }
}

/// `photo` of the portrait exported in `format` as `name`, made once per run; `None` (with a
/// message) without an H.264 encoder.
fn exported(portrait: &Path, photo: &Clip, format: Format, name: &str) -> Option<PathBuf> {
    static MADE: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    let out = root().join(format!("{name}.mp4"));
    let made = MADE.get_or_init(Default::default);
    if made.lock().unwrap().contains(&name.to_string()) && out.is_file() {
        return Some(out);
    }
    let gpu = common::gpu()?;
    let mut asset = inspect(portrait).expect("inspect the portrait");
    asset.id = "portrait".into();
    let project = Project {
        format,
        media: vec![asset],
        layers: vec![Layer {
            clips: vec![Arc::new(photo.clone())],
            ..Layer::new("L1")
        }],
        ..Project::new(name, name)
    };
    let cache = TestCache::new(&format!("export-cache-{name}"));
    let resolver = DesktopResolver::new(cache.cache(), root().join("luts"), Purpose::Export);
    let size = format.output_size();
    let timeline = ProjectRender::timeline_with(
        &project,
        &resolver,
        size.width,
        size.height,
        format.frame_rate.fps(),
    );
    let request = ExportRequest {
        timeline: Arc::new(timeline),
        codec: VideoCodec::H264,
        bitrate: 12_000_000,
        fps: format.frame_rate.fps(),
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    let result = export(
        &gpu.shared,
        gpu.hw.as_ref(),
        &gpu.importer,
        &mut TimelineCompositor::new(2048),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    );
    match result {
        Ok(_) => {}
        Err(ExportError::Media(e)) => {
            println!("Skipped: no H.264 encoder here ({e})");
            return None;
        }
        Err(e) => panic!("export: {e}"),
    }
    made.lock().unwrap().push(name.to_string());
    Some(out)
}

/// The exported `video` as a clip of its whole length.
fn video_clip(video: &Path) -> (MediaAsset, Clip) {
    let asset = inspect(video).expect("inspect the video");
    let clip = Clip {
        source: Some(MediaRef::new(asset.id.clone(), 0, asset.duration_us)),
        ..Clip::new("v", ClipType::Video, 0, asset.duration_us)
    };
    (asset, clip)
}

fn tracks(cache: &TestCache) -> Arc<FaceTracks> {
    Arc::new(FaceTracks::new(
        cache.cache(),
        ModelOptions::new(DEFAULT_DEVICE),
    ))
}

/// Mobile `theMaskStaysOnTheFaceAsTheHeadMoves`: the portrait panned across a 9:16 frame and
/// zoomed in over three seconds. The tracked path stays on the face all the way, where the
/// clip's own transform puts it; asked again, the faces come from the cache.
#[test]
fn the_mask_stays_on_the_face_as_the_head_moves() {
    let _one = one_at_a_time();
    let Some(portrait) = ready() else { return };
    let photo = photo_clip(walk(moved(-0.12, 0.05, 1.0), moved(0.12, 0.15, 1.25)));
    let Some(video) = exported(&portrait, &photo, Format::default(), "moving") else {
        return;
    };
    let (asset, clip) = video_clip(&video);
    let cache = TestCache::new("cache-moving");
    let tracks = tracks(&cache);
    let started = Instant::now();
    let mut progress = 0.0;
    let samples = tracks
        .find(
            &FaceQuery::new(asset.clone(), clip.clone()),
            &mut |p| progress = p,
            &|| false,
        )
        .unwrap()
        .expect("not stopped");
    println!("{} samples in {:?}", samples.len(), started.elapsed());
    assert_eq!(1.0, progress);
    let seen = samples.iter().filter(|s| s.r#box.is_some()).count();
    assert!(
        seen as f32 >= samples.len() as f32 * 0.9,
        "face seen in {seen} of {}",
        samples.len()
    );

    let path = FaceTracking::track(&samples).unwrap();
    let frame = Size::new(1080, 1920);
    let mut worst = 0.0f32;
    for (time, face) in &path {
        if *time >= 3_000_000 {
            continue;
        }
        let expected =
            ClipGeometry::to_frame(&photo.transform_at(*time), frame, SOURCE, FACE_U, FACE_V);
        let dx = (face.x - expected.x / frame.width as f32).abs();
        let dy = (face.y - expected.y / frame.height as f32).abs();
        worst = worst.max(dx).max(dy);
        assert!(dx < 0.03 && dy < 0.03, "at {time}: off by {dx}, {dy}");
    }
    println!("worst distance from the face: {worst}");
    // The keyframes follow the path five times a second, over the head.
    let keyframes = FaceTracking::keyframes(&path, &Mask::default());
    assert!(
        (14..=17).contains(&keyframes.len()),
        "keyframes {}",
        keyframes.len()
    );

    // Again: the faces are in the cache, so nothing is decoded and the answer is the same.
    assert!(cache.cache().faces(&asset.id, Range::Short).is_file());
    let started = Instant::now();
    let again = tracks
        .find(&FaceQuery::new(asset, clip), &mut |_| {}, &|| false)
        .unwrap()
        .unwrap();
    println!("from the cache in {:?}", started.elapsed());
    assert_eq!(samples, again);
}

/// Mobile `aSmallFaceIsFollowedFromTheMaskOnIt`: a face about 70 px of the 1080 px wide frame,
/// too small to find in all of it, is followed from the mask put on it (#182): the mask's tiles
/// find it.
#[test]
fn a_small_face_is_followed_from_the_mask_on_it() {
    let _one = one_at_a_time();
    let Some(portrait) = ready() else { return };
    let photo = photo_clip(walk(moved(-0.2, -0.25, 0.3), moved(0.15, -0.2, 0.3)));
    let Some(video) = exported(&portrait, &photo, Format::default(), "small") else {
        return;
    };
    let (asset, clip) = video_clip(&video);
    let frame = Size::new(1080, 1920);
    let face = |time: i64| {
        ClipGeometry::to_frame(&photo.transform_at(time), frame, SOURCE, FACE_U, FACE_V)
    };
    let start = face(0);
    let mask = FaceBox::new(
        start.x / frame.width as f32,
        start.y / frame.height as f32,
        0.1,
        0.07,
    );
    let cache = TestCache::new("cache-small");
    let tracks = tracks(&cache);
    let started = Instant::now();
    let query = FaceQuery {
        near: Some(mask),
        ..FaceQuery::new(asset, clip)
    };
    let samples = tracks
        .find(&query, &mut |_| {}, &|| false)
        .unwrap()
        .unwrap();
    println!(
        "small: {} samples in {:?}",
        samples.len(),
        started.elapsed()
    );
    let seen = samples.iter().filter(|s| s.r#box.is_some()).count();
    assert!(
        seen as f32 >= samples.len() as f32 * 0.8,
        "face seen in {seen} of {}",
        samples.len()
    );
    for (time, found) in FaceTracking::track(&samples).unwrap() {
        if time >= 3_000_000 {
            continue;
        }
        let expected = face(time);
        let dx = (found.x - expected.x / frame.width as f32).abs();
        let dy = (found.y - expected.y / frame.height as f32).abs();
        assert!(dx < 0.02 && dy < 0.02, "at {time}: off by {dx}, {dy}");
    }
}

/// The job: progress while it runs, the answer once, and a cancel that stops it.
#[test]
fn a_face_job_reports_progress_and_can_be_cancelled() {
    let _one = one_at_a_time();
    let Some(portrait) = ready() else { return };
    let photo = photo_clip(walk(moved(-0.12, 0.05, 1.0), moved(0.12, 0.15, 1.25)));
    let Some(video) = exported(&portrait, &photo, Format::default(), "moving") else {
        return;
    };
    let (asset, clip) = video_clip(&video);
    let jobs = Jobs::new(2);
    let cache = TestCache::new("cache-job");
    let tracks = tracks(&cache);
    tracks.request(&jobs, "v", FaceQuery::new(asset.clone(), clip.clone()));
    assert!(tracks.progress("v").is_some());
    jobs.wait_idle();
    assert_eq!(None, tracks.progress("v"));
    let Some(FaceOutcome::Found(samples)) = tracks.take("v") else {
        panic!("the faces are found");
    };
    // Ten a second over the video's length (a frame over 3 s).
    let expected = (clip.duration_us + FaceTracking::SAMPLE_US - 1) / FaceTracking::SAMPLE_US;
    assert_eq!(expected as usize, samples.len());
    assert_eq!(None, tracks.take("v"), "taken once");

    // Cancelled at once: stopped, and nothing comes back.
    let cancel_cache = TestCache::new("cache-cancel");
    let fresh = self::tracks(&cancel_cache);
    fresh.request(&jobs, "v", FaceQuery::new(asset, clip));
    fresh.cancel(&jobs, "v");
    jobs.wait_idle();
    assert_eq!(None, fresh.take("v"));
    assert_eq!(None, fresh.progress("v"));
}

/// On a steadied clip each face is moved by the correction of the picture the timeline draws
/// then, the one it was found in: cut on a frame or between two, forwards and reversed.
#[test]
fn a_steadied_face_moves_with_the_picture_it_was_found_in() {
    let _one = one_at_a_time();
    let Some(portrait) = ready() else { return };
    let photo = photo_clip(walk(moved(-0.12, 0.05, 1.0), moved(0.12, 0.15, 1.25)));
    let Some(video) = exported(&portrait, &photo, Format::default(), "moving") else {
        return;
    };
    let (asset, whole) = video_clip(&video);
    // A made-up shaking camera: a step into each of the video's 90 frames, 30 a second.
    let motion = CameraMotion {
        aspect: 9.0 / 16.0,
        steps: (0..90i64)
            .map(|i| {
                let dx = 0.02 * (0.9 * i as f32).sin();
                let dy = 0.01 * (1.3 * i as f32).cos();
                CameraStep::new((i * 1_000_000 + 15) / 30, dx, dy, 0.0, 1.0)
            })
            .collect(),
    };
    let cache = TestCache::new("cache-steadied");
    stabilize::write(&cache.cache().stabilize(&asset.id), &motion).unwrap();
    let tracks = tracks(&cache);
    let found = |clip: &Clip| {
        tracks
            .find(
                &FaceQuery::new(asset.clone(), clip.clone()),
                &mut |_| {},
                &|| false,
            )
            .unwrap()
            .expect("not stopped")
    };

    let cut = |in_us: i64, reverse: bool| Clip {
        source: Some(MediaRef::new(asset.id.clone(), in_us, in_us + 2_000_000)),
        speed: Speed {
            reverse,
            ..Speed::default()
        },
        duration_us: 2_000_000,
        ..whole.clone()
    };

    // Cut between two pictures, a forwards clip draws the same ones as cut on the first of them,
    // so the face is found where it is in those.
    assert_eq!(found(&cut(500_000, false)), found(&cut(517_000, false)));

    // On the video's frame 15, and between it and the next.
    for (in_us, reverse) in [
        (500_000, false),
        (517_000, false),
        (500_000, true),
        (517_000, true),
    ] {
        let mut clip = cut(in_us, reverse);
        let as_shot = found(&clip);
        clip.stabilize = Some(Stabilization::default());
        let steadied = found(&clip);

        let project = Project {
            media: vec![asset.clone()],
            layers: vec![Layer {
                clips: vec![Arc::new(clip)],
                ..Layer::new("L1")
            }],
            ..Project::new("steadied", "Steadied")
        };
        let resolver = DesktopResolver::new(cache.cache(), root().join("luts"), Purpose::Export);
        let timeline = ProjectRender::timeline(&project, &resolver);
        let drawn = &timeline.layers[0].clips[0];
        let stabilized = drawn.stabilized.as_ref().expect("steadied");
        assert_eq!(20, steadied.len());
        for (shot, sample) in as_shot.iter().zip(&steadied) {
            let media_us = video_time_us(drawn, shot.time_us).unwrap();
            let frame = motion.steps.partition_point(|s| s.time_us <= media_us) - 1;
            let expected = Stabilizing::steady(
                &shot.r#box.expect("a face as shot"),
                &stabilized.at(motion.steps[frame].time_us),
                stabilized.zoom,
                motion.aspect,
            );
            let face = sample.r#box.expect("a face on the steadied clip");
            let (dx, dy) = (face.x - expected.x, face.y - expected.y);
            assert!(
                dx.abs() < 1e-5 && dy.abs() < 1e-5,
                "in {in_us}, reversed {reverse}, at {}: off by {dx}, {dy}",
                shot.time_us
            );
        }
    }
}

/// Mobile `ReframerTest`: the portrait walking from the left of a 16:9 frame to the right over
/// three seconds, reframed to 9:16, following the face and following the person: the face stays
/// inside the new frame, near its middle, all the way.
#[test]
fn the_face_stays_in_the_new_frame_following_the_face() {
    check_reframe(Follow::Face);
}

#[test]
fn the_face_stays_in_the_new_frame_following_the_person() {
    check_reframe(Follow::Subject);
}

fn check_reframe(follow: Follow) {
    let _one = one_at_a_time();
    let Some(portrait) = ready() else { return };
    let wide = Format {
        ratio: AspectRatio::Landscape16x9,
        ..Format::default()
    };
    let fitted = |x: f32| Transform {
        x,
        fit: Fit::Fit,
        ..Transform::default()
    };
    let photo = photo_clip(walk(fitted(-0.3), fitted(0.3)));
    let Some(video) = exported(&portrait, &photo, wide, "walking") else {
        return;
    };
    let (asset, clip) = video_clip(&video);
    let picture = asset.display_size();
    let project = Project {
        format: wide,
        media: vec![asset],
        layers: vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }],
        ..Project::new("reframer-test", "Reframer test")
    };
    let test_cache = TestCache::new(&format!("cache-{follow:?}"));
    let cache = test_cache.cache();
    let options = ModelOptions::new(DEFAULT_DEVICE);
    let reframer = Reframer::new(
        cache.clone(),
        Arc::new(FaceTracks::new(cache.clone(), options)),
        Arc::new(Cutouts::new(cache, options)),
        options,
    );
    let started = Instant::now();
    let progress = Mutex::new(0.0f32);
    let samples = reframer
        .track(
            &project,
            follow,
            &|p| *progress.lock().unwrap() = p,
            &|| false,
        )
        .unwrap()
        .expect("not stopped");
    println!("{follow:?}: tracked in {:?}", started.elapsed());
    assert_eq!(1.0, *progress.lock().unwrap());
    let copy = Reframe::apply(
        &project,
        AspectRatio::Portrait9x16,
        follow,
        &samples,
        Reframe::DEFAULT_MOTION,
        None,
    );
    let moved = &copy.find_clip("v").unwrap().1;
    assert!(
        moved.transform.keyframes.len() >= 2,
        "keyframes {}",
        moved.transform.keyframes.len()
    );

    let old_frame = wide.output_size();
    let new_frame = copy.format.output_size();
    let mut worst = 0.0f32;
    for time in (0..3_000_000).step_by(100_000) {
        // Where the face is in the exported video, then where the copy shows it.
        let in_video =
            ClipGeometry::to_frame(&photo.transform_at(time), old_frame, SOURCE, FACE_U, FACE_V);
        let shown = ClipGeometry::to_frame(
            &moved.transform_at(time),
            new_frame,
            picture,
            in_video.x / old_frame.width as f32,
            in_video.y / old_frame.height as f32,
        );
        let from_middle = (shown.x / new_frame.width as f32 - 0.5).abs();
        worst = worst.max(from_middle);
        assert!(
            from_middle < 0.3,
            "{follow:?} at {time}: face at {}",
            shown.x / new_frame.width as f32
        );
    }
    println!("{follow:?}: the face strays at most {worst} of the frame from its middle");
}

/// #474: a clip no picture of which can be decoded is left out, and the copy is made for the
/// others.
#[test]
fn a_clip_with_no_picture_is_left_out_of_the_reframing() {
    let _one = one_at_a_time();
    // It needs neither the portrait nor a GPU.
    if let Err(e) = OnnxRuntime::get() {
        println!("Skipped: {e}");
        return;
    }
    let media = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
    let (none, without) = video_clip(&media.join("frame-numbers-refresh-none.mp4"));
    let (numbered, with) = video_clip(&media.join("frame-numbers-long.mp4"));
    let without = Clip {
        id: "none".into(),
        ..without
    };
    let with = Clip {
        id: "numbered".into(),
        start_us: without.duration_us,
        ..with
    };
    // The clip with no picture comes first: the other is still tracked after it.
    let project = Project {
        media: vec![none, numbered],
        layers: vec![Layer {
            clips: vec![Arc::new(without), Arc::new(with)],
            ..Layer::new("L1")
        }],
        ..Project::new("no-picture", "No picture")
    };
    let test_cache = TestCache::new("cache-no-picture");
    let cache = test_cache.cache();
    let options = ModelOptions::new(DEFAULT_DEVICE);
    let reframer = Reframer::new(
        cache.clone(),
        Arc::new(FaceTracks::new(cache.clone(), options)),
        Arc::new(Cutouts::new(cache, options)),
        options,
    );
    let samples = reframer
        .track(&project, Follow::Face, &|_| {}, &|| false)
        .unwrap()
        .expect("not stopped");
    assert_eq!(vec!["numbered"], samples.keys().collect::<Vec<_>>());
}

/// Full range finds the portrait too, as Reframe's Face mode looks with it.
#[test]
fn the_full_range_detector_follows_the_face_too() {
    let _one = one_at_a_time();
    let Some(portrait) = ready() else { return };
    let photo = photo_clip(walk(moved(-0.12, 0.05, 1.0), moved(0.12, 0.15, 1.25)));
    let Some(video) = exported(&portrait, &photo, Format::default(), "moving") else {
        return;
    };
    let (asset, clip) = video_clip(&video);
    let query = FaceQuery {
        range: Range::Full,
        ..FaceQuery::new(asset.clone(), clip)
    };
    let cache = TestCache::new("cache-full");
    let tracks = tracks(&cache);
    let samples = tracks
        .find(&query, &mut |_| {}, &|| false)
        .unwrap()
        .unwrap();
    let seen = samples.iter().filter(|s| s.r#box.is_some()).count();
    assert!(seen as f32 >= samples.len() as f32 * 0.9, "seen {seen}");
    assert!(cache.cache().faces(&asset.id, Range::Full).is_file());
}
