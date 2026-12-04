//! An export of a small timeline: every frame, the sound, the right length.

use std::path::PathBuf;
use std::sync::Arc;

use clipra_engine::FrameImporter;
use clipra_engine::TimelineCompositor;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_gpu::SharedDevice;
use clipra_media::{Demuxer, HwDevice, StreamKind};
use clipra_model::export::{ExportExtra, VideoCodec};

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
