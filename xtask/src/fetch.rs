//! Pinned downloads into the developer cache, checked with SHA-256 (as `clipra-ml`'s build
//! script fetches whisper.cpp): with `curl`, kept so the next run needs no network.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// A file from its official source, pinned by SHA-256.
pub struct Pinned {
    pub url: &'static str,
    pub sha256: &'static str,
}

/// The developer cache: `$CLIPRA_DEV_CACHE`, else `clipra-dev` in the user's cache folder
/// (`$XDG_CACHE_HOME`, `~/.cache` or `%LOCALAPPDATA%`, whichever this system has).
pub fn dev_cache() -> PathBuf {
    let var = |name: &str| {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("CLIPRA_DEV_CACHE").unwrap_or_else(|| {
        var("XDG_CACHE_HOME")
            .or_else(|| var("HOME").map(|home| home.join(".cache")))
            .or_else(|| var("LOCALAPPDATA"))
            .expect("a cache folder: set CLIPRA_DEV_CACHE")
            .join("clipra-dev")
    })
}

pub fn sha256(file: &Path) -> String {
    let bytes = fs::read(file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
    hex(&Sha256::digest(&bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `pinned` as `file`, downloaded the first time and checked every time.
pub fn fetch(pinned: &Pinned, file: &Path) -> PathBuf {
    if file.is_file() && sha256(file) == pinned.sha256 {
        return file.to_path_buf();
    }
    fs::create_dir_all(file.parent().expect("a folder")).expect("create the download folder");
    let mut part = file.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    println!("downloading {}", pinned.url);
    run(Command::new("curl")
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
        .arg(pinned.url));
    let got = sha256(&part);
    assert_eq!(
        pinned.sha256, got,
        "{} does not match its pinned SHA-256",
        pinned.url
    );
    fs::rename(&part, file).expect("keep the download");
    file.to_path_buf()
}

pub fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("could not run {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed with {status}");
}

pub fn has(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}
