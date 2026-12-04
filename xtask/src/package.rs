//! `cargo xtask package`: the GitHub release packages (ADR 0006, roadmap `M11-packages`).
//!
//! Builds the release binary against our FFmpeg (`cargo xtask ffmpeg`) and writes to `dist/`:
//!
//! - `clipra-<version>-x86_64.tar.gz`: `bin/clipra`, the private libraries in `lib/` (FFmpeg,
//!   the codecs and ONNX Runtime), a `clipra` launcher, the desktop file, metainfo, icons and
//!   every license;
//! - `clipra-<version>-x86_64.rpm` and `.deb`: the same tree in `/usr/lib/clipra`, a
//!   `/usr/bin/clipra` launcher, the desktop file, metainfo and icons in `/usr/share`;
//! - `clipra-<version>-ffmpeg-source.tar`: the FFmpeg release tarball, our patches and the
//!   configure line, the corresponding source of the shipped FFmpeg (LGPL-2.1 section 6);
//! - `clipra-<version>.spdx.json`: the SPDX 2.3 SBOM (crates from `cargo metadata`, the C
//!   libraries from the build);
//! - `SHA256SUMS`.
//!
//! ONNX Runtime (`cargo xtask onnxruntime`, ADR 0005) is loaded at run time, never linked: it is
//! shipped as `lib/libonnxruntime.so.1`, where `clipra-ml` looks for it, with the license texts
//! of everything built into it and where their source is. Each staged tree's `bin/clipra
//! --check-ai` must load it from its own `lib/` and run the bundled models, or the build stops.
//!
//! The binary carries `RPATH=$ORIGIN/../lib`, so it finds its libraries without a library path
//! that would leak into the programs it starts (a browser opened from "Check for updates"
//! would otherwise load our FFmpeg). The .rpm uses Fedora's dav1d, SVT-AV1 and Opus; the .deb
//! and the .tar.gz carry them, since their sonames differ between distributions. OpenH264 is
//! never shipped or linked: Cisco's patent license covers only the binaries Cisco distributes,
//! downloaded separately, so our FFmpeg loads it at run time (patch 0002), from the binary the
//! app downloads from Cisco when the user asks, or the system's (the .rpm suggests Fedora's
//! `openh264`, Cisco's build). A library that needs `libopenh264` stops the build.
//!
//! It runs on Fedora (like the release workflow): it reads the versions, licenses and license
//! files of the bundled system libraries from rpm, and needs `rpmbuild` and `dpkg-deb`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::sbom::{self, CLib, Crate};
use crate::util::{self, Args};
use crate::{ffmpeg, flatpak, onnxruntime};

pub const APP_ID: &str = "tech.idct.Clipra";
const ARCH: &str = "x86_64";
const HOMEPAGE: &str = "https://github.com/ideaconnect/clipra-desktop";
const MAINTAINER: &str = "IDCT Bartosz Pachołek <3039162+bpacholek@users.noreply.github.com>";
const SUMMARY: &str = "Video editor with on-device AI: no account, no upload, no watermark";
const DESCRIPTION: &str = "Clipra is a video editor with no account, no upload and no \
watermark. Every AI feature (Auto captions, Edit by text, voice cleanup, Cutout, face tracking, \
auto-reframe) runs on your machine, on the GPU where that is faster. It needs a GPU with \
Vulkan 1.3.";

/// System libraries the .tar.gz and the .deb carry in `lib/` (their sonames differ between
/// distributions), matched by soname prefix. The .rpm takes them from Fedora.
const BUNDLED_SYSTEM_LIBS: [&str; 3] = ["libdav1d.so.", "libSvtAv1Enc.so.", "libopus.so."];

/// Private shared libraries beyond FFmpeg and the codecs, shipped in `lib/` by every package,
/// with their license texts and an SBOM entry. A library the binary links is found through the
/// NEEDED entries, in its prefix, the FFmpeg prefix or `target/release`; one `clipra-ml` loads
/// at run time (`dlopen`) never shows up there, so it is added by `loaded_at_run_time`: its
/// soname, the file name the app looks for in `lib/`.
const EXTRA_PRIVATE_LIBS: &[ExtraLib] = &[ExtraLib {
    soname_prefix: "libonnxruntime.so.",
    name: "ONNX Runtime",
    folder: "onnxruntime",
    version: onnxruntime::VERSION,
    license: onnxruntime::LICENSE,
    url: "https://onnxruntime.ai",
    download: onnxruntime::SOURCE.url,
    sha256: onnxruntime::SOURCE.sha256,
    loaded_at_run_time: Some(onnxruntime::SONAME),
    comment: "Built by `cargo xtask onnxruntime` from the tag v1.31.0 (commit \
              402979ac1bef89dcd55add41eaa7277c407599eb) with the CPU and WebGPU execution \
              providers and without telemetry. Built in: Dawn and Tint (BSD-3-Clause), with \
              SPIRV-Headers, SPIRV-Tools, Vulkan-Headers and Vulkan-Utility-Libraries; Abseil, \
              protobuf, ONNX, FlatBuffers, RE2, date, SafeInt, Microsoft GSL, Boost.Mp11, \
              nlohmann/json, cpuinfo; Eigen (MPL-2.0, reviewed exception of ADR 0002). Their \
              license texts and exact sources: licenses/onnxruntime/ (SOURCE.md). Loaded at run \
              time (dlopen). Shipped in every package.",
}];

struct ExtraLib {
    soname_prefix: &'static str,
    name: &'static str,
    /// Its folder under `share/doc/clipra/licenses`.
    folder: &'static str,
    version: &'static str,
    license: &'static str,
    url: &'static str,
    download: &'static str,
    sha256: &'static str,
    loaded_at_run_time: Option<&'static str>,
    comment: &'static str,
}

/// Where the extra private libraries were installed, by name: `<prefix>/lib` holds the
/// library, `<prefix>/licenses` its license texts.
type ExtraPrefixes = BTreeMap<&'static str, PathBuf>;

/// System libraries the packages depend on and never ship: soname to Debian package. Fedora
/// dependencies come from rpm's automatic soname requirements. A soname that is in no table
/// stops the build, so that a new dependency is a decision.
const SYSTEM_LIBS: &[(&str, &str)] = &[
    ("libc.so.6", "libc6"),
    ("libm.so.6", "libc6"),
    ("libdl.so.2", "libc6"),
    ("libpthread.so.0", "libc6"),
    ("librt.so.1", "libc6"),
    ("libutil.so.1", "libc6"),
    ("ld-linux-x86-64.so.2", "libc6"),
    ("libgcc_s.so.1", "libgcc-s1"),
    ("libstdc++.so.6", "libstdc++6"),
    ("libva.so.2", "libva2"),
    ("libva-drm.so.2", "libva-drm2"),
    ("libdrm.so.2", "libdrm2"),
    ("libz.so.1", "zlib1g"),
    ("libbz2.so.1", "libbz2-1.0"),
    ("liblzma.so.5", "liblzma5"),
    ("libasound.so.2", "libasound2t64 | libasound2"),
    ("libfontconfig.so.1", "libfontconfig1"),
    ("libfreetype.so.6", "libfreetype6"),
    ("libxkbcommon.so.0", "libxkbcommon0"),
    ("libwayland-client.so.0", "libwayland-client0"),
    ("libvulkan.so.1", "libvulkan1"),
    ("libdbus-1.so.3", "libdbus-1-3"),
    ("libudev.so.1", "libudev1"),
];

/// Dependencies that are loaded at run time (dlopen) and so never show up as NEEDED. Fedora's
/// `openh264` is Cisco's binary from Cisco's repository: our FFmpeg loads it when the user
/// allows OpenH264 and has not downloaded Cisco's binary in the app.
const RPM_REQUIRES: &[&str] = &["vulkan-loader", "hicolor-icon-theme"];
const RPM_RECOMMENDS: &[&str] = &["mesa-vulkan-drivers", "mesa-va-drivers"];
const RPM_SUGGESTS: &[&str] = &["openh264"];
const DEB_DEPENDS: &[&str] = &["libvulkan1"];
const DEB_RECOMMENDS: &[&str] = &["mesa-vulkan-drivers", "mesa-va-drivers"];

