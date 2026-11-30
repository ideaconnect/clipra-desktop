//! `cargo xtask onnxruntime [--prefix <folder>]`: builds ONNX Runtime 1.31.0 (MIT) from its
//! pinned source as the shared library `clipra-ml` loads (ADR 0005): the CPU execution provider
//! and the WebGPU one, with Dawn (BSD-3-Clause) linked in, on Vulkan (on Windows too);
//! without telemetry (`onnxruntime_USE_TELEMETRY=OFF`, so the 1DS SDK and its HTTP stack are not
//! built), Python, tests or benchmarks.
//!
//! It installs into the developer cache (`$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`,
//! then `onnxruntime/1.31.0`), where `clipra-ml` finds it, or into `--prefix` (the Flatpak's
//! `/app`, a release package). Needs CMake, a C++ compiler, Ninja (optional), Python 3, `git`,
//! `patch`, `curl` and `tar`, and the network: ONNX Runtime's CMake fetches its pinned
//! dependencies (`cmake/deps.txt`, each checked with SHA-1) and Dawn's into the build folder
//! (`onnxruntime/build-1.31.0/_deps` in the cache), which is kept, so the next run builds only
//! what changed. Offline and Flatpak builds provide them there, or one by one with
//! `FETCHCONTENT_SOURCE_DIR_<NAME>`.
//!
//! The source: Microsoft's repository (github.com/microsoft/onnxruntime) answers 404 since
//! November 2026. The tag `v1.31.0` (commit 402979ac1bef89dcd55add41eaa7277c407599eb, signed by
//! an ONNX Runtime maintainer and verified by GitHub) is kept in pyke's copy of the repository,
//! which `ort` builds from; its tarball is pinned here by SHA-256.
//!
//! Environment:
//! - `CLIPRA_ONNXRUNTIME_SOURCE=<folder>`: an unpacked source tree to build as it is.
//! - `CLIPRA_ONNXRUNTIME_TARBALL=<file>`: the source tarball, already downloaded.
//! - `NUM_JOBS`: parallel compile jobs.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fetch::{Pinned, dev_cache, fetch, has, run, sha256};

pub const VERSION: &str = "1.31.0";

const SOURCE: Pinned = Pinned {
    url: "https://github.com/pykeio/onnxruntime/archive/refs/tags/v1.31.0.tar.gz",
    sha256: "a7e84230b5d509e48fbd6b73c2453a56345ccb22da34a46dac1f0cb4a2d6507b",
};
const ROOT: &str = "onnxruntime-1.31.0";

pub fn main(args: &[String]) {
    let cache = dev_cache().join("onnxruntime");
    let mut prefix = cache.join(VERSION);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--prefix" => {
                i += 1;
                prefix = PathBuf::from(args.get(i).expect("--prefix <folder>"));
            }
            other => panic!("unknown option {other}"),
        }
        i += 1;
    }
    for tool in ["cmake", "git", "patch"] {
        assert!(has(tool), "`{tool}` is needed to build ONNX Runtime");
    }
    let source = source(&cache);
    let build = cache.join(format!("build-{VERSION}"));
    configure(&source, &build, &prefix);
    let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| {
        std::thread::available_parallelism()
            .map(|n| n.get().to_string())
            .unwrap_or_else(|_| "4".into())
    });
    run(Command::new("cmake").arg("--build").arg(&build).args([
        "--config",
        "Release",
        "--parallel",
        &jobs,
    ]));
    run(Command::new("cmake")
        .arg("--install")
        .arg(&build)
        .args(["--config", "Release"]));
    println!(
        "ONNX Runtime {VERSION} with the WebGPU execution provider is in {}",
        prefix.display()
    );
}

