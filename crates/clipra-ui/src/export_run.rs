//! The export's background work: the export itself on its own thread, the still frames the
//! export screens show (the cover and the filmstrip), and what a failed export tells the user.
//! Results come back to the UI thread through [`post`].

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No encoder here takes the format.
    Unsupported,
    /// The files of a project that is only sound are missing (#326).
    MissingMedia,
    /// The disk is full.
    Storage,
    /// The output picked is one of the project's own originals.
    ReplacesOriginal,
    /// A clip's video or sound can't be read to where the clip needs it: the file's name (#423,
    /// #432).
    Clip(String),
    /// A photo that the video needs can't be read: the file's name (#444).
    Photo(String),
    Other,
}

/// What failed `error` was; `None` for a cancelled export, which is no failure.
pub fn failure_of(error: &ExportError) -> Option<Failure> {
    /// `AVERROR(ENOSPC)`: FFmpeg's codes are negated errno values.
    const NO_SPACE: i32 = -28;
    let name = |file: &Path| {
        file.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Some(match error {
        ExportError::Cancelled => return None,
        ExportError::ReplacesOriginal => Failure::ReplacesOriginal,
        ExportError::MissingMedia => Failure::MissingMedia,
        ExportError::Clip { file, .. } => Failure::Clip(name(file)),
        ExportError::Photo { file, .. } => Failure::Photo(name(file)),
        ExportError::Media(MediaError::Unsupported(_)) => Failure::Unsupported,
        // The engine's own file work: the folder, the rename, the extras.
        ExportError::Media(MediaError::Io(e)) => match e.kind() {
            std::io::ErrorKind::StorageFull => Failure::Storage,
            _ => Failure::Other,
        },
        // FFmpeg: a full disk while writing.
        ExportError::Media(MediaError::Ffmpeg { code, .. }) => match *code {
            NO_SPACE => Failure::Storage,
            _ => Failure::Other,
        },
        ExportError::Media(MediaError::Eof | MediaError::Damaged)
        | ExportError::Gpu(_)
        | ExportError::Panicked(_) => Failure::Other,
    })
}

/// How an export run ended, as the Export screen shows it (#166, mobile `ExportManager`).
#[derive(Debug)]
pub enum Ended {
    Saved(ExportResult),
    Failed(Failure),
    /// Nothing is kept, whatever step the export was in.
    Cancelled,
}

/// The end of a run; `cancelled`: Cancel (or Stop export) was pressed for it. A cancelled run
/// keeps nothing: a video and extras that the engine finished after its last look at the cancel
/// are deleted here (a delete that fails for another reason than a missing file is logged), and
/// a failure after the cancel is no failure (mobile `aStepThatMissesTheCancelSavesNothing`,
/// `aStepThatFailsAfterTheCancelIsNoFailure`).
pub fn ended(cancelled: bool, result: Result<ExportResult, ExportError>) -> Ended {
    match (cancelled, result) {
        (true, Ok(done)) => {
            let paths = std::iter::once(&done.path).chain(done.extras.iter().map(|(_, p)| p));
            for path in paths {
                if let Err(e) = std::fs::remove_file(path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!("can't delete {} of a cancelled export: {e}", path.display());
                }
            }
            Ended::Cancelled
        }
        (true, Err(_)) | (false, Err(ExportError::Cancelled)) => Ended::Cancelled,
        (false, Ok(done)) => Ended::Saved(done),
        (false, Err(e)) => {
            log::warn!("export failed: {e}");
            Ended::Failed(failure_of(&e).unwrap_or(Failure::Other))
        }
    }
}

/// What `export` answers, or [`ExportError::Panicked`] when it panics: the run has to end with
/// a result, or no other export can start (#388).
fn caught(
    export: impl FnOnce() -> Result<ExportResult, ExportError>,
) -> Result<ExportResult, ExportError> {
    // Unwind safety is asserted for the progress callback, which borrows the run's throttle
    // mutably: nothing reads it after a panic.
    catch_unwind(AssertUnwindSafe(export)).unwrap_or_else(|panic| {
        let why = panic
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        Err(ExportError::Panicked(why))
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
    let stabilizer = ctx.stabilizer.clone();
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
                stabilizer: &stabilizer,
            };
            let mut last: Option<Instant> = None;
            let result = caught(|| {
                export_project(&services, &project, &settings, out, &control, &mut |p| {
                    if last.is_none_or(|l| l.elapsed() >= PROGRESS_EVERY) {
                        last = Some(Instant::now());
                        let (done, total) = (p.frames_done, p.frames_total);
                        post(move |ui| progressed(ui, done, total));
                    }
                })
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
    use clipra_model::export::ExportExtra;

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
        // No file of a project that is only sound is there (#326).
        assert_eq!(
            failure_of(&ExportError::MissingMedia),
            Some(Failure::MissingMedia)
        );
        let folder = ExportError::Media(MediaError::Io(std::io::Error::from(
            std::io::ErrorKind::NotFound,
        )));
        assert_eq!(failure_of(&folder), Some(Failure::Other));
        assert_eq!(
            failure_of(&ExportError::Gpu("lost".into())),
            Some(Failure::Other)
        );
        assert_eq!(failure_of(&ExportError::Cancelled), None);
        assert_eq!(
            failure_of(&ExportError::ReplacesOriginal),
            Some(Failure::ReplacesOriginal)
        );
        // A clip's video that can't be read to where the clip needs it, by its name (#423).
        let clip = ExportError::Clip {
            file: PathBuf::from("videos").join("beach.mp4"),
            error: "Cannot allocate memory".into(),
        };
        assert_eq!(failure_of(&clip), Some(Failure::Clip("beach.mp4".into())));
        // A photo that a frame needs and that can't be read, by its name (#444).
        let photo = ExportError::Photo {
            file: PathBuf::from("photos").join("beach.heic"),
            error: "a photo of the wrong size".into(),
        };
        assert_eq!(
            failure_of(&photo),
            Some(Failure::Photo("beach.heic".into()))
        );
    }

    #[test]
    fn the_partial_file_sits_next_to_the_video() {
        let out = std::path::Path::new("videos").join("lisbon-weekend.mp4");
        assert_eq!(
            partial_path(&out),
            std::path::Path::new("videos").join("lisbon-weekend.mp4.part")
        );
    }

    /// A fresh folder under the system temp dir, for a test to write real files into.
    fn scratch_dir(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("clipra-export-run-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn storage_full() -> ExportError {
        ExportError::Media(MediaError::Io(std::io::Error::from(
            std::io::ErrorKind::StorageFull,
        )))
    }

    #[test]
    fn a_step_that_misses_the_cancel_saves_nothing() {
        let dir = scratch_dir("u1");
        let video = dir.join("video.mp4");
        let srt = dir.join("video.srt");
        let otio = dir.join("video.otio");
        std::fs::write(&video, b"v").unwrap();
        std::fs::write(&srt, b"s").unwrap();
        std::fs::write(&otio, b"o").unwrap();
        let done = ExportResult {
            path: video.clone(),
            frames: 30,
            encoder: "test",
            elapsed: Duration::from_secs(1),
            extras: vec![
                (ExportExtra::Captions, srt.clone()),
                (ExportExtra::Project, otio.clone()),
            ],
        };
        assert!(matches!(ended(true, Ok(done)), Ended::Cancelled));
        assert!(!video.exists());
        assert!(!srt.exists());
        assert!(!otio.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cancelled_run_deletes_the_extras_when_the_video_is_gone_already() {
        let dir = scratch_dir("u2");
        let video = dir.join("video.mp4"); // never made it to disk
        let srt = dir.join("video.srt");
        let otio = dir.join("video.otio");
        std::fs::write(&srt, b"s").unwrap();
        std::fs::write(&otio, b"o").unwrap();
        let done = ExportResult {
            path: video.clone(),
            frames: 30,
            encoder: "test",
            elapsed: Duration::from_secs(1),
            extras: vec![
                (ExportExtra::Captions, srt.clone()),
                (ExportExtra::Project, otio.clone()),
            ],
        };
        assert!(matches!(ended(true, Ok(done)), Ended::Cancelled));
        assert!(!srt.exists());
        assert!(!otio.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_step_that_fails_after_the_cancel_is_no_failure() {
        assert!(matches!(ended(true, Err(storage_full())), Ended::Cancelled));
        assert!(matches!(
            ended(false, Err(ExportError::Cancelled)),
            Ended::Cancelled
        ));
    }

    #[test]
    fn a_finished_export_keeps_its_files() {
        let dir = scratch_dir("u4");
        let video = dir.join("video.mp4");
        let srt = dir.join("video.srt");
        let otio = dir.join("video.otio");
        std::fs::write(&video, b"v").unwrap();
        std::fs::write(&srt, b"s").unwrap();
        std::fs::write(&otio, b"o").unwrap();
        let done = ExportResult {
            path: video.clone(),
            frames: 30,
            encoder: "test",
            elapsed: Duration::from_secs(1),
            extras: vec![
                (ExportExtra::Captions, srt.clone()),
                (ExportExtra::Project, otio.clone()),
            ],
        };
        match ended(false, Ok(done)) {
            Ended::Saved(saved) => {
                assert_eq!(saved.path, video);
                assert_eq!(
                    saved.extras,
                    vec![
                        (ExportExtra::Captions, srt.clone()),
                        (ExportExtra::Project, otio.clone()),
                    ]
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(video.exists());
        assert!(srt.exists());
        assert!(otio.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_step_that_fails_without_a_cancel_fails() {
        assert!(matches!(
            ended(false, Err(storage_full())),
            Ended::Failed(Failure::Storage)
        ));
    }

    /// A panic's text is a `&str` when it is a plain one, a `String` when it is formatted.
    #[test]
    fn an_export_that_panics_is_a_failed_one() {
        // Not known to the compiler, which would otherwise make a plain text of the second.
        let picture = std::hint::black_box(15);
        for (result, text) in [
            (caught(|| panic!("no picture")), "no picture"),
            (caught(|| panic!("no picture {picture}")), "no picture 15"),
        ] {
            let error = result.as_ref().unwrap_err().to_string();
            assert!(error.contains(text), "{error}");
            assert!(matches!(
                ended(false, result),
                Ended::Failed(Failure::Other)
            ));
        }
    }

    #[test]
    fn a_panic_after_the_cancel_is_no_failure() {
        let result = caught(|| panic!("no picture"));
        assert!(matches!(ended(true, result), Ended::Cancelled));
    }

    #[test]
    fn what_an_export_answers_comes_through() {
        let done = ExportResult {
            path: PathBuf::from("video.mp4"),
            frames: 30,
            encoder: "test",
            elapsed: Duration::from_secs(1),
            extras: Vec::new(),
        };
        let kept = caught(|| Ok(done)).unwrap();
        assert_eq!((kept.path, kept.frames), (PathBuf::from("video.mp4"), 30));
        assert!(matches!(
            caught(|| Err(storage_full())),
            Err(ExportError::Media(MediaError::Io(e))) if e.kind() == std::io::ErrorKind::StorageFull
        ));
    }
}
