//! `cargo xtask onnxruntime [--prefix <folder>]`: builds ONNX Runtime 1.31.0 (MIT) from its
//! pinned source as the shared library `clipra-ml` loads (ADR 0005): the CPU execution provider
//! and the WebGPU one, with Dawn (BSD-3-Clause) linked in, on Vulkan (on Windows too);
//! without telemetry (`onnxruntime_USE_TELEMETRY=OFF`, so the 1DS SDK and its HTTP stack are not
//! built), Python, tests or benchmarks.
//!
//! It installs into the developer cache (`$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`,
//! then `onnxruntime/1.31.0`), where `clipra-ml` finds it, or into `--prefix` (a release build,
//! for `cargo xtask package --onnxruntime`). Besides the library, the prefix gets `licenses/`:
//! the license texts of ONNX Runtime and of everything built into it ([`COMPONENTS`]), and
//! `SOURCE.md`, where each of their exact sources is. Needs CMake, a C++ compiler, Ninja
//! (optional), Python 3, `git`, `patch`, `curl` and `tar`, and the network: ONNX Runtime's CMake
//! fetches its pinned dependencies ([`DEPS`], from `cmake/deps.txt`, each checked with SHA-1)
//! and Dawn's script clones Dawn's ([`DAWN_DEPS`]) into the build folder
//! (`onnxruntime/build-1.31.0/_deps` in the cache), which is kept, so the next run builds only
//! what changed. Dependencies are always built from these sources, never taken from the system
//! (`FETCHCONTENT_TRY_FIND_PACKAGE_MODE=NEVER`), so the library needs only the C and C++
//! runtimes.
//!
//! The Flatpak (`packaging/flatpak/tech.idct.Clipra.yml`, module `onnxruntime`) builds the same
//! source with the same settings offline: [`DEPS`] come from the local mirror ONNX Runtime looks
//! in first (`mirror/` in its source tree, laid out as the URLs) and [`DAWN_DEPS`] are set with
//! their CMake variables. `cargo test -p xtask` checks that the manifest matches these tables.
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

/// The library's soname: the file the release packages and the Flatpak ship in `lib/`, and the
/// name `clipra-ml` looks for first.
pub const SONAME: &str = "libonnxruntime.so.1";

pub const SOURCE: Pinned = Pinned {
    url: "https://github.com/pykeio/onnxruntime/archive/refs/tags/v1.31.0.tar.gz",
    sha256: "a7e84230b5d509e48fbd6b73c2453a56345ccb22da34a46dac1f0cb4a2d6507b",
};
const ROOT: &str = "onnxruntime-1.31.0";

/// The licenses of what the library carries: ONNX Runtime's own (MIT) and those of
/// [`COMPONENTS`]. Eigen's MPL-2.0 is a reviewed exception (ADR 0002).
pub const LICENSE: &str =
    "MIT AND Apache-2.0 AND BSD-3-Clause AND BSD-2-Clause AND BSL-1.0 AND MPL-2.0";

/// The CMake settings of the build, besides the install prefix and Python (the Flatpak module
/// has the same).
pub const DEFINES: &[&str] = &[
    "CMAKE_BUILD_TYPE=Release",
    "CMAKE_INSTALL_LIBDIR=lib",
    // Some of the pinned dependencies still ask for CMake older than 3.5.
    "CMAKE_POLICY_VERSION_MINIMUM=3.5",
    // Every dependency from its pinned source, never the system's (whose sonames the packages
    // could not ship, and which the Flatpak runtime does not have).
    "FETCHCONTENT_TRY_FIND_PACKAGE_MODE=NEVER",
    "onnxruntime_BUILD_SHARED_LIB=ON",
    "onnxruntime_USE_WEBGPU=ON",
    // Dawn linked into the one library.
    "onnxruntime_BUILD_DAWN_SHARED_LIBRARY=OFF",
    // On Windows, Dawn on Vulkan rather than D3D12: the same backend as on Linux, and no
    // DirectX Shader Compiler (LLVM/NCSA license) or Agility SDK in the build (ADR 0002).
    // Linux always uses Vulkan; these only change Windows builds.
    "onnxruntime_ENABLE_DAWN_BACKEND_VULKAN=ON",
    "onnxruntime_ENABLE_DAWN_BACKEND_D3D12=OFF",
    // No telemetry (ADR 0005): neither the 1DS SDK nor Windows TraceLogging.
    "onnxruntime_USE_TELEMETRY=OFF",
    "onnxruntime_ENABLE_PYTHON=OFF",
    "onnxruntime_BUILD_UNIT_TESTS=OFF",
    "onnxruntime_RUN_ONNX_TESTS=OFF",
    "onnxruntime_BUILD_BENCHMARKS=OFF",
    "onnxruntime_USE_MIMALLOC=OFF",
    "onnxruntime_DEV_MODE=OFF",
];

