//! A build without whisper.cpp (`CLIPRA_NO_WHISPER=1`, for CI machines without CMake, glslc
//! or the Vulkan headers): nothing loads.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::{Detection, LoadOptions, Raw, TranscribeOptions, WhisperError};

pub(super) const AVAILABLE: bool = false;

/// No model can be loaded, so no session exists.
pub(super) enum Session {}

impl Session {
    pub(super) fn load(
        _path: &Path,
        _options: &LoadOptions,
        _gpu: bool,
    ) -> Result<Session, WhisperError> {
        Err(WhisperError::NotAvailable)
    }

    pub(super) fn transcribe(
        &mut self,
        _samples: &[f32],
        _options: &TranscribeOptions,
        _on_progress: &mut dyn FnMut(u8),
        _cancel: &AtomicBool,
    ) -> Result<Raw, WhisperError> {
        match *self {}
    }

    pub(super) fn detect_language(
        &mut self,
        _samples: &[f32],
        _threads: usize,
    ) -> Result<Option<Detection>, WhisperError> {
        match *self {}
    }
}

pub(super) fn version() -> String {
    String::new()
}

pub(super) fn system_info() -> String {
    String::new()
}

pub(super) fn gpu_devices() -> Vec<String> {
    Vec::new()
}
