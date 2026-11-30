//! Whisper on the GPU with the mobile golden speech clip, as the mobile `TranscriberTest`
//! checks it (#44): 42 s of English (a public domain LibriVox reading), in
//! `tests/media/speech-english-16k.wav` as 16 kHz mono. The words come through the steps of
//! the mobile `Transcriber`: heard from where the speech starts, then their edges moved to the
//! pauses.
//!
//! The models live in the dev cache, in the `ModelStore` layout (`$CLIPRA_DEV_CACHE`, default
//! `~/.cache/clipra-dev`, then `models/`). Tiny is required: with `CLIPRA_FETCH_MODELS=1` the
//! test downloads it there from its official source; a complete `.part` file there is checked
//! and installed without the network. Base is used when it is installed too. Without a model,
//! or in a build without whisper.cpp, the tests skip with a message.
//!
//! The times go to stdout: `cargo test -p clipra-ml --test transcribe -- --nocapture`.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use clipra_ml::whisper::{
    AUTO, LoadOptions, SAMPLE_RATE, TranscribeOptions, Whisper, WhisperError, Word, WordTiming,
    gpu_devices,
};
use clipra_ml::{AiModel, ModelCatalog, ModelDownloader, ModelStore};

/// One test at a time with the models: installing one, and on the GPU, so the times mean
/// something.
static GPU: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock().unwrap_or_else(|e| e.into_inner())
}

/// whisper.cpp's log on stderr with `CLIPRA_TEST_LOG=1`, its info lines included.
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record) {
        eprintln!("[{}] {}", record.target(), record.args());
    }

    fn flush(&self) {}
}

fn init_log() {
    if std::env::var_os("CLIPRA_TEST_LOG").is_some() && log::set_logger(&StderrLog).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}

fn dev_cache() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("CLIPRA_DEV_CACHE").or_else(|| {
        let cache = if cfg!(windows) {
            var("LOCALAPPDATA")
        } else {
            var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
        };
        cache.map(|c| c.join("clipra-dev"))
    })
}

/// The model's file in the dev cache, installing a complete download or, if allowed, fetching
/// it; `None` (with a message) when it is not there.
fn model_file(model: &AiModel, fetch: bool) -> Option<PathBuf> {
    init_log();
    if !Whisper::is_available() {
        println!("Skipped: this build has no whisper.cpp (CLIPRA_NO_WHISPER)");
        return None;
    }
    let Some(cache) = dev_cache() else {
        println!("Skipped: no cache folder for the models");
        return None;
    };
    let store = ModelStore::new(cache.join("models"));
    let complete = store.partial_bytes(model) == model.download_bytes();
    if !store.is_installed(model) && (complete || fetch) {
        println!("Installing {} into {}", model.name, store.root().display());
        ModelDownloader::new(&store)
            .download(model, &mut |_| {}, &|| false)
            .expect("download the model");
    }
    let name = model.download.as_ref()?.name();
    let file = store.file(model, name);
    if file.is_none() {
        println!(
            "Skipped {}: not in {}; set CLIPRA_FETCH_MODELS=1 to download Tiny",
            model.name,
            store.root().display()
        );
    }
    file
}

fn fetch_allowed() -> bool {
    std::env::var("CLIPRA_FETCH_MODELS").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// The golden clip, 16 kHz mono, -1 to 1.
fn speech() -> Vec<f32> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/speech-english-16k.wav");
    let wav = std::fs::read(&path).expect("read the golden clip");
    assert_eq!(b"RIFF", &wav[0..4]);
    assert_eq!(b"WAVE", &wav[8..12]);
    // The chunks after the header: "fmt " (PCM, mono, 16 kHz, 16 bits), then "data".
    let mut at = 12;
    let mut format = None;
    while at + 8 <= wav.len() {
        let id = &wav[at..at + 4];
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &wav[at + 8..(at + 8 + size).min(wav.len())];
        if id == b"fmt " {
            let u16_at = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
            let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            format = Some((u16_at(0), u16_at(2), rate, u16_at(14)));
        } else if id == b"data" {
            assert_eq!(
                Some((1, 1, SAMPLE_RATE, 16)),
                format,
                "16 kHz mono 16-bit PCM"
            );
            let (samples, _) = body.as_chunks::<2>();
            return samples
                .iter()
                .map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0)
                .collect();
        }
        at += 8 + size + size % 2;
    }
    panic!("{} has no data", path.display());
}

