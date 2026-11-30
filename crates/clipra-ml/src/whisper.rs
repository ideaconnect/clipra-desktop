//! whisper.cpp on the machine (ADR 0005), ported from the mobile `ml:whisper` (#7, #44): a
//! loaded ggml model that turns 16 kHz mono speech into words with their times and how sure the
//! model is of each. whisper.cpp is built with its Vulkan backend and runs on the GPU when one
//! is there, on the CPU otherwise.
//!
//! The FFI is our own (`whisper/ffi.rs`, over `native/clipra_whisper.c`). A build with
//! `CLIPRA_NO_WHISPER=1` has no whisper.cpp: [`Whisper::load`] then fails with
//! [`WhisperError::NotAvailable`], and everything else here still works.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub mod language_choice;
pub mod word_timing;

#[cfg(clipra_whisper)]
#[path = "whisper/ffi.rs"]
mod imp;
#[cfg(not(clipra_whisper))]
#[path = "whisper/stub.rs"]
mod imp;

pub use language_choice::LanguageChoice;
pub use word_timing::{Pause, WordTiming};

/// The sample rate whisper.cpp hears, in Hz (mono).
pub const SAMPLE_RATE: u32 = 16_000;

/// The language to ask for when Whisper should detect it.
pub const AUTO: &str = "auto";

const CENTISECOND_US: i64 = 10_000;

/// A word, from `start_us` to `end_us` of the audio, with its mean token `probability`.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start_us: i64,
    pub end_us: i64,
    pub probability: f32,
    /// The DTW time of its first token, or -1 when the model was loaded without DTW.
    pub dtw_us: i64,
}

impl Word {
    pub fn new(text: impl Into<String>, start_us: i64, end_us: i64, probability: f32) -> Self {
        Self {
            text: text.into(),
            start_us,
            end_us,
            probability,
            dtw_us: -1,
        }
    }
}

impl From<Word> for clipra_model::Word {
    /// The project's word: Whisper's probability is the confidence that marks words to check.
    fn from(word: Word) -> Self {
        clipra_model::Word::with(
            word.text,
            word.start_us,
            word.end_us,
            word.probability,
            clipra_model::WordKind::Word,
        )
    }
}

/// What [`Whisper::transcribe`] heard: the `language` spoken (or detected) and the words.
#[derive(Clone, Debug, PartialEq)]
pub struct Transcription {
    pub language: String,
    pub words: Vec<Word>,
}

/// A `language` Whisper heard and how sure it is of it, 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    pub language: String,
    pub probability: f32,
}

impl Detection {
    pub fn new(language: impl Into<String>, probability: f32) -> Self {
        Self {
            language: language.into(),
            probability,
        }
    }
}

/// whisper.cpp's alignment heads for DTW word timing, by model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignmentHeads {
    Tiny = 4,
    Base = 6,
    Small = 8,
    LargeV3Turbo = 14,
}

/// How to load a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadOptions {
    /// Run on the GPU (Vulkan) when there is one; the CPU otherwise. On by default (the
    /// "Use the GPU" setting, spec section 18).
    pub use_gpu: bool,
    /// Which GPU, counting the GPUs whisper.cpp sees from 0.
    pub gpu_device: u32,
    /// Adds DTW timestamps with that model's alignment heads.
    pub alignment_heads: Option<AlignmentHeads>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            use_gpu: true,
            gpu_device: 0,
            alignment_heads: None,
        }
    }
}

/// How to transcribe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscribeOptions {
    /// "en", "pl", ..., or [`AUTO`] to detect it.
    pub language: String,
    /// English words instead of the spoken language's (Whisper's translate task).
    pub translate: bool,
    /// CPU threads, for the work the GPU does not take.
    pub threads: usize,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            language: AUTO.to_owned(),
            translate: false,
            threads: default_threads(),
        }
    }
}

impl TranscribeOptions {
    pub fn language(language: impl Into<String>) -> Self {
        Self {
            language: language.into(),
            ..Self::default()
        }
    }
}

/// The CPU threads to give whisper.cpp: the machine's, up to 8, past which it gains little.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
}