pub fn task(mut args: Args) -> Result<()> {
    let version = match args.value("--version")? {
        Some(v) => v.trim_start_matches('v').to_string(),
        None => workspace_version()?,
    };
    let ffmpeg_dir = args.value("--ffmpeg")?.map(PathBuf::from);
    let onnx_dir = args.value("--onnxruntime")?.map(PathBuf::from);
    let skip_build = args.flag("--skip-build");
    args.finish()?;
    if !cfg!(target_os = "linux") {
        bail!("cargo xtask package makes the Linux packages and runs on Linux");
    }
    check_version(&version)?;
    // The binary is the release of the version of Cargo.toml (About, "Check for updates").
    let cargo_version = workspace_version()?;
    if version != cargo_version {
        bail!(
            "version {version} is not the workspace version {cargo_version}: bump Cargo.toml first"
        );
    }
    check_metainfo_release(&version)?;
    check_metainfo_screenshots(&version)?;
    if !flatpak::sources_up_to_date(&util::root())? {
        bail!(
            "packaging/flatpak/cargo-sources.json or onnxruntime-source.md is stale: run \
             `cargo xtask flatpak-sources`"
        );
    }
    for tool in [
        "readelf", "objdump", "strip", "tar", "gzip", "rpm", "rpmbuild", "dpkg-deb",
    ] {
        if !util::has_program(tool) {
            bail!("{tool} is needed (Fedora: sudo dnf install binutils tar gzip rpm-build dpkg)");
        }
    }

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
    for file in ["configure-line.txt", "licenses/COPYING.LGPLv2.1"] {
        if !prefix.join(file).exists() {
            bail!(
                "{} has no {file}: rebuild it with `cargo xtask ffmpeg --force`",
                prefix.display()
            );
        }
    }
    let onnx_prefix = onnxruntime_prefix(onnx_dir)?;
    let extras = ExtraPrefixes::from([("ONNX Runtime", onnx_prefix)]);

    let root = util::root();
    let epoch = source_date_epoch(&root);
    // SAFETY: the xtask is single-threaded here; the variable is read by rpmbuild, tar and
    // the SBOM writer.
    unsafe { std::env::set_var("SOURCE_DATE_EPOCH", epoch.to_string()) };

    let binary = root.join("target/release/clipra");
    if !skip_build {
        build_binary(&root, &prefix, &version)?;
    }
    check_rpath(&binary)?;

    let libs = resolve_libraries(&binary, &prefix, &root, &extras)?;
    let work = root.join("target/package").join(&version);
    util::remove_dir(&work)?;
    let dist = root.join("dist");
    fs::create_dir_all(&dist)?;
    let base = format!("clipra-{version}-{ARCH}");

    let crates = sbom::crates(&root)?;
    check_metainfo_license(&sbom::appstream_license(&crates))?;
    let clibs = c_libraries(&prefix, &libs, &extras)?;
    let licenses = Licenses {
        crates: &crates,
        clibs: &clibs,
        prefix: &prefix,
        version: &version,
    };

    // The .tar.gz.
    let tar_root = work.join("tar").join(format!("clipra-{version}"));
    stage_app(&tar_root, &binary, &libs, true)?;
    check_release(&tar_root, &version)?;
    check_ai(&tar_root, &work)?;
    let glibc = glibc_needed(&tar_root)?;
    stage_share(&tar_root.join("share"))?;
    licenses.stage(&tar_root.join("share/doc/clipra"), true)?;
    util::write_file(&tar_root.join("clipra"), TAR_LAUNCHER, 0o755)?;
    util::write_file(
        &tar_root.join("README.md"),
        tar_readme(&version, &glibc, &libs),
        0o644,
    )?;
    let tarball = dist.join(format!("{base}.tar.gz"));
    make_tar(
        &work.join("tar"),
        &format!("clipra-{version}"),
        &tarball,
        true,
    )?;

    // The .rpm and the .deb share the /usr tree, the .deb with the codecs in lib/.
    let rpm_root = work.join("rpm-root");
    stage_usr(&rpm_root, &binary, &libs, false, &licenses)?;
    check_ai(&rpm_root.join("usr/lib/clipra"), &work)?;
    let rpm = dist.join(format!("{base}.rpm"));
    make_rpm(&work, &rpm_root, &version, &libs, &crates, &clibs, &rpm)?;

    let deb_root = work.join("deb-root");
    stage_usr(&deb_root, &binary, &libs, true, &licenses)?;
    check_ai(&deb_root.join("usr/lib/clipra"), &work)?;
    let deb = dist.join(format!("{base}.deb"));
    make_deb(&deb_root, &version, &libs, &deb)?;

    // The corresponding source of the shipped FFmpeg.
    let source = dist.join(format!("clipra-{version}-ffmpeg-source.tar"));
    make_ffmpeg_source(&work, &prefix, &version, &source)?;

    let spdx = dist.join(format!("clipra-{version}.spdx.json"));
    let doc = sbom::document(&version, &crates, &clibs, &util::sha256_file(&binary)?)?;
    util::write_file(&spdx, serde_json::to_string_pretty(&doc)? + "\n", 0o644)?;

    let files = [&tarball, &rpm, &deb, &source, &spdx];
    let mut sums = String::new();
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy();
        sums.push_str(&format!("{}  {name}\n", util::sha256_file(file)?));
    }
    util::write_file(&dist.join("SHA256SUMS"), &sums, 0o644)?;
    println!("\nwrote {}:", dist.display());
    print!("{sums}");
    Ok(())
}

/// The version of `[workspace.package]` in Cargo.toml.
pub fn workspace_version() -> Result<String> {
    let toml = fs::read_to_string(util::root().join("Cargo.toml"))?;
    let mut in_package = false;
    for line in toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[workspace.package]";
        } else if in_package && let Some(v) = line.strip_prefix("version = ") {
            return Ok(v.trim_matches('"').to_string());
        }
    }
    bail!("no version in [workspace.package]")
}