/// The mobile `Transcriber`'s steps for one chunk: Whisper hears it from where its speech
/// starts (after more quiet than refine reaches), then the word edges move to the pauses, and
/// the times come back to the clip's.
fn transcribe(
    whisper: &mut Whisper,
    samples: &[f32],
    language: &str,
) -> Result<(String, Vec<Word>, f64), WhisperError> {
    let lead = WordTiming::speech_start_with(
        samples,
        SAMPLE_RATE,
        WordTiming::ONSET_US,
        WordTiming::LEAD_US,
        WordTiming::REACH_US,
    );
    let heard = &samples[lead..];
    let started = Instant::now();
    let result = whisper.transcribe(heard, &TranscribeOptions::language(language), &mut |_| {})?;
    let seconds = started.elapsed().as_secs_f64();
    let lead_us = lead as i64 * 1_000_000 / i64::from(SAMPLE_RATE);
    let words = WordTiming::refine(&result.words, &WordTiming::pauses(heard, SAMPLE_RATE))
        .into_iter()
        .map(|w| Word {
            start_us: w.start_us + lead_us,
            end_us: w.end_us + lead_us,
            ..w
        })
        .collect();
    Ok((result.language, words, seconds))
}

/// Where speech starts after 200 ms or more of quiet: 5 ms frames, 12 dB over the floor. The
/// mobile test's own onset detector.
fn onsets(samples: &[f32]) -> Vec<i64> {
    let hop = 80;
    let levels: Vec<f64> = samples
        .chunks_exact(hop)
        .map(|frame| {
            let sum: f64 = frame.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
            20.0 * ((sum / hop as f64).sqrt() + 1e-9).log10()
        })
        .collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f64::total_cmp);
    let floor = sorted[levels.len() / 10];
    let mut result = Vec::new();
    let mut quiet = 0;
    for (f, &level) in levels.iter().enumerate() {
        if level < floor + 12.0 {
            quiet += 1;
        } else {
            if quiet >= 40 {
                result.push(f as i64 * 5_000);
            }
            quiet = 0;
        }
    }
    result
}

/// The mobile test's checks: English, 85 to 100 words starting with "mud", and a word starting
/// within 100 ms of every onset after a pause. Mobile checks the onsets with Base; Tiny's
/// times are rougher (one onset 0.4 s off), so with Tiny only their mean is held to 100 ms.
fn check(name: &str, language: &str, words: &[Word], samples: &[f32], every_onset: bool) {
    assert_eq!("en", language, "{name}");
    let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    println!("{name}: {}", text.join(" "));
    assert!(
        (85..=100).contains(&words.len()),
        "{name}: {} words",
        words.len()
    );
    assert!(
        words[0].text.contains("mud") || words[1].text.contains("mud"),
        "{name}: {} {}",
        words[0].text,
        words[1].text
    );
    let onsets = onsets(samples);
    assert!(onsets.len() >= 5, "{} onsets", onsets.len());
    let errors: Vec<i64> = onsets
        .iter()
        .map(|&onset| {
            words
                .iter()
                .map(|w| (w.start_us - onset).abs())
                .min()
                .unwrap()
        })
        .collect();
    let worst = errors.iter().max().unwrap();
    let mean = errors.iter().sum::<i64>() / errors.len() as i64;
    println!(
        "{name}: word starts at {} onsets: worst {} ms, mean {} ms",
        onsets.len(),
        worst / 1000,
        mean / 1000
    );
    assert!(
        mean <= 100_000,
        "{name}: word starts are {mean} us off on average"
    );
    if every_onset {
        for (onset, error) in onsets.iter().zip(&errors) {
            assert!(
                *error <= 100_000,
                "{name}: onset at {} ms is {error} us off",
                onset / 1000
            );
        }
    }
}

#[test]
fn transcribes_the_golden_clip_on_the_gpu() {
    let _models = one_at_a_time();
    let catalog = ModelCatalog::get();
    let Some(tiny) = model_file(&catalog.whisper_tiny, fetch_allowed()) else {
        return;
    };
    let base = model_file(&catalog.whisper_base, false);
    let samples = speech();
    let seconds = samples.len() as f64 / f64::from(SAMPLE_RATE);
    println!(
        "whisper.cpp {}; GPUs: {:?}",
        Whisper::version(),
        gpu_devices()
    );
    println!("{}", Whisper::system_info());
    for (name, file) in [("Tiny", Some(tiny)), ("Base", base)] {
        let Some(file) = file else { continue };
        let started = Instant::now();
        let mut whisper = Whisper::load(&file, &LoadOptions::default()).unwrap();
        let load = started.elapsed().as_secs_f64();
        // The first run builds the GPU's pipelines; the second is what a user waits for after.
        let (_, _, first) = transcribe(&mut whisper, &samples, AUTO).unwrap();
        let (language, words, again) = transcribe(&mut whisper, &samples, AUTO).unwrap();
        println!(
            "{name} on the {}: {} words of {seconds:.1} s in {again:.2} s \
             (first run {first:.2} s, load {load:.2} s), language {language}",
            if whisper.on_gpu() { "GPU" } else { "CPU" },
            words.len(),
        );
        check(name, &language, &words, &samples, name == "Base");
    }
}