/// A dependency of ONNX Runtime's `cmake/deps.txt` that this build uses: its line there (name,
/// URL, SHA-1), the folder CMake unpacks it into (`_deps/<fetch>-src`) and the archive's SHA-256
/// (for the Flatpak). `cargo xtask onnxruntime` stops when `deps.txt` says otherwise.
pub struct Dep {
    pub name: &'static str,
    pub fetch: &'static str,
    pub url: &'static str,
    pub sha1: &'static str,
    pub sha256: &'static str,
}

/// The dependencies of `cmake/deps.txt` this build fetches, as ONNX Runtime 1.31.0 pins them.
pub const DEPS: &[Dep] = &[
    Dep {
        name: "abseil_cpp",
        fetch: "abseil_cpp",
        url: "https://github.com/abseil/abseil-cpp/archive/refs/tags/20250814.0.zip",
        sha1: "a9eb1d648cbca4d4d788737e971a6a7a63726b07",
        sha256: "b2bdcf6682d8cb53df365bcc5d6c318a22e55821d9978a10fdb61404c026daff",
    },
    Dep {
        name: "date",
        fetch: "date",
        url: "https://github.com/HowardHinnant/date/archive/refs/tags/v3.0.1.zip",
        sha1: "2dac0c81dc54ebdd8f8d073a75c053b04b56e159",
        sha256: "f4300b96f7a304d4ef9bf6e0fa3ded72159f7f2d0f605bdde3e030a0dba7cf9f",
    },
    Dep {
        name: "dawn",
        fetch: "dawn",
        url: "https://github.com/google/dawn/archive/refs/tags/v20260916.214021.zip",
        sha1: "514e914f23a0787213c89eed879f74b5e275690d",
        sha256: "507949fd45d7ca0cfc672617fd1e06ee02ce23c4f32856b342c48133e71d682e",
    },
    Dep {
        name: "eigen",
        fetch: "eigen3",
        url: "https://github.com/eigen-mirror/eigen/archive/1d8b82b0740839c0de7f1242a3585e3390ff5f33/eigen-1d8b82b0740839c0de7f1242a3585e3390ff5f33.zip",
        sha1: "05b19b49e6fbb91246be711d801160528c135e34",
        sha256: "6a60d76351f97132669daeeb721d6bf14b008101883ad2d687a3201c5c461eb0",
    },
    Dep {
        name: "flatbuffers",
        fetch: "flatbuffers",
        url: "https://github.com/google/flatbuffers/archive/refs/tags/v23.5.26.zip",
        sha1: "59422c3b5e573dd192fead2834d25951f1c1670c",
        sha256: "57bd580c0772fd1a726c34ab8bf05325293bc5f9c165060a898afa1feeeb95e1",
    },
    Dep {
        name: "json",
        fetch: "nlohmann_json",
        url: "https://github.com/nlohmann/json/archive/refs/tags/v3.11.3.zip",
        sha1: "5e88795165cc8590138d1f47ce94ee567b85b4d6",
        sha256: "04022b05d806eb5ff73023c280b68697d12b93e1b7267a0b22a1a39ec7578069",
    },
    Dep {
        name: "microsoft_gsl",
        fetch: "gsl",
        url: "https://github.com/microsoft/GSL/archive/refs/tags/v4.2.1.zip",
        sha1: "1094e3bb7a8af763dcb136ccd676e6e75e614eec",
        sha256: "c9291d95f5f6e5c561990d06a589b01d89e553d0f366f0ce723dd1788e7a6076",
    },
    Dep {
        name: "mp11",
        fetch: "mp11",
        url: "https://github.com/boostorg/mp11/archive/refs/tags/boost-1.82.0.zip",
        sha1: "9bc9e01dffb64d9e0773b2e44d2f22c51aace063",
        sha256: "81431bdc44c439a324e02c07ed067f8f556419fd86f2d8b486ff568df6aac899",
    },
    Dep {
        name: "onnx",
        fetch: "onnx",
        url: "https://github.com/onnx/onnx/archive/refs/tags/v1.22.0.zip",
        sha1: "2b2cd58ac7a26df5371266149e0c76776330cdf1",
        sha256: "8dc1181d33529a1249e031226126d0699ac9bdfc571ee530ee3a12f4656f2be3",
    },
    Dep {
        name: "protobuf",
        fetch: "protobuf",
        url: "https://github.com/protocolbuffers/protobuf/releases/download/v33.6/protobuf-33.6.tar.gz",
        sha1: "051fee744fcca04dab37eb009d49aa3e9546acda",
        sha256: "16498d7dc7967e9b100632138babd4b86b61592beeccdd556f67539d9c231355",
    },
    Dep {
        name: "pytorch_cpuinfo",
        fetch: "pytorch_cpuinfo",
        url: "https://github.com/pytorch/cpuinfo/archive/66ee79c038d70dad9f08705b2c9b3e58f6d8f512.zip",
        sha1: "6e2be17c110e4f4184b059303c722b3c5bd080a6",
        sha256: "b93044263ee072e9be3577bda52f48d5a4dd9fcb80091529471c8d2bfe59219d",
    },
    Dep {
        name: "re2",
        fetch: "re2",
        url: "https://github.com/google/re2/archive/refs/tags/2024-07-02.zip",
        sha1: "646e1728269cde7fcef990bf4a8e87b047882e88",
        sha256: "a835fe55fbdcd8e80f38584ab22d0840662c67f2feb36bd679402da9641dc71e",
    },
    Dep {
        name: "safeint",
        fetch: "safeint",
        url: "https://github.com/dcleblanc/SafeInt/archive/refs/tags/3.0.28.zip",
        sha1: "23f252040ff6cb9f1fd18575b32fa8fb5928daac",
        sha256: "3ffbd9a2fdff45da77da3e7269e9aa512ea43bed5c38ce8fd8f3d1068a032c3f",
    },
];

