//! `cargo xtask ffmpeg`: our LGPL FFmpeg build (ADR 0002, roadmap `M11-ffmpeg-build`).
//!
//! Downloads the pinned release from ffmpeg.org once (SHA-256 checked, cached in
//! `~/.cache/clipra-dev/ffmpeg`), applies `packaging/ffmpeg/patches/*.patch`, configures a shared
//! build with nothing GPL, version 3 or nonfree, and installs it into a prefix together with
//! `configure-line.txt`, the tarball's SHA-256 and the patches. The Flatpak manifest builds the
//! same source with the same options (a test keeps them in sync).
//!
//! OpenH264 is loaded at run time (patch 0002): its headers and pkg-config file are needed to
//! build, but libavcodec must not link it, so that Cisco's binary is a separate download
//! (ADR 0002). [`verify_prefix`] refuses a libavcodec that needs libopenh264.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util::{self, Args};

/// The Windows job in `.github/workflows/ci.yml` pins its own build of this version: move both.
pub const VERSION: &str = "9.1";
pub const TARBALL: &str = "ffmpeg-9.1.tar.xz";
pub const URL: &str = "https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz";
/// SHA-256 of `ffmpeg-9.1.tar.xz`. The tarball's signature (`.asc`) was checked against the
/// FFmpeg release signing key FCF9 86EA 15E6 E293 A564 4F10 B432 2F04 D676 58D8 when pinning.
pub const SHA256: &str = "1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433";

/// The libraries Clipra links (`crates/clipra-media-sys/build.rs`) and their major versions in
/// FFmpeg 9.1: the shared objects shipped as `lib<name>.so.<major>`.
pub const LIBS: [(&str, u32); 5] = [
    ("avformat", 63),
    ("avcodec", 63),
    ("avutil", 61),
    ("swresample", 7),
    ("swscale", 10),
];

/// The configure options of the shipped build, without `--prefix`.
///
/// Nothing is autodetected, so the build is the same on every machine: only the listed
/// libraries are used. libavdevice and libavfilter are not used by Clipra. `--disable-network`
/// leaves out every network protocol, so FFmpeg can never send media off the machine. The
/// libopenh264 decoder would link OpenH264 (only the encoder loads it at run time), and Clipra
/// decodes H.264 with FFmpeg's own decoder or the GPU, so it is left out.
pub const CONFIGURE_FLAGS: &[&str] = &[
    "--enable-shared",
    "--disable-static",
    "--disable-programs",
    "--disable-doc",
    "--disable-autodetect",
    "--disable-avdevice",
    "--disable-avfilter",
    "--disable-network",
    "--enable-zlib",
    "--enable-bzlib",
    "--enable-lzma",
    "--enable-iconv",
    "--enable-libdrm",
    "--enable-vaapi",
    "--enable-vulkan",
    "--enable-libdav1d",
    "--enable-libsvtav1",
    "--enable-libopenh264",
    "--disable-decoder=libopenh264",
    "--enable-libopus",
    "--extra-version=clipra",
];

/// Options that would make the build GPL, LGPL version 3 or not redistributable.
const FORBIDDEN: [&str; 3] = ["--enable-gpl", "--enable-version3", "--enable-nonfree"];

/// The pkg-config modules the configure options need.
const PKG_CONFIG: [&str; 9] = [
    "dav1d",
    "SvtAv1Enc",
    "openh264",
    "opus",
    "libva",
    "libva-drm",
    "libdrm",
    "vulkan",
    "zlib",
];

pub struct Options {
    pub prefix: PathBuf,
    /// Also builds the `ffmpeg` and `ffprobe` programs (and libavfilter, which `ffmpeg` needs),
    /// for testing exports by hand. Never shipped.
    pub programs: bool,
    pub force: bool,
}

pub fn default_prefix(programs: bool) -> PathBuf {
    let name = if programs {
        format!("ffmpeg-{VERSION}-programs")
    } else {
        format!("ffmpeg-{VERSION}")
    };
    util::root().join("target").join(name)
}

