//! `cargo xtask budgets`: measures the performance budgets of ADR 0006 with `clipra-bench`
//! (roadmap M10-budgets), on this machine or on another one over ssh. The results go to
//! `docs/benchmarks.md` by hand.
//!
//! The binaries are built as the release packages build them, against our LGPL FFmpeg with
//! `lib/` found through their RPATH, into a bundle in `target/bench/bundle`:
//!
//! - `bin/clipra`, `bin/clipra-bench`;
//! - `lib/`: FFmpeg and the codec libraries the .tar.gz ships, and ONNX Runtime from
//!   `cargo xtask onnxruntime`;
//! - `models/`: Whisper base and DeepFilterNet 3 from the developer cache.
//!
//! The media are made once into the developer cache (`bench-media`) with the `ffmpeg` program.
//! With `--remote HOST` the bundle and the media are copied with rsync into `~/clipra-bench` on
//! HOST and run there: it needs no Rust, compiler or root, only glibc 2.44 or newer, Vulkan, the
//! system libraries of the .deb (libopenh264, libva, ...) and, for the start and timeline runs,
//! `kwin_wayland` or `sway`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util::{self, Args};
use crate::{ffmpeg, package};

/// The folder on a remote machine, in its home.
const REMOTE_DIR: &str = "clipra-bench";
/// The models the runs use, by their folder in the model store.
const MODELS: [&str; 2] = ["whisper-base", "deepfilternet3"];
const ONNX_VERSION: &str = "1.31.0";

pub fn task(mut args: Args) -> Result<()> {
    let remote = args.value("--remote")?;
    let machine = args.value("--machine")?.unwrap_or_else(|| {
        if remote.is_some() {
            "minimum".into()
        } else {
            "reference".into()
        }
    });
    let only = args.value("--only")?;
    let skip = args.value("--skip")?;
    let ffmpeg_dir = args.value("--ffmpeg")?.map(PathBuf::from);
    let skip_build = args.flag("--skip-build");
    args.finish()?;
    if !cfg!(target_os = "linux") {
        bail!("cargo xtask budgets builds the Linux bundle and runs on Linux");
    }
    for tool in ["readelf", "ffmpeg"] {
        if !util::has_program(tool) {
            bail!("{tool} is needed");
        }
    }

    let root = util::root();
    let prefix = match ffmpeg_dir {
        Some(dir) => {
            let dir = std::path::absolute(dir)?;
            ffmpeg::verify_prefix(&dir)?;
            dir
        }
        None => {
            let dir = ffmpeg::default_prefix(false);
            ffmpeg::build(&ffmpeg::Options {
                prefix: dir.clone(),
                programs: false,
                force: false,
            })?;
            dir
        }
    };
    let target = root.join("target/bench-build");
    if !skip_build {
        build(&root, &prefix, &target)?;
    }
    let bundle = root.join("target/bench/bundle");
    stage(&target.join("release"), &prefix, &bundle)?;

    let media = util::dev_cache()?.join("bench-media");
    util::run(
        Command::new(bundle.join("bin/clipra-bench"))
            .arg("media")
            .arg("--out")
            .arg(&media)
            .arg("--speech")
            .arg(root.join("tests/media/speech-english-16k.wav")),
    )?;

    let mut bench_args = vec!["run".to_string(), "--machine".into(), machine.clone()];
    for (flag, value) in [("--only", &only), ("--skip", &skip)] {
        if let Some(v) = value {
            bench_args.push(flag.into());
            bench_args.push(v.clone());
        }
    }
    let results = root.join("target/bench");
    match remote {
        None => {
            let json = results.join(format!("{machine}.json"));
            util::run(
                Command::new(bundle.join("bin/clipra-bench"))
                    .args(&bench_args)
                    .arg("--media")
                    .arg(&media)
                    .arg("--models")
                    .arg(bundle.join("models"))
                    .arg("--work")
                    .arg(results.join("work"))
                    .arg("--json")
                    .arg(&json),
            )?;
            println!("results: {}", json.display());
        }
        Some(host) => {
            for tool in ["ssh", "rsync"] {
                if !util::has_program(tool) {
                    bail!("{tool} is needed for --remote");
                }
            }
            util::run(
                Command::new("ssh")
                    .arg(&host)
                    .arg(format!("mkdir -p {REMOTE_DIR}")),
            )?;
            let mut copy = Command::new("rsync");
            copy.args(["-a", "--delete"])
                .arg(bundle.join("bin"))
                .arg(bundle.join("lib"))
                .arg(bundle.join("models"))
                .arg(format!("{host}:{REMOTE_DIR}/"));
            util::run(&mut copy)?;
            let mut copy_media = Command::new("rsync");
            copy_media
                .args(["-a", "--delete", "--exclude", "part-*"])
                .arg(format!("{}/", media.display()))
                .arg(format!("{host}:{REMOTE_DIR}/media/"));
            util::run(&mut copy_media)?;
            let remote_json = format!("{REMOTE_DIR}/work/report.json");
            let line = std::iter::once(format!("{REMOTE_DIR}/bin/clipra-bench"))
                .chain(bench_args.iter().map(util::shell_quote))
                .chain([
                    format!("--media {REMOTE_DIR}/media"),
                    format!("--models {REMOTE_DIR}/models"),
                    format!("--work {REMOTE_DIR}/work"),
                    format!("--json {remote_json}"),
                ])
                .collect::<Vec<_>>()
                .join(" ");
            util::run(Command::new("ssh").arg(&host).arg(line))?;
            fs::create_dir_all(&results)?;
            let json = results.join(format!("{machine}-{}.json", host.replace(['/', ':'], "_")));
            util::run(
                Command::new("rsync")
                    .arg(format!("{host}:{remote_json}"))
                    .arg(&json),
            )?;
            println!("results: {}", json.display());
        }
    }
    Ok(())
}

