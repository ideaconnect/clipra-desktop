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
//!   them again. Marian's built libraries are kept there too (below).
//!
//! It also builds Marian NMT (browsermt/marian-dev, MIT) for offline caption translation on the
//! CPU, with Clipra's bridge (`native/marian/clipra_marian.cpp`), from the GitHub archives of
//! Marian and the submodules a CPU build needs (sentencepiece, intgemm, ruy, cpuinfo,
//! simd_utils) at the commits the mobile app pins, checked with SHA-256 (ADR 0005, mobile ADR
//! 0007):
//! - `CLIPRA_NO_MARIAN=1`: no Marian; `Marian::open` says it is not available.
//! - `CLIPRA_MARIAN_SOURCE=<folder>`: Marian's source tree with its submodules in place, to
//!   build as it is (offline and Flatpak builds).
//!
//! Marian takes minutes to compile, so its finished libraries are kept in the developer cache
//! (`marian-built/<key>`, `build/kept.rs`) and taken from there by the next build: clippy's after
//! the tests', another checkout's, CI's next run. The key covers this script, `native/marian`,
//! the compilers, CMake, the target and the compiler flags; when one of them changes, Marian is
//! compiled again from nothing. `marian-built` can be deleted at any time, and `cargo clean`
//! (`make clean`) leaves it. MSVC builds and builds with `CLIPRA_MARIAN_SOURCE` neither keep nor
//! take libraries. To work on the bridge, point `CLIPRA_MARIAN_SOURCE` at an unpacked tree:
//! CMake then compiles only what changed.
//!
//! The Flatpak builds without network: its manifest (`packaging/flatpak/tech.idct.Clipra.yml`,
//! module `clipra`) unpacks the archives pinned here and sets the `_SOURCE` variables to them;
//! `cargo test -p xtask` checks that it pins the same archives.
//!
//! And RNNoise (xiph/rnnoise v0.2, BSD-3-Clause), the lite engine of AI voice cleanup, from the
//! sources and weights vendored in `native/rnnoise` (see its `SOURCE.md`):
//! - `CLIPRA_NO_RNNOISE=1`: no RNNoise; `RnNoise::new` says it is not available.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "build/kept.rs"]
mod kept;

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

/// A part of Marian's source tree: a GitHub repository's archive at a commit, pinned by SHA-256,
/// unpacked at `path` of the tree (as mobile's ml/translate/build.gradle.kts does).
struct Part {
    repo: &'static str,
    commit: &'static str,
    sha256: &'static str,
    path: &'static str,
}

const MARIAN_PARTS: [Part; 6] = [
    Part {
        repo: "browsermt/marian-dev",
        commit: "2781d735d4a10dca876d61be587afdab2726293c",
        sha256: "96f3f31a79899f26217b5fa0a78d6e8a6bc5e7a8e4c50de7bde4c3fa2858999d",
        path: "",
    },
    Part {
        repo: "browsermt/sentencepiece",
        commit: "ae41b7740d7006596bb9257e83340b2620db9d00",
        sha256: "4d2148ae7e240cd113586004d2cf0102f7ab1bae363b91b2934ee83c5ae3dbbe",
        path: "src/3rd_party/sentencepiece",
    },
    Part {
        repo: "kpu/intgemm",
        commit: "f7401513da71758dacce52fed1c7855549abee59",
        sha256: "8e827c445dbb1b117a9667616bac23b3c945e626da0a3466786cfd058ed2f41d",
        path: "src/3rd_party/intgemm",
    },
    Part {
        repo: "google/ruy",
        commit: "2d950b3bfa7ebfbe7a97ecb44b1cc4da5ac1d6f0",
        sha256: "6593ec4323ae69e542bde97711d5680069cb802301512063289b1103c5374244",
        path: "src/3rd_party/ruy",
    },
    Part {
        repo: "pytorch/cpuinfo",
        commit: "5916273f79a21551890fd3d56fc5375a78d1598d",
        sha256: "f3c16d5d393d6d1fa6b6ed8621dd0a535552df9bc88cbba739375dde38a93142",
        path: "src/3rd_party/ruy/third_party/cpuinfo",
    },
    Part {
        repo: "browsermt/simd_utils",
        commit: "d0793d86aea9036a5bc77b9ca7791dff024168ca",
        sha256: "829325e164ee2be5dffed51ccf8cc4b776edbb4269d174e79f6708fd89fca59f",
        path: "src/3rd_party/simd_utils",
    },
];

