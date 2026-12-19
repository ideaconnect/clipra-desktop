//! AI voice cleanup (#39) and noise reduction (#38) the way a clip gets them, ported from the
//! mobile `NoiseReductionTest` and `VoiceCleanupTest.theCleanerMakesAMixPerStrength`: a
//! recording is decoded, cleaned and gated in the background work's code, cached, and found by
//! the resolver that the preview and the export play from; the mixer then plays it in place of
//! the media's own sound.
//!
//! RNNoise and the spectral gate are built in, so most of this runs everywhere. DeepFilterNet 3
//! needs ONNX Runtime (`cargo xtask onnxruntime`) and its model in the dev cache (`models/` of
//! `$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`; `CLIPRA_FETCH_MODELS=1` downloads it);
//! without them its test skips with a message.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::cache::MediaCache;
use clipra_engine::import::file_uri;
use clipra_engine::render::{MediaResolver, ProjectRender};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_engine::wav::{WavReader, WavWriter};
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, StreamKind};
use clipra_ml::onnx::dev_caches;
use clipra_ml::{ModelCatalog, ModelDownloader, ModelStore, OnnxRuntime, RnNoise};
use clipra_model::{
    AudioSettings, Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Project, VoiceCleanup,
    VoiceEngine,
};

const RATE: usize = 48_000;
const SECONDS: usize = 6;
/// Noise reduction's default strength.
const DEFAULT: f32 = 0.4;

fn never() -> bool {
    false
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clipra-voice-{name}-{}-{}",
        std::process::id(),
        clipra_engine::library::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A seeded generator of normal deviates (xorshift and Box-Muller), as the mobile tests use
/// `java.util.Random.nextGaussian`.
struct Gaussian(u64);

impl Gaussian {
    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn next(&mut self) -> f64 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * PI * v).cos()
    }
}

fn write_wav(path: &Path, samples: &[f32]) {
    let mut writer = WavWriter::create(path, RATE as u32).unwrap();
    writer.write_samples(samples).unwrap();
    writer.finish().unwrap();
}

fn audio_asset(id: &str, file: &Path, duration_us: i64) -> MediaAsset {
    MediaAsset {
        display_name: format!("{id}.wav"),
        duration_us,
        has_audio: true,
        ..MediaAsset::new(id, file_uri(file), MediaKind::Audio)
    }
}

/// A WAV of hum and hiss throughout, with a 1 kHz tone in every other half second.
fn recording(dir: &Path) -> PathBuf {
    let mut random = Gaussian(3);
    let samples: Vec<f32> = (0..RATE * SECONDS)
        .map(|i| {
            let t = i as f64 / RATE as f64;
            let hum = 0.04 * (2.0 * PI * 50.0 * t).sin() + 0.02 * (2.0 * PI * 100.0 * t).sin();
            let on = (t * 2.0) as i64 % 2 == 1;
            let tone = if on {
                0.3 * (2.0 * PI * 1000.0 * t).sin()
            } else {
                0.0
            };
            (hum + 0.015 * random.next() + tone) as f32
        })
        .collect();
    let file = dir.join("noisy.wav");
    write_wav(&file, &samples);
    file
}

/// The middle of half second `half`.
fn span(half: usize) -> std::ops::Range<usize> {
    ((half as f64 * 0.5 + 0.1) * RATE as f64) as usize
        ..((half as f64 * 0.5 + 0.4) * RATE as f64) as usize
}

fn rms(x: &[f32], range: std::ops::Range<usize>) -> f64 {
    let n = range.len() as f64;
    (range.map(|i| f64::from(x[i]).powi(2)).sum::<f64>() / n).sqrt()
}