/// A source Dawn's `DEPS` pins that this build of Dawn uses (Vulkan only, no OpenGL, tests or
/// samples): where Dawn's `fetch_dawn_dependencies.py` clones it (`third_party/<path>`), the
/// CMake variable that names its folder, and the commit. The Flatpak takes the Khronos
/// repositories as GitHub archives of the same commit (`archive`, with its SHA-256) and the
/// Chromium ones with git.
pub struct DawnDep {
    pub path: &'static str,
    pub var: &'static str,
    /// Its folder in the Flatpak build (`dawn-deps/<folder>`): the generator imports `jinja2`
    /// and `markupsafe` by these names.
    pub folder: &'static str,
    pub git: &'static str,
    pub commit: &'static str,
    pub archive: Option<(&'static str, &'static str)>,
}

pub const DAWN_DEPS: &[DawnDep] = &[
    DawnDep {
        path: "spirv-headers/src",
        var: "DAWN_SPIRV_HEADERS_DIR",
        folder: "spirv-headers",
        git: "https://chromium.googlesource.com/external/github.com/KhronosGroup/SPIRV-Headers",
        commit: "04fd3caa1e8267e4d95c806cad901181728e1006",
        archive: Some((
            "https://github.com/KhronosGroup/SPIRV-Headers/archive/04fd3caa1e8267e4d95c806cad901181728e1006.tar.gz",
            "392f4801409aad9c4f1b77745f179952fd6264e4c8bd0fc1bc45dfa6807bf6d0",
        )),
    },
    DawnDep {
        path: "spirv-tools/src",
        var: "DAWN_SPIRV_TOOLS_DIR",
        folder: "spirv-tools",
        git: "https://chromium.googlesource.com/external/github.com/KhronosGroup/SPIRV-Tools",
        commit: "25318da789b94854908a15b4c718145e4e63fc87",
        archive: Some((
            "https://github.com/KhronosGroup/SPIRV-Tools/archive/25318da789b94854908a15b4c718145e4e63fc87.tar.gz",
            "dd0f42179f4cb339ff116f4f225f8388feeedd1ad6d250620ebc4845822e9997",
        )),
    },
    DawnDep {
        path: "vulkan-headers/src",
        var: "DAWN_VULKAN_HEADERS_DIR",
        folder: "vulkan-headers",
        git: "https://chromium.googlesource.com/external/github.com/KhronosGroup/Vulkan-Headers",
        commit: "ee2ec5fd83dafce291024683b50dc89219333076",
        archive: Some((
            "https://github.com/KhronosGroup/Vulkan-Headers/archive/ee2ec5fd83dafce291024683b50dc89219333076.tar.gz",
            "df7a152381a7fdaf98e36de7716b8d6d6ead776764bc76d1a1aef9049d1bca89",
        )),
    },
    DawnDep {
        path: "vulkan-utility-libraries/src",
        var: "DAWN_VULKAN_UTILITY_LIBRARIES_DIR",
        folder: "vulkan-utility-libraries",
        git: "https://chromium.googlesource.com/external/github.com/KhronosGroup/Vulkan-Utility-Libraries",
        commit: "930a38bce146cf85c5bd7cb00fa33a66c640c0c6",
        archive: Some((
            "https://github.com/KhronosGroup/Vulkan-Utility-Libraries/archive/930a38bce146cf85c5bd7cb00fa33a66c640c0c6.tar.gz",
            "6d1f6fa01e756c0a3bf4e902e80c43b01aa77c8887ff252daa04425d2c0340bf",
        )),
    },
    // Dawn's code generator (build time only).
    DawnDep {
        path: "jinja2",
        var: "DAWN_JINJA2_DIR",
        folder: "jinja2",
        git: "https://chromium.googlesource.com/chromium/src/third_party/jinja2",
        commit: "c3027d884967773057bf74b957e3fea87e5df4d7",
        archive: None,
    },
    DawnDep {
        path: "markupsafe",
        var: "DAWN_MARKUPSAFE_DIR",
        folder: "markupsafe",
        git: "https://chromium.googlesource.com/chromium/src/third_party/markupsafe",
        commit: "4256084ae14175d38a3ff7d739dca83ae49ccec6",
        archive: None,
    },
];

