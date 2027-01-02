//! An export of a small timeline: every frame, the sound, the right length.

#[path = "../../clipra-media/tests/common/damage.rs"]
mod damage;
#[path = "common/unreadable.rs"]
mod unreadable;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::FrameImporter;
use clipra_engine::TimelineCompositor;
use clipra_engine::export::{
    ExportControl, ExportError, ExportProgress, ExportRequest, ExportResult, export,
};
use clipra_engine::player::{Compositor, FrameRequest};
use clipra_engine::render::timeline::{
    Picture, RenderClip, RenderLayer, RenderSource, RenderTimeline,
};
use clipra_engine::source::GpuFrameRef;
use clipra_gpu::SharedDevice;
use clipra_media::{
    Demuxer, HwDevice, MediaError, StreamKind, VideoCodecKind, VideoEncoder, VideoEncoderConfig,
};
use clipra_model::export::{ExportExtra, VideoCodec};
use clipra_model::{ClipType, Speed};
use damage::damaged;
use unreadable::unreadable_from_1s;

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

fn timeline() -> Arc<RenderTimeline> {
    // 1 s of video on L1 and the tone on L2.
    let video = RenderClip::new(
        "v",
        0,
        1_000_000,
        RenderSource::video(media("small-h264.mp4"), 0),
    );
    let tone = RenderClip::new(
        "t",
        0,
        1_000_000,
        RenderSource::audio(media("tone-440-44k.m4a"), 0),
    );
    Arc::new(RenderTimeline {
        width: 320,
        height: 240,
        frame_rate: 30,
        duration_us: 1_000_000,
        background: 0xFF000000,
        blurred_fill: false,
        layers: vec![RenderLayer::new(vec![video]), RenderLayer::new(vec![tone])],
    })
}

#[test]
fn exports_every_frame_with_sound_and_can_cancel() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = HwDevice::vulkan(gpu.clone()).ok().map(Arc::new);
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    let out = std::env::temp_dir().join(format!("clipra-export-{}.mp4", std::process::id()));
    let project = clipra_model::Project::new("p", "Extras");
    let extras = [ExportExtra::Audio, ExportExtra::Cover, ExportExtra::Project]
        .into_iter()
        .collect();
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras,
        project: Some(Arc::new(project)),
        cover_us: 500_000,
    };
    let mut last = 0.0;
    let result = match export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        &mut |p| last = p.fraction(),
    ) {
        Ok(r) => r,
        Err(ExportError::Media(e)) => return eprintln!("no H.264 encoder here: {e}"),
        Err(e) => panic!("{e}"),
    };
    println!(
        "exported {} frames with {} in {:?}",
        result.frames, result.encoder, result.elapsed
    );
    assert_eq!(result.frames, 30);
    assert_eq!(last, 1.0);
    let demuxer = Demuxer::open(&out).unwrap();
    let v = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    assert_eq!((v.width, v.height), (320, 240));
    assert!(demuxer.best_stream(StreamKind::Audio).is_some());
    assert!(
        (950_000..1_100_000).contains(&demuxer.duration_us()),
        "{}",
        demuxer.duration_us()
    );
    // The extras sit next to the video.
    let kinds: Vec<ExportExtra> = result.extras.iter().map(|(e, _)| *e).collect();
    assert_eq!(
        kinds,
        [ExportExtra::Audio, ExportExtra::Cover, ExportExtra::Project]
    );
    let m4a = Demuxer::open(&out.with_extension("m4a")).unwrap();
    assert!(m4a.best_stream(StreamKind::Audio).is_some());
    assert!(m4a.best_stream(StreamKind::Video).is_none());
    assert_eq!(image::open(out.with_extension("jpg")).unwrap().width(), 320);
    let otio = std::fs::read_to_string(out.with_extension("otio")).unwrap();
    assert!(otio.contains("OTIO_SCHEMA"));
    for (_, path) in &result.extras {
        std::fs::remove_file(path).ok();
    }
    std::fs::remove_file(&out).ok();

    // Cancelled at once: no file is left behind.
    let control = ExportControl::default();
    control.cancel();
    let cancelled = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &control,
        &mut |_| {},
    );
    assert!(matches!(cancelled, Err(ExportError::Cancelled)));
    assert!(!out.exists());
}

/// The GPU and its decoders for a test, or `None` (printed) when there is none here.
type GpuSetup = (Arc<SharedDevice>, Option<Arc<HwDevice>>, Arc<FrameImporter>);

fn gpu_and_importer() -> Option<GpuSetup> {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => {
            eprintln!("no GPU to test on: {e}");
            return None;
        }
    };
    let hw = HwDevice::vulkan(gpu.clone()).ok().map(Arc::new);
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    Some((gpu, hw, importer))
}

/// Whether an H.264 encoder opens here at this test's frame size, decided the same way
/// [`export`] would, never from the export under test's own error: `ExportError::Media` is
/// also what a failed rename or a real cancel-time I/O error looks like (the skip trap).
fn has_h264_encoder(hw: Option<&Arc<HwDevice>>) -> bool {
    VideoEncoder::open(
        VideoEncoderConfig {
            codec: VideoCodecKind::H264,
            width: 320,
            height: 240,
            fps: 30,
            bitrate: 2_000_000,
            gop: 60,
        },
        hw.map(|h| h.as_ref()),
    )
    .is_ok()
}