fn amplitude(x: &[f32], range: std::ops::Range<usize>, hz: f64) -> f64 {
    let n = range.len() as f64;
    let (mut re, mut im) = (0.0, 0.0);
    for i in range {
        let phase = 2.0 * PI * hz * i as f64 / RATE as f64;
        re += f64::from(x[i]) * phase.cos();
        im += f64::from(x[i]) * phase.sin();
    }
    2.0 * (re * re + im * im).sqrt() / n
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

fn average(values: impl Iterator<Item = f64>) -> f64 {
    let values: Vec<f64> = values.collect();
    values.iter().sum::<f64>() / values.len() as f64
}

#[test]
fn hum_and_hiss_go_down_in_what_the_clip_plays() {
    let dir = scratch("gate");
    let file = recording(&dir);
    let asset = audio_asset("noisy", &file, SECONDS as i64 * 1_000_000);
    let cache = MediaCache::new(dir.join("cache"));
    let cleaner = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    let gated = cleaner
        .prepare(&asset, None, Some(DEFAULT), &never)
        .unwrap()
        .expect("the gated sound");
    assert_eq!(
        Some(&gated),
        cleaner.played(&asset, None, Some(DEFAULT)).as_ref()
    );
    let media = DesktopResolver::new(cache.clone(), dir.join("luts"), Purpose::Export);
    assert_eq!(
        Some(&gated),
        media.voice(&asset, None, Some(DEFAULT)).as_ref()
    );
    assert!(cleaner.running().is_empty());

    let recorded = WavReader::read_all(&cache.voice_recorded("noisy")).unwrap();
    let output = WavReader::read_all(&gated).unwrap();
    assert_eq!(recorded.len(), output.len());
    let pauses: Vec<_> = (0..SECONDS * 2).step_by(2).map(span).collect();
    let tones: Vec<_> = (1..SECONDS * 2).step_by(2).map(span).collect();
    let hum = db(
        average(pauses.iter().map(|r| amplitude(&output, r.clone(), 50.0)))
            / average(pauses.iter().map(|r| amplitude(&recorded, r.clone(), 50.0))),
    );
    let hiss = db(average(pauses.iter().map(|r| rms(&output, r.clone())))
        / average(pauses.iter().map(|r| rms(&recorded, r.clone()))));
    let kept = db(
        average(tones.iter().map(|r| amplitude(&output, r.clone(), 1000.0)))
            / average(
                tones
                    .iter()
                    .map(|r| amplitude(&recorded, r.clone(), 1000.0)),
            ),
    );
    println!("hum {hum:.1} dB, hiss {hiss:.1} dB, tone {kept:.2} dB");
    assert!(hum < -10.0, "hum {hum} dB");
    assert!(hiss < -10.0, "hiss {hiss} dB");
    assert!(kept.abs() < 1.0, "tone {kept} dB");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn with_voice_cleanup_the_gate_runs_on_the_cleaned_sound() {
    if !RnNoise::is_available() {
        return println!("Skipped: built without RNNoise");
    }
    let dir = scratch("both");
    let file = recording(&dir);
    let asset = audio_asset("noisy-voice", &file, SECONDS as i64 * 1_000_000);
    let cache = MediaCache::new(dir.join("cache"));
    let cleaner = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::RnNoise,
        strength: 0.7,
    };
    let version = cache.voice_version();
    let both = cleaner
        .prepare(&asset, Some(cleanup), Some(DEFAULT), &never)
        .unwrap()
        .expect("cleaned and gated");
    // The cleanup's own mix is made on the way, and the result is a file of its own.
    let mix = cleaner.mix(&asset, cleanup).expect("the cleanup's mix");
    assert_ne!(mix, both);
    assert!(cleaner.cleaned(&asset, VoiceEngine::RnNoise).is_some());
    assert_eq!(
        WavReader::read_all(&cache.voice_recorded(&asset.id))
            .unwrap()
            .len(),
        WavReader::read_all(&both).unwrap().len()
    );
    // The mix and the gate are each ready once.
    assert_eq!(cache.voice_version(), version + 2);
    std::fs::remove_dir_all(dir).ok();
}

/// The first channel of a sound file, decoded at 48 kHz.
fn decode(path: &Path) -> Result<Vec<f32>, MediaError> {
    let mut demuxer = Demuxer::open(path)?;
    let stream = demuxer
        .best_stream(StreamKind::Audio)
        .expect("a sound stream");
    let mut decoder = AudioDecoder::new(&demuxer, stream)?;
    let mut out = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read()? {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p))?,
                Some(_) => continue,
                None => {
                    decoder.send(None)?;
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(chunk)) => out.extend(chunk.samples.iter().step_by(CHANNELS)),
            Ok(None) => {}
            Err(MediaError::Eof) => return Ok(out),
            Err(e) => return Err(e),
        }
    }
}

