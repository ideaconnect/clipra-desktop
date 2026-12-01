//! Downloaded models on disk, ported from the mobile `ModelStore.kt`: one folder per model,
//! which only exists once its download was verified and installed. A download in progress is
//! a `.part` file beside it. The app keeps the store in `$XDG_DATA_HOME/clipra/models`
//! (spec section 18); the folder is the caller's choice.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::catalog::AiModel;

const INSTALLED: &str = ".installed";

#[derive(Clone, Debug)]
pub struct ModelStore {
    root: PathBuf,
}

impl ModelStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether `model` can be used: built in, or downloaded, verified and installed.
    pub fn is_installed(&self, model: &AiModel) -> bool {
        model.is_built_in() || self.folder(model).join(INSTALLED).exists()
    }

    /// The bytes `model`'s files take on disk; 0 when it is not installed or built in.
    pub fn bytes_on_disk(&self, model: &AiModel) -> u64 {
        if model.is_built_in() || !self.is_installed(model) {
            return 0;
        }
        let Ok(entries) = fs::read_dir(self.folder(model)) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| e.file_name() != INSTALLED)
            .filter_map(|e| e.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }

    /// One of an installed model's files, by `name` ("ggml-base.bin", "enc.onnx").
    pub fn file(&self, model: &AiModel, name: &str) -> Option<PathBuf> {
        let path = self.folder(model).join(name);
        (self.is_installed(model) && path.is_file()).then_some(path)
    }

    /// The bytes of `model` fetched so far by unfinished downloads.
    pub fn partial_bytes(&self, model: &AiModel) -> u64 {
        (0..model.file_count())
            .filter_map(|i| fs::metadata(self.partial(model, i)).ok())
            .map(|m| m.len())
            .sum()
    }

    /// Throws away an unfinished download of `model` (the AI models screen's cancel).
    pub fn discard_download(&self, model: &AiModel) -> io::Result<()> {
        for index in 0..model.file_count() {
            remove_file(&self.partial(model, index))?;
        }
        remove_dir(&self.staging(model))
    }

    /// Removes `model`'s files and any unfinished download of it.
    pub fn remove(&self, model: &AiModel) -> io::Result<()> {
        remove_dir(&self.folder(model))?;
        self.discard_download(model)
    }

    pub(crate) fn folder(&self, model: &AiModel) -> PathBuf {
        self.root.join(&model.id)
    }

    /// The download in progress of `model`'s file number `index` (0 is its main file).
    pub(crate) fn partial(&self, model: &AiModel, index: usize) -> PathBuf {
        if index == 0 {
            self.root.join(format!("{}.part", model.id))
        } else {
            self.root.join(format!("{}.{index}.part", model.id))
        }
    }

    pub(crate) fn staging(&self, model: &AiModel) -> PathBuf {
        self.root.join(format!("{}.new", model.id))
    }

    /// Moves a verified `staged` folder into place and marks it installed.
    pub(crate) fn install(&self, model: &AiModel, staged: &Path) -> io::Result<()> {
        let sha256 = model.download.as_ref().map(|f| f.sha256.as_str());
        fs::write(staged.join(INSTALLED), sha256.unwrap_or_default())?;
        let folder = self.folder(model);
        remove_dir(&folder)?;
        fs::rename(staged, &folder)
    }
}

/// Removes a file that may not exist.
pub(crate) fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Removes a folder and what is in it, if it exists.
pub(crate) fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
