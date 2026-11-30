//! An export of a small timeline: every frame, the sound, the right length.

use std::path::PathBuf;
use std::sync::Arc;

use clipra_engine::FrameImporter;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::TimelineCompositor;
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
