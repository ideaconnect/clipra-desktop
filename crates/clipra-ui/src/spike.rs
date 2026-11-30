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
                log::info!("preview: {fps:.1} fps");
                shown = 0;
                fps_since = Instant::now();
            }
            window.set_info(format!("{label} · {fps:.1} fps").into());
        },
    );
    window.run()
}
