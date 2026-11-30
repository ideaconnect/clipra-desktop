//! The runs that need a window: the app's start, and the timeline spike. They start the
//! `clipra` program on the Wayland display in `WAYLAND_DISPLAY` (the runner starts a headless
//! compositor for them when there is none) with its folders in the bench's work folder, so the
//! user's own projects and settings are never read or changed.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clipra_engine::library::Library;
use clipra_engine::settings::Settings;
use clipra_model::{FrameRate, Resolution};
use clipra_platform::AppDirs;

use crate::measure::{self, Measurement};
use crate::media;

/// What the app prints when `CLIPRA_REPORT_FIRST_FRAME` is set and its first frame is drawn.
const FIRST_FRAME: &str = "clipra: first frame";

/// The app's folders under `root`, as `clipra` finds them with the XDG variables of
/// [`app_command`].
fn app_dirs(root: &Path) -> AppDirs {
    AppDirs {
        data: root.join("data/clipra"),
        cache: root.join("cache/clipra"),
        videos: root.join("videos/Clipra"),
    }
}

/// `clipra` with its folders, settings and shader cache under `root`.
fn app_command(clipra: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(clipra);
    cmd.env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_VIDEOS_DIR", root.join("videos"))
        .env("MESA_SHADER_CACHE_DIR", root.join("shader-cache"))
        .env("RUST_LOG", "warn");
    cmd
}

/// A fresh app folder: onboarding seen, the support question answered, and a few projects on
/// Home.
fn prepare_app(root: &Path, media_dir: &Path) -> Result<()> {
    if root.exists() {
        std::fs::remove_dir_all(root).with_context(|| format!("clear {}", root.display()))?;
    }
    let dirs = app_dirs(root);
    dirs.create().context("create the app's folders")?;
    let settings = Settings {
        onboarded: true,
        support_answered: true,
        ..Settings::default()
    };
    settings.save(&dirs.settings_file())?;
    let library = Library::new(dirs);
    let uhd: Vec<PathBuf> = media::UHD30
        .iter()
        .map(|s| media::file(media_dir, s.name))
        .collect::<Result<_>>()?;
    let fhd: Vec<PathBuf> = media::FHD60
        .iter()
        .map(|s| media::file(media_dir, s.name))
        .collect::<Result<_>>()?;
    let projects = [
        media::layered(
            "4k30",
            Resolution::Uhd,
            FrameRate::Fps30,
            &uhd,
            true,
            42_000_000,
        )?,
        media::layered(
            "1080p30",
            Resolution::Fhd,
            FrameRate::Fps30,
            &uhd,
            true,
            42_000_000,
        )?,
        media::layered(
            "1080p60",
            Resolution::Fhd,
            FrameRate::Fps60,
            &fhd,
            false,
            14_000_000,
        )?,
    ];
    for project in &projects {
        library.save(project)?;
    }
    Ok(())
}

/// The larger of two optional peaks.
fn higher(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Kills `child` when dropped, so that a failed run leaves no app behind.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// One start: from starting `clipra` until its first frame is drawn, and its peak memory a
/// second after, with Home's thumbnails made.
fn start_once(clipra: &Path, root: &Path) -> Result<(Duration, Option<f64>)> {
    let started = Instant::now();
    let mut child = app_command(clipra, root)
        .env("CLIPRA_REPORT_FIRST_FRAME", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("start {}", clipra.display()))?;
    let stdout = child.stdout.take().context("the app's output")?;
    let child = Running(child);
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if line.trim() == FIRST_FRAME {
                tx.send(Instant::now()).ok();
            }
        }
    });
    let shown = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(at) => at - started,
        Err(RecvTimeoutError::Timeout) => bail!("the app showed no frame in 30 s"),
        Err(RecvTimeoutError::Disconnected) => bail!("the app ended without showing a frame"),
    };
    std::thread::sleep(Duration::from_secs(1));
    let peak = measure::peak_mb_of(child.0.id());
    drop(child);
    Ok((shown, peak))
}

/// The start to Home: the first start (empty shader cache), then `runs` more, of which the
/// median is the measurement.
pub fn start(
    clipra: &Path,
    work: &Path,
    media_dir: &Path,
    runs: usize,
) -> Result<Vec<Measurement>> {
    let root = work.join("app");
    prepare_app(&root, media_dir)?;
    let (first, _) = start_once(clipra, &root)?;
    let mut times = Vec::new();
    let mut peak: Option<f64> = None;
    for _ in 0..runs {
        let (t, p) = start_once(clipra, &root)?;
        times.push(t.as_secs_f64());
        peak = higher(peak, p);
    }
    let median = measure::median(&times);
    let mut start = Measurement::new(
        "start",
        median,
        "s",
        format!(
            "median of {runs} starts with the shader cache warm (fastest {:.2} s, slowest {:.2} s); \
             3 projects on Home",
            measure::min(&times),
            measure::max(&times)
        ),
    );
    start.peak_mb = peak;
    let first = Measurement::new(
        "start-first",
        first.as_secs_f64(),
        "s",
        "the first start after install compiles the GPU programs into the driver's cache",
    );
    Ok(vec![start, first])
}

/// The timeline spike: 500 clips on 6 lanes, scrolled and zoomed every frame for 8 s; the
/// frame rate of each second after the first two.
pub fn timeline(clipra: &Path, work: &Path) -> Result<Measurement> {
    let root = work.join("app-timeline");
    std::fs::create_dir_all(&root)?;
    let mut child = app_command(clipra, &root)
        .arg("--timeline-spike")
        .env("RUST_LOG", "info")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("start {} --timeline-spike", clipra.display()))?;
    let stderr = child.stderr.take().context("the spike's log")?;
    let child = Running(child);
    let mut rates = Vec::new();
    let mut peak: Option<f64> = None;
    for line in BufReader::new(stderr).lines() {
        let Ok(line) = line else { break };
        // The high-water mark, read while the spike still runs.
        peak = higher(peak, measure::peak_mb_of(child.0.id()));
        // "timeline: 60.0 fps, 500 clips, 48 px/s"
        if let Some(rest) = line.split("timeline: ").nth(1)
            && let Some(fps) = rest
                .split(" fps")
                .next()
                .and_then(|f| f.parse::<f64>().ok())
        {
            rates.push(fps);
        }
    }
    drop(child);
    if rates.len() < 4 {
        bail!("the timeline spike reported {} seconds", rates.len());
    }
    let steady = &rates[2..];
    let mut m = Measurement::new(
        "timeline",
        measure::median(steady),
        "fps",
        format!(
            "median of {} seconds, slowest {:.1} fps (the M1 spike, not the editor's timeline)",
            steady.len(),
            measure::min(steady)
        ),
    );
    m.peak_mb = peak;
    Ok(m)
}
