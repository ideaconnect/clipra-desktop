//! The FFI to Clipra's Marian bridge (`native/marian/clipra_marian.cpp`), which build.rs builds
//! with Marian and links statically. Text goes both ways as UTF-8 bytes with their length.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::NonNull;

use super::TranslateError;

pub(super) const AVAILABLE: bool = true;

/// Room for Marian's error messages.
const ERROR_SIZE: usize = 1024;

unsafe extern "C" {
    fn clipra_marian_open(
        model: *const c_char,
        vocab: *const c_char,
        shortlist: *const c_char,
        threads: c_int,
        error: *mut c_char,
        error_size: usize,
    ) -> *mut c_void;
    fn clipra_marian_translate(
        handle: *mut c_void,
        text: *const c_char,
        length: usize,
        out_length: *mut usize,
        error: *mut c_char,
        error_size: usize,
    ) -> *mut c_char;
    fn clipra_marian_free(text: *mut c_char);
    fn clipra_marian_close(handle: *mut c_void);
}

/// A loaded direction (a `Translator` in the bridge).
pub(super) struct Handle(NonNull<c_void>);

// The bridge's translator is used from one thread at a time (`&mut self`), and may move between
// threads.
unsafe impl Send for Handle {}

fn c_path(path: &Path) -> Result<CString, TranslateError> {
    path.to_str()
        .and_then(|p| CString::new(p).ok())
        .ok_or_else(|| TranslateError::Marian(format!("unusable path {}", path.display())))
}

fn message(error: &[u8]) -> String {
    let end = error.iter().position(|&b| b == 0).unwrap_or(error.len());
    String::from_utf8_lossy(&error[..end]).into_owned()
}

impl Handle {
    pub(super) fn open(
        model: &Path,
        vocab: &Path,
        shortlist: &Path,
        threads: usize,
    ) -> Result<Handle, TranslateError> {
        let (model, vocab, shortlist) = (c_path(model)?, c_path(vocab)?, c_path(shortlist)?);
        let mut error = [0u8; ERROR_SIZE];
        // SAFETY: the strings are NUL-terminated and outlive the call; `error` has ERROR_SIZE
        // bytes, which the bridge fills with a NUL-terminated message at most.
        let handle = unsafe {
            clipra_marian_open(
                model.as_ptr(),
                vocab.as_ptr(),
                shortlist.as_ptr(),
                threads.min(c_int::MAX as usize) as c_int,
                error.as_mut_ptr().cast(),
                ERROR_SIZE,
            )
        };
        NonNull::new(handle)
            .map(Handle)
            .ok_or_else(|| TranslateError::Marian(message(&error)))
    }

    pub(super) fn translate(&mut self, text: &str) -> Result<String, TranslateError> {
        let mut error = [0u8; ERROR_SIZE];
        let mut length = 0usize;
        // SAFETY: the handle is a live translator (closed only on drop); `text` is valid for
        // `text.len()` bytes; `length` and `error` are valid for the bridge to write.
        let out = unsafe {
            clipra_marian_translate(
                self.0.as_ptr(),
                text.as_ptr().cast(),
                text.len(),
                &mut length,
                error.as_mut_ptr().cast(),
                ERROR_SIZE,
            )
        };
        if out.is_null() {
            return Err(TranslateError::Marian(message(&error)));
        }
        // SAFETY: the bridge returned `length` bytes at `out`, which it allocated and we free
        // once copied.
        let bytes = unsafe { std::slice::from_raw_parts(out.cast::<u8>(), length) }.to_vec();
        unsafe { clipra_marian_free(out) };
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from clipra_marian_open and is closed once.
        unsafe { clipra_marian_close(self.0.as_ptr()) };
    }
}