fn check_version(version: &str) -> Result<()> {
    let ok = version.chars().next().is_some_and(|c| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-+~".contains(c));
    if !ok {
        bail!("{version:?} is not a version like 1.2.3 or 1.2.3-rc.1");
    }
    Ok(())
}

/// The version for rpm and dpkg: a pre-release suffix sorts before the release with `~`.
fn package_version(version: &str) -> String {
    version.replacen('-', "~", 1).replace('-', ".")
}

fn check_metainfo_release(version: &str) -> Result<()> {
    let path = util::root().join(format!("packaging/linux/{APP_ID}.metainfo.xml"));
    let xml = fs::read_to_string(&path)?;
    if !xml.contains(&format!("<release version=\"{version}\"")) {
        bail!(
            "{} has no <release version=\"{version}\">: add the release notes first",
            path.display()
        );
    }
    Ok(())
}

/// Where the metainfo's screenshot `<image>` URLs must point (issue #85): a file of this
/// repository, outside `design/`, pinned to the tag Flathub builds, not a branch and not the
/// mobile design boards.
const SCREENSHOT_URL_PREFIX: &str = "https://raw.githubusercontent.com/ideaconnect/clipra-desktop/";

/// One line per `<image>` URL of `xml` that is not exactly `SCREENSHOT_URL_PREFIX` followed by
/// `v{version}/` and a path that `exists` finds under the repository root and that is not under
/// `design/`, plus one line when there is no `<image>` at all. A matching tag, with or without
/// attributes (`<image>` or `<image xml:lang="pl">`), counts the same way.
fn screenshot_problems(xml: &str, version: &str, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let prefix = format!("{SCREENSHOT_URL_PREFIX}v{version}/");
    let mut problems = Vec::new();
    let mut count = 0;
    let mut rest = xml;
    while let Some(start) = rest.find("<image") {
        let after = &rest[start + "<image".len()..];
        let Some(open_end) = after.find('>') else {
            break;
        };
        let body = &after[open_end + 1..];
        let Some(close) = body.find("</image>") else {
            break;
        };
        let url = body[..close].trim();
        count += 1;
        match url.strip_prefix(&prefix) {
            None => problems.push(format!(
                "{url}: not a file of this repository at the tag v{version}"
            )),
            Some(path) if path.starts_with("design/") => {
                problems.push(format!("{url}: a design board, not the app"))
            }
            Some(path) if !exists(path) => problems.push(format!("{url}: no such file")),
            Some(_) => {}
        }
        rest = &body[close..];
    }
    if count == 0 {
        problems.push("no screenshot".to_string());
    }
    problems
}

/// The metainfo's screenshots must be the app's own pictures, pinned to the tag of this release
/// (issue #85), not the mobile design boards and not a branch Flathub would keep refetching.
fn check_metainfo_screenshots(version: &str) -> Result<()> {
    let path = util::root().join(format!("packaging/linux/{APP_ID}.metainfo.xml"));
    let xml = fs::read_to_string(&path)?;
    let root = util::root();
    let problems = screenshot_problems(&xml, version, |rel| root.join(rel).is_file());
    if !problems.is_empty() {
        bail!(
            "{} has bad screenshot URLs:\n{}",
            path.display(),
            problems.join("\n")
        );
    }
    Ok(())
}

/// The metainfo's `project_license` names every license of what the Flatpak ships.
fn check_metainfo_license(expected: &str) -> Result<()> {
    let path = util::root().join(format!("packaging/linux/{APP_ID}.metainfo.xml"));
    let xml = fs::read_to_string(&path)?;
    if !xml.contains(&format!("<project_license>{expected}</project_license>")) {
        bail!(
            "{}: set <project_license> to {expected} (the licenses of what the Flatpak ships)",
            path.display()
        );
    }
    Ok(())
}

/// `SOURCE_DATE_EPOCH`, or the time of the last commit, so that the packages are reproducible.
fn source_date_epoch(root: &Path) -> i64 {
    if let Some(epoch) = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return epoch;
    }
    util::output(
        Command::new("git")
            .args(["log", "-1", "--format=%ct"])
            .current_dir(root),
    )
    .ok()
    .and_then(|s| s.trim().parse().ok())
    .unwrap_or(0)
}

/// The ONNX Runtime prefix (`cargo xtask onnxruntime --prefix`): `dir`, or the developer
/// cache's, built there when it is missing (about half an hour).
fn onnxruntime_prefix(dir: Option<PathBuf>) -> Result<PathBuf> {
    let prefix = match dir {
        Some(dir) => std::path::absolute(dir)?,
        None => {
            let prefix = onnxruntime::default_prefix();
            if !onnxruntime::library(&prefix).is_file() {
                println!(
                    "building ONNX Runtime {} into {} (about half an hour)",
                    onnxruntime::VERSION,
                    prefix.display()
                );
                onnxruntime::build(&prefix);
            }
            prefix
        }
    };
    for (file, what) in [
        (onnxruntime::library(&prefix), "the library"),
        (prefix.join("lib").join(onnxruntime::SONAME), "its soname"),
        (prefix.join("licenses/SOURCE.md"), "its license texts"),
    ] {
        if !file.is_file() {
            bail!(
                "{} has no {} ({what}): build it with `cargo xtask onnxruntime --prefix {}`",
                prefix.display(),
                file.strip_prefix(&prefix).unwrap_or(&file).display(),
                prefix.display()
            );
        }
    }
    Ok(prefix)
}

/// `bin/clipra --version` of a staged tree must be the release `version`, not a development
/// build, which adds "(development build)" (a `--skip-build` of a binary `cargo build` made).
fn check_release(tree: &Path, version: &str) -> Result<()> {
    let out = util::output(Command::new(tree.join("bin/clipra")).arg("--version"))
        .with_context(|| format!("{}/bin/clipra --version", tree.display()))?;
    let said = out.trim();
    if said != format!("Clipra {version}") {
        bail!(
            "{}/bin/clipra says {said:?}, not the release {version}: build it with \
             `cargo xtask package` (without --skip-build)",
            tree.display()
        );
    }
    Ok(())
}

/// `bin/clipra --check-ai` of a staged tree must load ONNX Runtime from that tree's `lib/`, not
/// from a developer cache or `CLIPRA_ONNXRUNTIME`, run the bundled models with it, and have
/// whisper.cpp and Marian built in.
fn check_ai(tree: &Path, work: &Path) -> Result<()> {
    let out = util::output(
        Command::new(tree.join("bin/clipra"))
            .arg("--check-ai")
            .env_remove("CLIPRA_ONNXRUNTIME")
            .env_remove("CLIPRA_NO_ONNX")
            .env("CLIPRA_DEV_CACHE", work.join("no-dev-cache")),
    )
    .with_context(|| format!("{}/bin/clipra --check-ai", tree.display()))?;
    print!("{out}");
    let loaded = out
        .lines()
        .find_map(|l| l.strip_prefix("ONNX Runtime: "))
        .and_then(|l| l.split(" (").next())
        .context("--check-ai did not say which ONNX Runtime it loaded")?;
    let expected = fs::canonicalize(tree.join("lib").join(onnxruntime::SONAME))?;
    if fs::canonicalize(loaded)? != expected {
        bail!(
            "{}/bin/clipra loaded ONNX Runtime from {loaded}, not from its lib/",
            tree.display()
        );
    }
    // Auto captions and caption translation are built into the binary.
    for part in ["whisper.cpp", "Marian"] {
        let line = out
            .lines()
            .find(|l| l.starts_with(&format!("{part} ")))
            .with_context(|| format!("--check-ai did not say whether {part} is built in"))?;
        if line.ends_with("not part of this build") {
            bail!("{}/bin/clipra has no {part}: {line}", tree.display());
        }
    }
    Ok(())
}

/// Builds the release binary of `version`: `CLIPRA_VERSION` makes it a release, which About
/// shows without the development mark and Check for updates compares (spec section 22).
fn build_binary(root: &Path, prefix: &Path, version: &str) -> Result<()> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    util::run(
        Command::new(cargo)
            .args([
                "rustc",
                "--release",
                "--locked",
                "-p",
                "clipra",
                "--bin",
                "clipra",
            ])
            .args(["--", "-C", "link-arg=-Wl,--disable-new-dtags"])
            .args(["-C", "link-arg=-Wl,-rpath,$ORIGIN/../lib"])
            .env("FFMPEG_DIR", prefix)
            .env("CLIPRA_VERSION", version)
            .current_dir(root),
    )
}

/// The binary must find `lib/` through a DT_RPATH (searched for the libraries' own
/// dependencies too, unlike DT_RUNPATH).
fn check_rpath(binary: &Path) -> Result<()> {
    let dynamic = util::output(Command::new("readelf").arg("-d").arg(binary))?;
    if !dynamic
        .lines()
        .any(|l| l.contains("(RPATH)") && l.contains("[$ORIGIN/../lib]"))
    {
        bail!(
            "{} has no RPATH $ORIGIN/../lib: build it with `cargo xtask package` (without --skip-build)",
            binary.display()
        );
    }
    Ok(())
}

fn needed(file: &Path) -> Result<Vec<String>> {
    ffmpeg::needed(file)
}

/// Where a shipped library comes from.
#[derive(Clone, Debug, PartialEq)]
enum Origin {
    Ffmpeg,
    /// A system library carried by the .tar.gz and the .deb.
    BundledSystem,
    Extra,
}

#[derive(Clone, Debug)]
struct Lib {
    soname: String,
    path: PathBuf,
    origin: Origin,
}

#[derive(Debug, Default)]
struct Libraries {
    shipped: Vec<Lib>,
    /// System sonames needed by the binary or a shipped library.
    system: BTreeSet<String>,
}

/// The libraries a package ships in `lib/` for `binary` (soname and file): for the bundle of
/// `cargo xtask budgets`, which carries them as the .tar.gz does (and ONNX Runtime itself).
pub fn shipped_libraries(binary: &Path, prefix: &Path) -> Result<Vec<(String, PathBuf)>> {
    let libs = resolve_libraries(binary, prefix, &util::root(), &ExtraPrefixes::new())?;
    Ok(libs
        .shipped
        .into_iter()
        .map(|l| (l.soname, l.path))
        .collect())
}

