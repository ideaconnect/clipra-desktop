//! An export as the app runs one (`export_run::start`): the project drawn at the output size from
//! the originals, the format's default quality, no extras.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clipra_engine::TimelineCompositor;
use clipra_engine::cache::MediaCache;
use clipra_engine::export::{ExportControl, ExportRequest, export};
use clipra_engine::render::project_render::ProjectRender;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_model::Project;
use clipra_model::export::{ExportSettings, VideoCodec};

use crate::playback::Gpu;

pub struct Exported {
    pub elapsed: Duration,
    pub frames: u64,
    pub encoder: &'static str,
    pub megabytes: f64,
}

pub fn run(
    gpu: &Gpu,
    cache: &MediaCache,
    project: &Project,
    codec: VideoCodec,
    out: &Path,
) -> Result<Exported> {
    let settings = ExportSettings {
        codec,
        ..ExportSettings::for_project(&project.format)
    };
    let resolver = DesktopResolver::new(cache.clone(), cache.root().join("luts"), Purpose::Export);
    let drawn = settings.drawn(project);
    let size = settings.output_size(project);
    let fps = settings.frame_rate.fps();
    let timeline = ProjectRender::timeline_with(&drawn, &resolver, size.width, size.height, fps);
    let request = ExportRequest {
        timeline: Arc::new(timeline),
        codec,
        bitrate: settings.video_bitrate() as i64,
        fps,
        out: out.to_path_buf(),
        extras: Default::default(),
        project: Some(Arc::new(project.clone())),
        cover_us: 0,
    };
    let mut compositor = TimelineCompositor::new(size.width.max(size.height) as u32);
    let control = ExportControl::default();
    let result = export(
        &gpu.gpu,
        gpu.hw.as_ref(),
        &gpu.importer,
        &mut compositor,
        &request,
        &control,
        &mut |_| {},
    )
    .with_context(|| format!("export {}", out.display()))?;
    let megabytes = std::fs::metadata(out).map_or(0.0, |m| m.len() as f64 / 1e6);
    std::fs::remove_file(out).ok();
    Ok(Exported {
        elapsed: result.elapsed,
        frames: result.frames,
        encoder: result.encoder,
        megabytes,
    })
}
