//! The tools of `cargo xtask mcp`: one per task of the Makefile and of `cargo xtask`, the release
//! checks and the Flatpak, `cargo` and `xtask` for anything else, and the job tools. A tool turns
//! its arguments into a plan: an answer, the commands of a job, or a job to wait for.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use super::environment;
use super::jobs::{self, Job, Jobs, Step, WaitEnd, Watch};
use super::params::Params;
use super::report::{self, LogQuery, Reply};
use crate::util;

/// The longest wait a call can ask for.
const MAX_WAIT: u64 = 3600;
/// The app's log, unless `RUST_LOG` is set (as in the Makefile).
const APP_LOG: &str = "info,zbus=warn,tracing=warn";
const DESKTOP_FILE: &str = "packaging/linux/tech.idct.Clipra.desktop";
const METAINFO: &str = "packaging/linux/tech.idct.Clipra.metainfo.xml";
const FLATPAK_MANIFEST: &str = "packaging/flatpak/tech.idct.Clipra.yml";
/// `ffmpeg_dir` of `build`, `run` and `test`.
const FFMPEG_DIR: &str = "Build against this FFmpeg prefix instead of the system's, for example \
    target/ffmpeg-9.1, which the ffmpeg tool builds: FFMPEG_DIR, in a target folder of its own \
    (target/with-ffmpeg-9.1, shared by build, run and test) with an RPATH to the prefix's lib/. \
    The binaries load our FFmpeg through the RPATH; the library path is left alone, so the \
    programs they start (the system's ffmpeg command, a video player) keep the system's.";

pub struct Ctx<'a> {
    pub jobs: &'a Jobs,
    pub default_wait: u64,
    pub watch: &'a dyn Watch,
}

impl Ctx<'_> {
    fn root(&self) -> &Path {
        self.jobs.root()
    }
}

enum Plan {
    Reply(Reply),
    Job {
        steps: Vec<Step>,
        keep_going: bool,
        settle: Option<Duration>,
    },
    Wait(Arc<Job>),
}

impl Plan {
    fn steps(steps: Vec<Step>) -> Result<Plan> {
        Ok(Plan::Job {
            steps,
            keep_going: false,
            settle: None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// Only reads: the environment and the job tools.
    Reads,
    /// Starts a job that builds, checks or writes outputs.
    Runs,
    /// Starts a job that deletes what takes long to make again.
    Deletes,
    /// Stops a job.
    Stops,
}

impl Effect {
    /// Whether the tool starts a job, and so takes `wait_seconds` and `env`.
    fn starts_job(self) -> bool {
        matches!(self, Effect::Runs | Effect::Deletes)
    }
}

pub struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    properties: Value,
    required: &'static [&'static str],
    effect: Effect,
    plan: fn(&Params, &Ctx) -> Result<Plan>,
}

impl Tool {
    /// The tool's arguments; a job tool also takes `wait_seconds` and `env`.
    fn properties(&self, default_wait: u64) -> Map<String, Value> {
        let mut properties = self.properties.as_object().cloned().unwrap_or_default();
        if self.effect.starts_job() {
            properties.insert("wait_seconds".into(), wait_seconds(default_wait));
            properties.insert(
                "env".into(),
                json!({
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Environment variables for the commands, for example \
                        {\"CLIPRA_NO_WHISPER\": \"1\"} or {\"NUM_JOBS\": \"8\"}.",
                }),
            );
        }
        properties
    }

    fn describe(&self, default_wait: u64) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": self.properties(default_wait),
                "required": self.required,
                "additionalProperties": false,
            },
            "annotations": {
                "title": self.title,
                "readOnlyHint": self.effect == Effect::Reads,
                "destructiveHint": matches!(self.effect, Effect::Deletes | Effect::Stops),
            },
        })
    }
}

fn wait_seconds(default_wait: u64) -> Value {
    json!({
        "type": "integer",
        "minimum": 0,
        "maximum": MAX_WAIT,
        "description": format!(
            "How long to wait for the job before answering (default {default_wait}). A job \
             still running then keeps running in the background; 0 starts it and answers at \
             once."
        ),
    })
}

/// The `tools/list` answer.
pub fn list(tools: &[Tool], default_wait: u64) -> Value {
    json!({ "tools": tools.iter().map(|t| t.describe(default_wait)).collect::<Vec<_>>() })
}

/// Runs a tool; `None` when there is no tool of that name.
pub fn call(tools: &[Tool], name: &str, arguments: Option<&Value>, ctx: &Ctx) -> Option<Reply> {
    let tool = tools.iter().find(|t| t.name == name)?;
    let properties = tool.properties(ctx.default_wait);
    let params = match Params::parse(arguments, &properties, tool.required) {
        Ok(params) => params,
        Err(e) => return Some(Reply::error(format!("{name}: {e:#}"))),
    };
    let plan = match (tool.plan)(&params, ctx) {
        Ok(plan) => plan,
        Err(e) => return Some(Reply::error(format!("{name}: {e:#}"))),
    };
    let wait = Duration::from_secs(params.number("wait_seconds").unwrap_or(ctx.default_wait));
    Some(match plan {
        Plan::Reply(reply) => reply,
        Plan::Wait(job) => {
            job.wait(wait, false, ctx.watch);
            report::job(&job)
        }
        Plan::Job {
            mut steps,
            keep_going,
            settle,
        } => {
            let env = params.env();
            for step in &mut steps {
                step.add_env(&env);
            }
            let others = ctx.jobs.running();
            let job = ctx.jobs.start(tool.name, steps, keep_going, settle);
            if job.wait(wait, true, ctx.watch) == WaitEnd::Cancelled {
                job.cancel();
            }
            let mut reply = report::job(&job);
            if !others.is_empty() {
                let names: Vec<String> = others
                    .iter()
                    .map(|j| format!("job {} ({})", j.id, j.tool))
                    .collect();
                reply.text.push_str(&format!(
                    "\nOther jobs were running when it started: {}.\n",
                    names.join(", ")
                ));
            }
            reply
        }
    })
}

/// A cargo command.
fn cargo<S: Into<String>>(args: impl IntoIterator<Item = S>) -> Step {
    let args: Vec<String> = args.into_iter().map(Into::into).collect();
    let program = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    Step::run(label("cargo", &args), program, args)
}

/// A `cargo xtask` task. It runs through Cargo, so a changed xtask is built first.
fn xtask<S: Into<String>>(args: impl IntoIterator<Item = S>) -> Step {
    cargo(std::iter::once("xtask".to_string()).chain(args.into_iter().map(Into::into)))
}

fn program<S: Into<String>>(name: &str, args: impl IntoIterator<Item = S>) -> Step {
    let args: Vec<String> = args.into_iter().map(Into::into).collect();
    Step::run(label(name, &args), name, args)
}

