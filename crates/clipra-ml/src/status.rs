//! Where a model stands on this machine: the states of the AI models screen, ported from the
//! mobile `ModelManager.kt`. Mobile reads a download's state from WorkManager; here the caller
//! (the app's job queue) says what it is doing with the model as an [`Activity`].

use crate::catalog::AiModel;
use crate::store::ModelStore;

/// Why a download failed for good: the file failed its check, or its source is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DownloadFailure {
    Corrupt,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelStatus {
    BuiltIn,
    /// Not downloaded; `failure` says why the last download failed, if it did.
    Missing {
        failure: Option<DownloadFailure>,
    },
    /// In line behind another download, with `bytes` fetched so far. Desktop: downloads run one
    /// at a time; mobile's WorkManager runs them side by side.
    Queued {
        bytes: u64,
    },
    /// Waiting for a retry, with `bytes` fetched so far. `metered` is true while it waits for
    /// the user to allow a download on a metered connection (mobile: Wi-Fi only).
    Waiting {
        metered: bool,
        bytes: u64,
    },
    Downloading {
        bytes: u64,
        total: u64,
    },
    /// Installed, taking `bytes` on disk.
    Installed {
        bytes: u64,
    },
}

/// What the caller is doing with a model's download.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Activity {
    /// No download queued or running.
    #[default]
    Idle,
    /// In line behind another download.
    Queued,
    /// Waiting for a retry, or for the user to allow a metered connection.
    Waiting { metered: bool },
    /// Running, with the bytes fetched so far.
    Downloading { bytes: u64 },
    /// The last download failed for good.
    Failed(DownloadFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelState<'a> {
    pub model: &'a AiModel,
    pub status: ModelStatus,
}

impl ModelStore {
    /// The status of `model` given what the caller is doing with it.
    pub fn status(&self, model: &AiModel, activity: Activity) -> ModelStatus {
        if model.is_built_in() {
            return ModelStatus::BuiltIn;
        }
        if self.is_installed(model) {
            return ModelStatus::Installed {
                bytes: self.bytes_on_disk(model),
            };
        }
        let fetched = self.partial_bytes(model);
        match activity {
            Activity::Downloading { bytes } => ModelStatus::Downloading {
                bytes,
                total: model.download_bytes(),
            },
            Activity::Queued => ModelStatus::Queued { bytes: fetched },
            Activity::Waiting { metered } => ModelStatus::Waiting {
                metered,
                bytes: fetched,
            },
            Activity::Failed(failure) => ModelStatus::Missing {
                failure: Some(failure),
            },
            Activity::Idle => ModelStatus::Missing { failure: None },
        }
    }

    /// Every model of `models` with its status, for the AI models screen.
    pub fn states<'a>(
        &self,
        models: impl IntoIterator<Item = &'a AiModel>,
        activity: impl Fn(&AiModel) -> Activity,
    ) -> Vec<ModelState<'a>> {
        models
            .into_iter()
            .map(|model| ModelState {
                model,
                status: self.status(model, activity(model)),
            })
            .collect()
    }
}