/// What Marian reports as its version: the pinned commit and its date.
const MARIAN_REVISION: &str = "2781d735 2024-05-12";

/// The variables CMake takes the compilers and their flags from.
const COMPILER_VARS: [&str; 4] = ["CC", "CXX", "CFLAGS", "CXXFLAGS"];

fn main() {
    println!("cargo::rustc-check-cfg=cfg(clipra_whisper)");
    println!("cargo::rustc-check-cfg=cfg(clipra_marian)");
    println!("cargo::rustc-check-cfg=cfg(clipra_rnnoise)");
    for var in [
        "CLIPRA_NO_RNNOISE",
        "CLIPRA_NO_MARIAN",
        "CLIPRA_MARIAN_SOURCE",
        "CLIPRA_NO_WHISPER",
        "CLIPRA_WHISPER_VULKAN",
        "CLIPRA_DEV_CACHE",
        WHISPER.source_var,
        WHISPER.tarball_var,
        SPIRV_HEADERS.source_var,
        SPIRV_HEADERS.tarball_var,
    ]
    .into_iter()
    .chain(COMPILER_VARS)
    {
        println!("cargo::rerun-if-env-changed={var}");
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=build/kept.rs");
    println!("cargo::rerun-if-changed=native");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut cpp = false;
    if is_set("CLIPRA_NO_WHISPER") {
        println!("cargo::warning=CLIPRA_NO_WHISPER is set: building without whisper.cpp");
    } else {
        let vulkan = env::var("CLIPRA_WHISPER_VULKAN").as_deref() != Ok("0");
        let whisper = source(&WHISPER, &out);
        let spirv = vulkan.then(|| source(&SPIRV_HEADERS, &out));
        let lib = build(&whisper, spirv.as_deref(), &out);
        link(&lib, vulkan);
        println!("cargo::rustc-cfg=clipra_whisper");
        cpp = true;
    }
    if is_set("CLIPRA_NO_MARIAN") {
        println!("cargo::warning=CLIPRA_NO_MARIAN is set: building without Marian");
    } else {
        let lib = marian(&out);
        link_marian(&lib);
        println!("cargo::rustc-cfg=clipra_marian");
        cpp = true;
    }
    if cpp {
        link_cpp_runtime();
    }
    if is_set("CLIPRA_NO_RNNOISE") {
        println!("cargo::warning=CLIPRA_NO_RNNOISE is set: building without RNNoise");
    } else {
        let lib = build_rnnoise(&out);
        println!("cargo::rustc-link-search=native={}", lib.display());
        println!("cargo::rustc-link-lib=static=clipra_rnnoise");
        if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
            println!("cargo::rustc-link-lib=dylib=m");
        }
        println!("cargo::rustc-cfg=clipra_rnnoise");
    }
}

/// Configures and builds the vendored RNNoise with CMake; returns the folder of its static
/// library.
fn build_rnnoise(out: &Path) -> PathBuf {
    let native = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
        .join("native")
        .join("rnnoise");
    let build = out.join("rnnoise-build");
    let mut configure = Command::new("cmake");
    configure.arg("-S").arg(&native).arg("-B").arg(&build);
    if !build.join("CMakeCache.txt").is_file() && use_ninja() {
        configure.args(["-G", "Ninja"]);
    }
    configure
        .arg("-DCMAKE_BUILD_TYPE=Release")
        // Linked into position-independent Rust executables.
        .arg("-DCMAKE_POSITION_INDEPENDENT_CODE=ON");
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

/// Ninja when it is installed, except for MSVC targets: Ninja builds with the first C compiler on
/// the PATH, which on a Windows machine can be MinGW's GCC (its objects don't link with MSVC's
/// runtime), while CMake's default Visual Studio generator finds MSVC itself.
fn use_ninja() -> bool {
    env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") && has_ninja()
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
    let hint = format!(
        "point {} at it, or set CLIPRA_NO_WHISPER=1 to build without whisper.cpp",
        release.tarball_var
    );
    fetch(
        release.cache,
        &format!("{}.tar.gz", release.root),
        release.url,
        release.sha256,
        &hint,
    )
}

/// The file `name` in the dev cache's `folder`, downloaded from `url` the first time and
/// checked against `sha256`; `hint` says what else to do when it can't be downloaded.
fn fetch(folder: &str, name: &str, url: &str, sha: &str, hint: &str) -> PathBuf {
    let folder = dev_cache().join(folder);
    let tarball = folder.join(name);
    if tarball.is_file() && sha256(&tarball) == sha {
        return tarball;
    }
    fs::create_dir_all(&folder).expect("create the download cache");
    let part = folder.join(format!("{name}.part"));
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
            "Could not download {url} with curl. Download it to {} yourself, {hint}.",
            tarball.display(),
        );
    }
    assert_eq!(
        sha,
        sha256(&part),
        "{url} does not match its pinned SHA-256"
    );
    fs::rename(&part, &tarball).expect("keep the tarball");
    tarball
}

