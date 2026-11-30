//! The export's background work: the export itself on its own thread, the still frames the
//! export screens show (the cover and the filmstrip), and what a failed export tells the user.
//! Results come back to the UI thread through [`post`].

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_engine::TimelineCompositor;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, ExportResult, export};
use clipra_engine::frame_builder::{video_clips_at, video_time_us};
use clipra_engine::jobs::Priority;
use clipra_engine::player::{Compositor, FrameRequest};
use clipra_engine::proxy::ProxyMode;
use clipra_engine::render::project_render::ProjectRender;
use clipra_engine::render::timeline::{RenderClip, RenderSource, RenderTimeline};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::source::{GpuFrameRef, VideoSource};
use clipra_engine::{FrameImporter, read_rgba};
use clipra_gpu::{SharedDevice, wgpu};
use clipra_media::{HwDevice, MediaError};
use clipra_model::export::ExportSettings;
use clipra_model::{Project, Size};

use crate::app::{Ui, post};

/// Progress reaches the screen at most this often.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// How long a still waits for a clip's frame before it is drawn without it.
const STILL_WAIT: Duration = Duration::from_secs(5);

/// Why an export didn't finish (mobile `ExportFailure`), as the progress screen says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No encoder here takes the format.
    Unsupported,
    /// A clip's file can't be read any more.
    MissingMedia,
    /// The disk is full.
    Storage,
    Other,
}

/// What failed `error` was; `None` for a cancelled export, which is no failure.
pub fn failure_of(error: &ExportError) -> Option<Failure> {
    /// `AVERROR(ENOSPC)` and `AVERROR(ENOENT)`: FFmpeg's codes are negated errno values.
    const NO_SPACE: i32 = -28;
    const NOT_FOUND: i32 = -2;
    Some(match error {
        ExportError::Cancelled => return None,
        ExportError::Media(MediaError::Unsupported(_)) => Failure::Unsupported,
        // The engine's own file work: the folder, the rename, the extras.
        ExportError::Media(MediaError::Io(e)) => match e.kind() {
            std::io::ErrorKind::StorageFull => Failure::Storage,
            _ => Failure::Other,
        },
        // FFmpeg: a clip's file that is gone, or a full disk while writing.
        ExportError::Media(MediaError::Ffmpeg { code, .. }) => match *code {
            NO_SPACE => Failure::Storage,
            NOT_FOUND => Failure::MissingMedia,
            _ => Failure::Other,
        },
        ExportError::Media(MediaError::Eof) | ExportError::Gpu(_) => Failure::Other,
    })
}

/// The file the engine writes into until the video is complete (`export::partial_path`).
pub fn partial_path(out: &std::path::Path) -> PathBuf {
    let mut name = out
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    out.with_file_name(name)
}

/// Starts exporting `project` with `settings` into `out` on its own thread, from the original
/// media. Progress goes to `progressed` (frames done, frames in all) and the end to `finished`,
/// both on the UI thread.
pub fn start(
    ui: &Rc<Ui>,
    project: Arc<Project>,
    settings: ExportSettings,
    out: PathBuf,
    control: Arc<ExportControl>,
    progressed: fn(&Rc<Ui>, u64, u64),
    finished: fn(&Rc<Ui>, Result<ExportResult, ExportError>),
) -> std::io::Result<JoinHandle<()>> {
    let ctx = &ui.ctx;
    let (gpu, hw, importer) = (ctx.gpu.clone(), ctx.hw.clone(), ctx.importer.clone());
    let resolver = DesktopResolver::new(ctx.cache.clone(), ctx.dirs.luts(), Purpose::Export);
    let (cache, voices, analyzer) = (ctx.cache.clone(), ctx.voices.clone(), ctx.analyzer.clone());
    std::thread::Builder::new()
        .name("export".into())
        .spawn(move || {
            // Cleaned voices, speech for ducking, and loudness measured on what plays (#37 to
            // #40), made now where the background work has not finished.
            let drawn = clipra_engine::sound_prep::prepare(
                &settings.drawn(&project),
                &voices,
                &analyzer,
                &cache,
                &|| control.is_cancelled(),
            );
            let size = settings.output_size(&project);
            let fps = settings.frame_rate.fps();
            let timeline =
                ProjectRender::timeline_with(&drawn, &resolver, size.width, size.height, fps);
            let request = ExportRequest {
                timeline: Arc::new(timeline),
                codec: settings.codec,
                bitrate: settings.video_bitrate() as i64,
                fps,
                out,
                extras: settings.saved_extras(&project),
                project: Some(project.clone()),
                cover_us: settings.cover_us,
            };
            let mut compositor = TimelineCompositor::new(size.width.max(size.height) as u32);
            let mut last: Option<Instant> = None;
            let result = export(
                &gpu,
                hw.as_ref(),
                &importer,
                &mut compositor,
                &request,
                &control,
                &mut |p| {
                    if last.is_none_or(|l| l.elapsed() >= PROGRESS_EVERY) {
                        last = Some(Instant::now());
                        let (done, total) = (p.frames_done, p.frames_total);
                        post(move |ui| progressed(ui, done, total));
                    }
                },
            );
            drop(compositor);
            post(move |ui| finished(ui, result));
        })
}

