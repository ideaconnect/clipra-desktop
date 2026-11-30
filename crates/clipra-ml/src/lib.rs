//! On-device AI: whisper.cpp, ONNX Runtime, Marian, model catalog and downloads.
//!
//! - [`catalog`], [`store`], [`download`], [`status`] and [`manager`]: the models, ported from
//!   the mobile `core:models` (docs/architecture.md, section 9).
//! - [`whisper`]: whisper.cpp built with the Vulkan backend, through our own FFI (ADR 0005),
//!   with the mobile word timing and language choice.
//! - [`translate`]: Marian NMT on the CPU for offline caption translation, through our own FFI
//!   (ADR 0005, mobile ADR 0007), with the routes between languages.

pub mod catalog;
pub mod download;
pub mod manager;
pub mod status;
pub mod store;
mod tar;
pub mod translate;
pub mod whisper;

pub use catalog::{AiModel, ModelCatalog, ModelFile, ModelGroup, UnpackedFile, decimal_size};
pub use download::{DownloadError, Downloaded, Fetched, Fetcher, HttpFetcher, ModelDownloader};
pub use manager::ModelManager;
pub use status::{Activity, DownloadFailure, ModelState, ModelStatus};
pub use store::ModelStore;
pub use translate::{CaptionTranslator, LineTranslator, Marian, TranslateError};
pub use whisper::{Whisper, WhisperError};
