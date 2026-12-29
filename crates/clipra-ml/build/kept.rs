//! Keeps Marian's finished static libraries in the developer cache, so that they are compiled
//! once for clippy, the tests, the release build and every other checkout. Each folder there is
//! named after a key of everything its libraries are made of ([`Recipe::key`]), so libraries
//! made of anything else are never taken for them.
//!
//! `build.rs` uses this file and `tests/kept.rs` tests it: both include it.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// The list of a kept folder's libraries with their SHA-256, in the format of `sha256sum`.
const LIST: &str = "SHA256SUMS";

/// Everything Marian's libraries are made of.
#[derive(Clone)]
pub struct Recipe {
    /// `build.rs` and this file: the pinned archives, the flags, the changes to the sources.
    pub scripts: [Vec<u8>; 2],
    /// The folder with the CMake project and the bridge. Every file in it counts, so a new one
    /// does without being listed anywhere.
    pub native: PathBuf,
    /// The [`version`] of the C compiler, the C++ compiler and CMake.
    pub versions: [Vec<u8>; 3],
    /// The target Cargo builds for.
    pub target: OsString,
    /// `CC`, `CXX`, `CFLAGS` and `CXXFLAGS`, which CMake reads. The first two count besides the
    /// versions: a wrapper that adds a flag answers with its compiler's version.
    pub compiler_vars: [OsString; 4],
}

impl Recipe {
    /// The name of the folder that keeps the libraries made of this.
    pub fn key(&self) -> io::Result<String> {
        let mut hash = Sha256::new();
        // The length goes first, so a byte that moves from one part to the next changes the key.
        let mut part = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        for script in &self.scripts {
            part(script);
        }
        for file in files(&self.native)? {
            let name = file.strip_prefix(&self.native).unwrap_or(&file);
            part(name.as_os_str().as_encoded_bytes());
            part(&fs::read(&file)?);
        }
        for version in &self.versions {
            part(version);
        }
        part(self.target.as_encoded_bytes());
        for value in &self.compiler_vars {
            part(value.as_encoded_bytes());
        }
        Ok(hex(&hash.finalize()))
    }
}

/// What `tool` answers to `--version`; `None` when it can't be run or gives no answer.
pub fn version(tool: &OsStr) -> Option<Vec<u8>> {
    let answer = Command::new(tool)
        .arg("--version")
        // GCC translates its answer: the same compiler has one version in every language.
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    (answer.status.success() && !answer.stdout.is_empty()).then_some(answer.stdout)
}

/// Copies the libraries kept in `kept` into `lib`, which is emptied first; `false` when nothing
/// is kept there. When a library is missing, is not the one that was kept or can't be copied,
/// `kept` is deleted, so that [`keep`] can put the libraries of a new build there.
pub fn take(kept: &Path, lib: &Path) -> io::Result<bool> {
    if !kept.exists() {
        return Ok(false);
    }
    if let Err(e) = copy_out(kept, lib) {
        delete(kept)?;
        return Err(e);
    }
    Ok(true)
}

fn copy_out(kept: &Path, lib: &Path) -> io::Result<()> {
    delete(lib)?;
    fs::create_dir_all(lib)?;
    let list = fs::read_to_string(kept.join(LIST))?;
    let listed: Vec<(&str, &str)> = list.lines().filter_map(|l| l.split_once("  ")).collect();
    // Compared both ways: a list that was cut short names too few.
    let names: Vec<&str> = listed.iter().map(|(_, name)| *name).collect();
    if names.is_empty() || names != libraries(kept)? {
        return Err(io::Error::other(format!(
            "{LIST} does not name the libraries beside it"
        )));
    }
    for (sum, name) in listed {
        let copy = lib.join(name);
        fs::copy(kept.join(name), &copy)?;
        if sha256(&copy)? != sum {
            return Err(io::Error::other(format!(
                "{name} does not match its SHA-256"
            )));
        }
    }
    Ok(())
}

/// Copies the libraries in `lib` to `kept`, with their SHA-256. They are written to a folder of
/// their own and renamed, so `kept` is never half full, and two builds need no lock: the second
/// one leaves the first one's libraries where they are.
pub fn keep(lib: &Path, kept: &Path) -> io::Result<()> {
    // The time as well: builds in containers that share the cache can have the same process id.
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_nanos());
    let own = kept.with_extension(format!("{}-{time}", process::id()));
    let result = copy_in(lib, &own).and_then(|()| fs::rename(&own, kept));
    // Not there any more when it was renamed.
    let _ = delete(&own);
    match result {
        Err(_) if kept.is_dir() => Ok(()),
        result => result,
    }
}

fn copy_in(lib: &Path, own: &Path) -> io::Result<()> {
    fs::create_dir_all(own)?;
    let mut list = String::new();
    for name in libraries(lib)? {
        let library = lib.join(&name);
        fs::copy(&library, own.join(&name))?;
        list += &format!("{}  {name}\n", sha256(&library)?);
    }
    fs::write(own.join(LIST), list)
}

/// Deletes `folder` and everything in it, if it is there.
pub fn delete(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// The SHA-256 of a file.
pub fn sha256(file: &Path) -> io::Result<String> {
    Ok(hex(&Sha256::digest(fs::read(file)?)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The names of the static libraries in `folder`, sorted.
fn libraries(folder: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder)? {
        if let Ok(name) = entry?.file_name().into_string()
            && name.ends_with(".a")
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Every file in `folder` and in the folders inside it, sorted.
fn files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else if path.is_file() {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}