/// The developer cache: `$CLIPRA_DEV_CACHE`, else `clipra-dev` in the user's cache folder, else
/// `OUT_DIR`.
fn dev_cache() -> PathBuf {
    env::var_os("CLIPRA_DEV_CACHE")
        .map(PathBuf::from)
        .or_else(|| user_cache().map(|c| c.join("clipra-dev")))
        .unwrap_or_else(|| PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")))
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
    kept::sha256(file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()))
}

/// Configures and builds with CMake; returns the folder of the static libraries.
fn build(source: &Path, spirv: Option<&Path>, out: &Path) -> PathBuf {
    let native = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
        .join("native");
    let build = out.join("build");
    let on = |b: bool| if b { "ON" } else { "OFF" };
    let mut configure = Command::new("cmake");
    configure.arg("-S").arg(&native).arg("-B").arg(&build);
    if !build.join("CMakeCache.txt").is_file() && use_ninja() {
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
    if spirv.is_some() {
        drop_stale_shaders(&build, &jobs);
    }
    run(Command::new("cmake").arg("--build").arg(&build).args([
        "--config",
        "Release",
        "--parallel",
        &jobs,
    ]));
    build.join("lib")
}

/// Deletes the Vulkan shaders ggml generated with an earlier `vulkan-shaders-gen`, so that the
/// build generates them again. ggml's CMake regenerates them only when their sources change,
/// not when the generator does, and the generator changes with `glslc`: ggml checks which
/// shader types `glslc` supports at configure time and builds the generator with them. After
/// an update to a `glslc` with the FP4 types, `ggml-vulkan.cpp` asks for shaders the old header
/// doesn't have and fails ("'arr_dmmv_mxfp4_f32_f32_ocp_len' was not declared"). So the
/// generator is built first, and the shaders are deleted when its SHA-256 differs from the one
/// they were generated with; a build folder from before this check has none, and regenerates
/// them once.
fn drop_stale_shaders(build: &Path, jobs: &str) {
    run(Command::new("cmake").arg("--build").arg(build).args([
        "--config",
        "Release",
        "--parallel",
        jobs,
        "--target",
        "vulkan-shaders-gen",
    ]));
    // Where ggml installs it: `<build folder>/<config>` (`_ggml_vk_genshaders_dir`).
    let generator = build
        .join("Release")
        .join(format!("vulkan-shaders-gen{}", env::consts::EXE_SUFFIX));
    assert!(
        generator.is_file(),
        "vulkan-shaders-gen is not at {}: update drop_stale_shaders in build.rs for this whisper.cpp",
        generator.display()
    );
    let hash = sha256(&generator);
    let stamp = build.join("vulkan-shaders-gen.sha256");
    if fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == hash) {
        return;
    }
    let generated = build
        .join("whisper")
        .join("ggml")
        .join("src")
        .join("ggml-vulkan");
    let mut dropped = 0;
    for entry in fs::read_dir(&generated).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let removed = if name == "vulkan-shaders.spv" {
            fs::remove_dir_all(&path)
        } else if name == "ggml-vulkan-shaders.hpp"
            || name.ends_with(".comp.cpp")
            || name.ends_with(".comp.cpp.d")
        {
            fs::remove_file(&path)
        } else {
            continue;
        };
        removed.unwrap_or_else(|e| panic!("delete {}: {e}", path.display()));
        dropped += 1;
    }
    if dropped > 0 {
        println!(
            "cargo::warning=vulkan-shaders-gen changed (a new glslc?): generating whisper.cpp's Vulkan shaders again"
        );
    }
    fs::write(&stamp, &hash).unwrap_or_else(|e| panic!("write {}: {e}", stamp.display()));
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
    if os == "linux" {
        println!("cargo::rustc-link-lib=dylib=m");
    }
}

/// The C++ standard library whisper.cpp and Marian need.
fn link_cpp_runtime() {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "macos" {
        println!("cargo::rustc-link-lib=dylib=c++");
    } else if target_env != "msvc" {
        println!("cargo::rustc-link-lib=dylib=stdc++");
    }
}

