//! Our FFI to whisper.cpp v1.9.6 (MIT), built by `build.rs`. Only what Clipra calls is
//! declared. The two calls that take whisper.cpp's parameter structs by value go through
//! `native/clipra_whisper.c`, so this file never mirrors their layout (it changes between
//! releases); the structs mirrored here are small and checked against the C sizes at load.
//!
//! The model is read by Rust through whisper.cpp's loader callbacks, not opened by path in
//! C++: a narrow path in C++ on Windows is in the ANSI code page, which cannot spell every
//! user's folder.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use super::{AUTO, Detection, LoadOptions, Raw, Token, TranscribeOptions, WhisperError};

pub(super) const AVAILABLE: bool = true;

#[repr(C)]
struct WhisperContext {
    _opaque: [u8; 0],
}

#[repr(C)]
struct WhisperState {
    _opaque: [u8; 0],
}

/// `whisper_token_data`.
#[repr(C)]
#[derive(Clone, Copy)]
struct TokenData {
    id: c_int,
    tid: c_int,
    p: f32,
    plog: f32,
    pt: f32,
    ptsum: f32,
    t0: i64,
    t1: i64,
    t_dtw: i64,
    vlen: f32,
}

/// `whisper_model_loader`.
#[repr(C)]
struct ModelLoader {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> usize,
    eof: unsafe extern "C" fn(*mut c_void) -> bool,
    close: unsafe extern "C" fn(*mut c_void),
}

type ProgressCallback =
    unsafe extern "C" fn(*mut WhisperContext, *mut WhisperState, c_int, *mut c_void);
type AbortCallback = unsafe extern "C" fn(*mut c_void) -> bool;
type LogCallback = unsafe extern "C" fn(c_int, *const c_char, *mut c_void);

// ggml_log_level
const LOG_DEBUG: c_int = 1;
const LOG_INFO: c_int = 2;
const LOG_WARN: c_int = 3;
const LOG_ERROR: c_int = 4;
const LOG_CONT: c_int = 5;

// ggml_backend_dev_type
const DEVICE_GPU: c_int = 1;
const DEVICE_IGPU: c_int = 2;

unsafe extern "C" {
    // native/clipra_whisper.c
    fn clipra_whisper_load(
        loader: *mut ModelLoader,
        use_gpu: bool,
        gpu_device: c_int,
        dtw_aheads: c_int,
    ) -> *mut WhisperContext;
    fn clipra_whisper_full(
        ctx: *mut WhisperContext,
        samples: *const f32,
        count: c_int,
        language: *const c_char,
        translate: bool,
        threads: c_int,
        progress: Option<ProgressCallback>,
        progress_data: *mut c_void,
        abort: Option<AbortCallback>,
        abort_data: *mut c_void,
    ) -> c_int;
    fn clipra_whisper_token_data_size() -> usize;
    fn clipra_whisper_loader_size() -> usize;

    // whisper.h
    fn whisper_free(ctx: *mut WhisperContext);
    fn whisper_full_n_segments(ctx: *mut WhisperContext) -> c_int;
    fn whisper_full_n_tokens(ctx: *mut WhisperContext, segment: c_int) -> c_int;
    fn whisper_full_get_token_id(ctx: *mut WhisperContext, segment: c_int, token: c_int) -> c_int;
    fn whisper_full_get_token_text(
        ctx: *mut WhisperContext,
        segment: c_int,
        token: c_int,
    ) -> *const c_char;
    fn whisper_full_get_token_data(
        ctx: *mut WhisperContext,
        segment: c_int,
        token: c_int,
    ) -> TokenData;
    fn whisper_full_lang_id(ctx: *mut WhisperContext) -> c_int;
    fn whisper_token_eot(ctx: *mut WhisperContext) -> c_int;
    fn whisper_pcm_to_mel(
        ctx: *mut WhisperContext,
        samples: *const f32,
        count: c_int,
        threads: c_int,
    ) -> c_int;
    fn whisper_lang_auto_detect(
        ctx: *mut WhisperContext,
        offset_ms: c_int,
        threads: c_int,
        probabilities: *mut f32,
    ) -> c_int;
    fn whisper_lang_max_id() -> c_int;
    fn whisper_lang_id(language: *const c_char) -> c_int;
    fn whisper_lang_str(id: c_int) -> *const c_char;
    fn whisper_print_timings(ctx: *mut WhisperContext);
    fn whisper_reset_timings(ctx: *mut WhisperContext);
    fn whisper_print_system_info() -> *const c_char;
    fn whisper_version() -> *const c_char;
    fn whisper_log_set(callback: Option<LogCallback>, user_data: *mut c_void);

    // ggml-backend.h
    fn ggml_backend_dev_count() -> usize;
    fn ggml_backend_dev_get(index: usize) -> *mut c_void;
    fn ggml_backend_dev_type(device: *mut c_void) -> c_int;
    fn ggml_backend_dev_description(device: *mut c_void) -> *const c_char;
}

