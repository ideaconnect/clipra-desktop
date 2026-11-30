//! Export (spec section 16, ADR 0004; roadmap M6-export): every frame of the render timeline
//! drawn at the output size from original media, converted to NV12 on the GPU and encoded with
//! the chosen encoder (Vulkan Video first), the sound mixed and encoded as AAC, muxed to MP4.
//! The export reads a snapshot of the project, so editing can go on meanwhile; it can be paused,
//! resumed and cancelled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use clipra_gpu::SharedDevice;
use clipra_media::{
    AudioEncoder, HwDevice, MediaError, Muxer, SAMPLE_RATE, VideoCodecKind, VideoEncoder,
    VideoEncoderConfig,
};
use std::collections::BTreeSet;

use clipra_model::export::otio::Otio;
use clipra_model::export::{ExportExtra, VideoCodec};
use clipra_model::{Project, Srt};

use crate::audio_mix::PreviewMixer;
use crate::encode_frame::EncodeBridge;
use crate::player::{Compositor, FrameRequest, media_time};
use crate::render::timeline::{RenderClip, RenderSource, RenderTimeline};
use crate::source::{GpuFrameRef, VideoSource};
use crate::video_import::FrameImporter;

/// How long the export waits for a clip's frame before it draws without it.
const FRAME_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("{0}")]
    Media(#[from] MediaError),
    #[error("GPU: {0}")]
    Gpu(String),
    #[error("cancelled")]
    Cancelled,
}

/// Pause, resume and cancel, shared with the export thread.
#[derive(Debug, Default)]
pub struct ExportControl {
    cancelled: AtomicBool,
    paused: Mutex<bool>,
    resume: Condvar,
}

