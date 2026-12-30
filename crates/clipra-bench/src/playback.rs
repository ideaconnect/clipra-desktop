//! The preview, without a window: the app's player and compositor draw into an offscreen
//! target of the preview's size, ticked every 8 ms as the editor ticks them, and each frame is
//! waited for on the GPU as presenting it would. What the frames showed is recorded: how many
//! new video frames a second reached the target, and when a seek's frame first did.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clipra_engine::TimelineCompositor;
use clipra_engine::cache::MediaCache;
use clipra_engine::frame_builder::{video_clips_at, video_time_us};
use clipra_engine::player::{Compositor, FrameRequest, Player};
use clipra_engine::render::project_render::ProjectRender;
use clipra_engine::render::timeline::{RenderClip, RenderTimeline};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::source::GpuFrameRef;
use clipra_engine::{FrameImporter, ImportError};
use clipra_gpu::{SharedDevice, wgpu};
use clipra_media::HwDevice;
use clipra_model::Project;

/// The editor's tick (`app.rs`): the preview is drawn this often while it plays.
pub const TICK: Duration = Duration::from_millis(8);
/// The editor's largest preview (`editor.rs`, `PREVIEW_MAX`).
pub const PREVIEW_MAX: (u32, u32) = (1280, 720);

/// The device, hardware video and the frame importer, as the app makes them (`AppContext`).
pub struct Gpu {
    pub gpu: Arc<SharedDevice>,
    pub hw: Option<Arc<HwDevice>>,
    pub importer: Arc<FrameImporter>,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        let gpu = Arc::new(
            SharedDevice::create(SharedDevice::software_allowed_by_env())
                .context("create the GPU device")?,
        );
        let hw = HwDevice::vulkan(gpu.clone())
            .map_err(|e| log::warn!("no hardware video: {e}"))
            .ok()
            .map(Arc::new);
        let importer = Arc::new(
            FrameImporter::new(gpu.clone()).map_err(|e: ImportError| anyhow::anyhow!("{e}"))?,
        );
        Ok(Self { gpu, hw, importer })
    }

    /// "Radeon 8060S (RADV ...), Vulkan Video decode H.264, ..."
    pub fn describe(&self) -> String {
        let caps = &self.gpu.caps;
        format!(
            "{} ({}), video {:?}",
            caps.adapter_name,
            caps.driver_info,
            caps.video.names()
        )
    }
}

/// The size `w` x `h` fits in `max`, even (the editor's `fit_within`).
pub fn fit_within((w, h): (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let scale = (max.0 as f64 / w.max(1) as f64)
        .min(max.1 as f64 / h.max(1) as f64)
        .min(1.0);
    let even = |v: f64| ((v.round() as u32) / 2 * 2).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

/// The render timeline of `project` drawn at `size`, from the originals (no proxies).
pub fn preview_timeline(project: &Project, cache: &MediaCache, size: (u32, u32)) -> RenderTimeline {
    let resolver = DesktopResolver::new(
        cache.clone(),
        cache.root().join("luts"),
        Purpose::Preview { proxies: false },
    );
    ProjectRender::timeline_with(
        project,
        &resolver,
        size.0 as i32,
        size.1 as i32,
        project.format.frame_rate.fps(),
    )
}

/// The app's compositor, recording what each frame showed.
struct Recorder {
    inner: TimelineCompositor,
    /// The media time of each clip's frame drawn last.
    shown: HashMap<String, i64>,
    /// New frames drawn, per clip.
    new_frames: HashMap<String, u64>,
    /// Whether the last frame showed, for every video clip on screen, the frame due.
    settled: bool,
    /// Whether the last frame showed a frame of the new place, due or not, for every video clip
    /// on screen.
    complete: bool,
}

impl Recorder {
    fn new(max_side: u32) -> Self {
        Self {
            inner: TimelineCompositor::for_preview(max_side),
            shown: HashMap::new(),
            new_frames: HashMap::new(),
            settled: false,
            complete: false,
        }
    }
}

impl Compositor for Recorder {
    fn draw(&mut self, request: &FrameRequest<'_>, frames: &mut [(&RenderClip, GpuFrameRef<'_>)]) {
        let timeline = request.timeline;
        // A frame is due for one frame of the project.
        let frame_us = 1_000_000 / i64::from(timeline.frame_rate.max(1));
        let on_screen = video_clips_at(timeline, request.time_us);
        let mut settled = true;
        let mut complete = true;
        for clip in &on_screen {
            let due = video_time_us(clip, timeline.frame_rate, request.time_us);
            // The picture that stands in from before a jump is none of the new place's.
            let shown = frames
                .iter()
                .find(|(c, f)| c.id == clip.id && !f.is_kept())
                .and_then(|(_, f)| f.pts_us);
            settled &= matches!((due, shown), (Some(d), Some(p)) if p <= d && d - p < frame_us);
            complete &= shown.is_some();
            if let Some(p) = shown
                && self.shown.insert(clip.id.clone(), p) != Some(p)
            {
                *self.new_frames.entry(clip.id.clone()).or_default() += 1;
            }
        }
        self.settled = settled;
        self.complete = complete;
        self.inner.draw(request, frames);
    }
}

/// An offscreen preview: the player, the compositor and the target.
pub struct Preview<'a> {
    gpu: &'a Gpu,
    player: Player,
    recorder: Recorder,
    target: wgpu::TextureView,
    size: (u32, u32),
    pub timeline: Arc<RenderTimeline>,
}