/// A loaded model. whisper.cpp's context is safe to move between threads as long as one
/// thread uses it at a time, which `&mut self` ensures.
pub(super) struct Session {
    ctx: NonNull<WhisperContext>,
}

unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the context came from whisper.cpp and is freed once.
        unsafe { whisper_free(self.ctx.as_ptr()) }
    }
}

impl Session {
    pub(super) fn load(
        path: &Path,
        options: &LoadOptions,
        gpu: bool,
    ) -> Result<Session, WhisperError> {
        init_logging();
        // SAFETY: plain functions of the shim.
        let sizes = unsafe {
            (
                clipra_whisper_token_data_size(),
                clipra_whisper_loader_size(),
            )
        };
        assert_eq!(
            (size_of::<TokenData>(), size_of::<ModelLoader>()),
            sizes,
            "whisper.h does not match the FFI"
        );
        let failed = || WhisperError::Load(path.to_owned());
        let file = File::open(path).map_err(|_| failed())?;
        let mut reader = ModelReader {
            input: BufReader::with_capacity(1 << 20, file),
        };
        let mut loader = ModelLoader {
            context: (&raw mut reader).cast(),
            read: read_model,
            eof: model_ended,
            close: close_model,
        };
        let heads = options.alignment_heads.map_or(-1, |h| h as c_int);
        let device = c_int::try_from(options.gpu_device).unwrap_or(0);
        // SAFETY: `loader` and the reader it points to outlive the call, which reads the whole
        // model before it returns.
        let ctx = unsafe { clipra_whisper_load(&mut loader, gpu, device, heads) };
        NonNull::new(ctx)
            .map(|ctx| Session { ctx })
            .ok_or_else(failed)
    }

