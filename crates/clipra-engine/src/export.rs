//! Export (spec section 16, ADR 0004; roadmap M6-export): every frame of the render timeline
//! drawn at the output size from original media, converted to NV12 on the GPU and encoded with
//! the chosen encoder (Vulkan Video first), the sound mixed and encoded as AAC, muxed to MP4.
//! The export reads a snapshot of the project, so editing can go on meanwhile; it can be paused,
//! resumed and cancelled. A project that is only sound becomes a sound file instead
//! ([`export_sound`], #326).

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

use clipra_model::export::left_out::{LeftOut, LeftOutClip};
use clipra_model::export::otio::Otio;
use clipra_model::export::{ExportExtra, ExportSettings, VideoCodec};
use clipra_model::{ClipType, Project, Srt};

use crate::TimelineCompositor;
use crate::audio_mix::PreviewMixer;
use crate::cache::{MediaCache, encode_jpeg};
use crate::encode_frame::EncodeBridge;
use crate::frame_builder::{clip_read, video_clips_at, video_time_us};
use crate::import::uri_path;
use crate::player::{Compositor, FrameRequest};
use crate::render::project_render::ProjectRender;
use crate::render::timeline::{RenderClip, RenderTimeline};
use crate::resolver::{DesktopResolver, Purpose};
use crate::sound_analysis::SoundAnalyzer;
use crate::source::{GpuFrameRef, VideoSource};
use crate::stabilize::Stabilizer;
use crate::video_import::FrameImporter;
use crate::voice_cleaner::VoiceCleaner;

mod sound;

pub use sound::{SoundServices, export_sound};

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
    #[error("the output file is one of the project's originals")]
    ReplacesOriginal,
    /// Nothing of a project that is only sound can be read (#326).
    #[error("the files of the project's sounds are missing")]
    MissingMedia,
    /// The export panicked, with the panic's text. The engine doesn't catch panics itself: the
    /// window's export thread makes this one (#388).
    #[error("stopped on an internal error: {0}")]
    Panicked(String),
    /// A clip's video or sound can't be read to where the clip needs it: the file, and why
    /// (#423, #432).
    #[error("{}: {error}", file.display())]
    Clip { file: PathBuf, error: String },
    /// A frame needs a photo that can't be read: the file, and why (#444).
    #[error("{}: {error}", file.display())]
    Photo { file: PathBuf, error: String },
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
        // Held through the store and the notify, so a `checkpoint` that has read `paused` but
        // has not started waiting on the condition variable yet cannot miss this wake and sleep
        // until a resume that never comes (#167).
        let _paused = self.paused.lock().unwrap();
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

    /// The preparation's stop check (#167, mobile `PauseGate.stopCheck`): waits while paused,
    /// then answers whether the export was cancelled.
    pub fn stop_check(&self) -> bool {
        self.checkpoint().is_err()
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

/// How far an export is: in frames of the video, or of a sound file's sound (#326), of which
/// there are [`SAMPLE_RATE`] a second whatever the file's rate.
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
    /// The video's frames, or the samples of a sound file (#326), of each channel.
    pub frames: u64,
    pub encoder: &'static str,
    pub elapsed: Duration,
    /// The extras saved next to the file; one that could not be made is left out (as on
    /// mobile, it does not fail the export).
    pub extras: Vec<(ExportExtra, PathBuf)>,
}

