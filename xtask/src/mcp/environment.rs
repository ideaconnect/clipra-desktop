//! The `environment` tool: what the build needs and what is built, so that an agent knows which
//! tools can run here and what to make first.

use std::ffi::OsStr;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use super::jobs::{self, Jobs};
use super::report::duration;
use crate::{ffmpeg, onnxruntime, util};

/// The programs the tools start, and which tools need them.
const PROGRAMS: &[(&str, &str)] = &[
    ("cargo-deny", "deny, check"),
    ("cmake", "build and test (whisper.cpp, Marian), onnxruntime"),
    ("c++", "build and test (whisper.cpp, Marian), onnxruntime"),
    (
        "glslc",
        "build and test (whisper.cpp on Vulkan; env CLIPRA_NO_WHISPER=1 builds without it)",
    ),
    ("pkg-config", "build (the system FFmpeg), ffmpeg"),
    ("curl", "ffmpeg, onnxruntime, models (downloads)"),
    ("tar", "ffmpeg, onnxruntime, package"),
    ("patch", "ffmpeg, onnxruntime"),
    ("make", "ffmpeg"),
    ("nasm", "ffmpeg"),
    ("git", "onnxruntime"),
    ("python3", "onnxruntime"),
    ("ninja", "onnxruntime (optional, faster)"),
    ("uv", "models"),
    ("readelf", "ffmpeg, package"),
    ("objdump", "package"),
    ("strip", "package"),
    ("rpmbuild", "package (.rpm)"),
    ("dpkg-deb", "package (.deb)"),
    (
        "desktop-file-validate",
        "validate_packaging, check with release",
    ),
    ("appstreamcli", "validate_packaging, check with release"),
    ("flatpak-builder", "flatpak_build"),
    ("flatpak", "flatpak_lint"),
    ("rsync", "budgets with remote"),
    ("ssh", "budgets with remote"),
    ("kwin_wayland", "budgets (or sway)"),
    ("sway", "budgets (or kwin_wayland)"),
];

/// The environment variables that change what the build and the tests do.
const SWITCHES: &[&str] = &[
    "CLIPRA_NO_WHISPER",
    "CLIPRA_NO_MARIAN",
    "CLIPRA_NO_RNNOISE",
    "CLIPRA_NO_ONNX",
    "CLIPRA_FETCH_MODELS",
    "CLIPRA_ALLOW_SOFTWARE_GPU",
    "CLIPRA_DEV_CACHE",
    "CLIPRA_ONNXRUNTIME",
    "FFMPEG_DIR",
    "VK_DRIVER_FILES",
    "WGPU_ADAPTER_NAME",
    "RUST_LOG",
    "CARGO_TARGET_DIR",
];

