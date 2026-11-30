//! Builds whisper.cpp (ggml-org/whisper.cpp, MIT) with CMake: the Vulkan backend for the GPU
//! and the CPU backend as the fallback, as static libraries, with Clipra's bridge
//! (`native/clipra_whisper.c`). The sources are pinned release tarballs, checked with SHA-256
//! and unpacked into `OUT_DIR` (ADR 0005): whisper.cpp v1.9.6 and, for the Vulkan backend, the
//! SPIR-V headers. Needs CMake, a C++ compiler, `curl` and `tar`, and for Vulkan the Vulkan
//! headers and loader and `glslc`.
//!
//! Environment:
//! - `CLIPRA_NO_WHISPER=1`: no whisper.cpp at all; `Whisper::load` says it is not available.
//!   For CI machines without the toolchain.
//! - `CLIPRA_WHISPER_VULKAN=0`: the CPU backend only.
//! - `CLIPRA_WHISPER_SOURCE`, `CLIPRA_SPIRV_HEADERS_SOURCE=<folder>`: unpacked source trees
//!   to build as they are (offline and Flatpak builds).
//! - `CLIPRA_WHISPER_TARBALL`, `CLIPRA_SPIRV_HEADERS_TARBALL=<file>`: the release tarballs,
//!   already downloaded.
//! - `CLIPRA_DEV_CACHE=<folder>`: where the tarballs are downloaded once and kept (default:
//!   `clipra-dev` in the user's cache folder), so clean builds and other checkouts don't fetch
//!   them again.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// A source release, pinned by SHA-256.
struct Release {
    /// Its folder in the dev cache, and in the tarball (`<root>/...`).
    cache: &'static str,
    root: &'static str,
    url: &'static str,
    sha256: &'static str,
    /// A file every source tree of it has.
    marker: &'static str,
    /// An unpacked source tree to use as it is, and a downloaded tarball.
    source_var: &'static str,
    tarball_var: &'static str,
}

const WHISPER: Release = Release {
    cache: "whisper.cpp",
    root: "whisper.cpp-1.9.6",
    url: "https://github.com/ggml-org/whisper.cpp/archive/refs/tags/v1.9.6.tar.gz",
    sha256: "7ab15dc88022d2425ad94dcffd8abbf1b6d7018089b4e48d6b40780738e0b445",
    marker: "include/whisper.h",
    source_var: "CLIPRA_WHISPER_SOURCE",
    tarball_var: "CLIPRA_WHISPER_TARBALL",
};

/// The SPIR-V headers of the Vulkan SDK 1.4.363.0 (KhronosGroup/SPIRV-Headers, MIT), which
/// ggml's Vulkan backend includes; header only.
const SPIRV_HEADERS: Release = Release {
    cache: "spirv-headers",
    root: "SPIRV-Headers-vulkan-sdk-1.4.363.0",
    url: "https://github.com/KhronosGroup/SPIRV-Headers/archive/refs/tags/vulkan-sdk-1.4.363.0.tar.gz",
    sha256: "5b3a0d099f5c7649e29c0938476c462e71d66ad89a0bde42fa1ba3eb476956c9",
    marker: "include/spirv/unified1/spirv.hpp",
    source_var: "CLIPRA_SPIRV_HEADERS_SOURCE",
    tarball_var: "CLIPRA_SPIRV_HEADERS_TARBALL",
};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(clipra_whisper)");
    for var in [
        "CLIPRA_NO_WHISPER",
        "CLIPRA_WHISPER_VULKAN",
        "CLIPRA_DEV_CACHE",
        WHISPER.source_var,
        WHISPER.tarball_var,
        SPIRV_HEADERS.source_var,
        SPIRV_HEADERS.tarball_var,
    ] {
        println!("cargo::rerun-if-env-changed={var}");
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=native");

    if is_set("CLIPRA_NO_WHISPER") {
        println!("cargo::warning=CLIPRA_NO_WHISPER is set: building without whisper.cpp");
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let vulkan = env::var("CLIPRA_WHISPER_VULKAN").as_deref() != Ok("0");
    let whisper = source(&WHISPER, &out);
    let spirv = vulkan.then(|| source(&SPIRV_HEADERS, &out));
    let lib = build(&whisper, spirv.as_deref(), &out);
    link(&lib, vulkan);
    println!("cargo::rustc-cfg=clipra_whisper");
}

fn is_set(var: &str) -> bool {
    env::var(var).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// The unpacked source tree of `release`.
fn source(release: &Release, out: &Path) -> PathBuf {
    if let Some(dir) = env::var_os(release.source_var) {
        let dir = PathBuf::from(dir);
        assert!(
            dir.join(release.marker).is_file(),
            "{}={} is not a {} source tree",
            release.source_var,
            dir.display(),
            release.root
        );
        return dir;
    }
    let unpacked = out.join("src").join(release.cache);
    let root = unpacked.join(release.root);
    let stamp = unpacked.join(format!("{}.unpacked", release.sha256));
    if stamp.is_file() && root.is_dir() {
        return root;
    }
    let tarball = match env::var_os(release.tarball_var) {
        Some(file) => PathBuf::from(file),
        None => download(release),
    };
    assert_eq!(
        release.sha256,
        sha256(&tarball),
        "{} does not match the SHA-256 of {}",
        tarball.display(),
        release.root
    );
    let _ = fs::remove_dir_all(&unpacked);
    fs::create_dir_all(&unpacked).expect("create the source folder");
    run(Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&unpacked));
    assert!(
        root.join(release.marker).is_file(),
        "the tarball has no {}",
        release.root
    );
    fs::write(&stamp, "").expect("mark the source unpacked");
    root
}

/// The release tarball in the dev cache, downloaded the first time.
fn download(release: &Release) -> PathBuf {
    let cache = env::var_os("CLIPRA_DEV_CACHE")
        .map(PathBuf::from)
        .or_else(|| user_cache().map(|c| c.join("clipra-dev")))
        .unwrap_or_else(|| PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")));
    let folder = cache.join(release.cache);
    let tarball = folder.join(format!("{}.tar.gz", release.root));
    if tarball.is_file() && sha256(&tarball) == release.sha256 {
        return tarball;
    }
    fs::create_dir_all(&folder).expect("create the download cache");
    let url = release.url;
    let part = folder.join(format!("{}.tar.gz.part", release.root));
    let status = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--retry",
            "3",
        ])
        .arg("--output")
        .arg(&part)
        .arg(url)
        .status();
    if !status.is_ok_and(|s| s.success()) {
        panic!(
            "Could not download {url} with curl. Download it to {} yourself, point {} at it, \
             or set CLIPRA_NO_WHISPER=1 to build without whisper.cpp.",
            tarball.display(),
            release.tarball_var
        );
    }
    assert_eq!(
        release.sha256,
        sha256(&part),
        "{url} does not match its pinned SHA-256"
    );
    fs::rename(&part, &tarball).expect("keep the tarball");
    tarball
}

