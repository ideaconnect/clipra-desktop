//! Pause and cancel hold the export's preparation (#167), ported from the mobile
//! `PauseGateTest` ("gate" read as the pause) and `PreparationStopChecksTest`: the stop check
//! waits while paused and answers whether the export was cancelled once it is asked to go on,
//! and `sound_prep::prepare` and `measured` ask it before each clip instead of after. No GPU is
//! needed; the fixture is the 3 s `tests/golden/loudness/tone.m4a`, and RNNoise for the cleanup,
//! which is built in.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use clipra_engine::cache::MediaCache;
use clipra_engine::export::ExportControl;
use clipra_engine::import::file_uri;
use clipra_engine::sound_analysis::SoundAnalyzer;
use clipra_engine::sound_prep;
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_ml::ModelStore;
use clipra_model::{
    AudioSettings, Clip, ClipType, Layer, LoudnessTargets, MediaAsset, MediaKind, MediaRef,
    Project, VoiceCleanup, VoiceEngine, shared,
};

/// Long enough for a check that does not wait to have answered.
const HOLD: Duration = Duration::from_millis(400);

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(name)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clipra-export-pause-{name}-{}-{}",
        std::process::id(),
        clipra_engine::library::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs `control`'s stop check on a thread of its own; the receiver gets the answer once it
/// comes, without blocking the caller (the mobile tests' `CompletableFuture.getNow(null)`).
fn ask(control: &Arc<ExportControl>) -> mpsc::Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    let control = control.clone();
    std::thread::spawn(move || {
        tx.send(control.stop_check()).ok();
    });
    rx
}

// E1-E4: ExportControl::stop_check, mobile PauseGateTest's four cases.

#[test]
fn a_running_check_does_not_wait() {
    let control = Arc::new(ExportControl::default());
    let answer = ask(&control);
    assert!(!answer.recv_timeout(Duration::from_secs(1)).unwrap());
}

#[test]
fn a_paused_check_holds_until_it_resumes() {
    let control = Arc::new(ExportControl::default());
    control.pause();
    let answer = ask(&control);

    std::thread::sleep(HOLD);
    assert!(answer.try_recv().is_err(), "the check went on while paused");

    control.resume();
    assert!(
        !answer.recv_timeout(Duration::from_secs(1)).unwrap(),
        "a resume is not a stop"
    );
}

#[test]
fn a_cancel_ends_the_hold_without_a_resume() {
    let control = Arc::new(ExportControl::default());
    control.pause();
    let answer = ask(&control);

    std::thread::sleep(HOLD);
    assert!(answer.try_recv().is_err());

    control.cancel();
    assert!(
        answer.recv_timeout(Duration::from_secs(1)).unwrap(),
        "a cancel is a stop"
    );
    assert!(control.is_paused(), "the control stays paused");
}

#[test]
fn a_cancel_while_running_is_a_stop_without_a_wait() {
    let control = Arc::new(ExportControl::default());
    control.cancel();
    let answer = ask(&control);
    assert!(answer.recv_timeout(Duration::from_secs(1)).unwrap());
}

// E5-E8: sound_prep asking the check before each clip, and holding the preparation while paused.

const SECONDS: i64 = 3;
const DURATION_US: i64 = SECONDS * 1_000_000;

fn audio_asset(id: &str, file: &Path) -> MediaAsset {
    MediaAsset {
        display_name: "tone.m4a".into(),
        duration_us: DURATION_US,
        has_audio: true,
        ..MediaAsset::new(id, file_uri(file), MediaKind::Audio)
    }
}

/// Three normalized clips of the same `tone.m4a`, each its own media so a cleanup on one never
/// touches the others; the first gets `cleanup` (`None` keeps every clip free of it, so the
/// voices loop skips them all and only `measured` is exercised).
fn three_clips_project(tone: &Path, cleanup: Option<VoiceCleanup>) -> Project {
    let mut media = Vec::new();
    let mut clips = Vec::new();
    for i in 0..3i64 {
        let id = format!("tone{i}");
        media.push(audio_asset(&id, tone));
        let audio = AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            voice_cleanup: if i == 0 { cleanup } else { None },
            ..AudioSettings::default()
        };
        let clip = Clip {
            source: Some(MediaRef::new(&id, 0, DURATION_US)),
            audio,
            ..Clip::new(
                format!("c{i}"),
                ClipType::Audio,
                i * DURATION_US,
                DURATION_US,
            )
        };
        clips.push(clip);
    }
    Project {
        media,
        layers: vec![Layer {
            clips: shared(clips),
            ..Layer::new("L1")
        }],
        ..Project::new("p", "p")
    }
}

fn never() -> bool {
    false
}