pub fn report(jobs: &Jobs) -> String {
    let root = jobs.root();
    let mut out = String::new();
    let version = workspace_version(root).unwrap_or_else(|| "(version unknown)".into());
    let _ = writeln!(out, "Clipra Desktop {version} in {}", root.display());
    if let Some(branch) = capture(root, "git", &["rev-parse", "--abbrev-ref", "HEAD"]) {
        let head = capture(root, "git", &["log", "-1", "--format=%h %s"]).unwrap_or_default();
        let changed = capture(root, "git", &["status", "--porcelain"])
            .map_or(0, |s| s.lines().filter(|l| !l.is_empty()).count());
        let changes = match changed {
            0 => "no changes".to_string(),
            n => format!("{n} changed files"),
        };
        let _ = writeln!(out, "Git: {branch} at {head} ({changes})");
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let rustc = capture(root, "rustc", &["--version"]).unwrap_or_else(|| "no rustc".into());
    let cargo = capture(root, &cargo, &["--version"]).unwrap_or_else(|| "no cargo".into());
    let _ = writeln!(out, "Rust: {rustc}, {cargo}");

    let _ = writeln!(out, "\nBuilt:");
    let exe = format!("clipra{}", std::env::consts::EXE_SUFFIX);
    let cache = util::dev_cache().ok();
    let mut built = vec![
        (
            "the app, development build",
            root.join("target").join("debug").join(&exe),
            "build",
        ),
        (
            "the app, release build",
            root.join("target").join("release").join(&exe),
            "build {release: true}",
        ),
        ("our FFmpeg", ffmpeg::default_prefix(false), "ffmpeg"),
        (
            "the FFmpeg programs",
            ffmpeg::default_prefix(true),
            "ffmpeg {programs: true}",
        ),
    ];
    if let Some(cache) = &cache {
        built.push((
            "ONNX Runtime",
            cache.join("onnxruntime").join(onnxruntime::VERSION),
            "onnxruntime",
        ));
    }
    for (what, path, tool) in built {
        let _ = match age(&path) {
            Some(age) => writeln!(out, "  {what}: {} ({age} old)", shown(root, &path)),
            None => writeln!(out, "  {what}: missing (make it with {tool})"),
        };
    }
    let mut packages: Vec<String> = fs::read_dir(root.join("dist"))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let size = e.metadata().ok()?.len();
                    Some(format!(
                        "{} ({:.1} MB)",
                        e.file_name().to_string_lossy(),
                        size as f64 / 1e6
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    packages.sort();
    let _ = if packages.is_empty() {
        writeln!(out, "  packages: none in dist/ (make them with package)")
    } else {
        writeln!(out, "  packages in dist/: {}", packages.join(", "))
    };

    if let Some(cache) = &cache {
        let mut models: Vec<String> = fs::read_dir(cache.join("models"))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        let models = if models.is_empty() {
            "none (test with fetch_models downloads those the tests need)".to_string()
        } else {
            models.join(", ")
        };
        let _ = writeln!(
            out,
            "\nDeveloper cache: {}\n  models: {models}",
            cache.display()
        );
    }

    let set: Vec<String> = SWITCHES
        .iter()
        .filter_map(|name| Some(format!("{name}={}", std::env::var(name).ok()?)))
        .collect();
    let _ = writeln!(
        out,
        "\nEnvironment switches every job gets: {}",
        if set.is_empty() {
            "none".to_string()
        } else {
            set.join(", ")
        }
    );
    let _ = writeln!(
        out,
        "Software Vulkan driver for software_gpu: {}",
        lavapipe_icd().map_or_else(
            || "not found (Mesa's lavapipe, mesa-vulkan-drivers on Fedora)".to_string(),
            |p| p.display().to_string()
        )
    );

    let (found, missing): (Vec<_>, Vec<_>) = PROGRAMS
        .iter()
        .partition(|(name, _)| find_program(name).is_some());
    let found: Vec<&str> = found.iter().map(|(name, _)| *name).collect();
    let _ = writeln!(out, "\nPrograms found: {}", found.join(", "));
    if !missing.is_empty() {
        let _ = writeln!(out, "Programs missing (and the tools that need them):");
        for (name, used) in missing {
            let _ = writeln!(out, "  {name}: {used}");
        }
    }

    let running = jobs.running();
    if !running.is_empty() {
        let _ = writeln!(out, "\nRunning jobs:");
        for job in running {
            let state = job.state();
            let _ = writeln!(
                out,
                "  job {} {}: {} so far, now `{}`",
                job.id,
                job.tool,
                duration(job.elapsed(&state)),
                job.running_step(&state).unwrap_or_default()
            );
        }
    }
    out
}

/// The version in `[workspace.package]` of the root `Cargo.toml`.
fn workspace_version(root: &Path) -> Option<String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let section = manifest.split("[workspace.package]").nth(1)?;
    let line = section
        .lines()
        .take_while(|l| !l.starts_with('['))
        .find(|l| l.trim_start().starts_with("version"))?;
    Some(line.split('"').nth(1)?.to_string())
}

/// The first line of a quick command's output, if it succeeds.
fn capture(root: &Path, program: impl AsRef<OsStr>, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(root)
        .env("PATH", jobs::search_path())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// How long ago a file or folder was last changed, if it exists.
fn age(path: &Path) -> Option<String> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let age = SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default();
    Some(duration(age))
}

fn shown(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// A program on the search path the jobs get.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&jobs::search_path())
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

/// Mesa's software Vulkan driver (lavapipe), for the GPU tests on a machine without a GPU, as
/// CI runs them.
pub fn lavapipe_icd() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let dirs = [
        "/usr/share/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
    ];
    dirs.iter().find_map(|dir| {
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("lvp_icd") && n.ends_with(".json"))
            })
            .collect();
        found.sort();
        let native = found
            .iter()
            .find(|p| p.to_string_lossy().contains(std::env::consts::ARCH));
        native.or(found.first()).cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_of_this_workspace() {
        let version = workspace_version(&util::root()).unwrap();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_report_names_what_is_built() {
        let jobs = Jobs::new(&util::root());
        let text = report(&jobs);
        assert!(text.starts_with("Clipra Desktop "), "{text}");
        assert!(text.contains("our FFmpeg: "), "{text}");
        assert!(text.contains("Programs found: "), "{text}");
    }
}