pub fn codec_kind(codec: VideoCodec) -> VideoCodecKind {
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
    // Declared before the muxer: an early return drops (closes) the muxer first, so the
    // `.part` can be deleted on Windows too, where FFmpeg opens it without delete sharing.
    let written = Written(vec![tmp.clone()]);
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
            // Decoders for the clips on screen at t; a reversed clip (#22) reads its original
            // back to front, as mobile's export does.
            let on_screen = video_clips_at(&timeline, t);
            sources.retain(|id, _| on_screen.iter().any(|c| &c.id == id));
            for clip in &on_screen {
                if let Some(read) = clip_read(clip, w.max(h))
                    && let Some(time) = video_time_us(clip, timeline.frame_rate, t)
                {
                    let open =
                        |hw| VideoSource::open_read(&read, time, gpu.clone(), hw, importer.clone());
                    let unread = |error| ExportError::Clip {
                        file: read.path.clone(),
                        error,
                    };
                    let source = match sources.remove(&clip.id) {
                        Some(source) => source,
                        None => open(hw.cloned()).map_err(|e| unread(e.to_string()))?,
                    };
                    let source = certain(source, time, || open(None)).map_err(unread)?;
                    sources.insert(clip.id.clone(), source);
                }
            }
            let mut frames: Vec<(&RenderClip, GpuFrameRef<'_>)> = Vec::new();
            for clip in &on_screen {
                if let Some(source) = sources.get(&clip.id)
                    && let Some(time) = video_time_us(clip, timeline.frame_rate, t)
                    // Waited for above.
                    && let Some(frame) = source.frame_at(time)
                {
                    frames.push((clip, frame));
                }
            }
            let frame_request = FrameRequest {
                gpu,
                importer,
                timeline: &timeline,
                time_us: t,
                live: None,
                target: &view,
                size: (w, h),
            };
            compositor.draw(&frame_request, &mut frames);
            if let Some((file, error)) = compositor.unread_photo() {
                return Err(ExportError::Photo { file, error });
            }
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
                audio.push(&mixer.mix_for_export(n)?)?;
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
    result?;
    if control.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    muxer.finish()?;
    let extras = save(
        &tmp,
        &request.out,
        &request.extras,
        request.project.as_deref(),
        cover.as_ref(),
        control,
        written,
    )?;
    Ok(ExportResult {
        path: request.out.clone(),
        frames: total,
        encoder: video.name,
        elapsed: started.elapsed(),
        extras,
    })
}

/// `source` once its frame at `time_us` is certain, or where it failed for good, the clip opened
/// again `in_software`: a GPU can refuse what the software decoder takes, such as a recording with
/// a lost packet. The error is that one's, so in the end only a file that can't be read has one.
fn certain(
    source: VideoSource,
    time_us: i64,
    in_software: impl FnOnce() -> Result<VideoSource, MediaError>,
) -> Result<VideoSource, String> {
    source.wait_for(time_us, FRAME_WAIT);
    if source.failed_before(time_us).is_none() {
        return Ok(source);
    }
    let source = in_software().map_err(|e| e.to_string())?;
    source.wait_for(time_us, FRAME_WAIT);
    match source.failed_before(time_us) {
        Some(error) => Err(error),
        None => Ok(source),
    }
}

/// Ends an export: the finished `tmp` becomes `out`, and the extras are saved next to it. A
/// cancel until then keeps nothing (#166).
fn save(
    tmp: &Path,
    out: &Path,
    extras: &BTreeSet<ExportExtra>,
    project: Option<&Project>,
    cover: Option<&clipra_media::RgbaImage>,
    control: &ExportControl,
    mut written: Written,
) -> Result<Vec<(ExportExtra, PathBuf)>, ExportError> {
    std::fs::rename(tmp, out).map_err(MediaError::from)?;
    written.0 = vec![out.to_path_buf()];
    let cancelled = || control.is_cancelled();
    let saved = save_extras(out, extras, project, cover, &cancelled, &mut written);
    if cancelled() {
        return Err(ExportError::Cancelled);
    }
    written.keep();
    Ok(saved)
}

/// The files an export has made so far (#166): dropped before [`Written::keep`], it deletes
/// them, so a failed or cancelled export leaves the folder as it was.
struct Written(Vec<PathBuf>);

impl Written {
    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        for path in &self.0 {
            if let Err(e) = std::fs::remove_file(path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("can't delete {}: {e}", path.display());
            }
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

/// Saves the extras next to `out`, each on its own: one that cannot be made leaves the
/// video and the others as they are (mobile `ExportExtras`).
fn save_extras(
    out: &Path,
    extras: &BTreeSet<ExportExtra>,
    project: Option<&Project>,
    cover: Option<&clipra_media::RgbaImage>,
    cancelled: &dyn Fn() -> bool,
    written: &mut Written,
) -> Vec<(ExportExtra, PathBuf)> {
    let mut saved = Vec::new();
    for extra in extras {
        if cancelled() {
            break;
        }
        let plain = out.with_extension(extra.extension());
        let folder = plain.parent().unwrap_or_else(|| Path::new(""));
        let name = plain
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let path = free_path(folder, &name, Path::exists);
        let result: Result<bool, String> = match extra {
            ExportExtra::Captions => match project {
                Some(p) => std::fs::write(&path, Srt::write(&Srt::cues(p)))
                    .map(|_| true)
                    .map_err(|e| e.to_string()),
                None => Ok(false),
            },
            ExportExtra::Project => match project {
                Some(p) => std::fs::write(&path, Otio::write(p))
                    .map(|_| true)
                    .map_err(|e| e.to_string()),
                None => Ok(false),
            },
            ExportExtra::Audio => clipra_media::copy_sound(out, &path).map_err(|e| e.to_string()),
            ExportExtra::Cover => match cover {
                Some(image) => write_cover(&path, image).map(|_| true),
                None => Ok(false),
            },
        };
        match result {
            Ok(true) => {
                written.0.push(path.clone());
                saved.push((*extra, path));
            }
            Ok(false) => {}
            Err(e) => {
                log::warn!("export extra {extra:?}: {e}");
                if let Err(e) = std::fs::remove_file(&path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!("can't delete {}: {e}", path.display());
                }
            }
        }
    }
    saved
}

fn write_cover(path: &Path, image: &clipra_media::RgbaImage) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    encode_jpeg(file, image, 92).map_err(|e| e.to_string())
}

/// The clips of `project` that the export leaves out, as their file isn't there: what the Export
/// screen asks about ("Some media is missing").
fn left_out(project: &Project) -> Vec<LeftOutClip> {
    LeftOut::clips(project, |asset| !DesktopResolver::is_missing(asset))
}

/// Fails when the file of a clip went away while the export got ready (#449), and names the first
/// one in the project. `before` is what was left out when the export started: the user agreed to
/// that, or an agent's export would have refused it.
fn nothing_went_away(project: &Project, before: &[LeftOutClip]) -> Result<(), ExportError> {
    let gone = left_out(project)
        .into_iter()
        .find(|clip| !before.iter().any(|b| b.media_id == clip.media_id));
    let Some(gone) = gone else {
        return Ok(());
    };
    let asset = project.asset(&gone.media_id);
    let file = asset.and_then(|a| uri_path(&a.uri)).unwrap_or_default();
    let error = "the file is missing".to_string();
    Err(match gone.r#type {
        ClipType::Photo => ExportError::Photo { file, error },
        _ => ExportError::Clip { file, error },
    })
}

/// What [`export_project`] needs besides the project: the GPU, the caches, and the background
/// work it finishes first (the sound, the stabilization analysis).
pub struct ExportServices<'a> {
    pub gpu: &'a Arc<SharedDevice>,
    pub hw: Option<&'a Arc<HwDevice>>,
    pub importer: &'a Arc<FrameImporter>,
    pub cache: &'a MediaCache,
    /// The imported LUTs' folder.
    pub luts: &'a Path,
    pub voices: &'a VoiceCleaner,
    pub analyzer: &'a SoundAnalyzer,
    /// The window's stabilizer, so a media the editor is analysing is not analysed twice.
    pub stabilizer: &'a Stabilizer,
}

