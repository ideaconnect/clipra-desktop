//! A file of the media cache while it is being made (#308).

use std::path::{Path, PathBuf};

/// The endings of unfinished files: this one's, and those 1.1.0 and older used.
pub(crate) const ENDINGS: [&str; 4] = [".part", ".forward.pcm", ".part.mp4", ".tmp"];

/// Beside its `target`, under a name no other attempt has, in this Clipra or in another one that
/// shares the cache. [`keep`](Self::keep) puts it in the target's place; dropped before that (an
/// error, a stop, a panic) it is deleted. Declare it before what writes to it, so that the
/// writer is dropped first: Windows deletes no file that FFmpeg has open.
pub(crate) struct PartialFile {
    path: PathBuf,
    target: PathBuf,
}

impl PartialFile {
    /// The unfinished `target`, whose folder is made if it isn't there.
    pub(crate) fn beside(target: &Path) -> std::io::Result<Self> {
        Self::with_ending(target, ".part")
    }

    /// The same with another of the [`ENDINGS`], for a file that is never kept.
    pub(crate) fn with_ending(target: &Path, ending: &str) -> std::io::Result<Self> {
        if let Some(folder) = target.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Not the process id: two Flatpak windows can have the same one.
        let mut name = target.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{}{ending}", crate::library::new_id()));
        Ok(Self {
            path: target.with_file_name(name),
            target: target.to_path_buf(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn keep(self) -> std::io::Result<()> {
        std::fs::rename(&self.path, &self.target)
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        // Once kept, there is nothing at `path` any more.
        std::fs::remove_file(&self.path).ok();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The names of the files in `dir`, sorted.
    pub(crate) fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_unfinished_file_is_its_attempts_own() {
        let dir = std::env::temp_dir().join(format!("clipra-part-{}", crate::library::new_id()));
        let target = dir.join("m.mp4");
        let one = PartialFile::beside(&target).unwrap();
        let two = PartialFile::beside(&target).unwrap();
        assert_ne!(one.path(), two.path());
        std::fs::write(one.path(), "one").unwrap();
        std::fs::write(two.path(), "two").unwrap();

        let (first, second) = (one.path().to_path_buf(), two.path().to_path_buf());
        drop(one);
        assert!(!first.exists() && second.exists());

        std::fs::write(&target, "before").unwrap();
        two.keep().unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "two");
        assert_eq!(names_in(&dir), ["m.mp4"]);
        std::fs::remove_dir_all(dir).ok();
    }
}
