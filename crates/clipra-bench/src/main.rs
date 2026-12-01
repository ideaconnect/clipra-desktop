//! Measures Clipra Desktop against the performance budgets of ADR 0006 (roadmap M10-budgets).
//!
//! ```text
//! clipra-bench run [--machine reference|minimum] [--only RUN,...] [--skip RUN,...]
//!                  [--display headless|existing] [--media DIR] [--models DIR] [--work DIR]
//!                  [--clipra FILE] [--json FILE]
//! clipra-bench media --out DIR [--speech FILE]
//! clipra-bench list
//! ```
//!
//! `run` starts every run in a process of its own and prints the results against the budgets of
//! the machine as a Markdown table (`docs/benchmarks.md` keeps them). The runs that need a
//! window (the start, the timeline) get a headless `kwin_wayland --virtual` or `sway` started
//! for them, or with `--display existing` the Wayland display in `WAYLAND_DISPLAY` (a locked or
//! hidden desktop draws no frames). `cargo xtask budgets` builds the
//! binaries against the release FFmpeg, makes the media and runs this here or on another
//! machine over ssh.

mod ai;
mod budgets;
mod exporting;
mod measure;
mod media;
mod playback;
mod runs;
mod window;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::budgets::{BUDGETS, Machine};
use crate::measure::Measurement;
use crate::runs::{Paths, RUNS, Run};