/// Scale-invariant signal-to-distortion ratio of `estimate` against `reference`, in dB.
fn si_sdr(estimate: &[f32], reference: &[f32]) -> f64 {
    let n = estimate.len().min(reference.len());
    let mean = |s: &[f32]| s[..n].iter().map(|&v| f64::from(v)).sum::<f64>() / n as f64;
    let (mean_e, mean_r) = (mean(estimate), mean(reference));
    let mut dot = 0.0;
    let mut energy = 0.0;
    for i in 0..n {
        let r = f64::from(reference[i]) - mean_r;
        dot += (f64::from(estimate[i]) - mean_e) * r;
        energy += r * r;
    }
    let a = dot / energy;
    let mut target = 0.0;
    let mut error = 0.0;
    for i in 0..n {
        let t = a * (f64::from(reference[i]) - mean_r);
        target += t * t;
        let e = (f64::from(estimate[i]) - mean_e) - t;
        error += e * e;
    }
    10.0 * (target / error).log10()
}

fn golden_voice(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/voice")
        .join(name)
}

/// The model store with DeepFilterNet 3 in the dev cache, installing it first if allowed;
/// `None` (with a message) when it or the runtime is not there.
fn deep_filter_store() -> Option<ModelStore> {
    if let Err(e) = OnnxRuntime::get() {
        println!("Skipped: {e}");
        return None;
    }
    let cache = dev_caches().into_iter().next()?;
    let store = ModelStore::new(cache.join("models"));
    let model = &ModelCatalog::get().deep_filter_net;
    let fetch = std::env::var("CLIPRA_FETCH_MODELS").is_ok_and(|v| !v.is_empty() && v != "0");
    if !store.is_installed(model) && fetch {
        ModelDownloader::new(&store)
            .download(model, &mut |_| {}, &|| false)
            .expect("download DeepFilterNet 3");
    }
    if !store.is_installed(model) {
        println!(
            "Skipped: DeepFilterNet 3 is not in {}; set CLIPRA_FETCH_MODELS=1 to download it",
            store.root().display()
        );
        return None;
    }
    Some(store)
}