#[test]
fn the_cpu_fallback_passes_the_same_checks() {
    let _models = one_at_a_time();
    let catalog = ModelCatalog::get();
    let Some(tiny) = model_file(&catalog.whisper_tiny, fetch_allowed()) else {
        return;
    };
    let base = model_file(&catalog.whisper_base, false);
    let samples = speech();
    let cpu = LoadOptions {
        use_gpu: false,
        ..LoadOptions::default()
    };
    for (name, file) in [("Tiny", Some(tiny)), ("Base", base)] {
        let Some(file) = file else { continue };
        let mut whisper = Whisper::load(&file, &cpu).unwrap();
        assert!(!whisper.on_gpu());
        let (language, words, seconds) = transcribe(&mut whisper, &samples, "en").unwrap();
        println!(
            "{name} on the CPU ({} threads): {} words in {seconds:.2} s",
            TranscribeOptions::default().threads,
            words.len()
        );
        let every_onset = name == "Base";
        check(
            &format!("{name} on the CPU"),
            &language,
            &words,
            &samples,
            every_onset,
        );
    }
}

#[test]
fn detects_english() {
    let _models = one_at_a_time();
    let Some(tiny) = model_file(&ModelCatalog::get().whisper_tiny, fetch_allowed()) else {
        return;
    };
    let mut whisper = Whisper::load(&tiny, &LoadOptions::default()).unwrap();
    let samples = speech();
    let lead = WordTiming::speech_start(&samples, SAMPLE_RATE);
    let detection = whisper
        .detect_language(&samples[lead..], TranscribeOptions::default().threads)
        .unwrap()
        .expect("a language");
    println!(
        "Detected {} ({:.2})",
        detection.language, detection.probability
    );
    assert_eq!("en", detection.language);
    assert!(detection.probability > 0.5, "{}", detection.probability);
}

#[test]
fn a_cancelled_transcription_stops() {
    let _models = one_at_a_time();
    let Some(tiny) = model_file(&ModelCatalog::get().whisper_tiny, fetch_allowed()) else {
        return;
    };
    let samples = speech();
    let mut whisper = Whisper::load(&tiny, &LoadOptions::default()).unwrap();
    let canceller = whisper.canceller();
    // Cancelled from the progress callback, as another thread would, once it is under way.
    let mut progress = Vec::new();
    let result = whisper.transcribe(&samples, &TranscribeOptions::language("en"), &mut |p| {
        progress.push(p);
        if p > 0 {
            canceller.cancel();
        }
    });
    assert!(matches!(result, Err(WhisperError::Cancelled)), "{result:?}");
    assert!(progress.last().is_some_and(|&p| p < 100), "{progress:?}");
    // And the next call does not start.
    let next = whisper.transcribe(
        &samples[..16_000],
        &TranscribeOptions::default(),
        &mut |_| {},
    );
    assert!(matches!(next, Err(WhisperError::Cancelled)));
}

#[test]
fn an_unknown_language_is_refused() {
    let _models = one_at_a_time();
    let Some(tiny) = model_file(&ModelCatalog::get().whisper_tiny, fetch_allowed()) else {
        return;
    };
    let mut whisper = Whisper::load(&tiny, &LoadOptions::default()).unwrap();
    let result = whisper.transcribe(
        &[0.0; 16_000],
        &TranscribeOptions::language("xx"),
        &mut |_| {},
    );
    assert!(
        matches!(result, Err(WhisperError::UnknownLanguage(_))),
        "{result:?}"
    );
}

#[test]
fn a_missing_model_does_not_load() {
    let missing = std::env::temp_dir().join("clipra-ml-no-such-model.bin");
    let result = Whisper::load(&missing, &LoadOptions::default());
    if Whisper::is_available() {
        assert!(matches!(result, Err(WhisperError::Load(_))));
    } else {
        assert!(matches!(result, Err(WhisperError::NotAvailable)));
    }
}

#[test]
fn a_file_that_is_not_a_model_does_not_load() {
    if !Whisper::is_available() {
        return;
    }
    let junk = std::env::temp_dir().join(format!("clipra-ml-junk-{}.bin", std::process::id()));
    std::fs::write(&junk, b"not a ggml model, just some bytes").unwrap();
    let result = Whisper::load(&junk, &LoadOptions::default());
    let _ = std::fs::remove_file(&junk);
    assert!(matches!(result, Err(WhisperError::Load(_))));
}
