//! The export's background work: the export itself on its own thread, the still frames the
//! export screens show (the cover and the filmstrip), and what a failed export tells the user.
//! Results come back to the UI thread through [`post`].

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_engine::export::{
    ExportControl, ExportError, ExportResult, ExportServices, export_project,
};
use clipra_engine::jobs::Priority;
use clipra_engine::proxy::ProxyMode;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::stills::draw_project_stills;
use clipra_media::MediaError;
use clipra_model::Project;
use clipra_model::export::ExportSettings;

use crate::app::{Ui, post};

/// Progress reaches the screen at most this often.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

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
    let (cache, voices, analyzer) = (ctx.cache.clone(), ctx.voices.clone(), ctx.analyzer.clone());
    let luts = ctx.dirs.luts();
    std::thread::Builder::new()
        .name("export".into())
        .spawn(move || {
            let services = ExportServices {
                gpu: &gpu,
                hw: hw.as_ref(),
                importer: &importer,
                cache: &cache,
                luts: &luts,
                voices: &voices,
                analyzer: &analyzer,
            };
            let mut last: Option<Instant> = None;
            let result = export_project(&services, &project, &settings, out, &control, &mut |p| {
                if last.is_none_or(|l| l.elapsed() >= PROGRESS_EVERY) {
                    last = Some(Instant::now());
                    let (done, total) = (p.frames_done, p.frames_total);
                    post(move |ui| progressed(ui, done, total));
                }
            });
            post(move |ui| finished(ui, result));
        })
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
        draw_project_stills(
            &gpu,
            hw.as_ref(),
            &importer,
            &resolver,
            &project,
            &times,
            side,
            |i, size, pixels| {
                let each = each.clone();
                post(move |ui| each(ui, i, size, pixels));
            },
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
