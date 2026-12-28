//! What the render timeline's golden tests share, ported from the mobile `Offscreen`: frames of
//! a render timeline drawn by the timeline compositor and read back, the pictures they draw as
//! photo files, and (from the GPU crate's golden tests, so both compare alike) pictures in
//! memory, the mobile goldens and how alike two frames are.

#![allow(dead_code)]

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clipra_engine::frame_builder::{clip_read, video_clips_at, video_time_us};
use clipra_engine::render::{Picture, RenderClip, RenderSource, RenderTimeline};
use clipra_engine::source::{ClipRead, GpuFrameRef, Playback, VideoSource};
use clipra_engine::{FrameImporter, FrameInput, GpuFrame, TimelineCompositor, read_rgba};
use clipra_gpu::{SharedDevice, SharedDeviceError};
use clipra_media::HwDevice;

#[path = "../../../clipra-gpu/tests/common/mod.rs"]
mod pictures;

#[allow(unused_imports)]
pub use pictures::{Image, Likeness, golden, likeness, matched, save, scenes, workspace};

pub struct Gpu {
    pub shared: Arc<SharedDevice>,
    pub importer: Arc<FrameImporter>,
    /// Vulkan Video, when the device decodes video.
    pub hw: Option<Arc<HwDevice>>,
}

/// The GPU, or `None` (with a message) on machines without one: tests then have nothing to
/// check. A software rasterizer counts with `CLIPRA_ALLOW_SOFTWARE_GPU=1`.
pub fn gpu() -> Option<&'static Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();
    let gpu =
        GPU.get_or_init(
            || match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
                Ok(shared) => {
                    let shared = Arc::new(shared);
                    println!("GPU: {}", shared.caps.adapter_name);
                    let hw = shared
                        .caps
                        .has_video_decode()
                        .then(|| Arc::new(HwDevice::vulkan(shared.clone()).expect("Vulkan Video")));
                    let importer =
                        Arc::new(FrameImporter::new(shared.clone()).expect("an importer"));
                    Some(Gpu {
                        shared,
                        importer,
                        hw,
                    })
                }
                Err(e @ (SharedDeviceError::NoAdapter | SharedDeviceError::SoftwareOnly(_))) => {
                    eprintln!("skipped, no GPU to draw on: {e}");
                    None
                }
                Err(e) => panic!("{e}"),
            },
        );
    if gpu.is_none() {
        eprintln!("skipped: no GPU");
    }
    gpu.as_ref()
}

/// A golden test's media, from `tests/golden`.
pub fn media(name: &str) -> PathBuf {
    workspace().join("tests/golden").join(name)
}

/// `image` as a photo the compositor decodes from a file, under a media id of its own (the
/// mobile tests hand the compositor bitmaps; the desktop timeline describes pictures).
pub fn photo(image: &Image) -> Picture {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (image.width, image.height, &image.data).hash(&mut hasher);
    let media_id = format!("photo-{:016x}", hasher.finish());
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("photos");
    std::fs::create_dir_all(&dir).expect("make the photos folder");
    let path = dir.join(format!("{media_id}.png"));
    if !path.is_file() {
        write_png(image, &dir, &path);
    }
    Picture::Photo { media_id, path }
}