/// The user's cache folder: `$XDG_CACHE_HOME`, `~/.cache` or `%LOCALAPPDATA%`.
fn user_cache() -> Option<PathBuf> {
    let var = |name: &str| {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        return var("LOCALAPPDATA");
    }
    var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|home| home.join(".cache")))
}

fn sha256(file: &Path) -> String {
    let bytes = fs::read(file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Configures and builds with CMake; returns the folder of the static libraries.
fn build(source: &Path, spirv: Option<&Path>, out: &Path) -> PathBuf {
    let native = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
        .join("native");
    let build = out.join("build");
    let on = |b: bool| if b { "ON" } else { "OFF" };
    let mut configure = Command::new("cmake");
    configure.arg("-S").arg(&native).arg("-B").arg(&build);
    if !build.join("CMakeCache.txt").is_file() && has_ninja() {
        configure.args(["-G", "Ninja"]);
    }
    configure
        .arg(format!("-DWHISPER_SOURCE={}", cmake_path(source)))
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg("-DBUILD_SHARED_LIBS=OFF")
        // Linked into position-independent Rust executables.
        .arg("-DCMAKE_POSITION_INDEPENDENT_CODE=ON")
        .arg(format!("-DGGML_VULKAN={}", on(spirv.is_some())))
        // Built for the machines Clipra runs on, not the one that builds it.
        .arg("-DGGML_NATIVE=OFF")
        .arg("-DGGML_OPENMP=OFF")
        // The version whisper_version() reports: "1.9.6", not "1.9.6-dev".
        .arg("-DWHISPER_BUILD_IS_DEV=OFF")
        .arg("-DWHISPER_BUILD_TESTS=OFF")
        .arg("-DWHISPER_BUILD_EXAMPLES=OFF")
        .arg("-DWHISPER_BUILD_SERVER=OFF")
        .arg("-DGGML_BUILD_TESTS=OFF")
        .arg("-DGGML_BUILD_EXAMPLES=OFF");
    if let Some(spirv) = spirv {
        configure.arg(format!("-DSPIRV_HEADERS_SOURCE={}", cmake_path(spirv)));
    }
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") {
        // x86-64-v3 (Haswell, Zen 1 and later) for the CPU fallback, as ggml's own builds.
        for feature in ["SSE42", "AVX", "AVX2", "FMA", "F16C", "BMI2"] {
            configure.arg(format!("-DGGML_{feature}=ON"));
        }
    }
    run(&mut configure);
    let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| "4".to_owned());
    run(Command::new("cmake").arg("--build").arg(&build).args([
        "--config",
        "Release",
        "--parallel",
        &jobs,
    ]));
    build.join("lib")
}

fn has_ninja() -> bool {
    Command::new("ninja")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A path CMake reads the same on every system.
fn cmake_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn link(lib: &Path, vulkan: bool) {
    println!("cargo::rustc-link-search=native={}", lib.display());
    let mut libs = vec!["clipra_whisper", "whisper", "ggml"];
    if vulkan {
        libs.push("ggml-vulkan");
    }
    libs.extend(["ggml-cpu", "ggml-base"]);
    for name in libs {
        println!("cargo::rustc-link-lib=static={name}");
    }
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if vulkan {
        if os == "windows" {
            if let Some(sdk) = env::var_os("VULKAN_SDK") {
                println!(
                    "cargo::rustc-link-search=native={}",
                    PathBuf::from(sdk).join("Lib").display()
                );
            }
            println!("cargo::rustc-link-lib=dylib=vulkan-1");
        } else {
            println!("cargo::rustc-link-lib=dylib=vulkan");
        }
    }
    if os == "macos" {
        println!("cargo::rustc-link-lib=dylib=c++");
    } else if target_env != "msvc" {
        println!("cargo::rustc-link-lib=dylib=stdc++");
    }
    if os == "linux" {
        println!("cargo::rustc-link-lib=dylib=m");
    }
}

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("could not run {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed with {status}");
}