/// The size of a still of `output` with its long side `side`, even (mobile
/// `ExportViewModel.frame`).
pub fn still_size(output: Size, side: u32) -> (u32, u32) {
    let scale = side as f64 / output.width.max(output.height).max(1) as f64;
    let even = |v: i32| (((v as f64 * scale / 2.0).round() as u32) * 2).max(2);
    (even(output.width), even(output.height))
}

/// Draws `project` at each of `times` in the background, its long side `side`, from the proxies
/// where there are some (as the preview), and hands each frame to `each` on the UI thread as soon
/// as it is drawn: its index, its size and its RGBA pixels. A clip whose frame doesn't come is
/// left out of its still. `false` when a job of that key is waiting already.
pub fn stills(
    ui: &Rc<Ui>,
    key: String,
    project: Project,
    times: Vec<i64>,
    side: u32,
    each: impl Fn(&Rc<Ui>, usize, (u32, u32), Vec<u8>) + Send + Sync + 'static,
) -> bool {
    let ctx = &ui.ctx;
    let (gpu, hw, importer) = (ctx.gpu.clone(), ctx.hw.clone(), ctx.importer.clone());
    let proxies = ctx.settings.borrow().proxies != ProxyMode::Off;
    let resolver = DesktopResolver::new(
        ctx.cache.clone(),
        ctx.dirs.luts(),
        Purpose::Preview { proxies },
    );
    let each = Arc::new(each);
    ctx.jobs.add(key, Priority::Visible, move || {
        let size = still_size(project.format.output_size(), side);
        let timeline = ProjectRender::timeline_with(
            &project,
            &resolver,
            size.0 as i32,
            size.1 as i32,
            project.format.frame_rate.fps(),
        );
        draw_stills(
            &gpu,
            hw.as_ref(),
            &importer,
            &timeline,
            &times,
            |i, pixels| {
                let each = each.clone();
                post(move |ui| each(ui, i, size, pixels));
            },
        );
    })
}

/// Draws `timeline` at each of `times` (each clamped into it) and hands the RGBA pixels to `each`.
fn draw_stills(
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
        label: Some("export still"),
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
            if let RenderSource::Video { path, .. } = &clip.source
                && let Some(time) = video_time_us(clip, timeline.frame_rate, t)
            {
                // As the preview plays it: a reversed clip from its reversed copy once made.
                let path = clip.reversed_video_path.as_ref().unwrap_or(path);
                match VideoSource::open(
                    path.clone(),
                    time,
                    gpu.clone(),
                    hw.cloned(),
                    importer.clone(),
                ) {
                    Ok(source) => sources.push((clip, time, source)),
                    Err(e) => log::warn!("no still of {}: {e}", path.display()),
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

    #[test]
    fn failures_say_what_went_wrong() {
        let unsupported = ExportError::Media(MediaError::Unsupported("no encoder".into()));
        assert_eq!(failure_of(&unsupported), Some(Failure::Unsupported));
        let full = ExportError::Media(MediaError::Io(std::io::Error::from(
            std::io::ErrorKind::StorageFull,
        )));
        assert_eq!(failure_of(&full), Some(Failure::Storage));
        let full = ExportError::Media(MediaError::Ffmpeg {
            context: "write",
            code: -28,
            message: "No space left on device".into(),
        });
        assert_eq!(failure_of(&full), Some(Failure::Storage));
        let gone = ExportError::Media(MediaError::Ffmpeg {
            context: "open the input",
            code: -2,
            message: "No such file or directory".into(),
        });
        assert_eq!(failure_of(&gone), Some(Failure::MissingMedia));
        let folder = ExportError::Media(MediaError::Io(std::io::Error::from(
            std::io::ErrorKind::NotFound,
        )));
        assert_eq!(failure_of(&folder), Some(Failure::Other));
        assert_eq!(
            failure_of(&ExportError::Gpu("lost".into())),
            Some(Failure::Other)
        );
        assert_eq!(failure_of(&ExportError::Cancelled), None);
    }

    #[test]
    fn the_partial_file_sits_next_to_the_video() {
        let out = std::path::Path::new("videos").join("lisbon-weekend.mp4");
        assert_eq!(
            partial_path(&out),
            std::path::Path::new("videos").join("lisbon-weekend.mp4.part")
        );
    }
}
