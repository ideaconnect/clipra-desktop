//! On-device AI: whisper.cpp, ONNX Runtime, Marian, model catalog and downloads.
//!
//! - [`catalog`], [`store`], [`download`] and [`status`]: the models, ported from the mobile
//!   `core:models` (docs/architecture.md, section 9).
//! - [`whisper`]: whisper.cpp built with the Vulkan backend, through our own FFI (ADR 0005),
//!   with the mobile word timing and language choice.
//! - [`onnx`]: ONNX Runtime, loaded at run time, on the GPU (WebGPU) or the CPU.
//! - [`deep_filter_net`]: DeepFilterNet 3's network on it, for `clipra-audio`'s libDF port.
//! - [`vision`]: the converted MediaPipe selfie segmenter and BlazeFace detectors, built in.

pub mod catalog;
pub mod deep_filter_net;
pub mod download;
pub mod onnx;
pub mod status;
pub mod store;
mod tar;
pub mod vision;
pub mod whisper;

pub use catalog::{AiModel, ModelCatalog, ModelFile, ModelGroup, UnpackedFile, decimal_size};
pub use deep_filter_net::OnnxDeepFilterModel;
pub use download::{DownloadError, Downloaded, Fetched, Fetcher, HttpFetcher, ModelDownloader};
pub use onnx::{Device, ModelOptions, OnnxError, OnnxModel, OnnxRuntime};
pub use status::{Activity, DownloadFailure, ModelState, ModelStatus};
pub use store::ModelStore;
pub use whisper::{Whisper, WhisperError};