impl ExportControl {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.resume.notify_all();
    }

    pub fn pause(&self) {
        *self.paused.lock().unwrap() = true;
    }

    pub fn resume(&self) {
        *self.paused.lock().unwrap() = false;
        self.resume.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *self.paused.lock().unwrap()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Blocks while paused; `Err` once cancelled.
    fn checkpoint(&self) -> Result<(), ExportError> {
        let paused = self.paused.lock().unwrap();
        let _paused = self
            .resume
            .wait_while(paused, |p| *p && !self.is_cancelled())
            .unwrap();
        if self.is_cancelled() {
            Err(ExportError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// What to export.
#[derive(Clone)]
pub struct ExportRequest {
    /// The project as the video shows it (captions left out unless burned in:
    /// `ExportSettings::drawn`), rendered at the output size.
    pub timeline: Arc<RenderTimeline>,
    pub codec: VideoCodec,
    /// Bits per second (`ExportSettings::video_bitrate`).
    pub bitrate: i64,
    pub fps: i32,
    pub out: PathBuf,
    /// The files to save next to the video (`ExportSettings::saved_extras`), named like it.
    pub extras: BTreeSet<ExportExtra>,
    /// The project, for the `.srt` and `.otio` extras.
    pub project: Option<Arc<Project>>,
    /// Where the cover frame is taken (`ExportSettings::cover_us`).
    pub cover_us: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct ExportProgress {
    pub frames_done: u64,
    pub frames_total: u64,
    pub elapsed: Duration,
}

impl ExportProgress {
    pub fn fraction(&self) -> f32 {
        if self.frames_total == 0 {
            1.0
        } else {
            self.frames_done as f32 / self.frames_total as f32
        }
    }

    /// The time left at the pace so far.
    pub fn remaining(&self) -> Option<Duration> {
        (self.frames_done > 0).then(|| {
            let per = self.elapsed.as_secs_f64() / self.frames_done as f64;
            Duration::from_secs_f64(per * (self.frames_total - self.frames_done) as f64)
        })
    }
}

#[derive(Clone, Debug)]
pub struct ExportResult {
    pub path: PathBuf,
    pub frames: u64,
    pub encoder: &'static str,
    pub elapsed: Duration,
    /// The extras saved next to the video; one that could not be made is left out (as on
    /// mobile, it does not fail the export).
    pub extras: Vec<(ExportExtra, PathBuf)>,
}

fn codec_kind(codec: VideoCodec) -> VideoCodecKind {
    match codec {
        VideoCodec::H264 => VideoCodecKind::H264,
        VideoCodec::Hevc => VideoCodecKind::Hevc,
        VideoCodec::Av1 => VideoCodecKind::Av1,
    }
}

/// Exports `request`, reporting progress as it goes.
#[allow(clippy::too_many_arguments)]
pub fn export(
    gpu: &Arc<SharedDevice>,
    hw: Option<&Arc<HwDevice>>,
    importer: &Arc<FrameImporter>,
    compositor: &mut dyn Compositor,
    request: &ExportRequest,
    control: &ExportControl,
    progress: &mut dyn FnMut(ExportProgress),
) -> Result<ExportResult, ExportError> {
    let started = Instant::now();
    let timeline = request.timeline.clone();
    let (w, h) = (timeline.width as u32, timeline.height as u32);
    let fps = request.fps.max(1);
    let total = ((timeline.duration_us as f64 * fps as f64) / 1e6)
        .ceil()
        .max(1.0) as u64;

    let config = VideoEncoderConfig {
        codec: codec_kind(request.codec),
        width: w as i32,
        height: h as i32,
        fps,
        bitrate: request.bitrate,
        gop: fps * 2,
    };
    let mut video = VideoEncoder::open(config, hw.map(|h| h.as_ref()))?;
    let mut audio = AudioEncoder::open(192_000)?;
    if let Some(parent) = request.out.parent() {
        std::fs::create_dir_all(parent).map_err(MediaError::from)?;
    }
    let tmp = partial_path(&request.out);
    let mut muxer = Muxer::create(&tmp)?;
    let vs = muxer.add_video(&video)?;
    let as_ = muxer.add_audio(&audio)?;
    muxer.start()?;

    let mut bridge = EncodeBridge::new(gpu.clone()).map_err(|e| ExportError::Gpu(e.to_string()))?;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("export frame"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut mixer = PreviewMixer::for_export(timeline.clone(), 0);
    let mut sources: HashMap<String, VideoSource> = HashMap::new();
    let mut samples_done = 0i64;
    let mut cover: Option<clipra_media::RgbaImage> = None;
    let wants_cover = request.extras.contains(&ExportExtra::Cover);

    let result = (|| -> Result<(), ExportError> {
        for i in 0..total {
            control.checkpoint()?;
            let t = (i as f64 * 1e6 / fps as f64).round() as i64;
            // Decoders for the clips on screen at t.
            let on_screen = visible_video(&timeline, t);
            sources.retain(|id, _| on_screen.iter().any(|c| &c.id == id));
            for clip in &on_screen {
                if !sources.contains_key(&clip.id)
                    && let RenderSource::Video { path, .. } = &clip.source
                {
                    let source = VideoSource::open(
                        path.clone(),
                        media_time(clip, t),
                        gpu.clone(),
                        hw.cloned(),
                        importer.clone(),
                    )?;
                    sources.insert(clip.id.clone(), source);
                }
            }
            let mut frames: Vec<(&RenderClip, GpuFrameRef<'_>)> = Vec::new();
            for clip in &on_screen {
                if let Some(source) = sources.get(&clip.id)
                    && let Some(frame) = source.frame_for(media_time(clip, t), FRAME_WAIT)
                {
                    frames.push((clip, frame));
                }
            }
            let frame_request = FrameRequest {
                gpu,
                importer,
                timeline: &timeline,
                time_us: t,
                target: &view,
                size: (w, h),
            };
            compositor.draw(&frame_request, &mut frames);
            if wants_cover
                && cover.is_none()
                && t + (1_000_000 / fps as i64) > request.cover_us.min(timeline.duration_us - 1)
            {
                // The cover: this frame again, in 8 bits for the JPEG.
                let still = still_target(gpu, w, h);
                let still_view = still.create_view(&Default::default());
                let still_request = FrameRequest {
                    target: &still_view,
                    ..frame_request
                };
                compositor.draw(&still_request, &mut frames);
                cover = Some(clipra_media::RgbaImage {
                    width: w,
                    height: h,
                    pixels: crate::video_import::read_rgba(gpu, &still),
                });
            }
            drop(frames);

            let input = video.input_frame()?;
            bridge
                .fill(&view, (w, h), &input)
                .map_err(|e| ExportError::Gpu(e.to_string()))?;
            video.send(Some((&input, i as i64)))?;
            while let Ok(Some(packet)) = video.receive() {
                muxer.write(vs, packet)?;
            }

            // The sound up to the end of this frame.
            let until = ((i + 1) as f64 * SAMPLE_RATE as f64 / fps as f64).round() as i64;
            let n = (until - samples_done).max(0) as usize;
            if n > 0 {
                audio.push(&mixer.mix(n))?;
                samples_done = until;
                while let Ok(Some(packet)) = audio.receive() {
                    muxer.write(as_, packet)?;
                }
            }
            progress(ExportProgress {
                frames_done: i + 1,
                frames_total: total,
                elapsed: started.elapsed(),
            });
        }
        video.send(None)?;
        loop {
            match video.receive() {
                Ok(Some(p)) => muxer.write(vs, p)?,
                Ok(None) => continue,
                Err(MediaError::Eof) => break,
                Err(e) => return Err(e.into()),
            }
        }
        audio.finish()?;
        loop {
            match audio.receive() {
                Ok(Some(p)) => muxer.write(as_, p)?,
                Ok(None) | Err(MediaError::Eof) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })();

    drop(sources);
    match result {
        Ok(()) => {
            muxer.finish()?;
            std::fs::rename(&tmp, &request.out).map_err(MediaError::from)?;
            let extras = save_extras(request, cover.as_ref());
            Ok(ExportResult {
                path: request.out.clone(),
                frames: total,
                encoder: video.name,
                elapsed: started.elapsed(),
                extras,
            })
        }
        Err(e) => {
            drop(muxer);
            std::fs::remove_file(&tmp).ok();
            Err(e)
        }
    }
}

/// The file the export writes into until it is complete.
fn partial_path(out: &Path) -> PathBuf {
    let mut name = out
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    out.with_file_name(name)
}

/// The video clips on visible layers at `t`, bottom first.
fn visible_video(timeline: &RenderTimeline, t: i64) -> Vec<&RenderClip> {
    timeline
        .layers
        .iter()
        .filter(|l| !l.hidden)
        .flat_map(|l| l.clips.iter())
        .filter(|c| c.is_active_at(t) && matches!(c.source, RenderSource::Video { .. }))
        .collect()
}

fn still_target(gpu: &SharedDevice, w: u32, h: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("cover"),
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
    })
}

/// Saves the extras next to the video, each on its own: one that cannot be made leaves the
/// video and the others as they are (mobile `ExportExtras`).
fn save_extras(
    request: &ExportRequest,
    cover: Option<&clipra_media::RgbaImage>,
) -> Vec<(ExportExtra, PathBuf)> {
    let mut saved = Vec::new();
    for extra in &request.extras {
        let path = request.out.with_extension(extra.extension());
        let result: Result<bool, String> = match extra {
            ExportExtra::Captions => match &request.project {
                Some(p) => std::fs::write(&path, Srt::write(&Srt::cues(p)))
                    .map(|_| true)
                    .map_err(|e| e.to_string()),
                None => Ok(false),
            },
            ExportExtra::Project => match &request.project {
                Some(p) => std::fs::write(&path, Otio::write(p))
                    .map(|_| true)
                    .map_err(|e| e.to_string()),
                None => Ok(false),
            },
            ExportExtra::Audio => {
                clipra_media::copy_sound(&request.out, &path).map_err(|e| e.to_string())
            }
            ExportExtra::Cover => match cover {
                Some(image) => write_cover(&path, image).map(|_| true),
                None => Ok(false),
            },
        };
        match result {
            Ok(true) => saved.push((*extra, path)),
            Ok(false) => {}
            Err(e) => log::warn!("export extra {extra:?}: {e}"),
        }
    }
    saved
}

fn write_cover(path: &Path, image: &clipra_media::RgbaImage) -> Result<(), String> {
    let rgb: Vec<u8> = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 92);
    encoder
        .encode(
            &rgb,
            image.width,
            image.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())
}