/// Where a license file is.
#[derive(Clone, Copy, Debug)]
pub enum Tree {
    /// ONNX Runtime's source tree.
    Source,
    /// A dependency of [`DEPS`], by its `fetch` name (`_deps/<fetch>-src`).
    Dep(&'static str),
    /// A dependency of [`DAWN_DEPS`], by its `folder`.
    Dawn(&'static str),
    /// `xtask/licenses` in this repository, for code that ships no license file.
    Repo,
}

/// What the library carries and its license files, installed in `licenses/<folder>/`.
pub struct Component {
    pub folder: &'static str,
    pub name: &'static str,
    pub license: &'static str,
    pub tree: Tree,
    pub files: &'static [&'static str],
}

/// ONNX Runtime and everything compiled into its library (docs/third-party.md). Dawn's code
/// generator (Jinja2, MarkupSafe) runs at build time only.
pub const COMPONENTS: &[Component] = &[
    Component {
        folder: "onnxruntime",
        name: "ONNX Runtime",
        license: "MIT",
        tree: Tree::Source,
        files: &["LICENSE", "ThirdPartyNotices.txt"],
    },
    Component {
        folder: "abseil-cpp",
        name: "Abseil",
        license: "Apache-2.0",
        tree: Tree::Dep("abseil_cpp"),
        files: &["LICENSE"],
    },
    Component {
        folder: "protobuf",
        name: "Protocol Buffers",
        license: "BSD-3-Clause",
        tree: Tree::Dep("protobuf"),
        files: &["LICENSE"],
    },
    Component {
        folder: "onnx",
        name: "ONNX",
        license: "Apache-2.0",
        tree: Tree::Dep("onnx"),
        files: &["LICENSE"],
    },
    Component {
        folder: "flatbuffers",
        name: "FlatBuffers",
        license: "Apache-2.0",
        tree: Tree::Dep("flatbuffers"),
        files: &["LICENSE"],
    },
    Component {
        folder: "re2",
        name: "RE2",
        license: "BSD-3-Clause",
        tree: Tree::Dep("re2"),
        files: &["LICENSE"],
    },
    Component {
        folder: "date",
        name: "date",
        license: "MIT",
        tree: Tree::Dep("date"),
        files: &["LICENSE.txt"],
    },
    Component {
        folder: "safeint",
        name: "SafeInt",
        license: "MIT",
        tree: Tree::Dep("safeint"),
        files: &["LICENSE"],
    },
    Component {
        folder: "gsl",
        name: "Microsoft GSL",
        license: "MIT",
        tree: Tree::Dep("gsl"),
        files: &["LICENSE"],
    },
    Component {
        folder: "mp11",
        name: "Boost.Mp11",
        license: "BSL-1.0",
        tree: Tree::Repo,
        files: &["BSL-1.0.txt"],
    },
    Component {
        folder: "nlohmann-json",
        name: "nlohmann/json",
        license: "MIT",
        tree: Tree::Dep("nlohmann_json"),
        files: &["LICENSE.MIT"],
    },
    Component {
        folder: "cpuinfo",
        name: "cpuinfo",
        license: "BSD-2-Clause",
        tree: Tree::Dep("pytorch_cpuinfo"),
        files: &["LICENSE"],
    },
    Component {
        folder: "eigen",
        name: "Eigen",
        license: "MPL-2.0",
        tree: Tree::Dep("eigen3"),
        files: &[
            "COPYING.MPL2",
            "COPYING.README",
            "COPYING.APACHE",
            "COPYING.BSD",
            "COPYING.MINPACK",
        ],
    },
    Component {
        folder: "dawn",
        name: "Dawn and Tint",
        license: "BSD-3-Clause",
        tree: Tree::Dep("dawn"),
        files: &["LICENSE"],
    },
    Component {
        folder: "spirv-headers",
        name: "SPIRV-Headers",
        license: "MIT",
        tree: Tree::Dawn("spirv-headers"),
        files: &["LICENSE"],
    },
    Component {
        folder: "spirv-tools",
        name: "SPIRV-Tools",
        license: "Apache-2.0",
        tree: Tree::Dawn("spirv-tools"),
        files: &["LICENSE"],
    },
    Component {
        folder: "vulkan-headers",
        name: "Vulkan-Headers",
        license: "Apache-2.0 OR MIT",
        tree: Tree::Dawn("vulkan-headers"),
        files: &["LICENSE.md"],
    },
    Component {
        folder: "vulkan-utility-libraries",
        name: "Vulkan-Utility-Libraries",
        license: "Apache-2.0",
        tree: Tree::Dawn("vulkan-utility-libraries"),
        files: &["LICENSE.md"],
    },
];

pub fn main(args: &[String]) {
    let mut prefix = default_prefix();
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
    build(&prefix);
}

/// Where `cargo xtask onnxruntime` installs by default: `onnxruntime/<version>` in the developer
/// cache.
pub fn default_prefix() -> PathBuf {
    dev_cache().join("onnxruntime").join(VERSION)
}

/// The library file in an installed prefix.
pub fn library(prefix: &Path) -> PathBuf {
    prefix
        .join("lib")
        .join(format!("libonnxruntime.so.{VERSION}"))
}

/// Builds and installs ONNX Runtime with its license texts into `prefix`.
pub fn build(prefix: &Path) {
    let cache = dev_cache().join("onnxruntime");
    for tool in ["cmake", "git", "patch"] {
        assert!(has(tool), "`{tool}` is needed to build ONNX Runtime");
    }
    let source = source(&cache);
    check_deps(&source);
    let build = cache.join(format!("build-{VERSION}"));
    configure(&source, &build, prefix);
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
    install_licenses(&source, &build, prefix);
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

/// The lines of `cmake/deps.txt`: name, URL and SHA-1.
fn parse_deps(text: &str) -> Vec<(&str, &str, &str)> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut parts = l.trim().split(';');
            Some((parts.next()?, parts.next()?, parts.next()?))
        })
        .collect()
}