#[test]
fn a_stopped_preparation_measures_nothing() {
    let dir = scratch("e5");
    let project = three_clips_project(&golden("loudness/tone.m4a"), None);
    let cache = MediaCache::new(dir.join("cache"));
    let voices = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    let analyzer = SoundAnalyzer::new(cache.clone());

    let prepared = sound_prep::prepare(&project, &voices, &analyzer, &cache, &|| true).unwrap();
    for clip in prepared.layers.iter().flat_map(|l| &l.clips) {
        assert!(clip.audio.measured_lufs.is_none(), "{}", clip.id);
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn measuring_asks_before_each_clip_and_stops_when_told() {
    let dir = scratch("e6");
    let project = three_clips_project(&golden("loudness/tone.m4a"), None);
    let cache = MediaCache::new(dir.join("cache"));
    let asked = AtomicUsize::new(0);
    // False on the first ask, true from the second: the first clip is measured, the rest are not.
    let stopped = || asked.fetch_add(1, Ordering::SeqCst) >= 1;

    let out = sound_prep::measured(&project, &cache, &stopped);
    let mut clips = out.layers.iter().flat_map(|l| &l.clips);
    assert!(
        clips.next().unwrap().audio.measured_lufs.is_some(),
        "the first clip"
    );
    for clip in clips {
        assert!(clip.audio.measured_lufs.is_none(), "{}", clip.id);
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_paused_preparation_holds_until_it_resumes() {
    let dir = scratch("e7");
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::RnNoise,
        ..VoiceCleanup::default()
    };
    let project = three_clips_project(&golden("loudness/tone.m4a"), Some(cleanup));
    let asset = project.media[0].clone();
    let cache = MediaCache::new(dir.join("cache"));
    let voices = Arc::new(VoiceCleaner::new(
        cache.clone(),
        ModelStore::new(dir.join("models")),
    ));
    let analyzer = Arc::new(SoundAnalyzer::new(cache.clone()));
    let control = Arc::new(ExportControl::default());
    control.pause();

    let (tx, rx) = mpsc::channel();
    let (project2, voices2, analyzer2, cache2, control2) = (
        project.clone(),
        voices.clone(),
        analyzer.clone(),
        cache.clone(),
        control.clone(),
    );
    std::thread::spawn(move || {
        let prepared = sound_prep::prepare(&project2, &voices2, &analyzer2, &cache2, &|| {
            control2.stop_check()
        })
        .unwrap();
        tx.send(prepared).ok();
    });

    std::thread::sleep(HOLD);
    assert!(
        rx.try_recv().is_err(),
        "the preparation went on while paused"
    );
    assert!(
        voices.played(&asset, Some(cleanup), None).is_none(),
        "no mix is made while paused"
    );

    // A paused export holds no lock of a media it has not started (mobile T3): the same media's
    // cleanup still runs, on its own thread. `recv_timeout` turns a held lock into a failure
    // instead of a hang until the suite's own time limit (the resume that would release it comes
    // only after this call).
    let (direct_tx, direct_rx) = mpsc::channel();
    std::thread::spawn(move || {
        direct_tx
            .send(voices.prepare(&asset, Some(cleanup), None, &never))
            .ok();
    });
    let direct = direct_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the cleanup did not finish: a paused export held the media's lock")
        .expect("the cleanup");
    assert!(direct.is_some(), "the cleanup could not run while paused");

    control.resume();
    let prepared = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the preparation finished");
    for clip in prepared.layers.iter().flat_map(|l| &l.clips) {
        assert!(clip.audio.measured_lufs.is_some(), "{}", clip.id);
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_cancel_while_paused_ends_the_preparation_without_a_resume() {
    let dir = scratch("e8");
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::RnNoise,
        ..VoiceCleanup::default()
    };
    let project = three_clips_project(&golden("loudness/tone.m4a"), Some(cleanup));
    let asset = project.media[0].clone();
    let cache = MediaCache::new(dir.join("cache"));
    let voices = Arc::new(VoiceCleaner::new(
        cache.clone(),
        ModelStore::new(dir.join("models")),
    ));
    let analyzer = Arc::new(SoundAnalyzer::new(cache.clone()));
    let control = Arc::new(ExportControl::default());
    control.pause();

    let (tx, rx) = mpsc::channel();
    let (project2, voices2, analyzer2, cache2, control2) = (
        project.clone(),
        voices.clone(),
        analyzer.clone(),
        cache.clone(),
        control.clone(),
    );
    std::thread::spawn(move || {
        let prepared = sound_prep::prepare(&project2, &voices2, &analyzer2, &cache2, &|| {
            control2.stop_check()
        })
        .unwrap();
        tx.send(prepared).ok();
    });

    std::thread::sleep(HOLD);
    assert!(
        rx.try_recv().is_err(),
        "the preparation went on while paused"
    );

    control.cancel();
    let prepared = rx
        .recv_timeout(Duration::from_secs(1))
        .expect("the preparation ended without a resume");
    assert!(
        voices.played(&asset, Some(cleanup), None).is_none(),
        "no mix is made"
    );
    for clip in prepared.layers.iter().flat_map(|l| &l.clips) {
        assert!(clip.audio.measured_lufs.is_none(), "{}", clip.id);
    }
    std::fs::remove_dir_all(dir).ok();
}
