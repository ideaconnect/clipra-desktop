//! The libraries the build script keeps in the developer cache (`build/kept.rs`): which key they
//! are kept under, and that only whole ones come back. Small files stand in for Marian's.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../build/kept.rs"]
mod kept;

use kept::{Recipe, keep, take, version};

/// A folder that is removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("clipra-kept-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// A folder in it with these files.
    fn folder(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let folder = self.0.join(name);
        for (file, content) in files {
            let file = folder.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        folder
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The files in a folder, by name.
fn content(folder: &Path) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read_to_string(entry.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

const NATIVE: [(&str, &str); 2] = [("CMakeLists.txt", "project"), ("bridge.cpp", "code")];

fn recipe(native: PathBuf) -> Recipe {
    Recipe {
        scripts: ["build".into(), "kept".into()],
        native,
        versions: ["cc 15".into(), "c++ 15".into(), "cmake 4".into()],
        target: "x86_64-linux".into(),
        compiler_vars: ["cc", "c++", "-O2", "-O3"].map(OsString::from),
    }
}

#[test]
fn every_part_changes_the_key() {
    let temp = TempDir::new();
    let first = recipe(temp.folder("native", &NATIVE));
    let key = first.key().unwrap();
    let again = recipe(temp.folder("same", &NATIVE));
    assert_eq!(key, again.key().unwrap(), "the same parts in another place");

    let mut others = vec![("nothing", first.clone())];
    for i in 0..first.scripts.len() {
        let mut other = first.clone();
        other.scripts[i].push(b'!');
        others.push(("a script", other));
    }
    for i in 0..first.versions.len() {
        let mut other = first.clone();
        other.versions[i].push(b'!');
        others.push(("a version", other));
    }
    for i in 0..first.compiler_vars.len() {
        let mut other = first.clone();
        other.compiler_vars[i].push("!");
        others.push(("a variable", other));
    }
    let mut other = first.clone();
    other.target.push("!");
    others.push(("the target", other));
    let native: [(&str, &[(&str, &str)]); 5] = [
        ("changed", &[NATIVE[0], ("bridge.cpp", "code!")]),
        ("renamed", &[NATIVE[0], ("bridge.cc", "code")]),
        ("new", &[NATIVE[0], NATIVE[1], ("new.h", "")]),
        ("deeper", &[NATIVE[0], NATIVE[1], ("deep/new.h", "")]),
        ("gone", &[NATIVE[0]]),
    ];
    for (what, files) in native {
        others.push((what, recipe(temp.folder(what, files))));
    }

    let mut keys = BTreeSet::new();
    for (what, other) in others {
        assert!(keys.insert(other.key().unwrap()), "{what} has its own key");
    }
}

#[test]
fn a_byte_that_moves_to_the_next_part_changes_the_key() {
    let temp = TempDir::new();
    let first = recipe(temp.folder("native", &NATIVE));
    let key = first.key().unwrap();
    let vars = |vars: [&str; 4]| Recipe {
        compiler_vars: vars.map(OsString::from),
        ..first.clone()
    };
    let moved = [
        Recipe {
            scripts: ["buil".into(), "dkept".into()],
            ..first.clone()
        },
        // From the last script to the first file's name, from a file's name to its content, and
        // from a file's content to the next one's name.
        Recipe {
            scripts: ["build".into(), "kep".into()],
            ..recipe(temp.folder("a", &[("tCMakeLists.txt", "project"), NATIVE[1]]))
        },
        recipe(temp.folder("b", &[("CMakeLists.tx", "tproject"), NATIVE[1]])),
        recipe(temp.folder("c", &[(NATIVE[0].0, "projec"), ("tbridge.cpp", "code")])),
        Recipe {
            versions: ["cc 1".into(), "5c++ 15".into(), "cmake 4".into()],
            ..first.clone()
        },
        Recipe {
            versions: ["cc 15".into(), "c++ 15".into(), "cmake ".into()],
            target: "4x86_64-linux".into(),
            ..first.clone()
        },
        vars(["c", "cc++", "-O2", "-O3"]),
        vars(["cc", "c++-O2", "", "-O3"]),
        vars(["cc", "c++", "", "-O2-O3"]),
    ];
    for (i, moved) in moved.iter().enumerate() {
        assert_ne!(key, moved.key().unwrap(), "case {i}");
    }
}

#[test]
fn a_tool_that_does_not_run_has_no_version() {
    let cargo = version(OsStr::new(env!("CARGO"))).expect("cargo gives its version");
    assert!(cargo.starts_with(b"cargo "));
    assert_eq!(None, version(OsStr::new("clipra-no-such-compiler")));
}

const LIBRARIES: [(&str, &str); 2] = [("libclipra_marian.a", "bridge"), ("libmarian.a", "marian")];

#[test]
fn taking_gives_the_kept_libraries_and_nothing_else() {
    let temp = TempDir::new();
    let built = temp.folder("built", &LIBRARIES);
    fs::write(built.join("notes.txt"), "not a library").unwrap();
    let kept = temp.0.join("cache").join("key");
    let lib = temp.folder("lib", &[("libstale.a", "old"), ("libmarian.a", "old")]);

    assert!(!take(&kept, &lib).unwrap(), "nothing is kept yet");
    keep(&built, &kept).unwrap();
    assert!(take(&kept, &lib).unwrap());
    let libraries = LIBRARIES.map(|(name, text)| (name.to_owned(), text.to_owned()));
    assert_eq!(libraries.to_vec(), content(&lib));
}

#[test]
fn keeping_twice_leaves_one_folder() {
    let temp = TempDir::new();
    let first = temp.folder("first", &LIBRARIES);
    let second = temp.folder("second", &[("libmarian.a", "the second build's")]);
    let cache = temp.0.join("cache");
    let kept = cache.join("key");

    keep(&first, &kept).unwrap();
    let before = content(&kept);
    keep(&second, &kept).unwrap();
    assert_eq!(["key"], *names(&cache));
    assert_eq!(before, content(&kept), "the first build's libraries stay");
}

#[test]
fn damaged_libraries_are_not_taken_and_can_be_kept_again() {
    let temp = TempDir::new();
    let built = temp.folder("built", &LIBRARIES);
    let cache = temp.0.join("cache");
    let kept = cache.join("key");
    let lib = temp.0.join("lib");
    let library = kept.join("libmarian.a");
    let list = kept.join("SHA256SUMS");

    let damages: [(&str, &dyn Fn()); 7] = [
        ("a library cut short", &|| {
            fs::write(&library, "mari").unwrap()
        }),
        ("another library of the same size", &|| {
            fs::write(&library, "Marian").unwrap()
        }),
        ("a missing library", &|| fs::remove_file(&library).unwrap()),
        ("a library the list does not name", &|| {
            fs::write(kept.join("libnew.a"), "new").unwrap()
        }),
        ("a list cut short", &|| {
            let text = fs::read_to_string(&list).unwrap();
            let first = text.lines().next().unwrap();
            fs::write(&list, format!("{first}\n")).unwrap()
        }),
        ("a missing list", &|| fs::remove_file(&list).unwrap()),
        ("nothing but an empty list", &|| {
            for (name, _) in LIBRARIES {
                fs::remove_file(kept.join(name)).unwrap();
            }
            fs::write(&list, "").unwrap()
        }),
    ];
    for (what, damage) in damages {
        keep(&built, &kept).unwrap();
        assert!(take(&kept, &lib).unwrap(), "whole before {what}");
        damage();
        assert!(take(&kept, &lib).is_err(), "{what}");
        assert!(names(&cache).is_empty(), "{what}: the folder is deleted");
    }
    keep(&built, &kept).unwrap();
    assert!(take(&kept, &lib).unwrap());
}