/// [`DEPS`] is what the source pins: the Flatpak and `SOURCE.md` rely on it.
fn check_deps(source: &Path) {
    let text = fs::read_to_string(source.join("cmake/deps.txt")).expect("read cmake/deps.txt");
    let pinned = parse_deps(&text);
    for dep in DEPS {
        assert!(
            pinned
                .iter()
                .any(|&(n, u, s)| n == dep.name && u == dep.url && s == dep.sha1),
            "cmake/deps.txt pins {} differently: update DEPS in xtask/src/onnxruntime.rs and the \
             Flatpak's onnxruntime module",
            dep.name
        );
    }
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
    let paths = [
        format!("CMAKE_INSTALL_PREFIX={}", cmake_path(prefix)),
        format!("Python_EXECUTABLE={python}"),
    ];
    for define in DEFINES
        .iter()
        .copied()
        .chain(paths.iter().map(String::as_str))
    {
        cmake.arg(format!("-D{define}"));
    }
    run(&mut cmake);
}

/// The folder a license file of `tree` is in.
fn tree_dir(tree: Tree, source: &Path, build: &Path) -> PathBuf {
    match tree {
        Tree::Source => source.to_path_buf(),
        Tree::Dep(fetch) => build.join("_deps").join(format!("{fetch}-src")),
        Tree::Dawn(folder) => {
            let dep = DAWN_DEPS
                .iter()
                .find(|d| d.folder == folder)
                .expect("a Dawn dependency");
            build.join("_deps/dawn-src/third_party").join(dep.path)
        }
        Tree::Repo => crate::util::root().join("xtask/licenses"),
    }
}