/// Builds `clipra` and `clipra-bench` against `prefix` with the release packages' RPATH, in a
/// target folder of their own (the usual one keeps building against the system FFmpeg).
fn build(root: &Path, prefix: &Path, target: &Path) -> Result<()> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    for package in ["clipra", "clipra-bench"] {
        util::run(
            Command::new(&cargo)
                .args([
                    "rustc",
                    "--release",
                    "--locked",
                    "-p",
                    package,
                    "--bin",
                    package,
                ])
                .args(["--", "-C", "link-arg=-Wl,--disable-new-dtags"])
                .args(["-C", "link-arg=-Wl,-rpath,$ORIGIN/../lib"])
                .env("FFMPEG_DIR", prefix)
                .env("CARGO_TARGET_DIR", target)
                .current_dir(root),
        )?;
    }
    Ok(())
}

/// Puts the binaries, their libraries, ONNX Runtime and the models into `bundle`.
fn stage(release: &Path, prefix: &Path, bundle: &Path) -> Result<()> {
    util::remove_dir(&bundle.join("bin"))?;
    util::remove_dir(&bundle.join("lib"))?;
    let mut libs: BTreeMap<String, PathBuf> = BTreeMap::new();
    for name in ["clipra", "clipra-bench"] {
        let binary = release.join(name);
        if !binary.is_file() {
            bail!(
                "{} is missing: build it (without --skip-build)",
                binary.display()
            );
        }
        libs.extend(package::shipped_libraries(&binary, prefix)?);
        util::install(&binary, &bundle.join("bin").join(name), 0o755)?;
    }
    for (soname, path) in &libs {
        util::install(
            &fs::canonicalize(path)?,
            &bundle.join("lib").join(soname),
            0o755,
        )?;
    }
    let cache = util::dev_cache()?;
    let onnx = cache.join("onnxruntime").join(ONNX_VERSION).join("lib");
    let runtime = onnx.join(format!("libonnxruntime.so.{ONNX_VERSION}"));
    if runtime.is_file() {
        // Found as `lib/libonnxruntime.so` beside `bin/` (ADR 0005, decision 7).
        util::install(&runtime, &bundle.join("lib/libonnxruntime.so"), 0o755)?;
        let providers = onnx.join("libonnxruntime_providers_shared.so");
        if providers.is_file() {
            util::install(
                &providers,
                &bundle.join("lib").join(providers.file_name().unwrap()),
                0o755,
            )?;
        }
    } else {
        println!(
            "warning: no ONNX Runtime in {} (`cargo xtask onnxruntime`): voice cleanup and Cutout \
             will not be measured",
            onnx.display()
        );
    }
    for model in MODELS {
        let from = cache.join("models").join(model);
        let to = bundle.join("models").join(model);
        if !from.is_dir() {
            println!(
                "warning: {} is missing (the app's AI models screen, or CLIPRA_FETCH_MODELS=1 for \
                 the tests, downloads it): its run will not be measured",
                from.display()
            );
            continue;
        }
        if !to.is_dir() {
            util::copy_tree(&from, &to).with_context(|| format!("copy {model}"))?;
        }
    }
    Ok(())
}