/// Walks the NEEDED entries from the binary and from the extra private libraries it loads at
/// run time (those with a prefix in `extras`): FFmpeg's and the extra private libraries are
/// shipped (and walked), the bundled system libraries too, the system libraries are recorded.
fn resolve_libraries(
    binary: &Path,
    prefix: &Path,
    root: &Path,
    extras: &ExtraPrefixes,
) -> Result<Libraries> {
    let ldconfig = ldconfig_paths()?;
    let mut libs = Libraries::default();
    let mut seen = BTreeSet::new();
    let mut queue: Vec<(String, String)> = needed(binary)?
        .into_iter()
        .map(|n| (n, "clipra".to_string()))
        .collect();
    for extra in EXTRA_PRIVATE_LIBS {
        if let Some(soname) = extra.loaded_at_run_time
            && extras.contains_key(extra.name)
        {
            queue.push((soname.to_string(), "clipra (at run time)".to_string()));
        }
    }
    while let Some((soname, by)) = queue.pop() {
        if !seen.insert(soname.clone()) {
            continue;
        }
        if ffmpeg::links_openh264(&soname) {
            bail!(
                "{by} needs {soname}: OpenH264 must be loaded at run time, never linked or \
                 shipped (ADR 0002); build FFmpeg with `cargo xtask ffmpeg` (patch 0002)"
            );
        }
        let ffmpeg_lib = prefix.join("lib").join(&soname);
        let (path, origin) = if ffmpeg::LIBS
            .iter()
            .any(|(n, m)| soname == format!("lib{n}.so.{m}"))
        {
            (ffmpeg_lib, Origin::Ffmpeg)
        } else if let Some(extra) = EXTRA_PRIVATE_LIBS
            .iter()
            .find(|e| soname.starts_with(e.soname_prefix))
        {
            let mut dirs = vec![prefix.join("lib"), root.join("target/release")];
            if let Some(dir) = extras.get(extra.name) {
                dirs.insert(0, dir.join("lib"));
            }
            let path = dirs
                .iter()
                .map(|d| d.join(&soname))
                .find(|p| p.exists())
                .with_context(|| format!("{soname} ({}) not found in {dirs:?}", extra.name))?;
            (path, Origin::Extra)
        } else if BUNDLED_SYSTEM_LIBS.iter().any(|p| soname.starts_with(p)) {
            let path = ldconfig
                .get(&soname)
                .with_context(|| format!("{soname} (needed by {by}) is not installed"))?;
            (path.clone(), Origin::BundledSystem)
        } else if SYSTEM_LIBS.iter().any(|(s, _)| *s == soname) {
            libs.system.insert(soname);
            continue;
        } else {
            bail!(
                "{soname}, needed by {by}, is in no table of xtask/src/package.rs: add it to \
                 EXTRA_PRIVATE_LIBS (shipped in lib/), BUNDLED_SYSTEM_LIBS or SYSTEM_LIBS"
            );
        };
        if !path.exists() {
            bail!("{} is missing", path.display());
        }
        for dep in needed(&path)? {
            queue.push((dep, soname.clone()));
        }
        libs.shipped.push(Lib {
            soname,
            path,
            origin,
        });
    }
    libs.shipped.sort_by(|a, b| a.soname.cmp(&b.soname));
    // The linker keeps only the libraries the binary uses (libswscale is not, yet).
    for (name, major) in &ffmpeg::LIBS[..3] {
        let soname = format!("lib{name}.so.{major}");
        if !libs.shipped.iter().any(|l| l.soname == soname) {
            bail!("the binary does not link {soname}: was it built against our FFmpeg?");
        }
    }
    Ok(libs)
}

/// The 64-bit libraries known to the dynamic linker.
fn ldconfig_paths() -> Result<BTreeMap<String, PathBuf>> {
    let ldconfig = ["ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"]
        .into_iter()
        .find(|p| Command::new(p).arg("-p").output().is_ok())
        .context("ldconfig not found")?;
    let out = util::output(Command::new(ldconfig).arg("-p"))?;
    let mut map = BTreeMap::new();
    for line in out.lines() {
        let line = line.trim();
        let Some((left, path)) = line.split_once(" => ") else {
            continue;
        };
        if !left.contains("x86-64") {
            continue;
        }
        let soname = left.split_whitespace().next().unwrap_or_default();
        map.entry(soname.to_string())
            .or_insert_with(|| PathBuf::from(path));
    }
    Ok(map)
}

/// The C libraries for the SBOM and the license files: FFmpeg, then the shipped others.
fn c_libraries(prefix: &Path, libs: &Libraries, extras: &ExtraPrefixes) -> Result<Vec<CLib>> {
    let configure = fs::read_to_string(prefix.join("configure-line.txt"))?;
    let patches: Vec<String> = ffmpeg::patches()?
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    let mut clibs = vec![CLib {
        name: "FFmpeg".into(),
        folder: "ffmpeg".into(),
        version: ffmpeg::VERSION.into(),
        license: "LGPL-2.1-or-later".into(),
        url: "https://ffmpeg.org".into(),
        download: ffmpeg::URL.into(),
        sha256: Some(ffmpeg::SHA256.into()),
        files: libs
            .shipped
            .iter()
            .filter(|l| l.origin == Origin::Ffmpeg)
            .map(|l| l.soname.clone())
            .collect(),
        license_files: vec![
            prefix.join("licenses/COPYING.LGPLv2.1"),
            prefix.join("licenses/LICENSE.md"),
        ],
        license_dir: None,
        comment: format!(
            "Built by `cargo xtask ffmpeg` from the release tarball with the patches {} and \
             `{}`. Shipped in every package.",
            patches.join(", "),
            configure.trim()
        ),
        bundled_everywhere: true,
    }];
    let mut by_package: BTreeMap<String, Vec<&Lib>> = BTreeMap::new();
    for lib in libs
        .shipped
        .iter()
        .filter(|l| l.origin == Origin::BundledSystem)
    {
        let real = fs::canonicalize(&lib.path)?;
        let package = util::output(
            Command::new("rpm")
                .args(["-qf", "--qf", "%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\\n"])
                .arg(&real),
        )
        .with_context(|| format!("find the rpm of {}", real.display()))?;
        by_package
            .entry(package.lines().next().unwrap_or_default().to_string())
            .or_default()
            .push(lib);
    }
    for (package, libs_of) in by_package {
        let q = |fmt: &str| -> Result<String> {
            Ok(
                util::output(Command::new("rpm").args(["-q", "--qf", fmt, &package]))?
                    .trim()
                    .to_string(),
            )
        };
        let license_files = util::output(Command::new("rpm").args(["-qL", &package]))?
            .lines()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        let name = q("%{NAME}")?;
        clibs.push(CLib {
            folder: name.clone(),
            name,
            version: q("%{VERSION}")?,
            license: q("%{LICENSE}")?,
            url: q("%{URL}")?,
            download: q("%{URL}")?,
            sha256: None,
            files: libs_of.iter().map(|l| l.soname.clone()).collect(),
            license_files,
            license_dir: None,
            comment: format!(
                "The build of Fedora's {package} rpm. Shipped in the .tar.gz and the .deb; the \
                 .rpm uses the system's."
            ),
            bundled_everywhere: false,
        });
    }
    for lib in libs.shipped.iter().filter(|l| l.origin == Origin::Extra) {
        let extra = EXTRA_PRIVATE_LIBS
            .iter()
            .find(|e| lib.soname.starts_with(e.soname_prefix))
            .unwrap();
        let licenses = extras
            .get(extra.name)
            .map(|p| p.join("licenses"))
            .filter(|d| d.is_dir())
            .with_context(|| format!("no license texts for {}", extra.name))?;
        clibs.push(CLib {
            name: extra.name.into(),
            folder: extra.folder.into(),
            version: extra.version.into(),
            license: extra.license.into(),
            url: extra.url.into(),
            download: extra.download.into(),
            sha256: Some(extra.sha256.into()),
            files: vec![lib.soname.clone()],
            license_files: Vec::new(),
            license_dir: Some(licenses),
            comment: extra.comment.into(),
            bundled_everywhere: true,
        });
    }
    Ok(clibs)
}