impl<'a> ExportServices<'a> {
    /// What a sound file needs of them (#326).
    fn sound(&self) -> SoundServices<'a> {
        SoundServices {
            cache: self.cache,
            luts: self.luts,
            voices: self.voices,
            analyzer: self.analyzer,
        }
    }
}

/// Exports `project` with `settings` into `out`, from the original media: the camera motion of
/// stabilized clips (#156), the cleaned voices, the speech for ducking and the loudness of
/// normalized clips are made first where the background work has not finished (#37 to #40),
/// then every frame is rendered at the output size. A project that is only sound goes to
/// [`export_sound`]. The Export screen and AI agents (`clipra --mcp`) export through this.
pub fn export_project(
    services: &ExportServices<'_>,
    project: &Arc<Project>,
    settings: &ExportSettings,
    out: PathBuf,
    control: &ExportControl,
    progress: &mut dyn FnMut(ExportProgress),
) -> Result<ExportResult, ExportError> {
    if project.is_sound_only() {
        return export_sound(&services.sound(), project, settings, out, control, progress);
    }
    if is_original(project, &out) {
        return Err(ExportError::ReplacesOriginal);
    }
    let resolver = DesktopResolver::new(services.cache.clone(), services.luts, Purpose::Export);
    let drawn = settings.drawn(project);
    let before = left_out(&drawn);
    // The timeline reads the camera motion from the cache only: a stabilized clip whose media
    // is not analysed yet would be drawn unsteadied (#156).
    services
        .stabilizer
        .prepare_all(&drawn, &|| control.stop_check());
    let drawn = crate::sound_prep::prepare(
        &drawn,
        services.voices,
        services.analyzer,
        services.cache,
        &|| control.stop_check(),
    )?;
    if control.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let size = settings.output_size(project);
    let fps = settings.frame_rate.fps();
    let timeline = ProjectRender::timeline_with(&drawn, &resolver, size.width, size.height, fps);
    // Not before the timeline is made: it is what leaves a clip out, so a file that went away in
    // between would be missed.
    nothing_went_away(&drawn, &before)?;
    let request = ExportRequest {
        timeline: Arc::new(timeline),
        codec: settings.codec,
        bitrate: settings.video_bitrate() as i64,
        fps,
        out,
        extras: settings.saved_extras(project),
        project: Some(project.clone()),
        cover_us: settings.cover_us,
    };
    let mut compositor = TimelineCompositor::new(size.width.max(size.height) as u32);
    export(
        services.gpu,
        services.hw,
        services.importer,
        &mut compositor,
        &request,
        control,
        progress,
    )
}