    pub(super) fn transcribe(
        &mut self,
        samples: &[f32],
        options: &TranscribeOptions,
        on_progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<Raw, WhisperError> {
        let count =
            c_int::try_from(samples.len()).map_err(|_| WhisperError::TooLong(samples.len()))?;
        let unknown = || WhisperError::UnknownLanguage(options.language.clone());
        let language = CString::new(options.language.as_str()).map_err(|_| unknown())?;
        // SAFETY: a valid C string.
        if options.language != AUTO && unsafe { whisper_lang_id(language.as_ptr()) } < 0 {
            return Err(unknown());
        }
        let ctx = self.ctx.as_ptr();
        let mut progress: &mut dyn FnMut(u8) = on_progress;
        // SAFETY: a context from whisper.cpp. The timings logged after are this call's.
        unsafe { whisper_reset_timings(ctx) };
        // SAFETY: the samples, language and callback data outlive the call; the callbacks
        // match whisper.cpp's types.
        let status = unsafe {
            clipra_whisper_full(
                ctx,
                samples.as_ptr(),
                count,
                language.as_ptr(),
                options.translate,
                threads(options.threads),
                Some(report_progress),
                (&raw mut progress).cast(),
                Some(should_abort),
                std::ptr::from_ref(cancel).cast_mut().cast(),
            )
        };
        // SAFETY: a context from whisper.cpp.
        unsafe { whisper_print_timings(ctx) };
        if cancel.load(Ordering::Relaxed) {
            return Err(WhisperError::Cancelled);
        }
        if status != 0 {
            return Err(WhisperError::Failed(status));
        }
        // SAFETY: reads whisper.cpp's result of the call above, within its counts.
        unsafe {
            let eot = whisper_token_eot(ctx);
            let segments = (0..whisper_full_n_segments(ctx))
                .map(|segment| {
                    (0..whisper_full_n_tokens(ctx, segment))
                        .filter(|&token| whisper_full_get_token_id(ctx, segment, token) < eot)
                        .map(|token| {
                            let data = whisper_full_get_token_data(ctx, segment, token);
                            let text = whisper_full_get_token_text(ctx, segment, token);
                            Token {
                                text: bytes(text).to_vec(),
                                t0: data.t0,
                                t1: data.t1,
                                t_dtw: data.t_dtw,
                                p: data.p,
                            }
                        })
                        .collect()
                })
                .collect();
            Ok(Raw {
                language: language_code(whisper_full_lang_id(ctx)),
                segments,
            })
        }
    }

    pub(super) fn detect_language(
        &mut self,
        samples: &[f32],
        threads_wanted: usize,
    ) -> Result<Option<Detection>, WhisperError> {
        let count =
            c_int::try_from(samples.len()).map_err(|_| WhisperError::TooLong(samples.len()))?;
        let ctx = self.ctx.as_ptr();
        let threads = threads(threads_wanted);
        // SAFETY: the samples and the probabilities (whisper_lang_max_id() + 1 of them, as
        // whisper.h asks) outlive the calls.
        unsafe {
            if whisper_pcm_to_mel(ctx, samples.as_ptr(), count, threads) != 0 {
                return Ok(None);
            }
            let mut probabilities = vec![0f32; (whisper_lang_max_id() + 1) as usize];
            if whisper_lang_auto_detect(ctx, 0, threads, probabilities.as_mut_ptr()) < 0 {
                return Ok(None);
            }
            let best = probabilities.iter().enumerate().fold(
                None,
                |best: Option<(usize, f32)>, (i, &p)| match best {
                    Some((_, top)) if top >= p => best,
                    _ => Some((i, p)),
                },
            );
            Ok(best.map(|(id, p)| Detection::new(language_code(id as c_int), p)))
        }
    }
}

fn threads(wanted: usize) -> c_int {
    c_int::try_from(wanted.max(1)).unwrap_or(c_int::MAX)
}

/// The bytes of a C string whisper.cpp owns; empty for null.
///
/// # Safety
/// `text` is null or a valid C string.
unsafe fn bytes<'a>(text: *const c_char) -> &'a [u8] {
    if text.is_null() {
        &[]
    } else {
        // SAFETY: the caller's.
        unsafe { CStr::from_ptr(text) }.to_bytes()
    }
}

fn language_code(id: c_int) -> String {
    if id < 0 {
        return String::new();
    }
    // SAFETY: whisper_lang_str returns null or a static string.
    String::from_utf8_lossy(unsafe { bytes(whisper_lang_str(id)) }).into_owned()
}

pub(super) fn version() -> String {
    // SAFETY: a static string.
    String::from_utf8_lossy(unsafe { bytes(whisper_version()) }).into_owned()
}

pub(super) fn system_info() -> String {
    // SAFETY: a static string.
    String::from_utf8_lossy(unsafe { bytes(whisper_print_system_info()) }).into_owned()
}

pub(super) fn gpu_devices() -> Vec<String> {
    init_logging();
    // SAFETY: ggml's device registry; devices live as long as the process.
    unsafe {
        (0..ggml_backend_dev_count())
            .map(|i| ggml_backend_dev_get(i))
            .filter(|&device| matches!(ggml_backend_dev_type(device), DEVICE_GPU | DEVICE_IGPU))
            .map(|device| {
                String::from_utf8_lossy(bytes(ggml_backend_dev_description(device))).into_owned()
            })
            .collect()
    }
}

struct ModelReader {
    input: BufReader<File>,
}

/// Reads exactly `size` bytes, as whisper.cpp expects (it does not check the count); past the
/// end of the file the rest is zeros and the count says so.
unsafe extern "C" fn read_model(context: *mut c_void, output: *mut c_void, size: usize) -> usize {
    // SAFETY: `context` is the ModelReader of `Session::load`; whisper.cpp gives `size` bytes
    // at `output`.
    let (reader, out) = unsafe {
        (
            &mut *context.cast::<ModelReader>(),
            std::slice::from_raw_parts_mut(output.cast::<u8>(), size),
        )
    };
    let mut done = 0;
    while done < size {
        match reader.input.read(&mut out[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                log::error!("Reading the Whisper model failed: {e}");
                break;
            }
        }
    }
    out[done..].fill(0);
    done
}

unsafe extern "C" fn model_ended(context: *mut c_void) -> bool {
    // SAFETY: as in read_model.
    let reader = unsafe { &mut *context.cast::<ModelReader>() };
    reader.input.fill_buf().map_or(true, |rest| rest.is_empty())
}

/// The reader belongs to `Session::load`, which drops it.
unsafe extern "C" fn close_model(_context: *mut c_void) {}

unsafe extern "C" fn report_progress(
    _ctx: *mut WhisperContext,
    _state: *mut WhisperState,
    progress: c_int,
    data: *mut c_void,
) {
    // SAFETY: `data` is the `&mut dyn FnMut(u8)` of `Session::transcribe`, called on its thread.
    let callback = unsafe { &mut *data.cast::<&mut dyn FnMut(u8)>() };
    let percent = progress.clamp(0, 100) as u8;
    // A panic must not unwind into C++.
    if catch_unwind(AssertUnwindSafe(|| callback(percent))).is_err() {
        log::error!("The transcription progress callback panicked");
    }
}

unsafe extern "C" fn should_abort(data: *mut c_void) -> bool {
    // SAFETY: `data` is the cancel flag of `Session::transcribe`, which outlives the call.
    unsafe { &*data.cast::<AtomicBool>() }.load(Ordering::Relaxed)
}

/// whisper.cpp and ggml log to the `log` crate (target "whisper.cpp") instead of stderr; their
/// chatty info lines at debug level.
fn init_logging() {
    static ONCE: Once = Once::new();
    // SAFETY: the callback is a plain function that lives as long as the process.
    ONCE.call_once(|| unsafe { whisper_log_set(Some(forward_log), std::ptr::null_mut()) });
}

unsafe extern "C" fn forward_log(level: c_int, text: *const c_char, _data: *mut c_void) {
    static LAST: AtomicI32 = AtomicI32::new(LOG_INFO);
    let level = if level == LOG_CONT {
        LAST.load(Ordering::Relaxed)
    } else {
        LAST.store(level, Ordering::Relaxed);
        level
    };
    // SAFETY: ggml passes a C string.
    let text = String::from_utf8_lossy(unsafe { bytes(text) });
    let text = text.trim_end();
    if text.is_empty() {
        return;
    }
    let level = match level {
        LOG_ERROR => log::Level::Error,
        LOG_WARN => log::Level::Warn,
        LOG_INFO => log::Level::Debug,
        LOG_DEBUG => log::Level::Trace,
        _ => log::Level::Debug,
    };
    log::log!(target: "whisper.cpp", level, "{text}");
}