/// `bin/clipra` and `lib/` (stripped), with or without the bundled system libraries.
fn stage_app(dest: &Path, binary: &Path, libs: &Libraries, with_codecs: bool) -> Result<()> {
    let bin = dest.join("bin/clipra");
    util::install(binary, &bin, 0o755)?;
    util::run(Command::new("strip").arg("--strip-all").arg(&bin))?;
    for lib in &libs.shipped {
        if lib.origin == Origin::BundledSystem && !with_codecs {
            continue;
        }
        let target = dest.join("lib").join(&lib.soname);
        util::install(&fs::canonicalize(&lib.path)?, &target, 0o755)?;
        util::run(Command::new("strip").arg("--strip-unneeded").arg(&target))?;
    }
    Ok(())
}

/// The desktop file, the metainfo and the icons: each file, and where it goes under a `share`
/// directory.
pub fn share_files() -> Result<Vec<(PathBuf, PathBuf)>> {
    let root = util::root();
    let linux = root.join("packaging/linux");
    let mut files = vec![
        (
            linux.join(format!("{APP_ID}.desktop")),
            PathBuf::from(format!("applications/{APP_ID}.desktop")),
        ),
        (
            linux.join(format!("{APP_ID}.metainfo.xml")),
            PathBuf::from(format!("metainfo/{APP_ID}.metainfo.xml")),
        ),
        (
            root.join("design/logo/clipra-icon.svg"),
            PathBuf::from(format!("icons/hicolor/scalable/apps/{APP_ID}.svg")),
        ),
    ];
    for entry in fs::read_dir(linux.join("icons"))? {
        let size = entry?.file_name();
        let size = size.to_string_lossy();
        files.push((
            linux.join(format!("icons/{size}/{APP_ID}.png")),
            PathBuf::from(format!("icons/hicolor/{size}/apps/{APP_ID}.png")),
        ));
    }
    Ok(files)
}

/// The desktop file, the metainfo and the icons, under a `share` directory.
fn stage_share(share: &Path) -> Result<()> {
    for (from, to) in share_files()? {
        util::install(&from, &share.join(to), 0o644)?;
    }
    Ok(())
}

/// The /usr tree of the .rpm and the .deb.
fn stage_usr(
    root: &Path,
    binary: &Path,
    libs: &Libraries,
    with_codecs: bool,
    licenses: &Licenses,
) -> Result<()> {
    let usr = root.join("usr");
    stage_app(&usr.join("lib/clipra"), binary, libs, with_codecs)?;
    util::write_file(&usr.join("bin/clipra"), USR_LAUNCHER, 0o755)?;
    stage_share(&usr.join("share"))?;
    licenses.stage(&usr.join("share/doc/clipra"), with_codecs)
}

const TAR_LAUNCHER: &str = r#"#!/bin/sh
# Starts Clipra from this folder. bin/clipra finds FFmpeg and the codecs in lib/ through its
# RPATH ($ORIGIN/../lib), so no library path is exported to the programs Clipra opens.
here=$(dirname "$(readlink -f "$0")")
exec "$here/bin/clipra" "$@"
"#;

const USR_LAUNCHER: &str = "#!/bin/sh\nexec /usr/lib/clipra/bin/clipra \"$@\"\n";

fn tar_readme(version: &str, glibc: &str, libs: &Libraries) -> String {
    let system = libs
        .system
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let shipped = libs
        .shipped
        .iter()
        .map(|l| format!("`{}`", l.soname))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "# Clipra {version} for Linux (x86_64)

Clipra is a video editor with no account, no upload and no watermark: every AI feature runs
on your machine, on the GPU where that is faster. {HOMEPAGE}

## Run

    ./clipra

Clipra needs Linux on x86_64 with Wayland, glibc {glibc} or newer, a GPU with Vulkan 1.3 and
its driver (Mesa 25.2 or newer for AMD and Intel), the Vulkan loader (`libvulkan.so.1`) and
these system libraries: {system}. In `lib/`: {shipped}. Where the GPU cannot encode H.264,
Clipra offers to download Cisco's OpenH264 binary from Cisco (Settings, or Export); it is never
shipped with Clipra.

To add Clipra to the application menu:

    mkdir -p ~/.local/bin ~/.local/share
    ln -sf \"$PWD/clipra\" ~/.local/bin/clipra
    cp -r share/applications share/icons share/metainfo ~/.local/share/

## Licenses

Clipra is under the Apache License 2.0. FFmpeg is under the LGPL 2.1 or later, built without
GPL, version 3 or nonfree parts and loaded from `lib/`, where you can replace it with your own
build; its source, our patches and the configure line are in
`clipra-{version}-ffmpeg-source.tar` on the release page and described in
`share/doc/clipra/licenses/ffmpeg/SOURCE.md`. ONNX Runtime ({onnx}) is in `lib/` too, with
Dawn and the libraries built into it, among them Eigen under the MPL 2.0: their license texts
and where their source is are in `share/doc/clipra/licenses/onnxruntime/`. The UI uses Slint
under its royalty-free license.
Every component and its license: `share/doc/clipra/third-party.md` and
`share/doc/clipra/THIRD-PARTY-LICENSES.txt`.
",
        onnx = onnxruntime::VERSION,
    )
}

/// The license texts of everything shipped, and the FFmpeg source offer.
struct Licenses<'a> {
    crates: &'a [Crate],
    clibs: &'a [CLib],
    prefix: &'a Path,
    version: &'a str,
}

impl Licenses<'_> {
    fn stage(&self, doc: &Path, with_codecs: bool) -> Result<()> {
        let root = util::root();
        util::install(&root.join("LICENSE"), &doc.join("LICENSE"), 0o644)?;
        util::install(
            &root.join("docs/third-party.md"),
            &doc.join("third-party.md"),
            0o644,
        )?;
        let ff = doc.join("licenses/ffmpeg");
        for file in ["configure-line.txt", "ffmpeg-9.1.tar.xz.sha256"] {
            util::install(&self.prefix.join(file), &ff.join(file), 0o644)?;
        }
        util::copy_tree(&self.prefix.join("licenses"), &ff)?;
        util::copy_tree(&self.prefix.join("patches"), &ff.join("patches"))?;
        util::write_file(&ff.join("SOURCE.md"), self.source_offer(), 0o644)?;
        for clib in self.clibs.iter().skip(1) {
            if !with_codecs && !clib.bundled_everywhere {
                continue;
            }
            let dir = doc.join("licenses").join(&clib.folder);
            for file in &clib.license_files {
                util::install(file, &dir.join(file.file_name().unwrap()), 0o644)?;
            }
            if let Some(tree) = &clib.license_dir {
                util::copy_tree(tree, &dir)?;
            }
        }
        let text = sbom::third_party_licenses(self.crates, self.clibs, with_codecs)?;
        util::write_file(&doc.join("THIRD-PARTY-LICENSES.txt"), text, 0o644)
    }

    fn source_offer(&self) -> String {
        let version = self.version;
        let patches = ffmpeg::patches()
            .unwrap_or_default()
            .iter()
            .map(|p| format!("- `{}`", p.file_name().unwrap().to_string_lossy()))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "# FFmpeg in Clipra {version}

The libraries `libavformat`, `libavcodec`, `libavutil` and `libswresample` (and `libswscale`
when Clipra uses it) in Clipra's `lib/` folder are FFmpeg {ff}, licensed under the GNU Lesser General Public License
version 2.1 or later (`COPYING.LGPLv2.1`, `LICENSE.md`). They were built without
`--enable-gpl`, `--enable-version3` and `--enable-nonfree`, as shared libraries that Clipra
loads at run time: you can replace them with your own build of the same FFmpeg version.

## Corresponding source

- The release `{tarball}` from {url}, SHA-256 `{sha}` (`ffmpeg-9.1.tar.xz.sha256`).
- Our patches, applied in order with `patch -p1` (in `patches/`):
{patches}
- The configure line, `configure-line.txt`; then `make` and `make install`.

All of it is published next to this release as `clipra-{version}-ffmpeg-source.tar` on
{HOMEPAGE}/releases/tag/v{version}, from the same place as Clipra itself. `cargo xtask ffmpeg`
in Clipra's source repeats the build.
",
            ff = ffmpeg::VERSION,
            tarball = ffmpeg::TARBALL,
            url = ffmpeg::URL,
            sha = ffmpeg::SHA256,
        )
    }
}