/// "lisbon-weekend.mp4": the project name as a plain file name (mobile `ExportManager.fileName`)
/// with `extension` ([`ExportSettings::extension`]).
pub fn file_name(project_name: &str, extension: &str) -> String {
    // "ł" has no decomposition, so it is mapped by hand.
    let latin = project_name.replace('ł', "l").replace('Ł', "L");
    let plain: String = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&latin)
        .chars()
        .filter(|c| !is_combining_mark(*c))
        .collect();
    let mut slug = String::new();
    for c in plain.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    let stem = if slug.is_empty() { "clipra" } else { &slug };
    format!("{stem}.{extension}")
}

/// The combining marks NFD leaves after a letter (Kotlin's `\p{M}` for the scripts a file name
/// keeps; any other mark is not `[a-z0-9]` and becomes a hyphen anyway).
fn is_combining_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}')
}

/// `name` in `folder`, numbered when `taken` says a file of that name is there already:
/// "lisbon-weekend.mp4", then "lisbon-weekend (1).mp4" (as MediaStore names them on mobile).
pub fn free_path(folder: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let first = folder.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|path| !taken(path))
        .unwrap_or(first)
}

/// `out`, numbered when it or one of `extras`' plain names next to it is taken: as
/// [`free_path`], but a name is free only when the export and every extra are (#158, so an export
/// never overwrites an extra by numbering only the video).
pub fn free_export_path(
    out: PathBuf,
    extras: &BTreeSet<ExportExtra>,
    taken: impl Fn(&Path) -> bool,
) -> PathBuf {
    let is_free = |path: &Path| {
        !taken(path)
            && extras
                .iter()
                .all(|e| !taken(&path.with_extension(e.extension())))
    };
    if is_free(&out) {
        return out;
    }
    let folder = out.parent().unwrap_or_else(|| Path::new(""));
    let part = |part: Option<&std::ffi::OsStr>| {
        part.map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let (stem, extension) = (part(out.file_stem()), part(out.extension()));
    (1..)
        .map(|n| folder.join(format!("{stem} ({n}).{extension}")))
        .find(|path| is_free(path))
        .unwrap_or(out)
}

/// The extensions of the video files, and of the sound files, an export's own takes the place of.
const VIDEO_FILES: [&str; 6] = ["mp4", "mov", "m4v", "mkv", "webm", "avi"];
const SOUND_FILES: [&str; 7] = ["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus"];

/// `path` as the file an export writes, an "mp4" or a sound's "wav" (`extension`): added when
/// there is none, and put in place of another video container's. For a sound (#326) also in place
/// of another sound file's; a video named "song.mp3" keeps that before its own.
pub fn with_file_type(path: PathBuf, extension: &str) -> PathBuf {
    let sound = SOUND_FILES.contains(&extension);
    let named = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match named.as_deref() {
        Some(named) if named == extension => path,
        Some(named)
            if !VIDEO_FILES.contains(&named) && !(sound && SOUND_FILES.contains(&named)) =>
        {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(".");
            name.push(extension);
            path.with_file_name(name)
        }
        _ => path.with_extension(extension),
    }
}

/// `picked` as the Save dialog returned it, with the export's `extension`, made free the same way
/// a default name is only when [`with_file_type`] changed it: the dialog asked about `picked`
/// exactly, not about the name it would be turned into, so a `picked` that stays unchanged is
/// used as it is, even when it is taken (#158).
pub fn picked_path(
    picked: PathBuf,
    extension: &str,
    extras: &BTreeSet<ExportExtra>,
    taken: impl Fn(&Path) -> bool,
) -> PathBuf {
    let named = with_file_type(picked.clone(), extension);
    if named == picked {
        named
    } else {
        free_export_path(named, extras, taken)
    }
}

/// Whether `out` is one of `project`'s own originals, compared after `canonicalize` so a
/// relative path or one reached through a symlink still matches (#158); `false` when nothing is
/// at `out` yet.
pub fn is_original(project: &Project, out: &Path) -> bool {
    let Ok(out) = std::fs::canonicalize(out) else {
        return false;
    };
    project
        .media
        .iter()
        .filter_map(DesktopResolver::original)
        .any(|original| std::fs::canonicalize(original).is_ok_and(|p| p == out))
}

#[cfg(test)]
#[path = "../tests/common/unreadable.rs"]
mod unreadable;

#[cfg(test)]
mod tests {
    use super::unreadable::unreadable_from_1s;
    use super::*;
    use crate::source::{Kept, Playback};
    use clipra_model::{MediaAsset, MediaKind};

    /// `certain` opens the clip again only once its source has failed short of the frame due, and
    /// gives the second one's error when that fails too or doesn't open (#423).
    #[test]
    fn a_source_that_fails_short_of_the_frame_due_is_opened_again() {
        const DUE_US: i64 = 1_500_000;
        let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
            Ok(gpu) => Arc::new(gpu),
            Err(e) => return eprintln!("no GPU to test on: {e}"),
        };
        let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
        let dir = std::env::temp_dir().join(format!("clipra-certain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/frame-numbers.mp4");
        let broken = unreadable_from_1s(&dir, "frame-numbers-fragments.mp4");
        let open = |path: &Path| {
            VideoSource::open(path.into(), DUE_US, gpu.clone(), None, importer.clone())
        };

        // Certain: not opened again.
        let source = certain(open(&good).unwrap(), DUE_US, || panic!("opened again")).unwrap();
        drop(source);

        // Nor once the source has failed further on: read back to front from 2.5 s, it hands on
        // the pictures from 2 s and then fails in the second before them.
        let source = VideoSource::open_as(
            broken.clone(),
            Playback::Backwards(Kept::for_frame(160)),
            2_500_000,
            gpu.clone(),
            None,
            importer.clone(),
        )
        .unwrap();
        let since = Instant::now();
        while source.error().is_none() {
            assert!(since.elapsed() < FRAME_WAIT, "it never failed");
            std::thread::sleep(Duration::from_millis(1));
        }
        let source = certain(source, 2_500_000, || panic!("opened again")).unwrap();
        drop(source);

        // Failed: the good file stands in for the software decoder's source.
        let source = certain(open(&broken).unwrap(), DUE_US, || open(&good)).unwrap();
        let shown = source.frame_at(DUE_US).and_then(|f| f.pts_us);
        assert!(
            shown.is_some_and(|pts| (DUE_US - 16_667..=DUE_US).contains(&pts)),
            "{shown:?}"
        );
        drop(source);

        for second in [broken.clone(), dir.join("gone.mp4")] {
            let result = certain(open(&broken).unwrap(), DUE_US, || open(&second));
            let error = result.err().expect("no frame to be certain of");
            let why = if second == broken {
                "Cannot allocate memory"
            } else {
                "No such file"
            };
            assert!(error.contains(why), "{}: {error}", second.display());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn written_deletes_what_it_holds_unless_kept() {
        let dir = std::env::temp_dir().join(format!("clipra-written-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        let missing = dir.join("missing");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();

        // Dropped without `keep()`: both files go, and the missing one is no panic.
        drop(Written(vec![a.clone(), b.clone(), missing]));
        assert!(!a.exists());
        assert!(!b.exists());

        // Kept: both stay.
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        Written(vec![a.clone(), b.clone()]).keep();
        assert!(a.exists());
        assert!(b.exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// T1: a picked name is numbered when the dialog changed it (#158); the dialog's own `.mp4`
    /// answer is used as it is even when it is taken.
    #[test]
    fn a_renamed_pick_is_made_free() {
        let folder = Path::new("videos");
        let taken = [folder.join("trip.mp4")];
        let is_taken = |p: &Path| taken.iter().any(|t| t == p);
        let no_extras = BTreeSet::new();
        assert_eq!(
            picked_path(folder.join("trip"), "mp4", &no_extras, is_taken),
            folder.join("trip (1).mp4")
        );
        assert_eq!(
            picked_path(folder.join("trip.mov"), "mp4", &no_extras, is_taken),
            folder.join("trip (1).mp4")
        );
        assert_eq!(
            picked_path(folder.join("trip.mp4"), "mp4", &no_extras, is_taken),
            folder.join("trip.mp4")
        );
        assert_eq!(
            picked_path(folder.join("trip"), "mp4", &no_extras, |_| false),
            folder.join("trip.mp4")
        );
        assert_eq!(
            picked_path(folder.join("trip v1.2"), "mp4", &no_extras, |_| false),
            folder.join("trip v1.2.mp4")
        );
    }

    /// T2: a renamed pick is also made free when it is an extra's name that is taken, not the
    /// video's own.
    #[test]
    fn a_renamed_pick_counts_a_taken_extra_too() {
        let folder = Path::new("videos");
        let taken = [folder.join("trip.srt")];
        let is_taken = |p: &Path| taken.iter().any(|t| t == p);
        let captions = [ExportExtra::Captions].into_iter().collect();
        assert_eq!(
            picked_path(folder.join("trip"), "mp4", &captions, is_taken),
            folder.join("trip (1).mp4")
        );
        assert_eq!(
            picked_path(folder.join("trip.mp4"), "mp4", &captions, is_taken),
            folder.join("trip.mp4")
        );
    }

    /// T3: a default name is free only when the video and every extra it would save are.
    #[test]
    fn a_default_name_counts_its_extras_too() {
        let folder = Path::new("videos");
        let out = folder.join("day-one.mp4");
        let cover = [ExportExtra::Cover].into_iter().collect();
        let captions = [ExportExtra::Captions].into_iter().collect();
        let no_extras = BTreeSet::new();

        let jpg_taken = [folder.join("day-one.jpg")];
        let jpg_is_taken = |p: &Path| jpg_taken.iter().any(|t| t == p);
        assert_eq!(
            free_export_path(out.clone(), &cover, jpg_is_taken),
            folder.join("day-one (1).mp4")
        );
        assert_eq!(
            free_export_path(out.clone(), &no_extras, jpg_is_taken),
            folder.join("day-one.mp4")
        );

        let srt_taken = [folder.join("day-one.srt"), folder.join("day-one (1).srt")];
        let srt_is_taken = |p: &Path| srt_taken.iter().any(|t| t == p);
        assert_eq!(
            free_export_path(out.clone(), &captions, srt_is_taken),
            folder.join("day-one (2).mp4")
        );

        let mp4_taken = [folder.join("day-one.mp4")];
        let mp4_is_taken = |p: &Path| mp4_taken.iter().any(|t| t == p);
        assert_eq!(
            free_export_path(out.clone(), &captions, mp4_is_taken),
            folder.join("day-one (1).mp4")
        );

        assert_eq!(
            free_export_path(out, &captions, |_| false),
            folder.join("day-one.mp4")
        );
    }

    /// A sound's names (#326): the extension takes the place of a video's or a sound's, and a
    /// default or changed name is free only when the project's `.otio` is as well.
    #[test]
    fn a_sound_is_named_wav() {
        let folder = Path::new("videos");
        let free = |_: &Path| false;
        let otio = [ExportExtra::Project].into_iter().collect();
        let picked = |name: &str, taken: &dyn Fn(&Path) -> bool| {
            picked_path(folder.join(name), "wav", &otio, taken)
        };
        for (name, file) in [
            ("trip", "trip.wav"),
            ("trip.mp4", "trip.wav"),
            ("trip.mp3", "trip.wav"),
            ("trip v1.2", "trip v1.2.wav"),
            ("trip.wav", "trip.wav"),
            ("trip.WAV", "trip.WAV"),
        ] {
            assert_eq!(picked(name, &free), folder.join(file), "{name}");
        }
        assert_eq!(file_name("Lisbon weekend", "wav"), "lisbon-weekend.wav");

        let wav_taken = |p: &Path| p == folder.join("trip.wav");
        let otio_taken = |p: &Path| p == folder.join("trip.otio");
        let numbered = folder.join("trip (1).wav");
        assert_eq!(picked("trip", &wav_taken), numbered);
        assert_eq!(picked("trip", &otio_taken), numbered);
        // The dialog asked about this very name.
        assert_eq!(picked("trip.wav", &wav_taken), folder.join("trip.wav"));
        // A default name.
        let default = folder.join("trip.wav");
        for taken in [&wav_taken as &dyn Fn(&Path) -> bool, &otio_taken] {
            assert_eq!(free_export_path(default.clone(), &otio, taken), numbered);
        }
        // A video named after a song keeps the name, as before.
        assert_eq!(
            with_file_type(folder.join("song.mp3"), "mp4"),
            folder.join("song.mp3.mp4")
        );
    }

    /// T4: an output is one of the project's originals when it canonicalizes to the same file,
    /// however it is spelled; never for a file the project doesn't list, or for nothing at all.
    #[test]
    fn originals_are_matched_after_canonicalize() {
        let dir = std::env::temp_dir().join(format!("clipra-is-original-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let clip = dir.join("clip.mp4");
        let other = dir.join("other.mp4");
        std::fs::write(&clip, b"v").unwrap();
        std::fs::write(&other, b"v").unwrap();
        let asset = MediaAsset::new("m", crate::import::file_uri(&clip), MediaKind::Video);
        let project = Project {
            media: vec![asset],
            ..Project::new("p", "P")
        };

        assert!(is_original(&project, &clip));
        assert!(is_original(
            &project,
            &dir.join("sub").join("..").join("clip.mp4")
        ));
        assert!(!is_original(&project, &other));
        assert!(!is_original(&project, &dir.join("gone.mp4")));

        std::fs::remove_dir_all(&dir).ok();
    }
}