/// Writes the PNG next to its place and moves it there, so tests running at once never read
/// a half-written file.
fn write_png(image: &Image, dir: &Path, path: &Path) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let partial = dir.join(format!(
        "partial-{}-{}.png",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    image::RgbaImage::from_raw(image.width, image.height, image.data.clone())
        .expect("a whole picture")
        .save(&partial)
        .expect("write the photo");
    std::fs::rename(&partial, path).expect("put the photo in place");
}

/// A still clip of `image` from `start_us` for `duration_us`.
pub fn still(id: &str, start_us: i64, duration_us: i64, image: &Image) -> RenderClip {
    RenderClip::new(id, start_us, duration_us, RenderSource::Image(photo(image)))
}

/// Draws frames of render timelines offscreen with one timeline compositor, as the preview and
/// the export draw them (the mobile `Offscreen.render`), each video clip read by a decoder of
/// its own up to exactly the frame due.
pub struct Offscreen {
    gpu: &'static Gpu,
    compositor: TimelineCompositor,
    sources: HashMap<String, Source>,
}

struct Source {
    read: ClipRead,
    source: VideoSource,
    at_us: i64,
}

impl Offscreen {
    pub fn new(gpu: &'static Gpu) -> Self {
        Self {
            gpu,
            compositor: TimelineCompositor::new(0),
            sources: HashMap::new(),
        }
    }

    /// The frame of `timeline` at `time_us`, at the timeline's size.
    pub fn render(&mut self, timeline: &RenderTimeline, time_us: i64) -> Image {
        let gpu = self.gpu;
        let clips = video_clips_at(timeline, time_us);
        let side = timeline.width.max(timeline.height) as u32;
        for clip in &clips {
            // As the preview and the export read it: a reversed clip back to front (#22).
            let read = clip_read(clip, side).expect("only video clips");
            let time = video_time_us(clip, timeline.frame_rate, time_us).expect("a video");
            let reusable = self.sources.get(&clip.id).is_some_and(|s| s.read == read);
            if !reusable {
                let source = VideoSource::open_read(
                    &read,
                    time,
                    gpu.shared.clone(),
                    gpu.hw.clone(),
                    gpu.importer.clone(),
                )
                .unwrap_or_else(|e| panic!("open {}: {e}", read.path.display()));
                self.sources.insert(
                    clip.id.clone(),
                    Source {
                        read: read.clone(),
                        source,
                        at_us: time,
                    },
                );
            }
            let source = self.sources.get_mut(&clip.id).expect("just opened");
            // Against the way it reads, or far ahead: seek, as the mobile frame source does.
            let ahead = match read.playback {
                Playback::Forwards => time - source.at_us,
                Playback::Backwards(_) | Playback::Mirrored { .. } => source.at_us - time,
            };
            if !(0..=1_000_000).contains(&ahead) {
                source.source.seek(time);
            }
            source.at_us = time;
            assert!(
                source.source.wait_for(time, Duration::from_secs(30)),
                "no frame of {} at {time}: {:?}",
                read.path.display(),
                source.source.error()
            );
        }
        let mut held: Vec<(&RenderClip, GpuFrameRef<'_>)> = clips
            .iter()
            .filter_map(|clip| {
                let time = video_time_us(clip, timeline.frame_rate, time_us)?;
                let frame = self.sources.get(&clip.id)?.source.frame_at(time)?;
                Some((*clip, frame))
            })
            .collect();
        let (width, height) = (timeline.width as u32, timeline.height as u32);
        let target = gpu.shared.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("output"),
            size: wgpu::Extent3d {
                width,
                height,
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
        let input = FrameInput {
            gpu: &gpu.shared,
            importer: &gpu.importer,
            timeline,
            time_us,
            live: None,
            size: (width, height),
        };
        let mut frames: Vec<(&RenderClip, &mut GpuFrame)> =
            held.iter_mut().map(|(c, f)| (*c, &mut **f)).collect();
        self.compositor.render(&input, &mut frames, &view);
        drop(frames);
        // The decoders go on while the frame is read back.
        drop(held);
        Image {
            width,
            height,
            data: read_rgba(&gpu.shared, &target),
        }
    }
}

/// The frame of `timeline` at `time_us` from a compositor of its own (the mobile
/// `StillRenderer.renderOnce`).
pub fn render_once(gpu: &'static Gpu, timeline: &RenderTimeline, time_us: i64) -> Image {
    Offscreen::new(gpu).render(timeline, time_us)
}

/// The number that the bars of `image`, a frame of `golden/frame-numbers.mp4`, say, read across
/// its middle row; `bar` pixels a bit.
pub fn number(image: &Image, bar: u32) -> i64 {
    (0..8).fold(0, |value, bit| {
        let x = bit * bar + bar / 2;
        let level = image.data[((image.height / 2 * image.width + x) * 4) as usize];
        value * 2 + i64::from(level > 128)
    })
}

/// A timeline of `width` x `height` at 30 fps over black, `duration_us` long.
pub fn timeline(
    width: i32,
    height: i32,
    duration_us: i64,
    layers: Vec<clipra_engine::render::RenderLayer>,
) -> RenderTimeline {
    RenderTimeline {
        width,
        height,
        frame_rate: 30,
        duration_us,
        background: 0xFF00_0000,
        blurred_fill: false,
        layers,
    }
}

/// At least `share` of the pixels within `tolerance` on every channel; what was drawn is left
/// in the test folder when not.
pub fn assert_similar(what: &str, expected: &Image, actual: &Image, tolerance: i32, share: f64) {
    let m = matched(expected, actual, tolerance);
    println!("{what}: {m:.4} of pixels match");
    if m < share {
        let name = what.replace(' ', "-");
        save(&format!("{name}-expected"), expected);
        save(&format!("{name}-actual"), actual);
    }
    assert!(m >= share, "{what}: only {m:.4} of pixels match");
}