pub fn task(mut args: Args) -> Result<()> {
    let programs = args.flag("--programs");
    let force = args.flag("--force");
    let check_only = args.flag("--check");
    let prefix = args
        .value("--prefix")?
        .map(PathBuf::from)
        .unwrap_or_else(|| default_prefix(programs));
    args.finish()?;
    let prefix = std::path::absolute(&prefix)?;
    if check_only {
        return verify_prefix(&prefix);
    }
    build(&Options {
        prefix,
        programs,
        force,
    })
}

pub fn configure_flags(programs: bool) -> Vec<&'static str> {
    if !programs {
        return CONFIGURE_FLAGS.to_vec();
    }
    let mut flags: Vec<&str> = CONFIGURE_FLAGS
        .iter()
        .copied()
        .filter(|f| *f != "--disable-programs" && *f != "--disable-avfilter")
        .collect();
    flags.push("--disable-ffplay");
    flags
}

/// Refuses any option that is not LGPL version 2.1 or later.
pub fn check_flags<S: AsRef<str>>(flags: &[S]) -> Result<()> {
    for flag in flags {
        let flag = flag.as_ref();
        if FORBIDDEN
            .iter()
            .any(|f| flag == *f || flag.starts_with(&format!("{f}=")))
        {
            bail!("{flag} is not allowed: FFmpeg must stay LGPL-2.1-or-later (ADR 0002)");
        }
    }
    Ok(())
}