/// The unpacked source tree.
fn source(cache: &Path) -> PathBuf {
    if let Some(dir) = env::var_os("CLIPRA_ONNXRUNTIME_SOURCE") {
        let dir = PathBuf::from(dir);
        assert!(
            dir.join("cmake/CMakeLists.txt").is_file(),
            "CLIPRA_ONNXRUNTIME_SOURCE={} is not an ONNX Runtime source tree",
            dir.display()
        );
        return dir;
    }
    let tarball = match env::var_os("CLIPRA_ONNXRUNTIME_TARBALL") {
        Some(file) => {
            let file = PathBuf::from(file);
            assert_eq!(
                SOURCE.sha256,
                sha256(&file),
                "{} is not the pinned ONNX Runtime {VERSION} source",
                file.display()
            );
            file
        }
        None => fetch(&SOURCE, &cache.join(format!("{ROOT}.tar.gz"))),
    };
    let unpacked = cache.join("src");
    let root = unpacked.join(ROOT);
    let stamp = unpacked.join(format!("{}.unpacked", SOURCE.sha256));
    if stamp.is_file() && root.is_dir() {
        return root;
    }
    let _ = fs::remove_dir_all(&unpacked);
    fs::create_dir_all(&unpacked).expect("create the source folder");
    run(Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&unpacked));
    assert!(
        root.join("cmake/CMakeLists.txt").is_file(),
        "the tarball has no {ROOT}"
    );
    fs::write(&stamp, "").expect("mark the source unpacked");
    root
}

/// A path CMake reads the same on every system.
fn cmake_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn configure(source: &Path, build: &Path, prefix: &Path) {
    let mut cmake = Command::new("cmake");
    cmake
        .arg("-S")
        .arg(source.join("cmake"))
        .arg("-B")
        .arg(build)
        // ONNX Runtime turns warnings into errors; newer compilers than its CI warn more.
        .arg("--compile-no-warning-as-error");
    if !build.join("CMakeCache.txt").is_file() && has("ninja") {
        cmake.args(["-G", "Ninja"]);
    }
    let python = ["python3", "python"]
        .into_iter()
        .find(|p| has(p))
        .expect("Python 3 (Dawn fetches its dependencies with a script)");
    let defines = [
        "CMAKE_BUILD_TYPE=Release".to_owned(),
        format!("CMAKE_INSTALL_PREFIX={}", cmake_path(prefix)),
        "CMAKE_INSTALL_LIBDIR=lib".to_owned(),
        // Some of the pinned dependencies still ask for CMake older than 3.5.
        "CMAKE_POLICY_VERSION_MINIMUM=3.5".to_owned(),
        format!("Python_EXECUTABLE={python}"),
        "onnxruntime_BUILD_SHARED_LIB=ON".to_owned(),
        "onnxruntime_USE_WEBGPU=ON".to_owned(),
        // Dawn linked into the one library.
        "onnxruntime_BUILD_DAWN_SHARED_LIBRARY=OFF".to_owned(),
        // On Windows, Dawn on Vulkan rather than D3D12: the same backend as on Linux, and no
        // DirectX Shader Compiler (LLVM/NCSA license) or Agility SDK in the build (ADR 0002).
        // Linux always uses Vulkan; these only change Windows builds.
        "onnxruntime_ENABLE_DAWN_BACKEND_VULKAN=ON".to_owned(),
        "onnxruntime_ENABLE_DAWN_BACKEND_D3D12=OFF".to_owned(),
        // No telemetry (ADR 0005): neither the 1DS SDK nor Windows TraceLogging.
        "onnxruntime_USE_TELEMETRY=OFF".to_owned(),
        "onnxruntime_ENABLE_PYTHON=OFF".to_owned(),
        "onnxruntime_BUILD_UNIT_TESTS=OFF".to_owned(),
        "onnxruntime_RUN_ONNX_TESTS=OFF".to_owned(),
        "onnxruntime_BUILD_BENCHMARKS=OFF".to_owned(),
        "onnxruntime_USE_MIMALLOC=OFF".to_owned(),
        "onnxruntime_DEV_MODE=OFF".to_owned(),
    ];
    for define in defines {
        cmake.arg(format!("-D{define}"));
    }
    run(&mut cmake);
}
