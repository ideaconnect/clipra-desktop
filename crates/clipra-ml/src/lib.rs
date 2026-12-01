//! On-device AI: whisper.cpp, ONNX Runtime, Marian, model catalog and downloads.
//!
//! - [`catalog`], [`store`], [`download`], [`status`] and [`manager`]: the models, ported from
//!   the mobile `core:models` (docs/architecture.md, section 9).
//! - [`codecs`]: Cisco's OpenH264 binary, downloaded with the same machinery when the user
//!   asks (ADR 0002).
//! - [`whisper`]: whisper.cpp built with the Vulkan backend, through our own FFI (ADR 0005),
//!   with the mobile word timing and language choice.
//! - [`translate`]: Marian NMT on the CPU for offline caption translation, through our own FFI
//!   (ADR 0005, mobile ADR 0007), with the routes between languages.
//! - [`onnx`]: ONNX Runtime, loaded at run time, on the GPU (WebGPU) or the CPU.
//! - [`deep_filter_net`]: DeepFilterNet 3's network on it, for `clipra-audio`'s libDF port.
//! - [`vision`]: the converted MediaPipe selfie segmenter and BlazeFace detectors, built in.
//! - [`rnnoise`]: RNNoise, the lite engine of AI voice cleanup, built in from vendored C.

pub mod catalog;
pub mod check;
pub mod codecs;
pub mod deep_filter_net;
pub mod download;
pub mod manager;
pub mod onnx;
pub mod rnnoise;
pub mod status;
pub mod store;
mod tar;
pub mod translate;
pub mod vision;
pub mod whisper;

pub use catalog::{AiModel, ModelCatalog, ModelFile, ModelGroup, UnpackedFile, decimal_size};
pub use deep_filter_net::OnnxDeepFilterModel;
pub use download::{DownloadError, Downloaded, Fetched, Fetcher, HttpFetcher, ModelDownloader};
pub use manager::ModelManager;
pub use onnx::{Device, ModelOptions, OnnxError, OnnxModel, OnnxRuntime};
pub use rnnoise::{RnNoise, RnNoiseError};
pub use status::{Activity, DownloadFailure, ModelState, ModelStatus};
pub use store::ModelStore;
pub use translate::{CaptionTranslator, LineTranslator, Marian, TranslateError};
pub use whisper::{Whisper, WhisperError};