/// `prefix/licenses`: every component's license files and `SOURCE.md`.
fn install_licenses(source: &Path, build: &Path, prefix: &Path) {
    let licenses = prefix.join("licenses");
    let _ = fs::remove_dir_all(&licenses);
    for component in COMPONENTS {
        let dir = tree_dir(component.tree, source, build);
        let to = licenses.join(component.folder);
        fs::create_dir_all(&to).expect("create the licenses folder");
        for file in component.files {
            let from = dir.join(file);
            fs::copy(&from, to.join(file))
                .unwrap_or_else(|e| panic!("copy {}: {e}", from.display()));
        }
    }
    fs::write(licenses.join("SOURCE.md"), source_md()).expect("write SOURCE.md");
}

/// Where the exact source of everything in the library is, for `licenses/SOURCE.md`: MPL-2.0
/// asks it for Eigen (ADR 0002). `cargo xtask flatpak-sources` writes it for the Flatpak too.
pub fn source_md() -> String {
    let components = COMPONENTS
        .iter()
        .map(|c| format!("- {} ({}): `{}/`", c.name, c.license, c.folder))
        .collect::<Vec<_>>()
        .join("\n");
    let deps = DEPS
        .iter()
        .map(|d| {
            format!(
                "- `{}` (`_deps/{}-src`): {}, SHA-1 `{}`, SHA-256 `{}`",
                d.name, d.fetch, d.url, d.sha1, d.sha256
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let dawn = DAWN_DEPS
        .iter()
        .map(|d| {
            let archive = d.archive.map_or(String::new(), |(url, sha)| {
                format!(" (the same commit: {url}, SHA-256 `{sha}`)")
            });
            format!(
                "- `third_party/{}` (`{}`): {} at `{}`{archive}",
                d.path, d.var, d.git, d.commit
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "# The source of ONNX Runtime {VERSION} in Clipra

`libonnxruntime.so.1` is ONNX Runtime {VERSION} (MIT), built by `cargo xtask onnxruntime` in
Clipra's repository (and by the `onnxruntime` module of its Flatpak manifest) from:

- {url}, SHA-256 `{sha}`: the tag `v{VERSION}` (commit
  402979ac1bef89dcd55add41eaa7277c407599eb) in pyke's copy of ONNX Runtime's repository.

with these CMake settings: `{defines}`.

What the library carries, and the folder of its license texts here:

{components}

ONNX Runtime's CMake builds these dependencies of its `cmake/deps.txt` into the library, each
from the archive below, checked with SHA-1, with the patches of `cmake/patches/<name>` in ONNX
Runtime's source applied by its build (Eigen gets `cmake/patches/eigen/s390x-build.patch` and
`s390x-build-werror.patch`; Dawn gets `cmake/patches/dawn/*.patch`):

{deps}

Dawn's build takes these from the commits its `DEPS` file pins (Jinja2 and MarkupSafe run its
code generator and are not in the library):

{dawn}

Eigen is licensed under the Mozilla Public License 2.0 (`eigen/COPYING.MPL2`); its source is
the archive above with those two patches.
",
        url = SOURCE.url,
        sha = SOURCE.sha256,
        defines = DEFINES.join(" "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> String {
        fs::read_to_string(crate::util::root().join("packaging/flatpak/tech.idct.Clipra.yml"))
            .unwrap()
    }

    /// The `onnxruntime` module of the manifest: from its name to the next module.
    fn module(manifest: &str) -> &str {
        let start = manifest
            .find("  - name: onnxruntime\n")
            .expect("the manifest has an onnxruntime module");
        let rest = &manifest[start + 1..];
        let end = rest.find("\n  - name: ").map_or(rest.len(), |i| i + 1);
        &rest[..end]
    }

    /// The Flatpak builds the same source with the same settings, every dependency from the
    /// mirror or a pinned Dawn source, and ships the same license texts.
    #[test]
    fn flatpak_manifest_matches() {
        let manifest = manifest();
        let module = module(&manifest);
        assert!(module.contains(&format!("url: {}\n", SOURCE.url)));
        assert!(module.contains(&format!("sha256: {}\n", SOURCE.sha256)));
        for define in DEFINES {
            assert!(
                module.contains(&format!("      - -D{define}\n")),
                "the module sets {define}"
            );
        }
        assert!(module.contains("      - --compile-no-warning-as-error\n"));
        for dep in DEPS {
            let path = dep.url.strip_prefix("https://").unwrap();
            let (dir, file) = path.rsplit_once('/').unwrap();
            let entry = format!(
                "      - type: file\n        url: {}\n        sha256: {}\n        dest: mirror/{dir}\n",
                dep.url, dep.sha256
            );
            assert!(
                module.contains(&entry),
                "the module mirrors {}:\n{entry}",
                dep.name
            );
            assert!(!file.is_empty());
        }
        for dep in DAWN_DEPS {
            let dest = format!("/run/build/onnxruntime/dawn-deps/{}", dep.folder);
            assert!(
                module.contains(&format!("      - -D{}={dest}\n", dep.var)),
                "the module points {} at {dest}",
                dep.var
            );
            let entry = match dep.archive {
                Some((url, sha256)) => format!(
                    "      - type: archive\n        url: {url}\n        sha256: {sha256}\n        dest: dawn-deps/{}\n",
                    dep.folder
                ),
                None => format!(
                    "      - type: git\n        url: {}\n        commit: {}\n        dest: dawn-deps/{}\n",
                    dep.git, dep.commit, dep.folder
                ),
            };
            assert!(module.contains(&entry), "the module provides:\n{entry}");
            if let Some((url, _)) = dep.archive {
                assert!(url.contains(dep.commit));
            }
        }
        for component in COMPONENTS {
            let dir = match component.tree {
                Tree::Source => "/run/build/onnxruntime".to_string(),
                Tree::Dep(fetch) => format!("/run/build/onnxruntime/_deps/{fetch}-src"),
                Tree::Dawn(folder) => format!("/run/build/onnxruntime/dawn-deps/{folder}"),
                Tree::Repo => "/run/build/onnxruntime".to_string(),
            };
            let files: Vec<String> = component
                .files
                .iter()
                .map(|f| format!("{dir}/{f}"))
                .collect();
            let line = format!(
                "      - install -Dm644 -t /app/share/licenses/tech.idct.Clipra/onnxruntime/{} {}\n",
                component.folder,
                files.join(" ")
            );
            assert!(module.contains(&line), "the module installs:\n{line}");
        }
        assert!(module.contains("      - -DFETCHCONTENT_BASE_DIR=/run/build/onnxruntime/_deps\n"));
        // The text of Tree::Repo comes into the module as a file of its own, and so does
        // SOURCE.md, which is what `cargo xtask onnxruntime` writes.
        assert!(module.contains("        path: ../../xtask/licenses/BSL-1.0.txt\n"));
        assert!(module.contains("        path: onnxruntime-source.md\n"));
        let committed =
            fs::read_to_string(crate::flatpak::onnxruntime_source_path()).unwrap_or_default();
        assert_eq!(
            committed.replace("\r\n", "\n"),
            source_md(),
            "run `cargo xtask flatpak-sources`"
        );
        // The app checks in the Flatpak build that it loads this library.
        assert!(manifest.contains("/app/bin/clipra --check-ai"));
        // The development symlink and the provider bridge are not shipped; the soname is.
        assert!(module.contains(&format!("test -f /app/lib/{SONAME}")));
        assert!(manifest.contains("  - /lib/*.so\n"));
    }

    #[test]
    fn reads_deps_txt() {
        let text = "# comment\nabseil_cpp;https://x/a.zip;abc\n\ndate;https://y/d.zip;def\n";
        assert_eq!(
            parse_deps(text),
            [
                ("abseil_cpp", "https://x/a.zip", "abc"),
                ("date", "https://y/d.zip", "def")
            ]
        );
    }

    /// Every component's license is named in the library's license, and the soname is what
    /// `clipra-ml` looks for.
    #[test]
    fn the_library_license_covers_its_components() {
        for component in COMPONENTS {
            let first = component.license.split(" OR ").next().unwrap();
            assert!(
                LICENSE.split(" AND ").any(|l| l == first),
                "{}: {}",
                component.name,
                component.license
            );
        }
        assert!(SONAME.starts_with("libonnxruntime.so."));
        assert!(VERSION.starts_with(SONAME.rsplit('.').next().unwrap()));
        let md = source_md();
        assert!(md.contains(SOURCE.sha256));
        assert!(DEPS.iter().all(|d| md.contains(d.url)));
        assert!(DAWN_DEPS.iter().all(|d| md.contains(d.commit)));
    }
}
