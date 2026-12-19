//! Auto captions' transcription of clips in a project (mobile `TranscriberTest`), with the
//! mobile golden speech clip: 42 s of English (a public domain LibriVox reading) in
//! `tests/media/speech-english-16k.wav`. The words come back in the clip's media time, with the
//! model and language noted, fillers marked, and a stop flag cancels.
//!
//! The Whisper models live in the dev cache, in the `ModelStore` layout (`$CLIPRA_DEV_CACHE`,
//! default `~/.cache/clipra-dev`, then `models/`); clipra-ml's transcription test downloads Tiny
//! there with `CLIPRA_FETCH_MODELS=1`. Without a model, or in a build without whisper.cpp, the
//! tests skip with a message.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use clipra_engine::cache::MediaCache;
use clipra_engine::import::file_uri;
use clipra_engine::transcribe::{TranscribeError, TranscribeRequest, transcribe};
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_ml::whisper::Whisper;
use clipra_ml::{ModelCatalog, ModelStore, RnNoise};
use clipra_model::{
    Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Project, VoiceCleanup, VoiceEngine,
};

/// One test at a time on the GPU.
static GPU: Mutex<()> = Mutex::new(());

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

/// Tiny's file and id in the dev cache, or `None` with a message.
fn tiny() -> Option<(PathBuf, String)> {
    if !Whisper::is_available() {
        println!("Skipped: this build has no whisper.cpp (CLIPRA_NO_WHISPER)");
        return None;
    }
    let store = ModelStore::new(dev_cache()?.join("models"));
    let model = &ModelCatalog::get().whisper_tiny;
    let file = store.file(model, model.download.as_ref()?.installed_name());
    if file.is_none() {
        println!(
            "Skipped: Whisper Tiny is not in {}; CLIPRA_FETCH_MODELS=1 cargo test -p clipra-ml \
             --test transcribe downloads it",
            store.root().display()
        );
    }
    Some((file?, model.id.clone()))
}

fn speech() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/speech-english-16k.wav")
}

/// A project with the speech as two clips: `voice` (media 5 to 20 s at 2 s on the timeline) and
/// `rest` (media 20 to 42 s), and a photo-like clip without sound.
fn project(has_audio: bool) -> Project {
    let mut asset = MediaAsset::new("speech", file_uri(&speech()), MediaKind::Audio);
    asset.has_audio = has_audio;
    asset.duration_us = 42_000_000;
    let mut voice = Clip::new("voice", ClipType::Audio, 2_000_000, 15_000_000);
    voice.source = Some(MediaRef::new("speech", 5_000_000, 20_000_000));
    let mut rest = Clip::new("rest", ClipType::Audio, 17_000_000, 22_000_000);
    rest.source = Some(MediaRef::new("speech", 20_000_000, 42_000_000));
    let mut project = Project::new("p", "Speech");
    project.media = vec![asset];
    project.layers = vec![Layer {
        clips: vec![Arc::new(voice), Arc::new(rest)],
        ..Layer::new("L1")
    }];
    project
}

/// A media cache with nothing in it, so every clip is heard from its original media.
fn empty_cache() -> MediaCache {
    MediaCache::new(
        std::env::temp_dir().join(format!("clipra-transcribe-empty-{}", std::process::id())),
    )
}

fn request(model: &(PathBuf, String), clips: &[&str], language: &str) -> TranscribeRequest {
    TranscribeRequest {
        clip_ids: clips.iter().map(|c| c.to_string()).collect(),
        model_id: model.1.clone(),
        model_path: model.0.clone(),
        language: language.to_owned(),
        translate: false,
        use_gpu: true,
    }
}

#[test]
fn words_come_back_in_the_clips_media_time() {
    let Some(model) = tiny() else { return };
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let mut progress = Vec::new();
    let transcripts = transcribe(
        &project(true),
        &request(&model, &["voice"], "en"),
        &empty_cache(),
        &mut |p| progress.push(p),
        &AtomicBool::new(false),
    )
    .expect("transcribe");
    assert_eq!(1, transcripts.len());
    let transcript = &transcripts[0];
    assert_eq!("voice", transcript.clip_id);
    assert_eq!("en", transcript.language);
    assert_eq!("whisper-tiny", transcript.model);
    assert!(!transcript.detected);
    let words = &transcript.words;
    let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    println!("{}", text.join(" "));
    assert!(words.len() > 20, "{} words", words.len());
    for w in words {
        assert!(
            w.start_us >= 5_000_000 && w.end_us <= 20_100_000 && w.start_us <= w.end_us,
            "{} at {}..{}",
            w.text,
            w.start_us,
            w.end_us
        );
    }
    assert!(words.windows(2).all(|p| p[0].start_us <= p[1].start_us));
    assert!(progress.windows(2).all(|p| p[0] <= p[1] + 1e-6));
    assert!(progress.last().is_some_and(|&p| p > 0.5));
}

#[test]
fn auto_detect_settles_the_language_of_every_clip() {
    let Some(model) = tiny() else { return };
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let transcripts = transcribe(
        &project(true),
        &request(&model, &["voice", "rest"], "auto"),
        &empty_cache(),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("transcribe");
    assert_eq!(2, transcripts.len());
    for transcript in &transcripts {
        assert_eq!("en", transcript.language);
        assert!(transcript.detected);
        assert!(!transcript.words.is_empty());
    }
    assert!(
        transcripts[1]
            .words
            .iter()
            .all(|w| w.start_us >= 20_000_000)
    );
}

#[test]
fn clips_without_sound_are_left_out_and_a_stop_cancels() {
    let Some(model) = tiny() else { return };
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let none = transcribe(
        &project(false),
        &request(&model, &["voice"], "en"),
        &empty_cache(),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("transcribe");
    assert!(none.is_empty());
    let stopped = transcribe(
        &project(true),
        &request(&model, &["voice"], "en"),
        &empty_cache(),
        &mut |_| {},
        &AtomicBool::new(true),
    );
    assert!(matches!(stopped, Err(TranscribeError::Cancelled)));
}

/// Mobile `aCleanedVoiceIsWhatGetsTranscribed`: the speech cleaned by RNNoise at full strength,
/// heard by a clip of its media from 10 to 20 s.
#[test]
fn a_cleaned_voice_is_what_gets_transcribed() {
    let Some(model) = tiny() else { return };
    if !RnNoise::is_available() {
        return println!("Skipped: built without RNNoise");
    }
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("clipra-transcribe-voice-{}", std::process::id()));
    let cache = MediaCache::new(dir.join("cache"));
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::RnNoise,
        strength: 1.0,
    };
    let mut project = project(true);
    let cleaner = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    assert!(
        cleaner
            .prepare(&project.media[0], Some(cleanup), None, &|| false)
            .expect("the cleaned voice")
            .is_some()
    );
    let clip = Arc::make_mut(&mut project.layers[0].clips[0]);
    clip.source = Some(MediaRef::new("speech", 10_000_000, 20_000_000));
    clip.duration_us = 10_000_000;
    clip.audio.voice_cleanup = Some(cleanup);

    let transcripts = transcribe(
        &project,
        &request(&model, &["voice"], "en"),
        &cache,
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("transcribe");
    assert_eq!(1, transcripts.len());
    let words = &transcripts[0].words;
    assert!(words.len() > 10, "{} words", words.len());
    for w in words {
        assert!(
            (10_000_000..=20_000_000).contains(&w.start_us),
            "{} at {}",
            w.text,
            w.start_us
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
