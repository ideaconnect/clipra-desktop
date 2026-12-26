//! The media a background tool failed on (mobile `FailedMedia`): an edit leaves one alone only
//! while the file to read is still the one that was tried.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// `F` is why a media failed.
pub(crate) struct FailedMedia<F>(HashMap<String, (F, Option<PathBuf>)>);

// Written by hand: the derived one asks `F` for a default too.
impl<F> Default for FailedMedia<F> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<F: Copy> FailedMedia<F> {
    /// `tried` is the file the attempt read, looked up before it. One that is gone by now
    /// counts as none, so a drive plugged in again is read again.
    pub fn add(&mut self, media_id: &str, why: F, tried: Option<PathBuf>) {
        let tried = tried.filter(|p| p.is_file());
        self.0.insert(media_id.to_owned(), (why, tried));
    }

    pub fn forget(&mut self, media_id: &str) {
        self.0.remove(media_id);
    }

    pub fn why(&self, media_id: &str) -> Option<F> {
        self.0.get(media_id).map(|(why, _)| *why)
    }

    pub fn ids(&self) -> HashSet<String> {
        self.0.keys().cloned().collect()
    }

    /// Whether `media_id` failed and `file`, what there is to read now, is still what was tried.
    pub fn holds(&self, media_id: &str, file: &Path) -> bool {
        self.0
            .get(media_id)
            .is_some_and(|(_, tried)| tried.as_deref() == Some(file))
    }
}