/// A fresh folder under the system temp dir, for a test to export real files into.
fn export_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clipra-export-{}-{test}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Mobile `ExportManagerTest.aCancelDuringTheRenderSavesNothing`.
#[test]
fn a_cancel_during_the_render_saves_nothing() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e1");
    let out = dir.join("video.mp4");
    let extras = [
        ExportExtra::Audio,
        ExportExtra::Cover,
        ExportExtra::Project,
        ExportExtra::Captions,
    ]
    .into_iter()
    .collect();
    let project = clipra_model::Project::new("p", "E1");
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras,
        project: Some(Arc::new(project)),
        cover_us: 500_000,
    };
    let control = ExportControl::default();
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &control,
        &mut |p| {
            if p.frames_done == 15 {
                control.cancel();
            }
        },
    );
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert!(!out.exists());
    assert!(!dir.join("video.mp4.part").exists());
    for extra in [
        ExportExtra::Audio,
        ExportExtra::Cover,
        ExportExtra::Project,
        ExportExtra::Captions,
    ] {
        assert!(!out.with_extension(extra.extension()).exists());
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A cancel in the last frame's progress call: the flush and the finish steps still see it and
/// keep nothing (#166).
#[test]
fn a_cancel_after_the_last_frame_saves_nothing() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e2");
    let out = dir.join("video.mp4");
    let extras = [
        ExportExtra::Audio,
        ExportExtra::Cover,
        ExportExtra::Project,
        ExportExtra::Captions,
    ]
    .into_iter()
    .collect();
    let project = clipra_model::Project::new("p", "E2");
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras,
        project: Some(Arc::new(project)),
        cover_us: 500_000,
    };
    let control = ExportControl::default();
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &control,
        &mut |p| {
            if p.frames_done == p.frames_total {
                control.cancel();
            }
        },
    );
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert!(!out.exists());
    assert!(!dir.join("video.mp4.part").exists());
    for extra in [
        ExportExtra::Audio,
        ExportExtra::Cover,
        ExportExtra::Project,
        ExportExtra::Captions,
    ] {
        assert!(!out.with_extension(extra.extension()).exists());
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The output path is an existing folder: the rename fails, and no `.part` is left behind
/// either (#166; before the fix, a failed finish or rename skipped the engine's own cleanup).
#[test]
fn a_failed_rename_leaves_no_partial_file() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e3");
    let out = dir.join("video.mp4");
    std::fs::create_dir_all(&out).unwrap();
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    );
    assert!(
        matches!(result, Err(ExportError::Media(MediaError::Io(_)))),
        "{result:?}"
    );
    assert!(!dir.join("video.mp4.part").exists());
    assert!(out.is_dir());
    std::fs::remove_dir_all(&dir).ok();
}

/// [`TimelineCompositor`] that panics at its 15th picture with the video's frame in hand, as a
/// wgpu error that nothing handles does inside it.
struct PanicsAtThe15th {
    compositor: TimelineCompositor,
    pictures: u32,
}

impl Compositor for PanicsAtThe15th {
    fn draw(&mut self, request: &FrameRequest<'_>, frames: &mut [(&RenderClip, GpuFrameRef<'_>)]) {
        self.pictures += 1;
        // The frame holds its source's lock, which the panic poisons.
        if self.pictures == 15 && !frames.is_empty() {
            panic!("a panic in the drawing");
        }
        self.compositor.draw(request, frames);
    }
}

/// A panic in the drawing unwinds out of [`export`] instead of ending the process: no file is
/// left, and the next export on the same device works (#388).
#[test]
fn a_panic_in_the_drawing_leaves_no_file_and_the_next_export_works() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("panic");
    let mut request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: dir.join("first.mp4"),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    let run = |request: &ExportRequest, compositor: &mut dyn Compositor| {
        export(
            &gpu,
            hw.as_ref(),
            &importer,
            compositor,
            request,
            &ExportControl::default(),
            &mut |_| {},
        )
    };

    let mut panics = PanicsAtThe15th {
        compositor: TimelineCompositor::new(1920),
        pictures: 0,
    };
    let panic = catch_unwind(AssertUnwindSafe(|| run(&request, &mut panics)))
        .expect_err("the 15th picture panics");
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"a panic in the drawing")
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    request.out = dir.join("second.mp4");
    let result = run(&request, &mut TimelineCompositor::new(1920)).unwrap();
    assert_eq!(result.frames, 30);
    std::fs::remove_dir_all(&dir).ok();
}

/// A cancel deletes only what this export wrote: an older `video.mp4` and `video.srt` keep
/// their bytes (#166).
#[test]
fn a_cancel_keeps_files_the_export_did_not_write() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e4");
    let out = dir.join("video.mp4");
    let srt = out.with_extension("srt");
    std::fs::write(&out, b"old video bytes").unwrap();
    std::fs::write(&srt, b"old captions bytes").unwrap();
    let extras = [ExportExtra::Captions].into_iter().collect();
    let project = clipra_model::Project::new("p", "E4");
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras,
        project: Some(Arc::new(project)),
        cover_us: 0,
    };
    let control = ExportControl::default();
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &control,
        &mut |p| {
            if p.frames_done == 15 {
                control.cancel();
            }
        },
    );
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert_eq!(std::fs::read(&out).unwrap(), b"old video bytes");
    assert_eq!(std::fs::read(&srt).unwrap(), b"old captions bytes");
    std::fs::remove_dir_all(&dir).ok();
}