/// A reproducible gzip tarball of `dir` inside `parent`.
fn make_tar(parent: &Path, dir: &str, out: &Path, gzip: bool) -> Result<()> {
    let epoch = std::env::var("SOURCE_DATE_EPOCH").unwrap_or_else(|_| "0".into());
    let mut cmd = Command::new("tar");
    cmd.args(["--sort=name", "--owner=0", "--group=0", "--numeric-owner"])
        .arg(format!("--mtime=@{epoch}"))
        .args(["--format=gnu", "-C"])
        .arg(parent);
    if gzip {
        cmd.args(["--use-compress-program", "gzip -n -9"]);
    }
    util::run(cmd.arg("-cf").arg(out).arg(dir))
}

#[allow(clippy::too_many_arguments)]
fn make_rpm(
    work: &Path,
    stage: &Path,
    version: &str,
    libs: &Libraries,
    crates: &[Crate],
    clibs: &[CLib],
    out: &Path,
) -> Result<()> {
    let top = work.join("rpmbuild");
    let private: Vec<String> = libs
        .shipped
        .iter()
        .filter(|l| l.origin != Origin::BundledSystem)
        .map(|l| {
            let stem = l.soname.split(".so").next().unwrap_or(&l.soname);
            format!("{}\\\\.so", stem.replace('+', "\\\\+"))
        })
        .collect();
    let license = sbom::package_license(crates, clibs, false)?;
    let field = |name: &str, values: &[&str]| -> String {
        values
            .iter()
            .map(|v| format!("{name}: {v}\n"))
            .collect::<String>()
    };
    let spec = format!(
        r#"# Generated by `cargo xtask package`: the prebuilt tree of target/package, packaged.
%global debug_package %{{nil}}
%global __strip /bin/true
%global _build_id_links none
%global __arch_install_post %{{nil}}
%global __provides_exclude_from ^/usr/lib/clipra/.*$
%global __requires_exclude ^({private})
%global use_source_date_epoch_as_buildtime 1
%global clamp_mtime_to_source_date_epoch 1

Name: clipra
Version: {rpm_version}
Release: 1
Summary: {SUMMARY}
License: {license}
URL: {HOMEPAGE}
ExclusiveArch: x86_64
{requires}{recommends}{suggests}
%description
{DESCRIPTION}

%install
cp -a {stage}/. %{{buildroot}}/

%files
/usr/bin/clipra
/usr/lib/clipra/
/usr/share/applications/{APP_ID}.desktop
/usr/share/metainfo/{APP_ID}.metainfo.xml
/usr/share/icons/hicolor/*/apps/{APP_ID}.*
%doc /usr/share/doc/clipra/
"#,
        private = private.join("|"),
        rpm_version = package_version(version),
        requires = field("Requires", RPM_REQUIRES),
        recommends = field("Recommends", RPM_RECOMMENDS),
        suggests = field("Suggests", RPM_SUGGESTS),
        stage = stage.display(),
    );
    let spec_path = top.join("SPECS/clipra.spec");
    util::write_file(&spec_path, spec, 0o644)?;
    util::run(
        Command::new("rpmbuild")
            .arg("-bb")
            .arg("--define")
            .arg(format!("_topdir {}", top.display()))
            .arg("--define")
            .arg("_build_name_fmt clipra.rpm")
            .arg(&spec_path),
    )?;
    fs::copy(top.join("RPMS/clipra.rpm"), out)?;
    println!(
        "{}",
        util::output(Command::new("rpm").args(["-qp", "--requires"]).arg(out))?
    );
    Ok(())
}

fn make_deb(root: &Path, version: &str, libs: &Libraries, out: &Path) -> Result<()> {
    let mut depends: BTreeSet<String> = libs
        .system
        .iter()
        .filter_map(|s| {
            SYSTEM_LIBS
                .iter()
                .find(|(n, _)| n == s)
                .map(|(_, p)| p.to_string())
        })
        .collect();
    depends.extend(DEB_DEPENDS.iter().map(|s| s.to_string()));
    let glibc = glibc_needed(&root.join("usr/lib/clipra"))?;
    depends.remove("libc6");
    let mut depends: Vec<String> = depends.into_iter().collect();
    depends.insert(0, format!("libc6 (>= {glibc})"));
    let size_kib = dir_size(&root.join("usr"))?.div_ceil(1024);
    let description = textwrap(DESCRIPTION, 76)
        .iter()
        .map(|l| format!(" {l}"))
        .collect::<Vec<_>>()
        .join("\n");
    let control = format!(
        "Package: clipra
Version: {version}
Architecture: amd64
Maintainer: {MAINTAINER}
Installed-Size: {size_kib}
Depends: {depends}
Recommends: {recommends}
Section: video
Priority: optional
Homepage: {HOMEPAGE}
Description: {SUMMARY}
{description}
",
        version = package_version(version),
        depends = depends.join(", "),
        recommends = DEB_RECOMMENDS.join(", "),
    );
    util::write_file(&root.join("DEBIAN/control"), control, 0o644)?;
    util::write_file(
        &root.join("usr/share/doc/clipra/copyright"),
        format!(
            "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Clipra
Source: {HOMEPAGE}

Files: *
Copyright: IDCT Bartosz Pachołek
License: Apache-2.0
 See /usr/share/doc/clipra/LICENSE. The bundled components (FFmpeg under the LGPL 2.1 or
 later, the codecs, ONNX Runtime with Dawn and Eigen under the MPL 2.0, the Rust crates,
 Slint under its royalty-free license) are listed with their licenses in
 /usr/share/doc/clipra/third-party.md and /usr/share/doc/clipra/THIRD-PARTY-LICENSES.txt.
"
        ),
        0o644,
    )?;
    util::run(
        Command::new("dpkg-deb")
            .args(["--root-owner-group", "-Zxz", "--build"])
            .arg(root)
            .arg(out),
    )?;
    println!(
        "{}",
        util::output(Command::new("dpkg-deb").arg("--info").arg(out))?
    );
    Ok(())
}

/// The newest `GLIBC_2.x` symbol version the shipped ELF files use.
fn glibc_needed(dir: &Path) -> Result<String> {
    let mut best = (2u32, 17u32);
    let mut files = Vec::new();
    collect_files(dir, &mut files)?;
    for file in files {
        let symbols = util::output(Command::new("objdump").arg("-T").arg(&file))?;
        for word in symbols.split(|c: char| c.is_whitespace() || c == '(' || c == ')') {
            if let Some(v) = word.strip_prefix("GLIBC_")
                && let Some((major, minor)) = v.split_once('.')
                && let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>())
            {
                best = best.max((major, minor));
            }
        }
    }
    Ok(format!("{}.{}", best.0, best.1))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            collect_files(&entry.path(), out)?;
        } else if entry.file_type()?.is_file() {
            out.push(entry.path());
        }
    }
    Ok(())
}

fn dir_size(dir: &Path) -> Result<u64> {
    let mut files = Vec::new();
    collect_files(dir, &mut files)?;
    Ok(files
        .iter()
        .filter_map(|f| f.metadata().ok())
        .map(|m| m.len())
        .sum())
}

fn textwrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().unwrap();
        if !line.is_empty() && line.len() + 1 + word.len() > width {
            lines.push(word.to_string());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

/// `clipra-<version>-ffmpeg-source.tar`: the pristine FFmpeg tarball, the patches, the
/// configure line and how to build it.
fn make_ffmpeg_source(work: &Path, prefix: &Path, version: &str, out: &Path) -> Result<()> {
    let name = format!("clipra-{version}-ffmpeg-source");
    let dir = work.join("source").join(&name);
    let tarball = util::dev_cache()?.join("ffmpeg").join(ffmpeg::TARBALL);
    if util::sha256_file(&tarball)? != ffmpeg::SHA256 {
        bail!("{} does not match its SHA-256", tarball.display());
    }
    util::install(&tarball, &dir.join(ffmpeg::TARBALL), 0o644)?;
    for file in ["configure-line.txt", "ffmpeg-9.1.tar.xz.sha256"] {
        util::install(&prefix.join(file), &dir.join(file), 0o644)?;
    }
    util::copy_tree(&prefix.join("patches"), &dir.join("patches"))?;
    util::write_file(
        &dir.join("README.md"),
        format!(
            "# The source of the FFmpeg shipped with Clipra {version}

    sha256sum -c {tarball}.sha256
    tar -xf {tarball} && cd ffmpeg-{ff}
    for p in ../patches/*.patch; do patch -p1 < \"$p\"; done
    # the configure line of configure-line.txt (with your own --prefix), then:
    make && make install

FFmpeg is licensed under the GNU Lesser General Public License version 2.1 or later.
",
            tarball = ffmpeg::TARBALL,
            ff = ffmpeg::VERSION,
        ),
        0o644,
    )?;
    make_tar(&work.join("source"), &name, out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_versions() {
        assert_eq!(package_version("1.2.3"), "1.2.3");
        assert_eq!(package_version("1.2.3-rc.1"), "1.2.3~rc.1");
        assert_eq!(package_version("1.2.3-rc-1"), "1.2.3~rc.1");
        assert!(check_version("1.2.3-rc.1").is_ok());
        assert!(check_version("v1.2").is_err());
        assert!(check_version("1.2 3").is_err());
    }

    #[test]
    fn the_workspace_version_is_released_in_the_metainfo() {
        check_metainfo_release(&workspace_version().unwrap()).unwrap();
    }

    /// The real metainfo's screenshots at the real workspace version (issue #85).
    #[test]
    fn the_metainfo_screenshots_are_at_the_release_tag() {
        check_metainfo_screenshots(&workspace_version().unwrap()).unwrap();
    }

    #[test]
    fn flags_a_screenshot_url_at_main() {
        let xml = r#"<image>https://raw.githubusercontent.com/ideaconnect/clipra-desktop/main/crates/clipra-ui/tests/snapshots/editor.png</image>"#;
        let problems = screenshot_problems(xml, "0.1.0", |_| true);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("not a file of this repository"),
            "{problems:?}"
        );
    }

    #[test]
    fn flags_a_screenshot_url_at_another_tag() {
        let xml = r#"<image>https://raw.githubusercontent.com/ideaconnect/clipra-desktop/v0.0.9/crates/clipra-ui/tests/snapshots/editor.png</image>"#;
        let problems = screenshot_problems(xml, "0.1.0", |_| true);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("not a file of this repository"),
            "{problems:?}"
        );
    }

    #[test]
    fn flags_a_design_board_at_the_right_tag() {
        let xml = r#"<image>https://raw.githubusercontent.com/ideaconnect/clipra-desktop/v0.1.0/design/screens/tablet/TabletEditor.png</image>"#;
        let problems = screenshot_problems(xml, "0.1.0", |_| true);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("a design board"), "{problems:?}");
    }

    #[test]
    fn flags_a_missing_file() {
        let xml = r#"<image>https://raw.githubusercontent.com/ideaconnect/clipra-desktop/v0.1.0/crates/clipra-ui/tests/snapshots/missing.png</image>"#;
        let problems = screenshot_problems(xml, "0.1.0", |_| false);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("no such file"), "{problems:?}");
    }

    #[test]
    fn flags_a_polish_screenshot_at_main_beside_a_good_english_one() {
        let xml = r#"
            <image>https://raw.githubusercontent.com/ideaconnect/clipra-desktop/v0.1.0/crates/clipra-ui/tests/snapshots/editor.png</image>
            <image xml:lang="pl">https://raw.githubusercontent.com/ideaconnect/clipra-desktop/main/crates/clipra-ui/tests/snapshots/editor.png</image>
        "#;
        let problems = screenshot_problems(xml, "0.1.0", |_| true);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("not a file of this repository"),
            "{problems:?}"
        );
    }

    #[test]
    fn flags_no_screenshot_at_all() {
        let problems = screenshot_problems("<screenshots></screenshots>", "0.1.0", |_| true);
        assert_eq!(problems, vec!["no screenshot".to_string()]);
    }

    #[test]
    fn a_good_screenshot_url_gives_no_problem() {
        let xml = r#"<image>https://raw.githubusercontent.com/ideaconnect/clipra-desktop/v0.1.0/crates/clipra-ui/tests/snapshots/editor.png</image>"#;
        assert!(screenshot_problems(xml, "0.1.0", |_| true).is_empty());
    }

    /// The feature names fixed by `GLOSSARY.md`, which the metainfo must spell the way the app
    /// itself does (issue #105). A name's Polish form is the `msgstr` of the `msgid` that has
    /// no `msgctxt`: `.po` entries that change a word's ending mid-sentence (e.g. "Klatki
    /// kluczowe") are not in this list, only the base feature names the metainfo keeps unchanged.
    const POLISH_FEATURE_NAMES: [&str; 8] = [
        "Edit by text",
        "Auto captions",
        "Cutout",
        "Chroma key",
        "Noise reduction",
        "Auto-reframe",
        "AI models",
        "AI voice cleanup",
    ];

    /// The metainfo elements the Polish-names check reads: each is read whole, across lines,
    /// with whitespace collapsed, and paired with the element right after it in document order.
    const METAINFO_NAME_TAGS: [&str; 4] = ["summary", "p", "li", "caption"];

    struct MetainfoElement {
        tag: &'static str,
        lang_pl: bool,
        text: String,
        line: usize,
    }

    fn collapse_whitespace(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Every `<summary>`, `<p>`, `<li>` and `<caption>` of `xml`, in document order, with its
    /// text collapsed to one line and whether it carries `xml:lang="pl"`.
    fn metainfo_elements(xml: &str) -> Vec<MetainfoElement> {
        let mut elements = Vec::new();
        let mut pos = 0;
        while let Some(rel) = xml[pos..].find('<') {
            let start = pos + rel;
            if xml[start..].starts_with("</")
                || xml[start..].starts_with("<!")
                || xml[start..].starts_with("<?")
            {
                pos = start + 1;
                continue;
            }
            let after = &xml[start + 1..];
            let Some(tag) = METAINFO_NAME_TAGS
                .iter()
                .copied()
                .find(|&tag| after.starts_with(tag) && after[tag.len()..].starts_with([' ', '>']))
            else {
                pos = start + 1;
                continue;
            };
            let Some(gt_rel) = xml[start..].find('>') else {
                break;
            };
            let tag_end = start + gt_rel;
            let lang_pl = xml[start..=tag_end].contains("xml:lang=\"pl\"");
            let content_start = tag_end + 1;
            let close = format!("</{tag}>");
            let Some(close_rel) = xml[content_start..].find(&close) else {
                pos = content_start;
                continue;
            };
            let content_end = content_start + close_rel;
            elements.push(MetainfoElement {
                tag,
                lang_pl,
                text: collapse_whitespace(&xml[content_start..content_end]),
                line: xml[..start].matches('\n').count() + 1,
            });
            pos = content_end + close.len();
        }
        elements
    }

    /// The `msgstr` of the `po` entry whose `msgid` is exactly `name` and has no `msgctxt`
    /// right above it (comments do not count). `None` when there is no such entry, whether
    /// `name` was never there or was renamed: a renamed `msgid` must not switch this check off.
    fn po_translation(po: &str, name: &str) -> Option<String> {
        let lines: Vec<&str> = po.lines().collect();
        let needle = format!("msgid \"{name}\"");
        for (i, line) in lines.iter().enumerate() {
            if line.trim() != needle {
                continue;
            }
            let has_msgctxt = lines[..i]
                .iter()
                .rev()
                .find(|l| !l.trim().is_empty())
                .is_some_and(|l| l.trim_start().starts_with("msgctxt"));
            if has_msgctxt {
                continue;
            }
            for l in &lines[i + 1..] {
                let t = l.trim();
                if t.is_empty() {
                    break;
                }
                if let Some(v) = t
                    .strip_prefix("msgstr \"")
                    .and_then(|s| s.strip_suffix('"'))
                {
                    return Some(v.to_string());
                }
            }
            return None;
        }
        None
    }

    /// One line per place where `metainfo`'s Polish text does not name a fixed feature (from
    /// `POLISH_FEATURE_NAMES`) the way the app's own `po` translations do (issue #105): the
    /// English element's line, the feature, and what is wrong. Comparison is case-insensitive
    /// and a substring check (rule 6 of the issue): the metainfo keeps every name in its base
    /// form, while the app changes word endings elsewhere in a sentence.
    fn polish_name_mismatches(metainfo: &str, po: &str) -> Vec<String> {
        let elements = metainfo_elements(metainfo);
        let mut problems = Vec::new();
        for (i, element) in elements.iter().enumerate() {
            if element.lang_pl {
                continue;
            }
            let text_lower = element.text.to_lowercase();
            let mentioned = POLISH_FEATURE_NAMES
                .iter()
                .copied()
                .filter(|name| text_lower.contains(&name.to_lowercase()));
            let partner = elements
                .get(i + 1)
                .filter(|next| next.tag == element.tag && next.lang_pl);
            for name in mentioned {
                match (po_translation(po, name), partner) {
                    (None, _) => problems.push(format!(
                        "{}: {name}: no msgid without msgctxt in the .po",
                        element.line
                    )),
                    (Some(_), None) => problems.push(format!(
                        "{}: {name}: no Polish <{}> right after it",
                        element.line, element.tag
                    )),
                    (Some(pl), Some(partner)) => {
                        if !partner.text.to_lowercase().contains(&pl.to_lowercase()) {
                            problems.push(format!(
                                "{}: {name}: the Polish <{}> at line {} does not say \"{pl}\"",
                                element.line, element.tag, partner.line
                            ));
                        }
                    }
                }
            }
        }
        problems
    }

    /// The metainfo's Polish text must name the fixed features the way the app does (issue #105).
    fn check_polish_metainfo_names() -> Result<()> {
        let metainfo_path = util::root().join(format!("packaging/linux/{APP_ID}.metainfo.xml"));
        let po_path = util::root().join("crates/clipra-ui/lang/pl/LC_MESSAGES/clipra-ui.po");
        let metainfo = fs::read_to_string(&metainfo_path)?;
        let po = fs::read_to_string(&po_path)?;
        let problems = polish_name_mismatches(&metainfo, &po);
        if !problems.is_empty() {
            bail!(
                "{} disagrees with the app's Polish names in {}:\n{}",
                metainfo_path.display(),
                po_path.display(),
                problems.join("\n")
            );
        }
        Ok(())
    }

    /// The real metainfo and `.po` (issue #105): any mismatch prints as a list of problems.
    #[test]
    fn the_metainfo_names_features_as_the_app_does() {
        check_polish_metainfo_names().unwrap();
    }

    #[test]
    fn flags_a_wrong_caption_next_to_a_right_list_item() {
        let metainfo = r#"
            <li>Cutout, chroma key, auto-reframe and stabilization</li>
            <li xml:lang="pl">Wycinanie tła, kluczowanie koloru, automatyczne kadrowanie i stabilizacja</li>
            <caption>Cutout</caption>
            <caption xml:lang="pl">Wycinanie osoby</caption>
        "#;
        let po = "msgid \"Cutout\"\nmsgstr \"Wycinanie tła\"\n\
                  \nmsgid \"Chroma key\"\nmsgstr \"Kluczowanie koloru\"\n\
                  \nmsgid \"Auto-reframe\"\nmsgstr \"Automatyczne kadrowanie\"\n";
        let problems = polish_name_mismatches(metainfo, po);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("Cutout"), "{problems:?}");
    }

    #[test]
    fn flags_a_multiline_paragraph_pair() {
        let metainfo = r#"
            <p>
              Edit by text removes words
              and pauses.
            </p>
            <p xml:lang="pl">
              Edycja tekstem usuwa słowa
              i pauzy.
            </p>
        "#;
        let po = "msgid \"Edit by text\"\nmsgstr \"Edycja przez tekst\"\n";
        let problems = polish_name_mismatches(metainfo, po);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("Edit by text"), "{problems:?}");
    }

    #[test]
    fn flags_an_english_element_with_no_polish_partner() {
        let metainfo = r#"
            <li>Auto captions with Whisper</li>
            <li>Something else entirely</li>
        "#;
        let po = "msgid \"Auto captions\"\nmsgstr \"Automatyczne napisy\"\n";
        let problems = polish_name_mismatches(metainfo, po);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("Auto captions"), "{problems:?}");
        assert!(problems[0].contains("no Polish"), "{problems:?}");
    }

    #[test]
    fn flags_a_name_missing_from_the_po() {
        let metainfo = r#"
            <li>Cutout, chroma key, auto-reframe and stabilization</li>
            <li xml:lang="pl">Wycinanie tła, kluczowanie koloru, automatyczne kadrowanie i stabilizacja</li>
        "#;
        let po = "msgid \"Chroma key\"\nmsgstr \"Kluczowanie koloru\"\n\
                  \nmsgid \"Auto-reframe\"\nmsgstr \"Automatyczne kadrowanie\"\n";
        let problems = polish_name_mismatches(metainfo, po);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("Cutout"), "{problems:?}");
        assert!(problems[0].contains("no msgid"), "{problems:?}");
    }

    /// ONNX Runtime is shipped by every package under the name `clipra-ml` looks for, with its
    /// license in the SBOM (issue #4).
    #[test]
    fn onnx_runtime_is_shipped_under_its_soname() {
        let onnx = EXTRA_PRIVATE_LIBS
            .iter()
            .find(|e| e.name == "ONNX Runtime")
            .unwrap();
        assert_eq!(onnx.loaded_at_run_time, Some("libonnxruntime.so.1"));
        assert!(
            onnx.loaded_at_run_time
                .unwrap()
                .starts_with(onnx.soname_prefix)
        );
        assert_eq!(onnx.license, onnxruntime::LICENSE);
        assert!(onnx.license.contains("MPL-2.0"));
        assert!(tar_readme("1.0.0", "2.39", &Libraries::default()).contains("Eigen"));
    }

    #[test]
    fn wraps_text() {
        assert_eq!(textwrap("a bb ccc", 4), vec!["a bb", "ccc"]);
    }

    #[test]
    fn launchers_are_posix_sh() {
        assert!(TAR_LAUNCHER.starts_with("#!/bin/sh\n"));
        assert!(!TAR_LAUNCHER.contains("LD_LIBRARY_PATH"));
        assert!(USR_LAUNCHER.contains("/usr/lib/clipra/bin/clipra"));
    }

    /// OpenH264 is a download in the app (ADR 0002): no package depends on it or checks for
    /// it, and only the .rpm suggests Fedora's Cisco-built `openh264`.
    #[test]
    fn no_package_needs_openh264() {
        assert!(!TAR_LAUNCHER.contains("openh264"));
        assert!(SYSTEM_LIBS.iter().all(|(soname, package)| {
            !ffmpeg::links_openh264(soname) && !package.contains("openh264")
        }));
        assert!(!DEB_DEPENDS.iter().any(|d| d.contains("openh264")));
        assert!(!RPM_REQUIRES.iter().any(|d| d.contains("openh264")));
        assert_eq!(RPM_SUGGESTS, ["openh264"]);
        assert!(!tar_readme("1.0.0", "2.39", &Libraries::default()).contains("libopenh264-8"));
    }
}