/// At 0% the mix is the recording; at 100% it is the cleaned sound (mobile
/// `theCleanerMakesAMixPerStrength`), for `engine` whose cleaning gains more than `gain` dB.
fn a_mix_per_strength(engine: VoiceEngine, models: ModelStore, gain: f64) {
    let dir = scratch("mix");
    let file = dir.join("wind.flac");
    std::fs::copy(golden_voice("wind.flac"), &file).unwrap();
    let asset = MediaAsset {
        display_name: "wind.flac".into(),
        duration_us: 10_000_000,
        has_audio: true,
        ..MediaAsset::new("voice-test", file_uri(&file), MediaKind::Audio)
    };
    let cache = MediaCache::new(dir.join("cache"));
    let cleaner = VoiceCleaner::new(cache.clone(), models);
    assert!(cleaner.is_available(engine));
    let full = cleaner
        .prepare(
            &asset,
            Some(VoiceCleanup {
                engine,
                strength: 1.0,
            }),
            None,
            &never,
        )
        .unwrap()
        .expect("the full mix");
    let none = cleaner
        .prepare(
            &asset,
            Some(VoiceCleanup {
                engine,
                strength: 0.0,
            }),
            None,
            &never,
        )
        .unwrap()
        .expect("the empty mix");
    let clean = decode(&golden_voice("speech.flac")).unwrap();
    let recorded = WavReader::read_all(&cache.voice_recorded(&asset.id)).unwrap();
    let cleaned = WavReader::read_all(&full).unwrap();
    let untouched = WavReader::read_all(&none).unwrap();
    assert_eq!(clean.len(), recorded.len());
    assert_eq!(recorded.len(), cleaned.len());
    let (before, after) = (si_sdr(&recorded, &clean), si_sdr(&cleaned, &clean));
    println!("{engine:?}: {before:.1} -> {after:.1} dB SI-SDR");
    assert!((si_sdr(&untouched, &clean) - before).abs() < 0.1);
    assert!(after - before > gain, "improved by {} dB", after - before);
    assert_eq!(cache.voice_version(), 2);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn the_cleaner_makes_a_mix_per_strength() {
    let Some(store) = deep_filter_store() else {
        return;
    };
    a_mix_per_strength(VoiceEngine::DeepFilterNet, store, 6.0);
}

#[test]
fn rnnoise_makes_a_mix_per_strength_too() {
    if !RnNoise::is_available() {
        return println!("Skipped: built without RNNoise");
    }
    let dir = scratch("models");
    a_mix_per_strength(VoiceEngine::RnNoise, ModelStore::new(&dir), 1.0);
    std::fs::remove_dir_all(dir).ok();
}

/// Without its model DeepFilterNet can't run: nothing is made, and the clip plays the sound as
/// recorded (mobile `VoiceCleaner.request` and `prepare`).
#[test]
fn deep_filter_net_without_its_model_leaves_the_sound_as_recorded() {
    let dir = scratch("missing");
    let file = recording(&dir);
    let asset = audio_asset("plain", &file, SECONDS as i64 * 1_000_000);
    let cache = MediaCache::new(dir.join("cache"));
    let cleaner = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    assert!(!cleaner.is_available(VoiceEngine::DeepFilterNet));
    let cleanup = VoiceCleanup::default();
    assert_eq!(
        None,
        cleaner
            .prepare(&asset, Some(cleanup), None, &never)
            .unwrap()
    );
    let jobs = clipra_engine::jobs::Jobs::new(1);
    assert!(!std::sync::Arc::new(cleaner).request(&jobs, &asset, Some(cleanup), None));
    assert!(!cache.voice_recorded("plain").exists());
    std::fs::remove_dir_all(dir).ok();
}

/// A clip set to voice cleanup plays its media's sound until the cleanup is ready, then the
/// cleaned voice, in the preview and the export alike.
#[test]
fn the_mixer_plays_the_cleaned_voice_once_it_is_ready() {
    if !RnNoise::is_available() {
        return println!("Skipped: built without RNNoise");
    }
    let dir = scratch("mixer");
    let file = recording(&dir);
    let length = SECONDS as i64 * 1_000_000;
    let asset = audio_asset("talk", &file, length);
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::RnNoise,
        strength: 1.0,
    };
    let clip = Clip {
        source: Some(MediaRef::new("talk", 1_000_000, length)),
        audio: AudioSettings {
            voice_cleanup: Some(cleanup),
            ..AudioSettings::default()
        },
        ..Clip::new("voice", ClipType::Audio, 0, length - 1_000_000)
    };
    let project = Project {
        media: vec![asset.clone()],
        layers: vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Voice")
    };
    let cache = MediaCache::new(dir.join("cache"));
    let media = DesktopResolver::new(cache.clone(), dir.join("luts"), Purpose::Export);
    let before = ProjectRender::timeline(&project, &media);
    assert_eq!(None, before.layers[0].clips[0].voice_path);

    let cleaner = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    let mix = cleaner
        .prepare(&asset, Some(cleanup), None, &never)
        .unwrap()
        .unwrap();
    let timeline = std::sync::Arc::new(ProjectRender::timeline(&project, &media));
    assert_eq!(Some(&mix), timeline.layers[0].clips[0].voice_path.as_ref());

    // Half a second from 1 s into the media: the cleaned voice on both sides, at its level.
    let voice = WavReader::read_all(&mix).unwrap();
    let mut mixer = PreviewMixer::for_export(timeline, 0);
    let mixed = mixer.mix(RATE / 2);
    let from = RATE;
    let mut error = 0f32;
    for i in 0..RATE / 2 {
        error = error.max((mixed[2 * i] - voice[from + i]).abs());
        error = error.max((mixed[2 * i + 1] - voice[from + i]).abs());
    }
    assert!(error < 1e-3, "the mix is {error} off the cleaned voice");
    std::fs::remove_dir_all(dir).ok();
}