/// Mobile `ExportManagerTest.aStepThatFailsAfterTheCancelIsNoFailure`: a cancel in the last
/// frame's progress call, and the rename would fail besides, is still reported as cancelled,
/// not as a failure, and leaves no `.part`.
#[test]
fn a_step_that_fails_after_the_cancel_is_no_failure() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e5");
    let out = dir.join("video.mp4");
    std::fs::create_dir_all(&out).unwrap();
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    let control = ExportControl::default();
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &control,
        &mut |p| {
            if p.frames_done == p.frames_total {
                control.cancel();
            }
        },
    );
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert!(!dir.join("video.mp4.part").exists());
    assert!(out.is_dir());
    std::fs::remove_dir_all(&dir).ok();
}

/// Mobile `ExportManagerTest.aFinishedExportKeepsItsFiles`: a cancel pressed after the thread
/// already returned `Ok` changes nothing.
#[test]
fn a_finished_export_keeps_its_files() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e6");
    let out = dir.join("video.mp4");
    let extras = [
        ExportExtra::Audio,
        ExportExtra::Cover,
        ExportExtra::Project,
        ExportExtra::Captions,
    ]
    .into_iter()
    .collect();
    let project = clipra_model::Project::new("p", "E6");
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras,
        project: Some(Arc::new(project)),
        cover_us: 500_000,
    };
    let control = ExportControl::default();
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &control,
        &mut |_| {},
    );
    let done = result.unwrap_or_else(|e| panic!("{e}"));
    assert!(out.exists());
    assert_eq!(done.extras.len(), 4);
    for (_, path) in &done.extras {
        assert!(path.exists());
    }

    // A cancel pressed after the thread already returned changes nothing.
    control.cancel();
    assert!(out.exists());
    for (_, path) in &done.extras {
        assert!(path.exists());
    }

    std::fs::remove_file(&out).ok();
    for (_, path) in &done.extras {
        std::fs::remove_file(path).ok();
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// T5: the extras never overwrite a file of the same name that was already there; each taken
/// name gets its own number, and the older files keep their bytes (#158).
#[test]
fn extras_never_overwrite_a_file_of_the_same_name() {
    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e8");
    let out = dir.join("video.mp4");
    let srt = out.with_extension("srt");
    let otio = out.with_extension("otio");
    std::fs::write(&srt, b"older captions").unwrap();
    std::fs::write(&otio, b"older project").unwrap();
    let extras = [ExportExtra::Captions, ExportExtra::Project]
        .into_iter()
        .collect();
    let project = clipra_model::Project::new("p", "E8");
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras,
        project: Some(Arc::new(project)),
        cover_us: 0,
    };
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    );
    let done = result.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(std::fs::read(&srt).unwrap(), b"older captions");
    assert_eq!(std::fs::read(&otio).unwrap(), b"older project");
    let names: Vec<String> = done
        .extras
        .iter()
        .map(|(_, p)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["video (1).srt", "video (1).otio"]);
    for (_, path) in &done.extras {
        assert!(path.exists());
    }

    std::fs::remove_file(&out).ok();
    std::fs::remove_file(&srt).ok();
    std::fs::remove_file(&otio).ok();
    for (_, path) in &done.extras {
        std::fs::remove_file(path).ok();
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// T6: `export_project` refuses an output that is one of the project's originals, before any
/// rendering starts, and the original keeps its bytes (#158).
#[test]
fn export_project_refuses_to_replace_an_original() {
    use clipra_engine::cache::MediaCache;
    use clipra_engine::export::{ExportServices, export_project};
    use clipra_engine::import::file_uri;
    use clipra_engine::sound_analysis::SoundAnalyzer;
    use clipra_engine::stabilize::Stabilizer;
    use clipra_engine::voice_cleaner::VoiceCleaner;
    use clipra_model::export::ExportSettings;
    use clipra_model::{MediaAsset, MediaKind, Project};

    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(hw.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("e9");
    let clip = dir.join("clip.mp4");
    std::fs::write(&clip, b"the original bytes").unwrap();
    let asset = MediaAsset::new("m", file_uri(&clip), MediaKind::Video);
    let project = Arc::new(Project {
        media: vec![asset],
        ..Project::new("p", "E9")
    });

    let cache = MediaCache::new(dir.join("cache"));
    let stabilizer = Stabilizer::new(cache.clone(), Some(gpu.clone()), hw.clone());
    let voices = VoiceCleaner::new(
        cache.clone(),
        clipra_ml::ModelStore::new(dir.join("models")),
    );
    let analyzer = SoundAnalyzer::new(cache.clone());
    let luts = dir.join("luts");
    let services = ExportServices {
        gpu: &gpu,
        hw: hw.as_ref(),
        importer: &importer,
        cache: &cache,
        luts: &luts,
        voices: &voices,
        analyzer: &analyzer,
        stabilizer: &stabilizer,
    };
    let settings = ExportSettings::for_project(&project.format);

    let result = export_project(
        &services,
        &project,
        &settings,
        clip.clone(),
        &ExportControl::default(),
        &mut |_| {},
    );
    assert!(
        matches!(result, Err(ExportError::ReplacesOriginal)),
        "{result:?}"
    );
    assert_eq!(std::fs::read(&clip).unwrap(), b"the original bytes");
    assert!(!dir.join("clip.mp4.part").exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// `export_project` makes a sound file of a project that is only sound (#326), here a video on a
/// hidden layer, whatever codec was chosen. What the file holds is in `export_sound.rs`.
#[test]
fn export_project_makes_a_sound_file_of_a_project_that_is_only_sound() {
    use clipra_engine::cache::MediaCache;
    use clipra_engine::export::{ExportServices, export_project};
    use clipra_engine::import::file_uri;
    use clipra_engine::sound_analysis::SoundAnalyzer;
    use clipra_engine::stabilize::Stabilizer;
    use clipra_engine::voice_cleaner::VoiceCleaner;
    use clipra_model::export::ExportSettings;
    use clipra_model::{Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Project, shared};

    let Some((gpu, hw, importer)) = gpu_and_importer() else {
        return;
    };
    let dir = export_dir("sound");
    let asset = MediaAsset {
        has_audio: true,
        ..MediaAsset::new("m", file_uri(&media("tone-late.mp4")), MediaKind::Video)
    };
    let clip = Clip {
        source: Some(MediaRef::new("m", 0, 1_000_000)),
        ..Clip::new("c", ClipType::Video, 0, 1_000_000)
    };
    let project = Arc::new(Project {
        media: vec![asset],
        layers: vec![Layer {
            hidden: true,
            clips: shared([clip]),
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Sound")
    });
    let cache = MediaCache::new(dir.join("cache"));
    let stabilizer = Stabilizer::new(cache.clone(), Some(gpu.clone()), hw.clone());
    let voices = VoiceCleaner::new(
        cache.clone(),
        clipra_ml::ModelStore::new(dir.join("models")),
    );
    let analyzer = SoundAnalyzer::new(cache.clone());
    let luts = dir.join("luts");
    let services = ExportServices {
        gpu: &gpu,
        hw: hw.as_ref(),
        importer: &importer,
        cache: &cache,
        luts: &luts,
        voices: &voices,
        analyzer: &analyzer,
        stabilizer: &stabilizer,
    };
    let settings = ExportSettings {
        codec: VideoCodec::Hevc,
        ..ExportSettings::default()
    };
    let done = export_project(
        &services,
        &project,
        &settings,
        dir.join("sound.wav"),
        &ExportControl::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(done.frames, 48_000);
    let made = Demuxer::open(&done.path).unwrap();
    assert!(made.best_stream(StreamKind::Audio).is_some());
    assert!(made.best_stream(StreamKind::Video).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

/// Serves one file from disk, from any offset, whatever the URL.
struct FromDisk(PathBuf);

impl clipra_ml::Fetcher for FromDisk {
    fn open(
        &self,
        _url: &str,
        offset: u64,
    ) -> Result<clipra_ml::Fetched, clipra_ml::DownloadError> {
        use std::io::{Seek, SeekFrom};
        let mut file = std::fs::File::open(&self.0)?;
        let total = file.metadata()?.len();
        file.seek(SeekFrom::Start(offset))?;
        Ok(clipra_ml::Fetched {
            reader: Box::new(file),
            offset,
            total: Some(total),
        })
    }
}

/// The dev cache (`$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`).
fn dev_cache() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("CLIPRA_DEV_CACHE").or_else(|| {
        let cache = if cfg!(windows) {
            var("LOCALAPPDATA")
        } else {
            var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
        };
        cache.map(|c| c.join("clipra-dev"))
    })
}

/// H.264 where the GPU does not encode it (ADR 0002): the export runs on Cisco's OpenH264
/// binary, installed as the app downloads it (from the dev cache's `openh264/`, through the
/// models' downloader into a codecs folder), and loaded by FFmpeg from there. No hardware
/// device is given, so no Vulkan encoder can be picked. Built against our FFmpeg (`FFMPEG_DIR`
/// from `cargo xtask ffmpeg`), the library is loaded at run time from the downloaded file;
/// a system FFmpeg links OpenH264 itself. Skips without the archive or an OpenH264 encoder.
#[test]
fn h264_exports_with_cisco_s_openh264_where_the_gpu_does_not_encode() {
    use clipra_media::openh264::{self, Library, OpenH264Config};
    let Some(model) = clipra_ml::codecs::openh264() else {
        return eprintln!("no OpenH264 binary is pinned for this platform");
    };
    let name = model.download.as_ref().unwrap().name().to_owned();
    let Some(archive) = dev_cache()
        .map(|c| c.join("openh264").join(&name))
        .filter(|p| p.is_file())
    else {
        return eprintln!("{name} is not in the dev cache (openh264/)");
    };
    if !openh264::supported() {
        return eprintln!("this FFmpeg has no OpenH264 encoder");
    }
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let dir = std::env::temp_dir().join(format!("clipra-export-openh264-{}", std::process::id()));
    let store = clipra_ml::ModelStore::new(dir.join("codecs"));
    clipra_ml::ModelDownloader::with_fetcher(&store, FromDisk(archive))
        .download(model, &mut |_| {}, &|| false)
        .unwrap();
    let library = clipra_ml::codecs::openh264_library(&store).unwrap();
    openh264::configure(OpenH264Config {
        enabled: true,
        downloaded: Some(library.clone()),
    });
    let runtime = openh264::loads_at_run_time();
    assert_eq!(
        openh264::library(),
        Some(if runtime {
            Library::File(library.clone())
        } else {
            Library::Linked
        })
    );

    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    let out = dir.join("openh264.mp4");
    let request = ExportRequest {
        timeline: timeline(),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    // While the encoder is open, the process has the downloaded library mapped (closing the
    // encoder unloads it again).
    let mut mapped = None;
    let result = export(
        &gpu,
        None,
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        &mut |_| {
            if mapped.is_none() {
                mapped = std::fs::read_to_string("/proc/self/maps")
                    .ok()
                    .map(|maps| maps.contains(&*library.to_string_lossy()));
            }
        },
    )
    .unwrap();
    println!(
        "exported {} frames with {} ({}) in {:?}",
        result.frames,
        result.encoder,
        if runtime {
            format!("loaded from {}", library.display())
        } else {
            "linked into FFmpeg".into()
        },
        result.elapsed
    );
    assert_eq!(result.encoder, openh264::ENCODER);
    assert_eq!(result.frames, 30);
    if runtime && cfg!(target_os = "linux") {
        assert_eq!(
            mapped,
            Some(true),
            "OpenH264 was not loaded from the download"
        );
    }
    let demuxer = Demuxer::open(&out).unwrap();
    let v = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    assert_eq!(v.codec, "h264");
    assert_eq!((v.width, v.height), (320, 240));
    assert!(demuxer.best_stream(StreamKind::Audio).is_some());
    openh264::configure(OpenH264Config::default());
    std::fs::remove_dir_all(&dir).ok();
}

/// 3 s of numbered pictures, 180 of them.
fn numbers() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/frame-numbers.mp4")
}

/// A clip of `path`, a file of [`numbers`]' 3 s, from `start_us` of the timeline: its media from
/// `in_point_us` for `duration_us`, forwards or back to front.
fn numbers_clip(
    path: &Path,
    start_us: i64,
    in_point_us: i64,
    duration_us: i64,
    reverse: bool,
) -> RenderClip {
    let source = RenderSource::Video {
        path: path.to_path_buf(),
        in_point_us,
        duration_us: 3_000_000,
        has_audio: false,
    };
    RenderClip {
        speed: Speed {
            reverse,
            ..Speed::default()
        },
        source_span_us: duration_us,
        ..RenderClip::new(format!("from-{start_us}"), start_us, duration_us, source)
    }
}

/// Exports `clips`, one after the other on one layer, into `out`.
fn export_clips(
    setup: &GpuSetup,
    clips: Vec<RenderClip>,
    out: &Path,
) -> Result<ExportResult, ExportError> {
    export_layers(setup, vec![RenderLayer::new(clips)], out, &mut |_| {})
}

/// Exports `layers`, from L1 up, into `out`, reporting to `progress`.
fn export_layers(
    (gpu, hw, importer): &GpuSetup,
    layers: Vec<RenderLayer>,
    out: &Path,
    progress: &mut dyn FnMut(ExportProgress),
) -> Result<ExportResult, ExportError> {
    let request = ExportRequest {
        timeline: Arc::new(RenderTimeline {
            width: 320,
            height: 240,
            frame_rate: 30,
            duration_us: layers
                .iter()
                .flat_map(|l| &l.clips)
                .map(|c| c.start_us + c.duration_us)
                .max()
                .unwrap(),
            background: 0xFF000000,
            blurred_fill: false,
            layers,
        }),
        codec: VideoCodec::H264,
        bitrate: 2_000_000,
        fps: 30,
        out: out.to_path_buf(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    export(
        gpu,
        hw.as_ref(),
        importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        progress,
    )
}

/// A recording that ends in zeros has no pictures there: its last one stands, as in any
/// recording that was cut off, forwards and back to front (#442). In software: the last picture
/// can be cut short, and damaged files are not for a GPU yet (#369).
#[test]
fn a_clip_of_a_recording_that_ends_in_zeros_exports() {
    let Some((gpu, _, importer)) = gpu_and_importer() else {
        return;
    };
    let setup = (gpu, None, importer);
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("zeros");
    let path = dir.join("zeros.mts");
    let mut bytes = std::fs::read(media("frame-numbers.mts")).unwrap();
    let tail = bytes.len() - bytes.len() / 10;
    bytes[tail..].fill(0);
    std::fs::write(&path, bytes).unwrap();
    for reverse in [false, true] {
        let clip = numbers_clip(&path, 0, 0, 3_000_000, reverse);
        let result = export_clips(&setup, vec![clip], &dir.join("video.mp4"));
        assert!(
            matches!(&result, Ok(done) if done.frames == 90),
            "reversed {reverse}: {result:?}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A recording with a stretch of zeros in it: FFmpeg's search for a time gives up there, also for
/// times behind it, and a clip that starts at one still exports, forwards and back to front
/// (#463). In software, as above (#369).
#[test]
fn a_clip_from_behind_a_stretch_of_zeros_exports() {
    let Some((gpu, _, importer)) = gpu_and_importer() else {
        return;
    };
    let setup = (gpu, None, importer);
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("zeros-inside");
    let path = dir.join("zeros.mts");
    let mut bytes = std::fs::read(media("frame-numbers.mts")).unwrap();
    // Between two of its packets of 188 bytes, in the middle.
    let middle = bytes.len() / 2 / 188 * 188;
    bytes.splice(middle..middle, std::iter::repeat_n(0, 300_000));
    std::fs::write(&path, bytes).unwrap();
    for reverse in [false, true] {
        let clip = numbers_clip(&path, 0, 1_800_000, 1_000_000, reverse);
        let result = export_clips(&setup, vec![clip], &dir.join("video.mp4"));
        assert!(
            matches!(&result, Ok(done) if done.frames == 30),
            "reversed {reverse}: {result:?}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A video that is gone when its clip starts fails the export, which names it (#444).
#[test]
fn a_video_gone_when_its_clip_starts_is_named() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("video-gone");
    let video = dir.join("later.mp4");
    std::fs::copy(numbers(), &video).unwrap();
    let out = dir.join("video.mp4");
    let clips = vec![
        numbers_clip(&numbers(), 0, 0, 500_000, false),
        numbers_clip(&video, 500_000, 0, 500_000, false),
    ];
    let result = export_layers(&setup, vec![RenderLayer::new(clips)], &out, &mut |p| {
        if p.frames_done == 1 {
            std::fs::remove_file(&video).unwrap();
        }
    });
    assert!(
        matches!(&result, Err(ExportError::Clip { file, .. }) if *file == video),
        "{result:?}"
    );
    assert!(!out.exists());
    assert!(!dir.join("video.mp4.part").exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// The clip `id` of the photo `file`, from `start_us` for `duration_us`.
fn photo_clip(id: &str, file: &Path, start_us: i64, duration_us: i64) -> RenderClip {
    let photo = Picture::Photo {
        media_id: file.to_string_lossy().into_owned(),
        path: file.into(),
    };
    RenderClip::new(id, start_us, duration_us, RenderSource::Image(photo))
}

/// A photo that shows and can't be read fails the export at its first frame, which names the file
/// and keeps nothing (#444): deleted once the export runs, or cut short. Whole, the same photos
/// export.
#[test]
fn a_photo_that_cant_be_read_fails_the_export() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("photo");
    let out = dir.join("video.mp4");
    for (name, deleted) in [
        ("photo.webp", true),
        ("photo.webp", false),
        ("photo-grid.heic", false),
    ] {
        let file = dir.join(name);
        std::fs::copy(media(name), &file).unwrap();
        let clips = || {
            vec![
                photo_clip("good", &media("photo.jpg"), 0, 500_000),
                photo_clip("second", &file, 500_000, 500_000),
            ]
        };
        let result = export_clips(&setup, clips(), &out);
        assert!(
            matches!(&result, Ok(done) if done.frames == 30),
            "{name}: {result:?}"
        );
        std::fs::remove_file(&out).unwrap();

        if !deleted {
            let whole = std::fs::read(&file).unwrap();
            std::fs::write(&file, &whole[..whole.len() * 6 / 10]).unwrap();
        }
        let mut frames = 0;
        let result = export_layers(&setup, vec![RenderLayer::new(clips())], &out, &mut |p| {
            frames = p.frames_done;
            if deleted && p.frames_done == 1 {
                std::fs::remove_file(&file).unwrap();
            }
        });
        match &result {
            Err(error @ ExportError::Photo { file: named, .. }) => {
                assert_eq!(named, &file, "{name}");
                let text = error.to_string();
                assert!(text.contains(&*file.to_string_lossy()), "{text}");
            }
            _ => panic!("{name}, deleted {deleted}: {result:?}"),
        }
        assert_eq!(frames, 15, "{name}, deleted {deleted}");
        assert!(!out.exists(), "{name}, deleted {deleted}");
        assert!(
            !dir.join("video.mp4.part").exists(),
            "{name}, deleted {deleted}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A photo that isn't drawn isn't read, so one that isn't there fails nothing on a hidden layer
/// or at opacity 0 (#444).
#[test]
fn a_photo_that_doesnt_show_fails_nothing() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("photo-unseen");
    let gone = dir.join("gone.jpg");
    let hidden = RenderLayer {
        hidden: true,
        ..RenderLayer::new(vec![photo_clip("hidden", &gone, 0, 500_000)])
    };
    let clear = RenderClip {
        opacity: 0.0,
        ..photo_clip("clear", &gone, 0, 500_000)
    };
    let good = photo_clip("good", &media("photo.jpg"), 0, 500_000);
    let layers = vec![
        RenderLayer::new(vec![good]),
        hidden,
        RenderLayer::new(vec![clear]),
    ];
    let result = export_layers(&setup, layers, &dir.join("video.mp4"), &mut |_| {});
    assert!(
        matches!(&result, Ok(done) if done.frames == 15),
        "{result:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A photo that shows in the last frame only fails the export too (#444).
#[test]
fn a_photo_that_cant_be_read_in_the_last_frame_fails_the_export() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("photo-last");
    let gone = dir.join("gone.jpg");
    let out = dir.join("video.mp4");
    let clips = vec![
        photo_clip("good", &media("photo.jpg"), 0, 966_667),
        photo_clip("last", &gone, 966_667, 33_333),
    ];
    let result = export_clips(&setup, clips, &out);
    assert!(
        matches!(&result, Err(ExportError::Photo { file, .. }) if *file == gone),
        "{result:?}"
    );
    assert!(!out.exists());
    assert!(!dir.join("video.mp4.part").exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// Each of `files` for the first second on a layer of its own, from L1 up, and on top a sound
/// that stays, normalized: the preparation asks for the pause before it measures that one.
fn one_second_of(files: &[(&Path, ClipType)]) -> clipra_model::Project {
    use clipra_engine::import::file_uri;
    use clipra_model::{
        Clip, Layer, LoudnessTargets, MediaAsset, MediaKind, MediaRef, Project, shared,
    };

    let tone = media("tone-440-44k.m4a");
    let mut project = Project {
        layers: Vec::new(),
        ..Project::new("p", "Held")
    };
    for (i, &(file, r#type)) in files
        .iter()
        .chain([&(tone.as_path(), ClipType::Audio)])
        .enumerate()
    {
        let id = format!("m{i}");
        let kind = match r#type {
            ClipType::Photo => MediaKind::Photo,
            ClipType::Audio => MediaKind::Audio,
            _ => MediaKind::Video,
        };
        project.media.push(MediaAsset {
            has_audio: r#type != ClipType::Photo,
            duration_us: 1_000_000,
            ..MediaAsset::new(id.clone(), file_uri(file), kind)
        });
        let mut clip = Clip {
            source: Some(MediaRef::new(id.clone(), 0, 1_000_000)),
            ..Clip::new(id.clone(), r#type, 0, 1_000_000)
        };
        if i == files.len() {
            clip.audio.loudness_target = Some(LoudnessTargets::SOCIAL);
        }
        project.layers.push(Layer {
            clips: shared([clip]),
            ..Layer::new(id)
        });
    }
    project
}

/// Exports `project` through `export_project` into `out`, paused from the start, so that its
/// preparation holds, and does `meanwhile` before it goes on.
fn export_project_held(
    (gpu, hw, importer): &GpuSetup,
    dir: &Path,
    project: &clipra_model::Project,
    out: &Path,
    meanwhile: impl FnOnce() + Send,
) -> Result<ExportResult, ExportError> {
    use clipra_engine::cache::MediaCache;
    use clipra_engine::export::{ExportServices, export_project};
    use clipra_engine::sound_analysis::SoundAnalyzer;
    use clipra_engine::stabilize::Stabilizer;
    use clipra_engine::voice_cleaner::VoiceCleaner;
    use clipra_model::export::ExportSettings;
    use clipra_model::format::Resolution;

    let cache = MediaCache::new(dir.join("cache"));
    let stabilizer = Stabilizer::new(cache.clone(), Some(gpu.clone()), hw.clone());
    let voices = VoiceCleaner::new(
        cache.clone(),
        clipra_ml::ModelStore::new(dir.join("models")),
    );
    let analyzer = SoundAnalyzer::new(cache.clone());
    let luts = dir.join("luts");
    let services = ExportServices {
        gpu,
        hw: hw.as_ref(),
        importer,
        cache: &cache,
        luts: &luts,
        voices: &voices,
        analyzer: &analyzer,
        stabilizer: &stabilizer,
    };
    let settings = ExportSettings {
        resolution: Resolution::Hd,
        ..ExportSettings::default()
    };
    let control = ExportControl::default();
    control.pause();
    std::thread::scope(|scope| {
        let control = &control;
        scope.spawn(move || {
            // Long enough for the export to reach the pause in its preparation.
            std::thread::sleep(Duration::from_millis(400));
            meanwhile();
            control.resume();
        });
        export_project(
            &services,
            &Arc::new(project.clone()),
            &settings,
            out.to_path_buf(),
            control,
            &mut |_| {},
        )
    })
}

/// A file that goes away while the export gets ready fails it, which names the file and keeps
/// nothing (#449): a photo, a video or a sound, over a photo that stays. Left alone, each exports.
#[test]
fn a_file_that_goes_away_while_the_export_gets_ready_fails_it() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("went-away");
    let out = dir.join("video.mp4");
    for (name, r#type) in [
        ("photo.jpg", ClipType::Photo),
        ("small-h264.mp4", ClipType::Video),
        ("tone-440-44k.m4a", ClipType::Audio),
    ] {
        let file = dir.join(name);
        std::fs::copy(media(name), &file).unwrap();
        let project = one_second_of(&[(&media("photo.jpg"), ClipType::Photo), (&file, r#type)]);

        let result = export_project_held(&setup, &dir, &project, &out, || {});
        assert!(
            matches!(&result, Ok(done) if done.frames == 30),
            "{name}: {result:?}"
        );
        std::fs::remove_file(&out).unwrap();

        let result = export_project_held(&setup, &dir, &project, &out, || {
            std::fs::remove_file(&file).unwrap();
        });
        let named = match &result {
            Err(ExportError::Photo { file, .. }) if r#type == ClipType::Photo => file,
            Err(ExportError::Clip { file, .. }) if r#type != ClipType::Photo => file,
            _ => panic!("{name}: {result:?}"),
        };
        assert_eq!(named, &file, "{name}");
        assert!(!out.exists(), "{name}");
        assert!(!dir.join("video.mp4.part").exists(), "{name}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A photo that is missing when the export starts, which the user agreed to leave out, fails
/// nothing, and neither does a video that goes away on a hidden and muted layer (#449).
#[test]
fn a_file_the_export_does_without_fails_nothing() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("did-without");
    let video = dir.join("unseen.mp4");
    std::fs::copy(media("tone-late.mp4"), &video).unwrap();
    let mut project = one_second_of(&[
        (&media("photo.jpg"), ClipType::Photo),
        (&dir.join("missing.jpg"), ClipType::Photo),
        (&video, ClipType::Video),
    ]);
    project.layers[2].hidden = true;
    project.layers[2].muted = true;

    let result = export_project_held(&setup, &dir, &project, &dir.join("video.mp4"), || {
        std::fs::remove_file(&video).unwrap();
    });
    assert!(
        matches!(&result, Ok(done) if done.frames == 30),
        "{result:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A clip whose video can't be read to where the clip needs it fails the export, which names the
/// file and keeps nothing (#423). Forwards the clip's last pictures are missing, back to front
/// its first.
#[test]
fn a_clip_that_cant_be_read_to_where_it_ends_fails_the_export() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("unreadable");
    let broken = unreadable_from_1s(&dir, "frame-numbers-fragments.mp4");
    let out = dir.join("video.mp4");
    for reverse in [false, true] {
        let clips = vec![
            numbers_clip(&broken, 0, 0, 3_000_000, reverse),
            numbers_clip(&numbers(), 3_000_000, 0, 500_000, false),
        ];
        let result = export_clips(&setup, clips, &out);
        match &result {
            Err(error @ ExportError::Clip { file, .. }) => {
                assert_eq!(file, &broken);
                let text = error.to_string();
                assert!(text.contains(&*broken.to_string_lossy()), "{text}");
            }
            _ => panic!("reversed {reverse}: {result:?}"),
        }
        assert!(!out.exists(), "reversed {reverse}");
        assert!(!dir.join("video.mp4.part").exists(), "reversed {reverse}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Only what a clip needs counts (#423): the same file exports from 2 s to 3 s, past what can't
/// be read, and its first half second, before it.
#[test]
fn a_clip_clear_of_what_cant_be_read_exports() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("unreadable-elsewhere");
    let broken = unreadable_from_1s(&dir, "frame-numbers-fragments.mp4");
    let out = dir.join("video.mp4");
    for (in_point_us, duration_us, frames) in [(2_000_000, 1_000_000, 30), (0, 500_000, 15)] {
        for reverse in [false, true] {
            let clip = numbers_clip(&broken, 0, in_point_us, duration_us, reverse);
            let result = export_clips(&setup, vec![clip], &out);
            assert!(
                matches!(&result, Ok(done) if done.frames == frames),
                "from {in_point_us} us, reversed {reverse}: {result:?}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A sound that can't be read to where its clip needs it fails a video's export as well, and
/// its first half second, before that place, exports (#432).
#[test]
fn a_sound_that_cant_be_read_fails_a_videos_export() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("unreadable-sound");
    let broken = unreadable_from_1s(&dir, "tone-fragments.m4a");
    let out = dir.join("video.mp4");
    let sound = |duration_us| {
        let source = RenderSource::audio(broken.clone(), 0);
        vec![RenderClip::new("s", 0, duration_us, source)]
    };

    let result = export_clips(&setup, sound(3_000_000), &out);
    assert!(
        matches!(&result, Err(ExportError::Clip { file, .. }) if *file == broken),
        "{result:?}"
    );
    assert!(!out.exists());
    assert!(!dir.join("video.mp4.part").exists());

    let result = export_clips(&setup, sound(500_000), &out);
    assert!(
        matches!(&result, Ok(done) if done.frames == 15),
        "{result:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A damaged file is not one that can't be read (#325): with every packet damaged it exports.
#[test]
fn a_clip_of_a_damaged_file_exports() {
    let Some(setup) = gpu_and_importer() else {
        return;
    };
    if !has_h264_encoder(setup.1.as_ref()) {
        return eprintln!("no H.264 encoder here");
    }
    let dir = export_dir("damaged");
    let path = dir.join("damaged.mp4");
    std::fs::write(&path, damaged(&numbers(), 0..180)).unwrap();
    for reverse in [false, true] {
        let clip = numbers_clip(&path, 0, 0, 3_000_000, reverse);
        let result = export_clips(&setup, vec![clip], &dir.join("video.mp4"));
        assert!(
            matches!(&result, Ok(done) if done.frames == 90),
            "reversed {reverse}: {result:?}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