/// How long one run may take before it is stopped.
const RUN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    clipra_media::init_logging(false);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => run_all(Options::parse(&args[1..])),
        Some("scenario") => scenario(&args[1..]),
        Some("media") => make_media(&args[1..]),
        Some("list") => {
            for run in RUNS {
                println!("{:<22} {}", run.name, run.makes.join(", "));
            }
            Ok(())
        }
        _ => {
            eprintln!(
                "usage: clipra-bench run [--machine reference|minimum] [--only RUN,...] [--skip \
                 RUN,...] [--display headless|existing] [--media DIR] [--models DIR] [--work DIR] \
                 [--clipra FILE] [--json FILE]\n\
                 \x20      clipra-bench media --out DIR [--speech FILE]\n\
                 \x20      clipra-bench list"
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// `--name value` pairs.
fn value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn list(args: &[String], name: &str) -> Vec<String> {
    value(args, name)
        .map(|v| v.split(',').map(str::trim).map(String::from).collect())
        .unwrap_or_default()
}

/// The folder of this program.
fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `name` beside the bundle (`bin/../name`) when it is there, else in the developer cache.
fn bundled_or_dev(name: &str, dev: &str) -> PathBuf {
    let bundled = exe_dir().join("..").join(name);
    if bundled.is_dir() {
        return bundled;
    }
    clipra_ml::onnx::dev_caches()
        .into_iter()
        .map(|c| c.join(dev))
        .find(|p| p.is_dir())
        .unwrap_or(bundled)
}

fn paths(args: &[String]) -> Paths {
    let path = |name: &str| value(args, name).map(PathBuf::from);
    Paths {
        media: path("--media").unwrap_or_else(|| bundled_or_dev("media", "bench-media")),
        models: path("--models").unwrap_or_else(|| bundled_or_dev("models", "models")),
        work: path("--work").unwrap_or_else(|| exe_dir().join("..").join("work")),
        clipra: path("--clipra")
            .unwrap_or_else(|| exe_dir().join(format!("clipra{}", std::env::consts::EXE_SUFFIX))),
    }
}

struct Options {
    machine: Machine,
    only: Vec<String>,
    skip: Vec<String>,
    paths: Paths,
    json: Option<PathBuf>,
    /// Use `WAYLAND_DISPLAY` rather than a headless compositor.
    existing_display: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self> {
        let machine = match value(args, "--machine") {
            Some(m) => Machine::parse(&m).with_context(|| format!("no machine {m}"))?,
            None => Machine::Reference,
        };
        let existing_display = match value(args, "--display").as_deref() {
            None | Some("headless") => false,
            Some("existing") => true,
            Some(other) => bail!("--display is headless or existing, not {other}"),
        };
        let only = list(args, "--only");
        let skip = list(args, "--skip");
        for name in only.iter().chain(&skip) {
            if runs::find(name).is_none() {
                bail!("no run {name}: `clipra-bench list` lists them");
            }
        }
        Ok(Self {
            machine,
            only,
            skip,
            paths: paths(args),
            json: value(args, "--json").map(PathBuf::from),
            existing_display,
        })
    }

    fn wanted(&self, run: &Run) -> bool {
        (self.only.is_empty() || self.only.iter().any(|n| n == run.name))
            && !self.skip.iter().any(|n| n == run.name)
    }
}

/// The machine a report was made on.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct MachineInfo {
    machine: String,
    cpu: Option<String>,
    memory_gb: Option<f64>,
    os: Option<String>,
    gpu: Option<String>,
    load_before: Option<f64>,
    load_after: Option<f64>,
    date: String,
}

#[derive(Serialize, Deserialize)]
struct Report {
    info: MachineInfo,
    measurements: Vec<Measurement>,
}

fn run_all(options: Result<Options>) -> Result<()> {
    let options = options?;
    let paths = &options.paths;
    std::fs::create_dir_all(&paths.work)
        .with_context(|| format!("create {}", paths.work.display()))?;
    let results_dir = paths.work.join("results");
    std::fs::create_dir_all(&results_dir)?;
    let mut info = MachineInfo {
        machine: options.machine.name().into(),
        cpu: measure::cpu_name(),
        memory_gb: measure::memory_gb(),
        os: measure::os_name(),
        load_before: measure::load_average(),
        date: date(),
        ..MachineInfo::default()
    };
    info.gpu = playback::Gpu::new().ok().map(|g| g.describe());
    eprintln!(
        "{} machine: {}, {}, {}",
        info.machine,
        info.cpu.as_deref().unwrap_or("?"),
        info.gpu.as_deref().unwrap_or("no GPU"),
        info.os.as_deref().unwrap_or("?")
    );
    let mut measurements = Vec::new();
    let mut display: Option<Display> = None;
    for run in RUNS.iter().filter(|r| options.wanted(r)) {
        eprintln!("== {}", run.name);
        let started = Instant::now();
        // Absolute: a compositor may start the run in another folder.
        let out = std::path::absolute(results_dir.join(format!("{}.json", run.name)))?;
        std::fs::remove_file(&out).ok();
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg("scenario").arg(run.name);
        cmd.arg("--out").arg(&out);
        // The children find the same folders, made absolute.
        for (flag, dir) in [
            ("--media", &paths.media),
            ("--models", &paths.models),
            ("--work", &paths.work),
            ("--clipra", &paths.clipra),
        ] {
            cmd.arg(flag).arg(std::path::absolute(dir)?);
        }
        let outcome = if run.windowed {
            let display = display.get_or_insert_with(|| Display::find(options.existing_display));
            display.run(cmd, &paths.work)
        } else {
            wait(cmd)
        };
        let made: Vec<Measurement> = std::fs::read_to_string(&out)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        for id in run.makes {
            match made.iter().find(|m| m.id == *id) {
                Some(m) => {
                    eprintln!("   {id}: {}", value_text(m));
                    measurements.push(m.clone());
                }
                None => {
                    let why = match &outcome {
                        Err(e) => format!("{e:#}"),
                        Ok(()) => "not measured".into(),
                    };
                    eprintln!("   {id}: {why}");
                    measurements.push(Measurement::missing(id, "", why));
                }
            }
        }
        eprintln!("   ({:.0} s)", started.elapsed().as_secs_f64());
    }
    info.load_after = measure::load_average();
    if let Some(peak) = measurements
        .iter()
        .filter_map(|m| m.peak_mb.map(|p| (p, m.id.clone())))
        .max_by(|a, b| a.0.total_cmp(&b.0))
    {
        measurements.push(Measurement::new(
            "memory",
            peak.0,
            "MB",
            format!("{} (the app itself at Home: see start)", peak.1),
        ));
    }
    let report = Report { info, measurements };
    print!("{}", table(&report, options.machine));
    let json = options
        .json
        .clone()
        .unwrap_or_else(|| results_dir.join("report.json"));
    std::fs::write(&json, serde_json::to_string_pretty(&report)?)?;
    eprintln!("wrote {}", json.display());
    Ok(())
}

/// Waits for a run, stopping it after [`RUN_TIMEOUT`].
fn wait(mut cmd: Command) -> Result<()> {
    let mut child = cmd.stdout(Stdio::inherit()).spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                bail!("the run failed ({status})");
            }
            return Ok(());
        }
        if started.elapsed() > RUN_TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            bail!("the run took longer than {} s", RUN_TIMEOUT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Where the windowed runs get a display.
enum Display {
    /// The display in `WAYLAND_DISPLAY`.
    Existing,
    /// `kwin_wayland --virtual`, in a D-Bus session of its own.
    Kwin,
    /// `sway` on its headless backend.
    Sway,
    None,
}

fn has_program(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

/// Single-quotes `arg` for `sh`.
fn quote(arg: &std::ffi::OsStr) -> String {
    format!("'{}'", arg.to_string_lossy().replace('\'', r"'\''"))
}

fn command_line(cmd: &Command) -> String {
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ")
}

impl Display {
    fn find(existing: bool) -> Self {
        if existing {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                Self::Existing
            } else {
                Self::None
            }
        } else if has_program("kwin_wayland") {
            Self::Kwin
        } else if has_program("sway") {
            Self::Sway
        } else {
            Self::None
        }
    }

    /// Runs `cmd` with a display: in a compositor started for it, which ends with it.
    fn run(&self, cmd: Command, work: &Path) -> Result<()> {
        let inner = command_line(&cmd);
        // The compositor's messages, and the run's, for when something goes wrong.
        let log = std::fs::File::create(work.join("compositor.log"))?;
        match self {
            Self::Existing => wait(cmd),
            Self::Kwin => {
                let socket = format!("clipra-bench-{}", std::process::id());
                let mut kwin = if has_program("dbus-run-session") {
                    let mut c = Command::new("dbus-run-session");
                    c.args(["--", "kwin_wayland"]);
                    c
                } else {
                    Command::new("kwin_wayland")
                };
                kwin.args(["--virtual", "--socket", &socket])
                    .args(["--width", "1920", "--height", "1080", "--no-lockscreen"])
                    .args(["--exit-with-session", &inner])
                    .stderr(log);
                wait(kwin)
            }
            Self::Sway => {
                let config = work.join("sway.conf");
                std::fs::write(
                    &config,
                    format!(
                        "xwayland disable\noutput * resolution 1920x1080@60Hz\nexec sh -c {}\n",
                        quote(format!("{inner}; swaymsg exit").as_ref())
                    ),
                )?;
                let mut sway = Command::new("sway");
                sway.arg("-c")
                    .arg(&config)
                    .env("WLR_BACKENDS", "headless")
                    .env("WLR_LIBINPUT_NO_DEVICES", "1")
                    .stderr(log);
                wait(sway)
            }
            Self::None => bail!(
                "no display: no kwin_wayland or sway to start a headless one (or, with --display \
                 existing, no WAYLAND_DISPLAY)"
            ),
        }
    }
}

/// Runs one run and writes its measurements to `--out`.
fn scenario(args: &[String]) -> Result<()> {
    let name = args.first().context("which run")?;
    let out = PathBuf::from(value(args, "--out").context("--out FILE")?);
    let paths = paths(args);
    let mut made = match runs::run(name, &paths) {
        Ok(made) => made,
        Err(e) => {
            let run = runs::find(name).context("no such run")?;
            run.makes
                .iter()
                .map(|id| Measurement::missing(id, "", format!("{e:#}")))
                .collect()
        }
    };
    let peak = measure::own_peak_mb();
    for m in &mut made {
        if m.peak_mb.is_none() && m.value.is_some() && !runs::find(name).is_some_and(|r| r.windowed)
        {
            m.peak_mb = peak;
        }
    }
    std::fs::write(&out, serde_json::to_string_pretty(&made)?)?;
    Ok(())
}

fn make_media(args: &[String]) -> Result<()> {
    let out = PathBuf::from(value(args, "--out").context("--out DIR")?);
    let speech = value(args, "--speech").map(PathBuf::from);
    media::make(&out, speech.as_deref())
}

fn value_text(m: &Measurement) -> String {
    match m.value {
        None => format!("- ({})", m.note),
        Some(v) => {
            let digits = match m.unit.as_str() {
                "fps" => 1,
                "s" => 2,
                _ => 0,
            };
            format!("{v:.digits$} {}", m.unit)
        }
    }
}

/// The report as a Markdown table, against `machine`'s budgets.
fn table(report: &Report, machine: Machine) -> String {
    let mut out = String::new();
    let info = &report.info;
    out.push_str(&format!(
        "\nMachine: {} ({}). CPU: {}. GPU: {}. Memory: {}. Load average {} before, {} after. {}.\n\n",
        info.machine,
        info.os.as_deref().unwrap_or("?"),
        info.cpu.as_deref().unwrap_or("?"),
        info.gpu.as_deref().unwrap_or("?"),
        info.memory_gb
            .map_or("?".into(), |g| format!("{g:.0} GB")),
        info.load_before.map_or("?".into(), |l| format!("{l:.1}")),
        info.load_after.map_or("?".into(), |l| format!("{l:.1}")),
        info.date
    ));
    out.push_str("| Measurement | Budget | Measured | Result | How |\n|---|---|---|---|---|\n");
    for budget in BUDGETS {
        let Some(m) = report.measurements.iter().find(|m| m.id == budget.id) else {
            continue;
        };
        let limit = budget.limit(machine);
        let target = limit.map_or("-".into(), |l| {
            format!("{} ({})", l.describe(budget.unit), budget.source)
        });
        let result = match (limit, m.value) {
            (Some(l), Some(v)) if l.holds(v) => "pass",
            (Some(_), Some(_)) => "**miss**",
            (_, None) => "not measured",
            (None, Some(_)) => "",
        };
        let measured = match m.value {
            Some(_) => value_text(&Measurement {
                unit: budget.unit.into(),
                ..m.clone()
            }),
            None => "-".into(),
        };
        let mut how = m.note.replace('|', "/");
        if let Some(peak) = m.peak_mb
            && budget.id != "memory"
        {
            how.push_str(&format!("; peak {peak:.0} MB"));
        }
        out.push_str(&format!(
            "| {} | {target} | {measured} | {result} | {how} |\n",
            budget.what
        ));
    }
    out
}

/// Today, as the system says it (`date -I`), for the report.
fn date() -> String {
    Command::new("date")
        .arg("-I")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_default()
}
