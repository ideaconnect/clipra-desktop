//! A build without Marian (`CLIPRA_NO_MARIAN=1`, for CI machines without CMake or a C++
//! compiler): nothing loads.

use std::path::Path;

use super::TranslateError;

pub(super) const AVAILABLE: bool = false;

/// No model can be loaded, so no handle exists.
pub(super) enum Handle {}

impl Handle {
    pub(super) fn open(
        _model: &Path,
        _vocab: &Path,
        _shortlist: &Path,
        _threads: usize,
    ) -> Result<Handle, TranslateError> {
        Err(TranslateError::NotAvailable)
    }

    pub(super) fn translate(&mut self, _text: &str) -> Result<String, TranslateError> {
        match *self {}
    }
}