/// The folder of Marian's static libraries, in `OUT_DIR`: the ones the developer cache keeps from
/// an earlier build of the same, else built now and kept there.
fn marian(out: &Path) -> PathBuf {
    let kept = marian_key().map(|key| dev_cache().join("marian-built").join(key));
    if let Some(kept) = &kept {
        // Linked from a copy in OUT_DIR: Cargo doesn't run this script again when the developer
        // cache is emptied, and would then link against nothing.
        let lib = out.join("marian-kept");
        match kept::take(kept, &lib) {
            Ok(true) => return lib,
            Ok(false) => {}
            Err(e) => println!(
                "cargo::warning=Marian's libraries in {} can't be used, compiling them again: {e}",
                kept.display()
            ),
        }
        // Libraries that are kept are built from nothing: CMake remembers a flag this script no
        // longer passes, and the unpacked sources a change it no longer makes.
        for old in [out.join("marian-build"), out.join("src").join("marian")] {
            kept::delete(&old).unwrap_or_else(|e| panic!("delete {}: {e}", old.display()));
        }
    }
    let tree = marian_source(out);
    let lib = build_marian(&tree, out);
    if let Some(kept) = &kept
        && let Err(e) = kept::keep(&lib, kept)
    {
        println!(
            "cargo::warning=Marian's libraries can't be kept in {}, so the next build compiles them again: {e}",
            kept.display()
        );
    }
    lib
}

/// The key Marian's libraries are kept under. `None` when they are not kept: built from sources
/// that are not the pinned ones, by MSVC (the Visual Studio generator picks the compiler), or by
/// a compiler that doesn't give its version.
fn marian_key() -> Option<String> {
    if env::var_os("CLIPRA_MARIAN_SOURCE").is_some()
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        return None;
    }
    let native = marian_native();
    let compiler_vars = COMPILER_VARS.map(|var| env::var_os(var).unwrap_or_default());
    let version = |i: usize, default: &str| {
        let tool = compiler_vars[i].as_os_str();
        kept::version(if tool.is_empty() {
            OsStr::new(default)
        } else {
            tool
        })
    };
    let recipe = kept::Recipe {
        scripts: [
            include_bytes!("build.rs").to_vec(),
            include_bytes!("build/kept.rs").to_vec(),
        ],
        versions: [
            version(0, "cc")?,
            version(1, "c++")?,
            kept::version(OsStr::new("cmake"))?,
        ],
        target: env::var_os("TARGET").expect("TARGET"),
        compiler_vars,
        native,
    };
    let key = recipe.key();
    Some(key.unwrap_or_else(|e| panic!("read {}: {e}", recipe.native.display())))
}

/// The CMake project of Marian and Clipra's bridge to it.
fn marian_native() -> PathBuf {
    PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
        .join("native")
        .join("marian")
}

/// Marian's source tree with its submodules in place, prepared to build.
fn marian_source(out: &Path) -> PathBuf {
    let tree = match env::var_os("CLIPRA_MARIAN_SOURCE") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            assert!(
                dir.join("src/translator/translator.h").is_file()
                    && dir
                        .join("src/3rd_party/sentencepiece/CMakeLists.txt")
                        .is_file(),
                "CLIPRA_MARIAN_SOURCE={} is not a Marian source tree with its submodules",
                dir.display()
            );
            dir
        }
        None => unpack_marian(out),
    };
    prepare_marian(&tree);
    tree
}

/// The pinned archives unpacked into `OUT_DIR`, once.
fn unpack_marian(out: &Path) -> PathBuf {
    let root = out.join("src").join("marian");
    let stamp = out.join("src").join("marian.unpacked");
    let pins: Vec<&str> = MARIAN_PARTS.iter().map(|p| p.sha256).collect();
    let pins = pins.join("\n");
    if root.is_dir() && fs::read_to_string(&stamp).is_ok_and(|s| s == pins) {
        return root;
    }
    let _ = fs::remove_dir_all(&root);
    for part in &MARIAN_PARTS {
        let name = format!("{}-{}.tar.gz", part.repo.replace('/', "-"), part.commit);
        let url = format!(
            "https://github.com/{}/archive/{}.tar.gz",
            part.repo, part.commit
        );
        let tarball = fetch(
            "marian",
            &name,
            &url,
            part.sha256,
            "point CLIPRA_MARIAN_SOURCE at an unpacked tree, or set CLIPRA_NO_MARIAN=1 to build \
             without Marian",
        );
        let dest = root.join(part.path);
        fs::create_dir_all(&dest).expect("create the Marian source folder");
        // Each archive has one top folder, named after the repository and commit.
        run(Command::new("tar")
            .arg("-xzf")
            .arg(&tarball)
            .arg("--strip-components=1")
            .arg("-C")
            .arg(&dest));
    }
    fs::write(&stamp, pins).expect("mark Marian unpacked");
    root
}