#[derive(Debug, thiserror::Error)]
pub enum WhisperError {
    /// This build has no whisper.cpp (`CLIPRA_NO_WHISPER=1`).
    #[error("whisper.cpp is not part of this build")]
    NotAvailable,
    #[error("Could not load {0}")]
    Load(PathBuf),
    #[error("Unknown language: {0}")]
    UnknownLanguage(String),
    /// [`Canceller::cancel`] was called.
    #[error("Transcription cancelled")]
    Cancelled,
    #[error("whisper_full failed: {0}")]
    Failed(i32),
    #[error("{0} samples are more than whisper.cpp takes in one call")]
    TooLong(usize),
}

/// Stops a [`Whisper::transcribe`] that is running, or the next one, as soon as it can; any
/// thread may call it. Like mobile's `cancel`, it stays set: load the model again to go on.
#[derive(Clone, Debug, Default)]
pub struct Canceller(Arc<AtomicBool>);

impl Canceller {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// A loaded Whisper model.
pub struct Whisper {
    session: imp::Session,
    canceller: Canceller,
    on_gpu: bool,
}

impl Whisper {
    /// Whether this build has whisper.cpp.
    pub fn is_available() -> bool {
        imp::AVAILABLE
    }

    /// Loads the ggml model at `path`, on the GPU unless `options` say otherwise or there is
    /// none. A GPU that fails to load the model falls back to the CPU.
    pub fn load(path: &Path, options: &LoadOptions) -> Result<Whisper, WhisperError> {
        // Asked for the CPU, no GPU is looked for.
        let gpus = if options.use_gpu {
            gpu_devices()
        } else {
            Vec::new()
        };
        let gpu = (options.gpu_device as usize) < gpus.len();
        let (session, on_gpu) = match imp::Session::load(path, options, gpu) {
            Ok(session) => (session, gpu),
            Err(WhisperError::Load(_)) if gpu => {
                log::warn!(
                    "Whisper could not load {} on the GPU, trying the CPU",
                    path.display()
                );
                (imp::Session::load(path, options, false)?, false)
            }
            Err(e) => return Err(e),
        };
        if on_gpu {
            log::info!("Whisper on {}", gpus[options.gpu_device as usize]);
        }
        Ok(Whisper {
            session,
            canceller: Canceller::default(),
            on_gpu,
        })
    }

    /// Whether the model runs on the GPU.
    pub fn on_gpu(&self) -> bool {
        self.on_gpu
    }

    /// A handle that cancels this model's transcriptions from any thread.
    pub fn canceller(&self) -> Canceller {
        self.canceller.clone()
    }