/// The patches applied to the release, in order.
pub fn patches() -> Result<Vec<PathBuf>> {
    let dir = util::root().join("packaging/ffmpeg/patches");
    let mut patches: Vec<PathBuf> = fs::read_dir(&dir)
        .with_context(|| format!("read {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "patch"))
        .collect();
    patches.sort();
    Ok(patches)
}

/// Builds FFmpeg into `opts.prefix` unless the prefix already holds this exact build.
pub fn build(opts: &Options) -> Result<()> {
    let flags = configure_flags(opts.programs);
    check_flags(&flags)?;
    let patches = patches()?;
    let prefix = &opts.prefix;
    let key = build_key(&flags, &patches, prefix)?;
    let key_file = prefix.join("build-key.txt");
    if !opts.force && fs::read_to_string(&key_file).is_ok_and(|k| k.trim() == key) {
        verify_prefix(prefix)?;
        println!("FFmpeg {VERSION} in {} is up to date", prefix.display());
        return Ok(());
    }
    check_tools()?;

    let tarball = util::dev_cache()?.join("ffmpeg").join(TARBALL);
    util::fetch(URL, &tarball, SHA256)?;

    // One build tree per prefix, so that two prefixes can be built side by side.
    let prefix_name = prefix
        .file_name()
        .map_or("ffmpeg".into(), |n| n.to_string_lossy());
    let build_root = util::root().join("target/ffmpeg-build").join(&*prefix_name);
    let src = build_root.join(format!("ffmpeg-{VERSION}"));
    util::remove_dir(&src)?;
    fs::create_dir_all(&build_root)?;
    util::run(
        Command::new("tar")
            .arg("-xf")
            .arg(&tarball)
            .arg("-C")
            .arg(&build_root),
    )?;
    for patch in &patches {
        util::run(
            Command::new("patch")
                .args(["-p1", "--forward", "--batch", "-i"])
                .arg(patch)
                .current_dir(&src),
        )?;
    }

    // Start from an empty prefix so that nothing of an older build is left behind, but only
    // delete a directory that one of our builds made.
    let marker = prefix.join(MARKER);
    if prefix.exists() {
        if key_file.exists() || marker.exists() {
            util::remove_dir(prefix)?;
        } else if fs::read_dir(prefix)?.next().is_some() {
            bail!(
                "{} is not empty and was not made by `cargo xtask ffmpeg`: choose another --prefix",
                prefix.display()
            );
        }
    }
    util::write_file(&marker, "made by cargo xtask ffmpeg\n", 0o644)?;

    let mut configure = vec![format!("--prefix={}", prefix.display())];
    configure.extend(flags.iter().map(|f| f.to_string()));
    let line = std::iter::once("./configure".to_string())
        .chain(configure.iter().map(util::shell_quote))
        .collect::<Vec<_>>()
        .join(" ");
    util::run(
        Command::new("./configure")
            .args(&configure)
            .current_dir(&src),
    )?;
    verify_config(&src)?;

    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    util::run(
        Command::new("make")
            .arg(format!("-j{jobs}"))
            .current_dir(&src),
    )?;
    util::run(Command::new("make").arg("install").current_dir(&src))?;

    util::write_file(
        &prefix.join("configure-line.txt"),
        format!("{line}\n"),
        0o644,
    )?;
    util::write_file(
        &prefix.join(format!("{TARBALL}.sha256")),
        format!("{SHA256}  {TARBALL}\n"),
        0o644,
    )?;
    for patch in &patches {
        util::install(
            patch,
            &prefix.join("patches").join(patch.file_name().unwrap()),
            0o644,
        )?;
    }
    for file in ["COPYING.LGPLv2.1", "LICENSE.md"] {
        util::install(&src.join(file), &prefix.join("licenses").join(file), 0o644)?;
    }
    verify_prefix(prefix)?;
    util::write_file(&key_file, format!("{key}\n"), 0o644)?;
    println!("FFmpeg {VERSION} installed in {}", prefix.display());
    println!(
        "  build Clipra with FFMPEG_DIR={} and an RPATH to {} (docs/architecture.md, section 12),",
        prefix.display(),
        prefix.join("lib").display()
    );
    println!("  or with ffmpeg_dir in the build, run and test tools of cargo xtask mcp");
    Ok(())
}

/// Marks a prefix as ours, from the start of a build, so that a failed build is cleaned up.
const MARKER: &str = ".made-by-cargo-xtask-ffmpeg";

/// Changes when the steps of [`build`] change, so that older prefixes are built again.
const LAYOUT: u32 = 2;

fn build_key(flags: &[&str], patches: &[PathBuf], prefix: &Path) -> Result<String> {
    let mut text = format!(
        "{LAYOUT}\n{VERSION}\n{SHA256}\n{}\n{}\n",
        prefix.display(),
        flags.join(" ")
    );
    for patch in patches {
        text.push_str(&util::sha256_file(patch)?);
        text.push('\n');
    }
    Ok(util::sha256_bytes(text.as_bytes()))
}

fn check_tools() -> Result<()> {
    let mut missing = Vec::new();
    for tool in [
        "curl",
        "tar",
        "patch",
        "make",
        "cc",
        "nasm",
        "pkg-config",
        "readelf",
    ] {
        if !util::has_program(tool) {
            missing.push(tool.to_string());
        }
    }
    if !["glslc", "glslangValidator", "glslang"]
        .iter()
        .any(|t| util::has_program(t))
    {
        missing.push("glslc or glslangValidator".into());
    }
    for module in PKG_CONFIG {
        let found = Command::new("pkg-config")
            .args(["--exists", module])
            .status()
            .is_ok_and(|s| s.success());
        if !found {
            missing.push(format!("pkg-config module {module}"));
        }
    }
    if !missing.is_empty() {
        bail!(
            "missing to build FFmpeg: {}.\nOn Fedora: sudo dnf install gcc make nasm patch \
             pkgconf-pkg-config glslc libdav1d-devel svt-av1-devel openh264-devel opus-devel \
             libva-devel libdrm-devel vulkan-headers vulkan-loader-devel zlib-ng-compat-devel \
             bzip2-devel xz-devel (openh264-devel is in the fedora-cisco-openh264 repository)",
            missing.join(", ")
        );
    }
    Ok(())
}

/// Checks the configured tree: the license FFmpeg's configure settled on.
fn verify_config(src: &Path) -> Result<()> {
    let config = fs::read_to_string(src.join("config.h")).context("read config.h")?;
    for (name, want) in [
        ("CONFIG_GPL", "0"),
        ("CONFIG_VERSION3", "0"),
        ("CONFIG_NONFREE", "0"),
        ("FFMPEG_LICENSE", "\"LGPL version 2.1 or later\""),
    ] {
        let line = format!("#define {name} {want}");
        if !config.lines().any(|l| l.trim() == line) {
            bail!(
                "config.h does not have `{line}`: refusing a build that is not LGPL-2.1-or-later"
            );
        }
    }
    Ok(())
}

/// Checks an installed prefix: every library is there, the libraries say LGPL version 2.1 or
/// later, and the configuration embedded in them has no GPL, version 3 or nonfree option. When
/// the `ffmpeg` program was built, `ffmpeg -L` and `ffmpeg -buildconf` are checked too.
pub fn verify_prefix(prefix: &Path) -> Result<()> {
    let lib = prefix.join("lib");
    for (name, major) in LIBS {
        let file = lib.join(format!("lib{name}.so.{major}"));
        if !file.exists() {
            bail!("{} is missing", file.display());
        }
    }
    if lib.join("libpostproc.so").exists() {
        bail!("libpostproc is GPL and must not be built");
    }
    let avcodec = format!("libavcodec.so.{}", LIBS[1].1);
    let needed = needed(&lib.join(&avcodec))?;
    if let Some(openh264) = needed.iter().find(|n| links_openh264(n)) {
        bail!(
            "{avcodec} needs {openh264}: OpenH264 must be loaded at run time (patch 0002), \
             never linked (ADR 0002)"
        );
    }
    let avutil = fs::read(lib.join(format!("libavutil.so.{}", LIBS[2].1)))?;
    if !contains(&avutil, b"LGPL version 2.1 or later") {
        bail!("libavutil does not report LGPL version 2.1 or later");
    }
    for (name, major) in LIBS {
        let file = format!("lib{name}.so.{major}");
        let bytes = fs::read(lib.join(&file))?;
        let Some(config) = embedded_configuration(&bytes) else {
            bail!("{file} has no embedded configuration to check");
        };
        if let Some(flag) = FORBIDDEN.iter().find(|f| config.contains(*f)) {
            bail!("{file} was configured with {flag}: refusing it (ADR 0002)");
        }
    }
    let ffmpeg = prefix.join("bin/ffmpeg");
    if ffmpeg.exists() {
        let license = util::output(
            Command::new(&ffmpeg)
                .args(["-hide_banner", "-L"])
                .env("LD_LIBRARY_PATH", &lib),
        )?;
        let license = license.split_whitespace().collect::<Vec<_>>().join(" ");
        if !license.contains("GNU Lesser General Public License")
            || !license.contains("either version 2.1 of the License")
        {
            bail!("ffmpeg -L does not show LGPL version 2.1 or later:\n{license}");
        }
        let buildconf = util::output(
            Command::new(&ffmpeg)
                .args(["-hide_banner", "-buildconf"])
                .env("LD_LIBRARY_PATH", &lib),
        )?;
        if let Some(flag) = FORBIDDEN.iter().find(|f| buildconf.contains(*f)) {
            bail!("ffmpeg -buildconf shows {flag}");
        }
    }
    println!(
        "FFmpeg in {}: LGPL version 2.1 or later, no gpl, version3 or nonfree",
        prefix.display()
    );
    Ok(())
}

/// The NEEDED entries of a shared library (`readelf -d`).
pub fn needed(file: &Path) -> Result<Vec<String>> {
    let dynamic = util::output(Command::new("readelf").arg("-d").arg(file))?;
    Ok(needed_in(&dynamic))
}

fn needed_in(dynamic: &str) -> Vec<String> {
    dynamic
        .lines()
        .filter(|l| l.contains("(NEEDED)"))
        .filter_map(|l| {
            let start = l.find('[')? + 1;
            let end = l.rfind(']')?;
            Some(l[start..end].to_string())
        })
        .collect()
}

/// Whether a NEEDED entry is OpenH264, which no shipped library may link.
pub fn links_openh264(soname: &str) -> bool {
    soname.starts_with("libopenh264.")
}

/// The configure line FFmpeg embeds in each library (`avcodec_configuration()`).
fn embedded_configuration(bytes: &[u8]) -> Option<String> {
    let start = find(bytes, b"--prefix=")?;
    let end = bytes[start..].iter().position(|&b| b == 0)? + start;
    Some(String::from_utf8_lossy(&bytes[start..end]).into_owned())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    find(haystack, needle).is_some()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_gpl_options() {
        assert!(check_flags(CONFIGURE_FLAGS).is_ok());
        assert!(check_flags(&configure_flags(true)).is_ok());
        assert!(check_flags(&["--enable-gpl"]).is_err());
        assert!(check_flags(&["--enable-version3"]).is_err());
        assert!(check_flags(&["--enable-nonfree"]).is_err());
        assert!(check_flags(&["--enable-libdav1d"]).is_ok());
    }

    #[test]
    fn openh264_is_loaded_at_run_time_not_linked() {
        let dynamic =
            " 0x0000000000000001 (NEEDED)             Shared library: [libswresample.so.7]
 0x0000000000000001 (NEEDED)             Shared library: [libopenh264.so.8]
 0x000000000000000e (SONAME)             Library soname: [libavcodec.so.63]";
        let needed = needed_in(dynamic);
        assert_eq!(needed, ["libswresample.so.7", "libopenh264.so.8"]);
        assert!(links_openh264(&needed[1]));
        assert!(!links_openh264(&needed[0]));
        // The encoder stays, the decoder (which would link OpenH264) goes.
        assert!(CONFIGURE_FLAGS.contains(&"--enable-libopenh264"));
        assert!(CONFIGURE_FLAGS.contains(&"--disable-decoder=libopenh264"));
        let patch = patches()
            .unwrap()
            .into_iter()
            .find(|p| p.to_string_lossy().contains("libopenh264enc"))
            .expect("the patch that loads OpenH264 at run time");
        let text = fs::read_to_string(patch).unwrap();
        assert!(text.contains("openh264_library"));
    }

    #[test]
    fn reads_the_embedded_configuration() {
        let lib = b"\x00junk\x00--prefix=/x --enable-shared\x00more";
        assert_eq!(
            embedded_configuration(lib).as_deref(),
            Some("--prefix=/x --enable-shared")
        );
    }

    /// The Flatpak builds the same source, patches and options as `cargo xtask ffmpeg`.
    #[test]
    fn flatpak_manifest_matches() {
        let manifest =
            fs::read_to_string(util::root().join("packaging/flatpak/tech.idct.Clipra.yml"))
                .unwrap()
                .replace("\r\n", "\n");
        assert!(manifest.contains(URL), "the manifest downloads {URL}");
        assert!(manifest.contains(SHA256), "the manifest pins {SHA256}");
        for flag in CONFIGURE_FLAGS {
            assert!(
                manifest.contains(&format!("- {flag}\n")),
                "the manifest configures FFmpeg with {flag}"
            );
        }
        for patch in patches().unwrap() {
            let name = patch.file_name().unwrap().to_string_lossy().into_owned();
            let path = format!("path: ../ffmpeg/patches/{name}\n");
            assert_eq!(
                manifest.matches(&path).count(),
                2,
                "the manifest applies {name} and ships it as a file"
            );
            assert!(
                manifest.contains(&format!("patches {name}\n")),
                "the manifest installs {name} with the licenses"
            );
        }
        // The stand-in for OpenH264 is there to build, never shipped, and FFmpeg must not link
        // OpenH264.
        let noopenh264 = manifest
            .split("  - name: ")
            .find(|m| m.starts_with("noopenh264\n"))
            .expect("the noopenh264 module");
        assert!(noopenh264.contains("cleanup:\n      - '*'\n"));
        assert!(manifest.contains("NEEDED.*libopenh264"));
        for flag in FORBIDDEN {
            assert!(!manifest.contains(flag), "the manifest must not use {flag}");
        }
    }
}