fn label(program: &str, args: &[String]) -> String {
    std::iter::once(program.to_string())
        .chain(args.iter().map(util::shell_quote))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A path an agent wrote: `~/` is the home folder, a relative path is in the repository.
fn path_arg(root: &Path, path: &str) -> PathBuf {
    let expanded = match (path.strip_prefix("~/"), jobs::home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    };
    if expanded.is_absolute() {
        expanded
    } else {
        root.join(expanded)
    }
}

/// `-p` for each crate of `packages`, `--workspace` with `workspace`, else `default`.
fn packages(args: &mut Vec<String>, p: &Params, default: &[&str]) -> Result<()> {
    let packages = p.strings("packages");
    if p.flag("workspace") {
        if !packages.is_empty() {
            bail!("give packages or workspace, not both");
        }
        args.push("--workspace".into());
        return Ok(());
    }
    let chosen: Vec<String> = if packages.is_empty() {
        default.iter().map(|s| s.to_string()).collect()
    } else {
        packages
    };
    for package in chosen {
        args.push("-p".into());
        args.push(package);
    }
    Ok(())
}

/// The build against the FFmpeg prefix of `ffmpeg_dir` (`build`, `run` and `test`), as
/// `docs/architecture.md` section 12 and `cargo xtask budgets` make it: in a target folder of
/// its own, with an RPATH to the prefix's libraries. Never the library path: the programs the
/// binaries start (the system's `ffmpeg` command the tests make their media with, the video
/// player the app opens an export in) would load our libraries too and can fail to start.
struct FfmpegBuild {
    /// The target folder, `target/with-<prefix name>`, relative to the repository: the usual
    /// one stays on the system's FFmpeg, and neither rebuilds for the other.
    target: PathBuf,
    /// For cargo: `FFMPEG_DIR`, `CARGO_TARGET_DIR` and the linker flags of the RPATH.
    build: Vec<(String, OsString)>,
    /// For the binaries: on Windows, which has no RPATH, the prefix's `bin/` first on `PATH`;
    /// elsewhere nothing.
    load: Vec<(String, OsString)>,
}

impl FfmpegBuild {
    /// The binary `name` of `profile` in the target folder.
    fn binary(&self, profile: &str, name: &str) -> PathBuf {
        self.target
            .join(profile)
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }
}

/// `ffmpeg_dir`, when the call gives it.
fn ffmpeg_build(p: &Params, root: &Path) -> Result<Option<FfmpegBuild>> {
    let Some(dir) = p.string("ffmpeg_dir") else {
        return Ok(None);
    };
    let prefix = path_arg(root, &dir);
    if !prefix.join("lib").is_dir() && !prefix.join("bin").is_dir() {
        bail!(
            "no FFmpeg in {}: the ffmpeg tool builds ours into target/ffmpeg-{}",
            prefix.display(),
            crate::ffmpeg::VERSION
        );
    }
    let name = prefix
        .file_name()
        .map_or_else(|| "ffmpeg".into(), |n| n.to_string_lossy().into_owned());
    let target = Path::new("target").join(format!("with-{name}"));
    let mut build = vec![
        ("FFMPEG_DIR".to_string(), prefix.clone().into_os_string()),
        (
            "CARGO_TARGET_DIR".to_string(),
            root.join(&target).into_os_string(),
        ),
    ];
    let mut load = Vec::new();
    if cfg!(windows) {
        let mut dirs = vec![prefix.join("bin")];
        dirs.extend(std::env::split_paths(&jobs::search_path()));
        load.push(("PATH".to_string(), std::env::join_paths(dirs)?));
    } else {
        let lib = prefix.join("lib");
        let lib = lib
            .to_str()
            .with_context(|| format!("{} is not UTF-8", lib.display()))?;
        let mut flags = rustflags(p)?;
        if !cfg!(target_os = "macos") {
            // A DT_RPATH, which unlike a DT_RUNPATH also finds the libraries' own
            // dependencies: libavformat then takes our libavcodec, not the system's.
            flags.extend(["-C".into(), "link-arg=-Wl,--disable-new-dtags".into()]);
        }
        flags.extend(["-C".into(), format!("link-arg=-Wl,-rpath,{lib}")]);
        // The encoded form keeps a path with spaces in one argument.
        build.push(("CARGO_ENCODED_RUSTFLAGS".into(), flags.join("\x1f").into()));
    }
    Ok(Some(FfmpegBuild {
        target,
        build,
        load,
    }))
}

/// The compiler flags cargo would take from the environment, which the RPATH adds to:
/// `CARGO_ENCODED_RUSTFLAGS`, else `RUSTFLAGS`, from the call's `env` or the server's own.
fn rustflags(p: &Params) -> Result<Vec<String>> {
    let env = p.env();
    if env
        .iter()
        .any(|(name, _)| name == "CARGO_ENCODED_RUSTFLAGS")
    {
        bail!("ffmpeg_dir sets CARGO_ENCODED_RUSTFLAGS: give more compiler flags as RUSTFLAGS");
    }
    let var = |name: &str| {
        env.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os(name))
            .map(|value| value.to_string_lossy().into_owned())
    };
    let (flags, separator) = match var("CARGO_ENCODED_RUSTFLAGS") {
        Some(flags) => (flags, '\x1f'),
        None => (var("RUSTFLAGS").unwrap_or_default(), ' '),
    };
    Ok(flags
        .split(separator)
        .map(str::trim)
        .filter(|flag| !flag.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The GPU tests on the software Vulkan driver (lavapipe), as CI runs them.
fn software_gpu_env() -> Vec<(String, OsString)> {
    let mut env = vec![("CLIPRA_ALLOW_SOFTWARE_GPU".to_string(), OsString::from("1"))];
    if let Some(icd) = environment::lavapipe_icd() {
        env.push(("VK_DRIVER_FILES".to_string(), icd.into_os_string()));
    }
    env
}

fn packaging_checks() -> Vec<Step> {
    vec![
        program("desktop-file-validate", [DESKTOP_FILE]),
        program("appstreamcli", ["validate", "--no-net", METAINFO]),
    ]
}

fn find_job(p: &Params, ctx: &Ctx) -> Result<Arc<Job>> {
    let id = p.number("id").context("`id` is required")?;
    ctx.jobs
        .get(id)
        .with_context(|| format!("no job {id}; job_list lists them"))
}

fn plan_environment(_: &Params, ctx: &Ctx) -> Result<Plan> {
    Ok(Plan::Reply(Reply::ok(environment::report(ctx.jobs))))
}

fn plan_build(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let mut args = vec!["build".to_string()];
    packages(&mut args, p, &["clipra"])?;
    if p.flag("release") {
        args.push("--release".into());
    }
    if p.flag("all_targets") {
        args.push("--all-targets".into());
    }
    let features = p.strings("features");
    if !features.is_empty() {
        args.push("--features".into());
        args.push(features.join(","));
    }
    let mut build = cargo(args);
    if let Some(ffmpeg) = ffmpeg_build(p, ctx.root())? {
        build.add_env(&ffmpeg.build);
    }
    Plan::steps(vec![build])
}

fn plan_run(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let release = p.flag("release");
    let ffmpeg = ffmpeg_build(p, ctx.root())?;
    let mut steps = Vec::new();
    if p.flag_or("build", true) {
        let mut args = vec!["build", "-p", "clipra"];
        if release {
            args.push("--release");
        }
        let mut build = cargo(args);
        if let Some(ffmpeg) = &ffmpeg {
            build.add_env(&ffmpeg.build);
        }
        steps.push(build);
    }
    let profile = if release { "release" } else { "debug" };
    let (binary, mut env) = match &ffmpeg {
        Some(ffmpeg) => (ffmpeg.binary(profile, "clipra"), ffmpeg.load.clone()),
        None => (
            Path::new("target")
                .join(profile)
                .join(format!("clipra{}", std::env::consts::EXE_SUFFIX)),
            Vec::new(),
        ),
    };
    let mut args = p.strings("args");
    args.extend(
        p.strings("files")
            .iter()
            .map(|f| path_arg(ctx.root(), f).display().to_string()),
    );
    if let Some(filter) = p.string("rust_log") {
        env.push(("RUST_LOG".into(), filter.into()));
    } else if std::env::var_os("RUST_LOG").is_none() {
        env.push(("RUST_LOG".into(), APP_LOG.into()));
    }
    let label = label(&binary.display().to_string(), &args);
    steps.push(Step::run(label, ctx.root().join(&binary), args).with_env(&env));
    Ok(Plan::Job {
        steps,
        keep_going: false,
        settle: Some(Duration::from_secs(p.number("settle_seconds").unwrap_or(5))),
    })
}

fn plan_test(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let mut args = vec!["test".to_string()];
    let exclude = p.strings("exclude");
    if p.strings("packages").is_empty() {
        args.push("--workspace".into());
        for name in exclude {
            args.push("--exclude".into());
            args.push(name);
        }
    } else {
        if !exclude.is_empty() {
            bail!("exclude is for a run of the whole workspace, without packages");
        }
        packages(&mut args, p, &[])?;
    }
    if p.flag("release") {
        args.push("--release".into());
    }
    if p.flag("lib") {
        args.push("--lib".into());
    }
    if let Some(target) = p.string("test") {
        args.push("--test".into());
        args.push(target);
    }
    if p.flag("no_fail_fast") {
        args.push("--no-fail-fast".into());
    }
    let mut harness = Vec::new();
    if let Some(filter) = p.string("filter") {
        harness.push(filter);
    }
    if p.flag("exact") {
        harness.push("--exact".into());
    }
    match p.string("ignored").as_deref() {
        Some("only") => harness.push("--ignored".into()),
        Some("include") => harness.push("--include-ignored".into()),
        _ => {}
    }
    if p.flag("nocapture") {
        harness.push("--nocapture".into());
    }
    if let Some(threads) = p.number("test_threads") {
        harness.push("--test-threads".into());
        harness.push(threads.to_string());
    }
    if !harness.is_empty() {
        args.push("--".into());
        args.extend(harness);
    }
    let mut env = Vec::new();
    if let Some(ffmpeg) = ffmpeg_build(p, ctx.root())? {
        env.extend(ffmpeg.build);
        env.extend(ffmpeg.load);
    }
    if p.flag("software_gpu") {
        env.extend(software_gpu_env());
    }
    if p.flag("update_snapshots") {
        env.push(("UPDATE_SNAPSHOTS".into(), "1".into()));
    }
    if p.flag("fetch_models") {
        env.push(("CLIPRA_FETCH_MODELS".into(), "1".into()));
    }
    Plan::steps(vec![cargo(args).with_env(&env)])
}

fn plan_fmt(p: &Params, _: &Ctx) -> Result<Plan> {
    let mut args = vec!["fmt", "--all"];
    if p.flag("check") {
        args.push("--check");
    }
    Plan::steps(vec![cargo(args)])
}

fn clippy(p: &Params) -> Result<Step> {
    let mut args = vec!["clippy".to_string()];
    packages(&mut args, p, &[])?;
    if p.strings("packages").is_empty() {
        args.push("--workspace".into());
    }
    args.extend(["--all-targets", "--", "-D", "warnings"].map(String::from));
    Ok(cargo(args))
}

fn plan_lint(p: &Params, _: &Ctx) -> Result<Plan> {
    Ok(Plan::Job {
        steps: vec![cargo(["fmt", "--all", "--check"]), clippy(p)?],
        keep_going: true,
        settle: None,
    })
}

fn plan_deny(p: &Params, _: &Ctx) -> Result<Plan> {
    let mut args = vec!["deny".to_string(), "check".to_string()];
    args.extend(p.strings("checks"));
    Plan::steps(vec![cargo(args)])
}

fn plan_check(p: &Params, _: &Ctx) -> Result<Plan> {
    let mut test = vec!["test".to_string(), "--workspace".to_string()];
    if let Some(threads) = p.number("test_threads") {
        test.extend(["--".into(), "--test-threads".into(), threads.to_string()]);
    }
    let mut test = cargo(test);
    if p.flag("software_gpu") {
        test.add_env(&software_gpu_env());
    }
    let mut steps = vec![
        cargo(["fmt", "--all", "--check"]),
        cargo([
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ]),
        xtask(["licenses", "--check"]),
        test,
        cargo(["deny", "check"]),
    ];
    if p.flag("release") {
        steps.extend(packaging_checks());
    }
    Ok(Plan::Job {
        steps,
        keep_going: p.flag("keep_going"),
        settle: None,
    })
}

fn plan_clean(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let running = ctx.jobs.running();
    if !running.is_empty() {
        let ids: Vec<String> = running.iter().map(|j| j.id.to_string()).collect();
        bail!(
            "jobs {} are running: wait for them, or stop them with job_cancel, first",
            ids.join(", ")
        );
    }
    let mut args = vec!["clean".to_string()];
    for package in p.strings("packages") {
        args.push("-p".into());
        args.push(package);
    }
    if p.flag("release") {
        args.push("--release".into());
    }
    let mut steps = vec![cargo(args)];
    if p.flag("dist") {
        let dist = ctx.root().join("dist");
        steps.push(Step::internal("rm -rf dist", move || {
            util::remove_dir(&dist)?;
            Ok(format!("removed {}", dist.display()))
        }));
    }
    Plan::steps(steps)
}

fn plan_theme(_: &Params, _: &Ctx) -> Result<Plan> {
    Plan::steps(vec![xtask(["theme"])])
}

fn plan_ffmpeg(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let mut args = vec!["ffmpeg".to_string()];
    if let Some(prefix) = p.string("prefix") {
        args.push("--prefix".into());
        args.push(path_arg(ctx.root(), &prefix).display().to_string());
    }
    for (name, flag) in [
        ("programs", "--programs"),
        ("force", "--force"),
        ("check", "--check"),
    ] {
        if p.flag(name) {
            args.push(flag.into());
        }
    }
    Plan::steps(vec![xtask(args)])
}

fn plan_package(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let mut args = vec!["package".to_string()];
    if let Some(version) = p.string("version") {
        args.push("--version".into());
        args.push(version.trim_start_matches('v').to_string());
    }
    if let Some(ffmpeg) = p.string("ffmpeg") {
        args.push("--ffmpeg".into());
        args.push(path_arg(ctx.root(), &ffmpeg).display().to_string());
    }
    if let Some(onnx) = p.string("onnxruntime") {
        args.push("--onnxruntime".into());
        args.push(path_arg(ctx.root(), &onnx).display().to_string());
    }
    if p.flag("skip_build") {
        args.push("--skip-build".into());
    }
    Plan::steps(vec![xtask(args)])
}

fn plan_desktop(p: &Params, _: &Ctx) -> Result<Plan> {
    let remove = p.flag("remove");
    let mut steps = Vec::new();
    if !remove && p.flag_or("build", true) {
        steps.push(cargo(["build", "--release", "-p", "clipra"]));
    }
    steps.push(if remove {
        xtask(["desktop", "--remove"])
    } else {
        xtask(["desktop"])
    });
    Plan::steps(steps)
}

fn plan_flatpak_sources(_: &Params, _: &Ctx) -> Result<Plan> {
    Plan::steps(vec![xtask(["flatpak-sources"])])
}

fn plan_licenses(p: &Params, _: &Ctx) -> Result<Plan> {
    let mut args = vec!["licenses"];
    if p.flag("check") {
        args.push("--check");
    }
    Plan::steps(vec![xtask(args)])
}

fn plan_budgets(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let mut args = vec!["budgets".to_string()];
    for name in ["machine", "remote"] {
        if let Some(value) = p.string(name) {
            args.push(format!("--{name}"));
            args.push(value);
        }
    }
    for name in ["only", "skip"] {
        let runs = p.strings(name);
        if !runs.is_empty() {
            args.push(format!("--{name}"));
            args.push(runs.join(","));
        }
    }
    if let Some(ffmpeg) = p.string("ffmpeg") {
        args.push("--ffmpeg".into());
        args.push(path_arg(ctx.root(), &ffmpeg).display().to_string());
    }
    if p.flag("skip_build") {
        args.push("--skip-build".into());
    }
    Plan::steps(vec![xtask(args)])
}

fn plan_onnxruntime(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let mut args = vec!["onnxruntime".to_string()];
    if let Some(prefix) = p.string("prefix") {
        args.push("--prefix".into());
        args.push(path_arg(ctx.root(), &prefix).display().to_string());
    }
    Plan::steps(vec![xtask(args)])
}

fn plan_models(p: &Params, _: &Ctx) -> Result<Plan> {
    let mut args = vec!["models"];
    if p.flag("check") {
        args.push("--check");
    }
    Plan::steps(vec![xtask(args)])
}

fn plan_validate_packaging(_: &Params, _: &Ctx) -> Result<Plan> {
    Ok(Plan::Job {
        steps: packaging_checks(),
        keep_going: true,
        settle: None,
    })
}

fn plan_flatpak_build(p: &Params, _: &Ctx) -> Result<Plan> {
    let mut args = vec!["--user", "--force-clean"];
    if p.flag_or("install", true) {
        args.push("--install");
    }
    args.extend([
        "--state-dir=target/flatpak/state",
        "target/flatpak/build",
        FLATPAK_MANIFEST,
    ]);
    Plan::steps(vec![program("flatpak-builder", args)])
}

fn plan_flatpak_lint(_: &Params, _: &Ctx) -> Result<Plan> {
    Plan::steps(vec![program(
        "flatpak",
        [
            "run",
            "--command=flatpak-builder-lint",
            "org.flatpak.Builder",
            "manifest",
            FLATPAK_MANIFEST,
        ],
    )])
}

fn plan_cargo(p: &Params, _: &Ctx) -> Result<Plan> {
    let args = p.strings("args");
    if args.is_empty() {
        bail!("args is empty: give the cargo command, for example [\"tree\", \"-p\", \"clipra\"]");
    }
    Plan::steps(vec![cargo(args)])
}

fn plan_xtask(p: &Params, _: &Ctx) -> Result<Plan> {
    Plan::steps(vec![xtask(p.strings("args"))])
}

fn plan_job_list(_: &Params, ctx: &Ctx) -> Result<Plan> {
    Ok(Plan::Reply(Reply::ok(report::list(&ctx.jobs.all()))))
}

fn plan_job_wait(p: &Params, ctx: &Ctx) -> Result<Plan> {
    Ok(Plan::Wait(find_job(p, ctx)?))
}

fn plan_job_log(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let job = find_job(p, ctx)?;
    let to_usize = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
    let query = LogQuery {
        tail: p.number("tail").map(to_usize),
        offset: p.number("offset").map(to_usize),
        limit: p.number("limit").map_or(200, to_usize).clamp(1, 2000),
        grep: p.string("grep"),
    };
    Ok(Plan::Reply(Reply::ok(report::log(&job, &query))))
}

fn plan_job_cancel(p: &Params, ctx: &Ctx) -> Result<Plan> {
    let job = find_job(p, ctx)?;
    if !job.cancel() {
        let mut reply = report::job(&job);
        reply.text.insert_str(0, "It had ended already.\n");
        reply.is_error = false;
        return Ok(Plan::Reply(reply));
    }
    job.wait(Duration::from_secs(15), false, ctx.watch);
    let mut reply = report::job(&job);
    reply.is_error = false;
    Ok(Plan::Reply(reply))
}

/// Every tool, in the order `tools/list` shows them.
pub fn catalog() -> Vec<Tool> {
    let id = json!({"type": "integer", "minimum": 1, "description": "The job's id."});
    vec![
        Tool {
            name: "environment",
            title: "Environment",
            description: "What the build needs and has: the checkout (version, branch, changes), \
                the Rust toolchain, what is built (the app, our FFmpeg, ONNX Runtime, the \
                packages in dist/), the models in the developer cache, the environment switches \
                set, the programs each tool needs (found or missing) and the running jobs. Call \
                it first.",
            properties: json!({}),
            required: &[],
            effect: Effect::Reads,
            plan: plan_environment,
        },
        Tool {
            name: "build",
            title: "Build",
            description: "Build with cargo build: by default the app's development binary, \
                target/debug/clipra. `release` builds target/release/clipra as `make build` \
                does.",
            properties: json!({
                "release": {"type": "boolean", "description": "The optimized release build (target/release)."},
                "packages": {"type": "array", "items": {"type": "string"}, "description": "The crates to build (default clipra), for example clipra-engine."},
                "workspace": {"type": "boolean", "description": "Build every crate of the workspace."},
                "all_targets": {"type": "boolean", "description": "Also the tests, benches and examples (--all-targets)."},
                "features": {"type": "array", "items": {"type": "string"}, "description": "Cargo features to turn on."},
                "ffmpeg_dir": {"type": "string", "description": FFMPEG_DIR},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_build,
        },
        Tool {
            name: "run",
            title: "Run the app",
            description: "Build and start Clipra (make run). The app runs as a job until its \
                window is closed or job_cancel stops it; the call answers once it has run for \
                settle_seconds, with its log so far, and job_log reads the rest. It opens on \
                the desktop of the session the server was started in.",
            properties: json!({
                "release": {"type": "boolean", "description": "The release build, as make run starts; default the development build."},
                "files": {"type": "array", "items": {"type": "string"}, "description": "Media files to open in a new project."},
                "args": {"type": "array", "items": {"type": "string"}, "description": "Other arguments: --version, --timeline-spike, --spike <video>."},
                "build": {"type": "boolean", "description": "Build first (default true)."},
                "ffmpeg_dir": {"type": "string", "description": FFMPEG_DIR},
                "rust_log": {"type": "string", "description": format!("The log filter (RUST_LOG); default {APP_LOG}.")},
                "settle_seconds": {"type": "integer", "minimum": 0, "maximum": 600, "description": "How long the app runs before the call answers (default 5)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_run,
        },
        Tool {
            name: "test",
            title: "Test",
            description: "Run tests with cargo test, by default the whole workspace (make \
                test). Narrow it with packages, test, lib and filter. Answers with the totals, \
                the failing tests with their output and the compile errors.",
            properties: json!({
                "packages": {"type": "array", "items": {"type": "string"}, "description": "The crates to test (default the whole workspace)."},
                "exclude": {"type": "array", "items": {"type": "string"}, "description": "Crates to leave out of a run of the whole workspace."},
                "test": {"type": "string", "description": "Only this integration test target (tests/<name>.rs), for example snapshots."},
                "lib": {"type": "boolean", "description": "Only the library's unit tests (--lib)."},
                "filter": {"type": "string", "description": "Only the tests whose name contains this."},
                "exact": {"type": "boolean", "description": "The filter is a whole test name."},
                "ignored": {"type": "string", "enum": ["only", "include"], "description": "Run the #[ignore] tests: only them, or with the others."},
                "release": {"type": "boolean", "description": "Test the release build."},
                "no_fail_fast": {"type": "boolean", "description": "Run every test binary even after one fails."},
                "test_threads": {"type": "integer", "minimum": 1, "description": "Tests run at the same time in each binary."},
                "nocapture": {"type": "boolean", "description": "Show the output of the passing tests too."},
                "software_gpu": {"type": "boolean", "description": "Run the GPU tests on the software Vulkan driver (lavapipe), as CI does: for a machine without a usable GPU, or to rule the driver out."},
                "update_snapshots": {"type": "boolean", "description": "Rewrite the UI snapshot references (UPDATE_SNAPSHOTS=1) after a deliberate visual change."},
                "fetch_models": {"type": "boolean", "description": "Download the models the ML tests need into the developer cache (CLIPRA_FETCH_MODELS=1); without them those tests skip."},
                "ffmpeg_dir": {"type": "string", "description": FFMPEG_DIR},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_test,
        },
        Tool {
            name: "fmt",
            title: "Format",
            description: "Format the code with cargo fmt --all (make fmt), or with check only \
                report what is not formatted.",
            properties: json!({
                "check": {"type": "boolean", "description": "Only check (cargo fmt --all --check), as CI does."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_fmt,
        },
        Tool {
            name: "lint",
            title: "Lint",
            description: "Check the formatting and run clippy with warnings as errors on every \
                target, as CI does (make lint).",
            properties: json!({
                "packages": {"type": "array", "items": {"type": "string"}, "description": "Run clippy on these crates only (default the workspace)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_lint,
        },
        Tool {
            name: "deny",
            title: "cargo deny",
            description: "Check the dependencies' licenses (the policy of ADR 0002), \
                advisories, bans and sources with cargo deny (make deny). The advisories check \
                downloads the RustSec database.",
            properties: json!({
                "checks": {"type": "array", "items": {"type": "string", "enum": ["advisories", "bans", "licenses", "sources"]}, "description": "Only these checks (default all; CI runs licenses, bans and sources)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_deny,
        },
        Tool {
            name: "check",
            title: "Check before a pull request",
            description: "Everything a pull request needs, as CI runs it: the formatting, \
                clippy, the Open source licenses list, every test and cargo deny (make check \
                and cargo xtask licenses --check). Stops at the first failure unless \
                keep_going. `release` adds the desktop file and metainfo checks of a release \
                (docs/release/publishing.md, step 4).",
            properties: json!({
                "release": {"type": "boolean", "description": "Also validate the desktop file and the AppStream metainfo."},
                "keep_going": {"type": "boolean", "description": "Run every check even after one fails."},
                "software_gpu": {"type": "boolean", "description": "Run the GPU tests on the software Vulkan driver (lavapipe), as CI does."},
                "test_threads": {"type": "integer", "minimum": 1, "description": "Tests run at the same time in each binary (CI uses 4)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_check,
        },
        Tool {
            name: "clean",
            title: "Clean",
            description: "Delete build outputs with cargo clean (make clean). Without packages \
                it deletes all of target/, our FFmpeg build (target/ffmpeg-9.1) and the bench \
                bundle included, which take long to make again; the developer cache \
                (~/.cache/clipra-dev) stays. Refused while other jobs run.",
            properties: json!({
                "packages": {"type": "array", "items": {"type": "string"}, "description": "Only the outputs of these crates."},
                "release": {"type": "boolean", "description": "Only the release profile's outputs."},
                "dist": {"type": "boolean", "description": "Also delete the packages in dist/ (make distclean)."},
            }),
            required: &[],
            effect: Effect::Deletes,
            plan: plan_clean,
        },
        Tool {
            name: "theme",
            title: "Generate the theme",
            description: "Generate crates/clipra-ui/ui/theme.slint from design/tokens.json \
                (cargo xtask theme).",
            properties: json!({}),
            required: &[],
            effect: Effect::Runs,
            plan: plan_theme,
        },
        Tool {
            name: "ffmpeg",
            title: "Build FFmpeg",
            description: "Build our LGPL FFmpeg (shared, no GPL, version3 or nonfree parts) \
                into target/ffmpeg-9.1, with its license checks (cargo xtask ffmpeg). The \
                pinned tarball is downloaded once into the developer cache; the build takes \
                minutes. Needs nasm, make, patch and the codec libraries of \
                docs/release/publishing.md.",
            properties: json!({
                "prefix": {"type": "string", "description": "Install into this folder instead."},
                "programs": {"type": "boolean", "description": "Also build the ffmpeg and ffprobe programs, for testing exports by hand (into target/ffmpeg-9.1-programs)."},
                "force": {"type": "boolean", "description": "Build again even when the prefix is up to date."},
                "check": {"type": "boolean", "description": "Only check the license of an installed prefix."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_ffmpeg,
        },
        Tool {
            name: "package",
            title: "Make the release packages",
            description: "Make the release packages in dist/ (cargo xtask package): the \
                release binary against our FFmpeg, with ONNX Runtime (each built first when \
                missing, which takes long), the .tar.gz, .rpm and .deb, the FFmpeg source, the \
                SPDX SBOM and SHA256SUMS. The metainfo must have a release entry for the \
                version.",
            properties: json!({
                "version": {"type": "string", "description": "The release version, for example 1.2.3 (default the workspace version)."},
                "ffmpeg": {"type": "string", "description": "The FFmpeg prefix (default target/ffmpeg-9.1, built when missing)."},
                "onnxruntime": {"type": "string", "description": "The ONNX Runtime prefix of `cargo xtask onnxruntime --prefix` (default the developer cache's, built when missing)."},
                "skip_build": {"type": "boolean", "description": "Package the binary already in target/release."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_package,
        },
        Tool {
            name: "desktop",
            title: "Add to the application menu",
            description: "Put the release build in the application menu, with its desktop file \
                and icons in ~/.local/share, so that the desktop shows Clipra's name and icon \
                (make desktop). Builds the release binary first.",
            properties: json!({
                "remove": {"type": "boolean", "description": "Take the files out of the menu again."},
                "build": {"type": "boolean", "description": "Build the release binary first (default true)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_desktop,
        },
        Tool {
            name: "flatpak_sources",
            title: "Flatpak cargo sources",
            description: "Write packaging/flatpak/cargo-sources.json from Cargo.lock (cargo \
                xtask flatpak-sources). Needed whenever Cargo.lock changes; cargo test -p xtask \
                checks it.",
            properties: json!({}),
            required: &[],
            effect: Effect::Runs,
            plan: plan_flatpak_sources,
        },
        Tool {
            name: "licenses",
            title: "Open source licenses list",
            description: "Generate the crate list of the Open source licenses screen (cargo \
                xtask licenses), or with check only verify that it matches the dependency tree, \
                as CI does.",
            properties: json!({
                "check": {"type": "boolean", "description": "Only check that it is up to date."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_licenses,
        },
        Tool {
            name: "budgets",
            title: "Performance budgets",
            description: "Measure the performance budgets of ADR 0006 (cargo xtask budgets, \
                docs/benchmarks.md): builds clipra and clipra-bench against our FFmpeg, makes \
                the bench media once (about 1 GB) and runs them, the windowed ones in a \
                headless compositor (kwin_wayland or sway). Takes long; prints a Markdown table \
                and writes target/bench/<machine>.json.",
            properties: json!({
                "machine": {"type": "string", "enum": ["reference", "minimum"], "description": "Whose budgets apply (default reference, or minimum with remote)."},
                "remote": {"type": "string", "description": "Run on this host over ssh: the bundle and media are copied to ~/clipra-bench there."},
                "only": {"type": "array", "items": {"type": "string"}, "description": "Only these runs (clipra-bench list), for example seek-4k30."},
                "skip": {"type": "array", "items": {"type": "string"}, "description": "Leave these runs out."},
                "ffmpeg": {"type": "string", "description": "The FFmpeg prefix (default target/ffmpeg-9.1, built when missing)."},
                "skip_build": {"type": "boolean", "description": "Use the binaries already in target/bench-build."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_budgets,
        },
        Tool {
            name: "onnxruntime",
            title: "Build ONNX Runtime",
            description: "Build ONNX Runtime 1.31 with the WebGPU execution provider from its \
                pinned source into the developer cache, where clipra-ml loads it (cargo xtask \
                onnxruntime, ADR 0005). About half an hour; needs git, patch, Python 3 and \
                CMake. Without it the ONNX tests skip.",
            properties: json!({
                "prefix": {"type": "string", "description": "Install into this folder instead (a release package or the Flatpak's /app)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_onnxruntime,
        },
        Tool {
            name: "models",
            title: "Convert the MediaPipe models",
            description: "Convert the MediaPipe models into assets/models (cargo xtask models; \
                needs uv), or with check verify that the committed files reproduce byte for \
                byte, as CI does.",
            properties: json!({
                "check": {"type": "boolean", "description": "Only check that the committed models reproduce."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_models,
        },
        Tool {
            name: "validate_packaging",
            title: "Validate the desktop file and metainfo",
            description: "Validate packaging/linux/tech.idct.Clipra.desktop with \
                desktop-file-validate and the AppStream metainfo with appstreamcli validate \
                --no-net, as the release workflow does.",
            properties: json!({}),
            required: &[],
            effect: Effect::Runs,
            plan: plan_validate_packaging,
        },
        Tool {
            name: "flatpak_build",
            title: "Build the Flatpak",
            description: "Build the Flatpak from packaging/flatpak/tech.idct.Clipra.yml with \
                flatpak-builder into target/flatpak, and install it for the user \
                (docs/release/publishing.md). Needs the org.freedesktop Platform and Sdk 26.08 \
                with the rust-stable and llvm22 extensions installed. Takes long.",
            properties: json!({
                "install": {"type": "boolean", "description": "Install the build for the user (default true)."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_flatpak_build,
        },
        Tool {
            name: "flatpak_lint",
            title: "Lint the Flatpak manifest",
            description: "Lint the Flatpak manifest with Flathub's flatpak-builder-lint (needs \
                org.flatpak.Builder installed). It warns finish-args-only-wayland, which is \
                intended (ADR 0006).",
            properties: json!({}),
            required: &[],
            effect: Effect::Runs,
            plan: plan_flatpak_lint,
        },
        Tool {
            name: "cargo",
            title: "Other cargo command",
            description: "Run any other cargo command in the workspace as a job, for example \
                [\"tree\", \"-p\", \"clipra-ml\"], [\"update\", \"-p\", \"wgpu\"] or [\"doc\", \
                \"--no-deps\"].",
            properties: json!({
                "args": {"type": "array", "items": {"type": "string"}, "description": "The arguments after cargo."},
            }),
            required: &["args"],
            effect: Effect::Runs,
            plan: plan_cargo,
        },
        Tool {
            name: "xtask",
            title: "Other xtask task",
            description: "Run any cargo xtask task, including one added after this server \
                started; no args lists them.",
            properties: json!({
                "args": {"type": "array", "items": {"type": "string"}, "description": "The task and its options, for example [\"ffmpeg\", \"--check\"]."},
            }),
            required: &[],
            effect: Effect::Runs,
            plan: plan_xtask,
        },
        Tool {
            name: "job_list",
            title: "Jobs",
            description: "The jobs of this server, newest first: their tool, state, time and \
                the command running now.",
            properties: json!({}),
            required: &[],
            effect: Effect::Reads,
            plan: plan_job_list,
        },
        Tool {
            name: "job_wait",
            title: "Wait for a job",
            description: "Wait for a job to end and answer with its report, as the tool that \
                started it does.",
            properties: json!({
                "id": id.clone(),
                "wait_seconds": {"type": "integer", "minimum": 0, "maximum": MAX_WAIT, "description": "How long to wait (default as the other tools)."},
            }),
            required: &["id"],
            effect: Effect::Reads,
            plan: plan_job_wait,
        },
        Tool {
            name: "job_log",
            title: "Read a job's output",
            description: "Read a job's output, with line numbers: the last lines (tail), a \
                range (offset and limit), or the lines that contain a text (grep, from offset \
                on). Without any, the first 200 lines.",
            properties: json!({
                "id": id.clone(),
                "tail": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "The last lines."},
                "offset": {"type": "integer", "minimum": 1, "description": "The first line's number."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "How many lines (default 200)."},
                "grep": {"type": "string", "description": "Only lines that contain this, ignoring case."},
            }),
            required: &["id"],
            effect: Effect::Reads,
            plan: plan_job_log,
        },
        Tool {
            name: "job_cancel",
            title: "Stop a job",
            description: "Stop a job and everything it started (SIGTERM to the command's \
                process group, SIGKILL after 5 seconds); the commands after it are skipped.",
            properties: json!({ "id": id }),
            required: &["id"],
            effect: Effect::Stops,
            plan: plan_job_cancel,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoWatch;

    impl Watch for NoWatch {
        fn cancelled(&self) -> bool {
            false
        }
        fn progress(&self, _seconds: u64, _message: &str) {}
    }

    #[test]
    fn every_tool_is_described() {
        let tools = catalog();
        let mut names: Vec<&str> = tools.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), tools.len(), "tool names are unique");
        for tool in &tools {
            let described = tool.describe(50);
            let properties = described["inputSchema"]["properties"].as_object().unwrap();
            for name in tool.required {
                assert!(properties.contains_key(*name), "{}: {name}", tool.name);
            }
            assert_eq!(
                properties.contains_key("wait_seconds"),
                tool.effect.starts_job() || tool.name == "job_wait",
                "{}",
                tool.name
            );
            assert!(
                !tool.description.contains('\u{2014}'),
                "{}: no em dash",
                tool.name
            );
        }
    }

    /// What a tool would do, without doing it.
    fn plan(name: &str, arguments: Value) -> Result<Plan> {
        let tools = catalog();
        let tool = tools.iter().find(|t| t.name == name).unwrap();
        let jobs = Jobs::new(&util::root());
        let ctx = Ctx {
            jobs: &jobs,
            default_wait: 0,
            watch: &NoWatch,
        };
        let params = Params::parse(Some(&arguments), &tool.properties(50), tool.required).unwrap();
        (tool.plan)(&params, &ctx)
    }

    /// The steps a tool would run, without running them.
    fn steps(name: &str, arguments: Value) -> Vec<Step> {
        match plan(name, arguments).unwrap() {
            Plan::Job { steps, .. } => steps,
            _ => panic!("{name} plans no job"),
        }
    }

    /// The commands a tool would run, without running them.
    fn commands(name: &str, arguments: Value) -> Vec<String> {
        steps(name, arguments)
            .into_iter()
            .map(|s| s.label)
            .collect()
    }

    #[test]
    fn commands_match_the_makefile_and_ci() {
        assert_eq!(commands("build", json!({})), ["cargo build -p clipra"]);
        assert_eq!(
            commands(
                "build",
                json!({"release": true, "workspace": true, "all_targets": true})
            ),
            ["cargo build --workspace --release --all-targets"]
        );
        assert_eq!(
            commands(
                "test",
                json!({"packages": ["clipra-ui"], "test": "snapshots", "filter": "home", "test_threads": 4})
            ),
            ["cargo test -p clipra-ui --test snapshots -- home --test-threads 4"]
        );
        assert_eq!(
            commands(
                "test",
                json!({"exclude": ["clipra-gpu"], "no_fail_fast": true})
            ),
            ["cargo test --workspace --exclude clipra-gpu --no-fail-fast"]
        );
        assert_eq!(
            commands("lint", json!({})),
            [
                "cargo fmt --all --check",
                "cargo clippy --workspace --all-targets -- -D warnings"
            ]
        );
        assert_eq!(
            commands("check", json!({"release": true})),
            [
                "cargo fmt --all --check",
                "cargo clippy --workspace --all-targets -- -D warnings",
                "cargo xtask licenses --check",
                "cargo test --workspace",
                "cargo deny check",
                "desktop-file-validate packaging/linux/tech.idct.Clipra.desktop",
                "appstreamcli validate --no-net packaging/linux/tech.idct.Clipra.metainfo.xml",
            ]
        );
        assert_eq!(
            commands("deny", json!({"checks": ["licenses", "bans"]})),
            ["cargo deny check licenses bans"]
        );
        assert_eq!(
            commands(
                "budgets",
                json!({"only": ["seek-4k30", "cutout"], "machine": "minimum"})
            ),
            ["cargo xtask budgets --machine minimum --only seek-4k30,cutout"]
        );
        assert_eq!(
            commands("package", json!({"version": "v1.2.3", "skip_build": true})),
            ["cargo xtask package --version 1.2.3 --skip-build"]
        );
        assert_eq!(
            commands("desktop", json!({})),
            ["cargo build --release -p clipra", "cargo xtask desktop"]
        );
        assert_eq!(
            commands("run", json!({"build": false, "args": ["--version"]})),
            [format!(
                "{} --version",
                Path::new("target")
                    .join("debug")
                    .join(format!("clipra{}", std::env::consts::EXE_SUFFIX))
                    .display()
            )]
        );
        assert_eq!(
            commands("clean", json!({"dist": true})),
            ["cargo clean", "rm -rf dist"]
        );
    }

    /// An empty FFmpeg prefix, `ffmpeg-9.1/lib` in a scratch folder of the test's own.
    struct Prefix(PathBuf);

    impl Prefix {
        fn new(test: &str) -> Self {
            let scratch =
                std::env::temp_dir().join(format!("clipra-mcp-{test}-{}", std::process::id()));
            std::fs::create_dir_all(scratch.join("ffmpeg-9.1").join("lib")).unwrap();
            Self(scratch)
        }

        fn path(&self) -> PathBuf {
            self.0.join("ffmpeg-9.1")
        }
    }

    impl Drop for Prefix {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The flags of `CARGO_ENCODED_RUSTFLAGS`.
    fn rustflags(step: &Step) -> Vec<String> {
        step.var("CARGO_ENCODED_RUSTFLAGS")
            .map(|flags| {
                flags
                    .to_str()
                    .unwrap()
                    .split('\x1f')
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The linker flags of the RPATH to `lib`, as `cargo xtask budgets` builds with them.
    fn rpath(lib: &Path) -> Vec<String> {
        let mut flags = Vec::new();
        if cfg!(windows) {
            return flags;
        }
        if !cfg!(target_os = "macos") {
            flags.extend(["-C".into(), "link-arg=-Wl,--disable-new-dtags".into()]);
        }
        flags.extend([
            "-C".into(),
            format!("link-arg=-Wl,-rpath,{}", lib.display()),
        ]);
        flags
    }

    /// `ffmpeg_dir` builds the tests against the prefix in a target folder of their own, with
    /// an RPATH to its libraries, and leaves the library path alone (#123). With the prefix on
    /// `LD_LIBRARY_PATH`, the system's `ffmpeg` command that the tests make their media with
    /// loaded our libraries too and failed to start, and every test that needs that media
    /// skipped (`no ffmpeg CLI`).
    #[test]
    fn ffmpeg_dir_links_the_tests_to_the_prefix() {
        let scratch = Prefix::new("ffmpeg-dir-test");
        let prefix = scratch.path();
        let steps = steps(
            "test",
            json!({"test": "av1_fallback", "nocapture": true, "ffmpeg_dir": prefix.display().to_string()}),
        );
        let [test] = &steps[..] else {
            panic!("one step");
        };
        assert_eq!(
            test.label,
            "cargo test --workspace --test av1_fallback -- --nocapture"
        );
        assert_eq!(
            test.var("FFMPEG_DIR"),
            Some(&prefix.clone().into_os_string())
        );
        assert_eq!(
            test.var("CARGO_TARGET_DIR"),
            Some(
                &util::root()
                    .join("target")
                    .join("with-ffmpeg-9.1")
                    .into_os_string()
            )
        );
        assert_eq!(test.var("LD_LIBRARY_PATH"), None);
        assert_eq!(test.var("DYLD_LIBRARY_PATH"), None);
        let flags = rustflags(test);
        let rpath = rpath(&prefix.join("lib"));
        assert!(flags.ends_with(&rpath), "{flags:?}");
        if cfg!(windows) {
            // No RPATH there: the test binaries find the DLLs on PATH.
            let path = test.var("PATH").expect("PATH");
            assert_eq!(std::env::split_paths(path).next(), Some(prefix.join("bin")));
        } else {
            assert_eq!(test.var("PATH"), None);
        }
    }

    /// `run` builds the app as `test` builds the tests, in the same target folder, and starts
    /// it from there without the library path: the programs it opens (a video player for
    /// "Open", the file manager) keep the system's FFmpeg. `build` builds the same binary.
    #[test]
    fn ffmpeg_dir_runs_the_app_with_its_rpath() {
        let scratch = Prefix::new("ffmpeg-dir-run");
        let prefix = scratch.path();
        let ffmpeg_dir = prefix.display().to_string();
        let target = util::root().join("target").join("with-ffmpeg-9.1");
        let run = steps("run", json!({"ffmpeg_dir": ffmpeg_dir}));
        let [build, app] = &run[..] else {
            panic!("two steps");
        };
        assert_eq!(build.label, "cargo build -p clipra");
        assert_eq!(
            build.var("CARGO_TARGET_DIR"),
            Some(&target.clone().into_os_string())
        );
        assert_eq!(
            build.var("FFMPEG_DIR"),
            Some(&prefix.clone().into_os_string())
        );
        assert!(rustflags(build).ends_with(&rpath(&prefix.join("lib"))));
        let binary = Path::new("target")
            .join("with-ffmpeg-9.1")
            .join("debug")
            .join(format!("clipra{}", std::env::consts::EXE_SUFFIX));
        assert_eq!(app.label, binary.display().to_string());
        for name in [
            "FFMPEG_DIR",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "CARGO_TARGET_DIR",
        ] {
            assert_eq!(app.var(name), None, "{name}");
        }
        assert_eq!(app.var("PATH").is_some(), cfg!(windows));

        let only = steps("build", json!({"ffmpeg_dir": ffmpeg_dir}));
        assert_eq!(
            only[0].var("CARGO_TARGET_DIR"),
            Some(&target.into_os_string())
        );
        assert_eq!(rustflags(&only[0]), rustflags(build));
    }

    /// The RPATH adds to the compiler flags the call asks for; it can't add to an encoded list
    /// given in `env`, which would replace it.
    #[test]
    fn ffmpeg_dir_keeps_the_rustflags() {
        if cfg!(windows) {
            return;
        }
        let scratch = Prefix::new("ffmpeg-dir-flags");
        let ffmpeg_dir = scratch.path().display().to_string();
        let test = steps(
            "test",
            json!({"ffmpeg_dir": ffmpeg_dir, "env": {"RUSTFLAGS": " -C  target-cpu=native "}}),
        );
        let flags = rustflags(&test[0]);
        assert_eq!(flags[..2], ["-C", "target-cpu=native"], "{flags:?}");
        assert!(flags.ends_with(&rpath(&scratch.path().join("lib"))));
        assert!(
            plan(
                "test",
                json!({"ffmpeg_dir": ffmpeg_dir, "env": {"CARGO_ENCODED_RUSTFLAGS": "-Dwarnings"}})
            )
            .is_err()
        );
    }

    /// `software_gpu` runs the tests as CI does: it lets them accept a software rasterizer
    /// and, where it finds lavapipe, makes it the only Vulkan driver. It sets nothing else:
    /// the app picks its adapter itself, so a variable that names one would reach nothing.
    #[test]
    fn software_gpu_sets_what_ci_sets() {
        let env = software_gpu_env();
        let value = |name: &str| {
            env.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            value("CLIPRA_ALLOW_SOFTWARE_GPU"),
            Some(OsString::from("1"))
        );
        let icd = environment::lavapipe_icd();
        assert_eq!(
            value("VK_DRIVER_FILES"),
            icd.as_ref().map(|p| p.as_os_str().to_owned())
        );
        let mut keys: Vec<&str> = env.iter().map(|(key, _)| key.as_str()).collect();
        keys.sort_unstable();
        let expected: &[&str] = if icd.is_some() {
            &["CLIPRA_ALLOW_SOFTWARE_GPU", "VK_DRIVER_FILES"]
        } else {
            &["CLIPRA_ALLOW_SOFTWARE_GPU"]
        };
        assert_eq!(keys, expected);
    }
}