    /// Transcribes `samples` (16 kHz mono, -1 to 1). `on_progress` gets whisper.cpp's progress
    /// through the call, 0 to 100.
    pub fn transcribe(
        &mut self,
        samples: &[f32],
        options: &TranscribeOptions,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Transcription, WhisperError> {
        if self.canceller.is_cancelled() {
            return Err(WhisperError::Cancelled);
        }
        let raw = self
            .session
            .transcribe(samples, options, on_progress, &self.canceller.0)?;
        if self.canceller.is_cancelled() {
            return Err(WhisperError::Cancelled);
        }
        Ok(Transcription {
            language: raw.language,
            words: words(&raw.segments),
        })
    }

    /// The language spoken in the first 30 s of `samples` (16 kHz mono) and how sure Whisper
    /// is of it, or `None` when it can't tell.
    pub fn detect_language(
        &mut self,
        samples: &[f32],
        threads: usize,
    ) -> Result<Option<Detection>, WhisperError> {
        self.session.detect_language(samples, threads)
    }

    /// whisper.cpp's version.
    pub fn version() -> String {
        imp::version()
    }

    /// The CPU features whisper.cpp was built with and found (AVX2, ...).
    pub fn system_info() -> String {
        imp::system_info()
    }
}

/// The GPUs whisper.cpp can run on (its Vulkan devices), by description.
pub fn gpu_devices() -> Vec<String> {
    imp::gpu_devices()
}

/// One token of whisper.cpp's output: its bytes (a multi-byte character, such as a Polish
/// letter, can be split between two tokens), times in hundredths of a second (`t_dtw` -1
/// without DTW) and probability.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Token {
    pub text: Vec<u8>,
    pub t0: i64,
    pub t1: i64,
    pub t_dtw: i64,
    pub p: f32,
}

/// whisper.cpp's output: the language and the text tokens of each segment.
pub(crate) struct Raw {
    pub language: String,
    pub segments: Vec<Vec<Token>>,
}

/// The words of `segments`: a token that starts with a space starts a new word, and a word
/// takes the start of its first token, the end of its last and their mean probability.
pub(crate) fn words(segments: &[Vec<Token>]) -> Vec<Word> {
    struct Building {
        bytes: Vec<u8>,
        start: i64,
        end: i64,
        dtw: i64,
        probability: f32,
        tokens: u32,
    }
    impl Building {
        fn flush(&mut self, words: &mut Vec<Word>) {
            let text = String::from_utf8_lossy(&self.bytes);
            let text = text.trim();
            if !text.is_empty() {
                words.push(Word {
                    text: text.to_owned(),
                    start_us: self.start,
                    end_us: self.end,
                    probability: self.probability / self.tokens as f32,
                    dtw_us: self.dtw,
                });
            }
            self.bytes.clear();
            self.probability = 0.0;
            self.tokens = 0;
        }
    }
    let mut words = Vec::new();
    let mut word = Building {
        bytes: Vec::new(),
        start: 0,
        end: 0,
        dtw: -1,
        probability: 0.0,
        tokens: 0,
    };
    for segment in segments {
        for token in segment {
            if token.text.first() == Some(&b' ') && !word.bytes.is_empty() {
                word.flush(&mut words);
            }
            if word.bytes.is_empty() {
                word.start = token.t0 * CENTISECOND_US;
                word.dtw = if token.t_dtw >= 0 {
                    token.t_dtw * CENTISECOND_US
                } else {
                    -1
                };
            }
            word.bytes.extend_from_slice(&token.text);
            word.end = token.t1 * CENTISECOND_US;
            word.probability += token.p;
            word.tokens += 1;
        }
        word.flush(&mut words);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(text: &[u8], t0: i64, t1: i64, p: f32) -> Token {
        Token {
            text: text.to_vec(),
            t0,
            t1,
            t_dtw: -1,
            p,
        }
    }

    #[test]
    fn tokens_join_into_words_at_spaces() {
        let segments = vec![
            vec![
                token(b" Hel", 0, 20, 0.75),
                token(b"lo", 20, 35, 0.25),
                token(b" world", 40, 80, 0.9),
            ],
            vec![token(b" again", 100, 130, 0.5)],
        ];
        let words = words(&segments);
        assert_eq!(
            vec![
                Word::new("Hello", 0, 350_000, 0.5),
                Word::new("world", 400_000, 800_000, 0.9),
                Word::new("again", 1_000_000, 1_300_000, 0.5),
            ],
            words
        );
    }

    #[test]
    fn a_letter_split_between_tokens_is_whole() {
        // "żółw": "ż" is 0xC5 0xBC, split after its first byte.
        let segments = vec![vec![
            token(b" \xC5", 0, 10, 1.0),
            token(b"\xBC\xC3\xB3\xC5\x82w", 10, 30, 1.0),
        ]];
        assert_eq!("żółw", words(&segments)[0].text);
    }

    #[test]
    fn blank_words_are_dropped_and_dtw_times_kept() {
        let mut first = token(b" one", 5, 20, 1.0);
        first.t_dtw = 12;
        let segments = vec![vec![token(b" ", 0, 5, 0.1), first]];
        let words = words(&segments);
        assert_eq!(1, words.len());
        assert_eq!(120_000, words[0].dtw_us);
        assert_eq!(1.0, words[0].probability);
    }

    #[test]
    fn a_word_becomes_a_project_word_with_its_confidence() {
        let word: clipra_model::Word = Word::new("mud", 100, 200, 0.42).into();
        assert_eq!(
            clipra_model::Word::with("mud", 100, 200, 0.42, clipra_model::WordKind::Word),
            word
        );
    }

    #[test]
    fn a_cancelled_canceller_stays_cancelled() {
        let canceller = Canceller::default();
        let other = canceller.clone();
        assert!(!canceller.is_cancelled());
        other.cancel();
        assert!(canceller.is_cancelled());
    }
}
