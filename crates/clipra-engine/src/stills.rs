//! Still frames of a project: the export's cover and filmstrip, Auto-reframe's previews, and the
//! frames an AI agent looks at (`clipra --mcp`). Each still opens its own decoders, so the
//! preview player is never disturbed.

use std::sync::Arc;
use std::time::Duration;

use clipra_gpu::{SharedDevice, wgpu};
use clipra_media::HwDevice;
use clipra_model::{Project, Size};

use crate::TimelineCompositor;
use crate::frame_builder::{clip_read, video_clips_at, video_time_us};
use crate::player::{Compositor, FrameRequest};
use crate::render::project_render::{MediaResolver, ProjectRender};
use crate::render::timeline::{RenderClip, RenderTimeline};
use crate::source::{GpuFrameRef, VideoSource};
use crate::video_import::{FrameImporter, read_rgba};

/// How long a still waits for a clip's frame before it is drawn without it.
const STILL_WAIT: Duration = Duration::from_secs(5);

/// The size of a still of `output` with its long side `side`, even (mobile
/// `ExportViewModel.frame`).
pub fn still_size(output: Size, side: u32) -> (u32, u32) {
    let scale = side as f64 / output.width.max(output.height).max(1) as f64;
    let even = |v: i32| (((v as f64 * scale / 2.0).round() as u32) * 2).max(2);
    (even(output.width), even(output.height))
}

/// Draws `project` at each of `times`, its long side `side`, with the media `resolver` finds
/// (proxies or originals), and hands each frame to `each` as soon as it is drawn: its index, its
/// size and its RGBA pixels. A clip whose frame doesn't come is left out of its still. Slow:
/// call it off the UI thread.
#[allow(clippy::too_many_arguments)]
pub fn draw_project_stills(
    gpu: &Arc<SharedDevice>,
    hw: Option<&Arc<HwDevice>>,
    importer: &Arc<FrameImporter>,
    resolver: &dyn MediaResolver,
    project: &Project,
    times: &[i64],
    side: u32,
    mut each: impl FnMut(usize, (u32, u32), Vec<u8>),
) {
    let size = still_size(project.format.output_size(), side);
    let timeline = ProjectRender::timeline_with(
        project,
        resolver,
        size.0 as i32,
        size.1 as i32,
        project.format.frame_rate.fps(),
    );
    draw_stills(gpu, hw, importer, &timeline, times, |i, pixels| {
        each(i, size, pixels)
    });
}

/// Draws `timeline` at each of `times` (each clamped into it) and hands the RGBA pixels to `each`.
pub fn draw_stills(
    gpu: &Arc<SharedDevice>,
    hw: Option<&Arc<HwDevice>>,
    importer: &Arc<FrameImporter>,
    timeline: &RenderTimeline,
    times: &[i64],
    mut each: impl FnMut(usize, Vec<u8>),
) {
    let (w, h) = (timeline.width.max(2) as u32, timeline.height.max(2) as u32);
    let mut compositor = TimelineCompositor::new(w.max(h));
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("still"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    for (i, &t) in times.iter().enumerate() {
        let t = t.clamp(0, (timeline.duration_us - 1).max(0));
        // A decoder for each video on screen at t, from just there.
        let on_screen = video_clips_at(timeline, t);
        let mut sources: Vec<(&RenderClip, i64, VideoSource)> = Vec::new();
        for clip in on_screen {
            // As the preview plays it: a reversed clip from its reversed copy once made, its
            // media back to front until then (#22).
            if let Some(read) = clip_read(clip, w.max(h))
                && let Some(time) = video_time_us(clip, timeline.frame_rate, t)
            {
                match VideoSource::open_read(
                    &read,
                    time,
                    gpu.clone(),
                    hw.cloned(),
                    importer.clone(),
                ) {
                    Ok(source) => sources.push((clip, time, source)),
                    Err(e) => log::warn!("no still of {}: {e}", read.path.display()),
                }
            }
        }
        let mut frames: Vec<(&RenderClip, GpuFrameRef<'_>)> = sources
            .iter()
            .filter_map(|(clip, time, source)| {
                source
                    .frame_for(*time, STILL_WAIT)
                    .map(|frame| (*clip, frame))
            })
            .collect();
        let request = FrameRequest {
            gpu,
            importer,
            timeline,
            time_us: t,
            live: None,
            target: &view,
            size: (w, h),
        };
        compositor.draw(&request, &mut frames);
        drop(frames);
        each(i, read_rgba(gpu, &target));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stills_keep_the_ratio_with_even_sides() {
        assert_eq!(still_size(Size::new(3840, 2160), 1280), (1280, 720));
        assert_eq!(still_size(Size::new(1080, 1920), 1280), (720, 1280));
        assert_eq!(still_size(Size::new(2520, 1080), 160), (160, 68));
        assert_eq!(still_size(Size::new(1080, 1350), 160), (128, 160));
    }
}