/// Marian writes its version from git (`git log` into `src/common/git_revision.h`, redone when
/// `.git/logs/HEAD` changes). An archive has no history: the header is written here and the
/// step only touches it, so the build never runs git.
fn prepare_marian(tree: &Path) {
    let header = tree.join("src/common/git_revision.h");
    let revision = format!("#define GIT_REVISION \"{MARIAN_REVISION}\"\n");
    if fs::read_to_string(&header).ok().as_deref() != Some(revision.as_str()) {
        fs::write(&header, &revision).expect("write Marian's git_revision.h");
    }
    let git = tree.join(".git");
    if !git.exists() {
        fs::create_dir_all(git.join("logs")).expect("create Marian's .git/logs");
        fs::write(git.join("logs/HEAD"), MARIAN_PARTS[0].commit).expect("write .git/logs/HEAD");
    }
    let cmake = tree.join("src/CMakeLists.txt");
    let text = fs::read_to_string(&cmake).expect("read Marian's src/CMakeLists.txt");
    let git_step = "COMMAND git log -1 --pretty=format:\\#define\\ GIT_REVISION\\ \\\"\\%h\\ \\%ai\\\" > \
                    ${CMAKE_CURRENT_SOURCE_DIR}/common/git_revision.h";
    if text.contains(git_step) {
        let touch =
            "COMMAND ${CMAKE_COMMAND} -E touch ${CMAKE_CURRENT_SOURCE_DIR}/common/git_revision.h";
        fs::write(&cmake, text.replace(git_step, touch))
            .expect("write Marian's src/CMakeLists.txt");
    }
}

/// Configures and builds Marian and the bridge with CMake; returns the folder of the static
/// libraries.
fn build_marian(tree: &Path, out: &Path) -> PathBuf {
    let build = out.join("marian-build");
    let mut configure = Command::new("cmake");
    configure
        .arg("-S")
        .arg(marian_native())
        .arg("-B")
        .arg(&build);
    if !build.join("CMakeCache.txt").is_file() && use_ninja() {
        configure.args(["-G", "Ninja"]);
    }
    configure
        .arg(format!("-DMARIAN_SOURCE={}", cmake_path(tree)))
        .arg("-DCMAKE_BUILD_TYPE=Release")
        // Linked into position-independent Rust executables.
        .arg("-DCMAKE_POSITION_INDEPENDENT_CODE=ON")
        // sentencepiece and cpuinfo still ask for CMake versions CMake 4 no longer emulates.
        .arg("-DCMAKE_POLICY_VERSION_MINIMUM=3.5");
    match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        // x86-64-v3 (Haswell, Zen 1 and later), as whisper.cpp's CPU fallback; intgemm picks
        // SSSE3, AVX2 or AVX-512 at run time.
        Ok("x86_64") => {
            configure.arg("-DBUILD_ARCH=x86-64-v3");
        }
        Ok("aarch64") => {
            configure.arg("-DBUILD_ARCH=armv8-a");
        }
        _ => {}
    }
    run(&mut configure);
    let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| "4".to_owned());
    run(Command::new("cmake").arg("--build").arg(&build).args([
        "--config",
        "Release",
        "--target",
        "clipra_marian",
        "--parallel",
        &jobs,
    ]));
    build.join("lib")
}

/// Links the bridge, Marian and every static library its build made.
fn link_marian(lib: &Path) {
    println!("cargo::rustc-link-search=native={}", lib.display());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let mut names: Vec<String> = fs::read_dir(lib)
        .expect("read Marian's libraries")
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if msvc {
                name.strip_suffix(".lib").map(str::to_owned)
            } else {
                name.strip_prefix("lib")?
                    .strip_suffix(".a")
                    .map(str::to_owned)
            }
        })
        .filter(|n| n != "clipra_marian" && n != "marian")
        .collect();
    names.sort();
    // The bridge first, then Marian, then what they use.
    for name in ["clipra_marian", "marian"]
        .into_iter()
        .map(str::to_owned)
        .chain(names)
    {
        println!("cargo::rustc-link-lib=static={name}");
    }
}

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("could not run {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed with {status}");
}