impl<'a> Preview<'a> {
    pub fn new(gpu: &'a Gpu, timeline: RenderTimeline) -> Self {
        let size = (timeline.width as u32, timeline.height as u32);
        let timeline = Arc::new(timeline);
        // Silent, on wall time: the sound device's clock would pace it the same.
        let player = Player::new(
            gpu.gpu.clone(),
            gpu.hw.clone(),
            gpu.importer.clone(),
            timeline.clone(),
            false,
        );
        let target = gpu.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench preview"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Self {
            gpu,
            player,
            recorder: Recorder::new(size.0.max(size.1)),
            target: target.create_view(&Default::default()),
            size,
            timeline,
        }
    }

    /// Draws the frame at the playhead and waits until the GPU has drawn it.
    fn draw(&mut self) {
        self.player
            .render(&mut self.recorder, &self.target, self.size);
        let _ = self
            .gpu
            .gpu
            .device
            .poll(wgpu::PollType::wait_indefinitely());
    }

    /// Seeks to `time_us` and draws every tick until the frame due shows: how long until a
    /// picture of the new place was on screen for every clip (a frame decoded on the way to
    /// the one due), and until the frame due was; `None` after `timeout`.
    pub fn seek(&mut self, time_us: i64, timeout: Duration) -> Option<Seek> {
        let started = Instant::now();
        self.player.seek(time_us);
        let mut next = started;
        let mut first = None;
        loop {
            self.draw();
            if self.recorder.complete && first.is_none() {
                first = Some(started.elapsed());
            }
            if self.recorder.settled {
                let exact = started.elapsed();
                return Some(Seek {
                    first: first.unwrap_or(exact),
                    exact,
                });
            }
            if started.elapsed() > timeout {
                return None;
            }
            next += TICK;
            sleep_until(&mut next);
        }
    }

    /// Plays from `from_us` for `warm_up`, then for `seconds` while counting new frames: the
    /// frame rate of the clip that showed the fewest, and the frame times.
    pub fn play(&mut self, from_us: i64, warm_up: Duration, seconds: Duration) -> PlayStats {
        self.seek(from_us, Duration::from_secs(10));
        self.player.play();
        let started = Instant::now();
        let mut next = started;
        let mut frame_ms = Vec::new();
        let mut measuring: Option<Instant> = None;
        loop {
            let now = Instant::now();
            if measuring.is_none() && now - started >= warm_up {
                self.recorder.new_frames.clear();
                frame_ms.clear();
                measuring = Some(now);
            }
            if measuring.is_some_and(|m| now - m >= seconds) {
                break;
            }
            let drawn = Instant::now();
            self.draw();
            frame_ms.push(drawn.elapsed().as_secs_f64() * 1000.0);
            next += TICK;
            sleep_until(&mut next);
        }
        let elapsed = measuring.map_or(seconds, |m| m.elapsed()).as_secs_f64();
        self.player.pause();
        let clips = video_clips_at(&self.timeline, self.player.position_us())
            .len()
            .max(1);
        let mut rates: Vec<f64> = self
            .recorder
            .new_frames
            .values()
            .map(|n| *n as f64 / elapsed)
            .collect();
        // A clip that showed nothing counts as 0 fps.
        rates.resize(rates.len().max(clips), 0.0);
        PlayStats {
            fps: crate::measure::min(&rates),
            frame_ms,
        }
    }

    pub fn duration_us(&self) -> i64 {
        self.timeline.duration_us
    }
}

/// How long a seek took to show something, and the frame due.
pub struct Seek {
    pub first: Duration,
    pub exact: Duration,
}

pub struct PlayStats {
    /// New frames a second of the clip that showed the fewest.
    pub fps: f64,
    /// How long each tick's frame took to draw, CPU and GPU, in milliseconds.
    pub frame_ms: Vec<f64>,
}

impl PlayStats {
    /// The `p`th percentile of the frame times (0 to 1).
    pub fn frame_percentile(&self, p: f64) -> f64 {
        let mut sorted = self.frame_ms.clone();
        sorted.sort_by(f64::total_cmp);
        if sorted.is_empty() {
            return f64::NAN;
        }
        sorted[((sorted.len() - 1) as f64 * p).round() as usize]
    }
}

/// Sleeps until `next`, or not at all when it is past (then the ticks start again from now).
fn sleep_until(next: &mut Instant) {
    let now = Instant::now();
    if *next > now {
        std::thread::sleep(*next - now);
    } else {
        *next = now;
    }
}

/// Seek positions spread over `duration_us`, deterministic, each inside a frame (not on its
/// first microsecond) and away from both ends.
pub fn seek_positions(duration_us: i64, count: usize, frame_rate: i32) -> Vec<i64> {
    let frame = 1_000_000 / i64::from(frame_rate.max(1));
    let span = (duration_us - 2_000_000).max(1);
    (0..count)
        .map(|i| {
            // The golden ratio walks the span evenly without repeating a pattern of key frames.
            let fraction = (i as f64 * 0.618_034 + 0.31).fract();
            let t = 1_000_000 + (fraction * span as f64) as i64;
            t / frame * frame + frame / 3
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_like_the_editor() {
        assert_eq!(fit_within((3840, 2160), PREVIEW_MAX), (1280, 720));
        assert_eq!(fit_within((1280, 720), PREVIEW_MAX), (1280, 720));
        assert_eq!(fit_within((1080, 1920), PREVIEW_MAX), (404, 720));
    }

    #[test]
    fn seeks_spread_inside_the_project() {
        let at = seek_positions(42_000_000, 12, 30);
        assert_eq!(at.len(), 12);
        for t in &at {
            assert!((1_000_000..41_000_000).contains(t), "{t}");
            assert_ne!(t % 33_333, 0);
        }
        let mut sorted = at.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 12);
    }
}
