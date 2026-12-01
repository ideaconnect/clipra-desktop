//! The M1 spike: plays decoded frames in a Slint window, on the shared device.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use clipra_engine::{FrameImporter, GpuFrame};
use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::{YuvMatrix, YuvRange, YuvToRgb};
use clipra_gpu::wgpu;
use slint::ComponentHandle;

use crate::SpikeWindow;

/// Shows the frames from `frames` at their times, looping when the channel closes. `label`
/// says what plays.
pub fn play(
    gpu: Arc<SharedDevice>,
    importer: Arc<FrameImporter>,
    frames: Receiver<GpuFrame>,
    label: String,
) -> Result<(), slint::PlatformError> {
    let window = SpikeWindow::new()?;
    let convert = YuvToRgb::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
    let mut targets: Vec<wgpu::Texture> = Vec::new();
    let mut next_target = 0usize;
    let mut queue: VecDeque<GpuFrame> = VecDeque::new();
    let mut start: Option<(Instant, i64)> = None;
    let mut last_pts = i64::MIN;
    let (mut shown, mut fps_since, mut fps) = (0u32, Instant::now(), 0.0f64);

    let rendered = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let rendered_counter = rendered.clone();
    window
        .window()
        .set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) {
                rendered_counter.set(rendered_counter.get() + 1);
            }
        })
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let weak = window.as_weak();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(4),
        move || {
            let Some(window) = weak.upgrade() else { return };
            while queue.len() < 6 {
                match frames.try_recv() {
                    Ok(f) => queue.push_back(f),
                    Err(_) => break,
                }
            }
            let Some(first) = queue.front() else { return };
            let pts = first.pts_us.unwrap_or(0);
            if pts < last_pts {
                // The stream looped: restart the clock at this frame.
                log::debug!("loop: pts {pts} after {last_pts}");
                start = None;
            }
            let (t0, pts0) = *start.get_or_insert((Instant::now(), pts));
            let now_us = t0.elapsed().as_micros() as i64 + pts0;
            if pts > now_us {
                return;
            }
            // Drop frames we are late for, keep the newest due one.
            while queue.len() > 1 && (pts0..=now_us).contains(&queue[1].pts_us.unwrap_or(0)) {
                let late = queue.pop_front().unwrap();
                late.release_after(&gpu.queue);
            }
            let mut frame = queue.pop_front().unwrap();
            last_pts = frame.pts_us.unwrap_or(0);
            if targets.len() < 3
                || targets[0].width() != frame.width
                || targets[0].height() != frame.height
            {
                targets = (0..3)
                    .map(|_| {
                        gpu.device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("preview"),
                            size: wgpu::Extent3d {
                                width: frame.width,
                                height: frame.height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })
                    })
                    .collect();
            }
            let target = targets[next_target].clone();
            next_target = (next_target + 1) % targets.len();
            let view = target.create_view(&Default::default());
            let transition = frame.transition(&importer);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let range = if frame.color.is_full_range() {
                YuvRange::Full
            } else {
                YuvRange::Limited
            };
            convert.encode(
                &gpu.device,
                &mut encoder,
                &frame.y,
                &frame.uv,
                &view,
                YuvMatrix::Bt709,
                range,
                frame.ten_bit,
            );
            gpu.queue
                .submit(transition.into_iter().chain([encoder.finish()]));
            frame.release_after(&gpu.queue);
            if let Ok(image) = slint::Image::try_from(target) {
                window.set_frame(image);
            }
            shown += 1;
            let elapsed = fps_since.elapsed().as_secs_f64();
            if elapsed >= 1.0 {
                fps = shown as f64 / elapsed;
                let drawn = rendered.replace(0) as f64 / elapsed;
                log::info!("preview: {fps:.1} fps shown, {drawn:.1} fps rendered");
                shown = 0;
                fps_since = Instant::now();
            }
            window.set_info(format!("{label} · {fps:.1} fps").into());
        },
    );
    window.run()
}

/// The M1 timeline spike: 500 clips over six layers, scrolled and zoomed continuously, with
/// the frame rate logged each second. Exits after `seconds`.
pub fn timeline(seconds: u64) -> Result<(), slint::PlatformError> {
    use crate::{ClipKind, TimelineClipView, TimelineSpikeWindow};
    use slint::{Model, VecModel};
    use std::cell::Cell;
    use std::rc::Rc;

    let window = TimelineSpikeWindow::new()?;
    let kinds = [
        ClipKind::Video,
        ClipKind::Audio,
        ClipKind::Photo,
        ClipKind::Text,
        ClipKind::Caption,
        ClipKind::Voice,
    ];
    // 500 clips: (start seconds, length seconds, lane).
    let mut layout = Vec::new();
    let mut ends = [0.0f32; 6];
    for i in 0..500 {
        let lane = i % 6;
        let length = 1.0 + ((i * 7919) % 50) as f32 / 10.0;
        layout.push((ends[lane], length, lane));
        ends[lane] += length + 0.2;
    }
    let model = Rc::new(VecModel::from(
        layout
            .iter()
            .enumerate()
            .map(|(i, &(_, _, lane))| TimelineClipView {
                x: 0.0,
                width: 0.0,
                lane: lane as i32,
                kind: kinds[lane],
                label: format!("clip_{i:03}.mp4").into(),
                selected: i == 42,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    window.set_clips(model.clone().into());

    let frames = Rc::new(Cell::new(0u32));
    let counter = frames.clone();
    window
        .window()
        .set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) {
                counter.set(counter.get() + 1);
            }
        })
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?;

    let started = Instant::now();
    let mut last_report = Instant::now();
    let mut zoom_level = -1.0f32;
    let weak = window.as_weak();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(1),
        move || {
            let Some(window) = weak.upgrade() else { return };
            let t = started.elapsed().as_secs_f32();
            // Zoom between 12 and 192 pixels per second, back and forth.
            let pps = 48.0 * 2f32.powf(2.0 * (t * 0.4).sin());
            if (pps - zoom_level).abs() > 0.01 {
                zoom_level = pps;
                for (i, &(start, length, _)) in layout.iter().enumerate() {
                    let mut c = model.row_data(i).unwrap();
                    c.x = start * pps;
                    c.width = length * pps;
                    model.set_row_data(i, c);
                }
            }
            window.set_scroll((t * 400.0) % (ends[0] * pps).max(1.0));
            window.set_playhead((t * 400.0) % (ends[0] * pps).max(1.0) + 300.0);
            window.window().request_redraw();
            if last_report.elapsed() >= Duration::from_secs(1) {
                let fps = frames.replace(0) as f64 / last_report.elapsed().as_secs_f64();
                last_report = Instant::now();
                log::info!(
                    "timeline: {fps:.1} fps, {} clips, {pps:.0} px/s",
                    model.row_count()
                );
                window.set_info(format!("{fps:.0} fps · {} clips", model.row_count()).into());
            }
            if started.elapsed() >= Duration::from_secs(seconds) {
                let _ = slint::quit_event_loop();
            }
        },
    );
    window.run()
}
