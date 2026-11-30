//! AI voice cleanup (#39) and noise reduction (#38) on the machine, ported from mobile
//! `VoiceCleaner`. A media's sound is decoded once to mono 48 kHz, the engine cleans it once,
//! and each strength is a mix of the two; noise reduction gates that (or the sound as recorded)
//! in a pass of its own. Clips play the result once it is there and the sound as recorded until
//! then. Everything lives in the [`MediaCache`]; nothing leaves the machine.
//!
//! The engines: DeepFilterNet 3 on ONNX Runtime when it is downloaded (on the CPU, ADR 0005), and
//! RNNoise, which is built in. Noise reduction is the spectral gate.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use clipra_audio::{NoiseProfile, SampleSource, SpectralGate, VoiceDenoiser};
use clipra_media::{MediaError, SAMPLE_RATE};
use clipra_ml::deep_filter_net::{DEFAULT_DEVICE, OnnxDeepFilterModel};
use clipra_ml::{ModelCatalog, ModelOptions, ModelStore, OnnxRuntime, RnNoise};
use clipra_model::{ClipType, MediaAsset, NoiseReduction, Project, VoiceCleanup, VoiceEngine};

use crate::cache::{MediaCache, engine_name};
use crate::import::uri_path;
use crate::jobs::{Jobs, Priority};
use crate::wav::{WavReader, WavSink, WavWriter, with_suffix, write_mono};

/// Samples read and written at a time.
const BLOCK: usize = 8_192;
/// The share of a cleanup's progress that decoding takes.
const DECODE_SHARE: f32 = 0.1;

/// Why a cleanup failed.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The engine could not run (its runtime or model).
    #[error("{0}")]
    Engine(String),
}

#[derive(Default)]
struct State {
    /// Cleanups under way by [`VoiceCleaner::key`] or [`VoiceCleaner::gate_key`], 0 to 1.
    running: HashMap<String, f32>,
    /// One piece of work per media at a time.
    locks: HashMap<String, Arc<Mutex<()>>>,
}

/// What a clip with voice cleanup or noise reduction plays, once that is ready: the gated sound
/// when `noise` is set, else the `cleanup` mix; `None` when neither is set or it is not ready
/// (mobile `ProjectMediaResolver.voice`). The preview and the export read it alike.
pub fn played(
    cache: &MediaCache,
    media_id: &str,
    cleanup: Option<VoiceCleanup>,
    noise: Option<f32>,
) -> Option<PathBuf> {
    let file = match (cleanup, noise) {
        (_, Some(noise)) => cache.voice_gated(media_id, cleanup, NoiseReduction::percent(noise)),
        (Some(cleanup), None) => cache.voice_mix(media_id, cleanup),
        (None, None) => return None,
    };
    file.is_file().then_some(file)
}

/// AI voice cleanup and noise reduction of the project's media, shared by every project.
pub struct VoiceCleaner {
    cache: MediaCache,
    models: ModelStore,
    state: Mutex<State>,
}

impl VoiceCleaner {
    /// Cleans into `cache`, with DeepFilterNet 3 from `models` once it is installed there.
    pub fn new(cache: MediaCache, models: ModelStore) -> Self {
        Self {
            cache,
            models,
            state: Mutex::default(),
        }
    }

    /// The key of [`running`](Self::running) for a media and an engine.
    pub fn key(asset: &MediaAsset, engine: VoiceEngine) -> String {
        format!("{}-{}", asset.id, engine_name(engine))
    }

    /// The key of [`running`](Self::running) for a media's noise reduction (#38).
    pub fn gate_key(asset: &MediaAsset) -> String {
        format!("{}-gate", asset.id)
    }

    /// Cleanups under way, by [`key`](Self::key) and [`gate_key`](Self::gate_key), with their
    /// progress from 0 to 1.
    pub fn running(&self) -> HashMap<String, f32> {
        self.state.lock().unwrap().running.clone()
    }

    /// The mix `cleanup` makes of `asset`'s sound, once it is ready.
    pub fn mix(&self, asset: &MediaAsset, cleanup: VoiceCleanup) -> Option<PathBuf> {
        let file = self.cache.voice_mix(&asset.id, cleanup);
        file.is_file().then_some(file)
    }

    /// What the clip plays: its sound cleaned up by `cleanup` and gated by `noise`, once that
    /// is ready; `None` when neither is set or it is not ready yet.
    pub fn played(
        &self,
        asset: &MediaAsset,
        cleanup: Option<VoiceCleanup>,
        noise: Option<f32>,
    ) -> Option<PathBuf> {
        played(&self.cache, &asset.id, cleanup, noise)
    }

    fn gated(
        &self,
        asset: &MediaAsset,
        cleanup: Option<VoiceCleanup>,
        noise: f32,
    ) -> Option<PathBuf> {
        let file = self
            .cache
            .voice_gated(&asset.id, cleanup, NoiseReduction::percent(noise));
        file.is_file().then_some(file)
    }

    /// The cleaned sound of `asset` at full strength, for its waveform; `None` until ready.
    pub fn cleaned(&self, asset: &MediaAsset, engine: VoiceEngine) -> Option<PathBuf> {
        let file = self.cache.voice_cleaned(&asset.id, engine);
        file.is_file().then_some(file)
    }

    /// Whether `engine` can run: RNNoise is built in, DeepFilterNet 3 needs its download and
    /// ONNX Runtime.
    pub fn is_available(&self, engine: VoiceEngine) -> bool {
        match engine {
            VoiceEngine::RnNoise => RnNoise::is_available(),
            VoiceEngine::DeepFilterNet => {
                self.models
                    .is_installed(&ModelCatalog::get().deep_filter_net)
                    && OnnxRuntime::get().is_ok()
            }
        }
    }

    /// Cleans up and gates in the background on `jobs` unless that is ready, once per result
    /// (mobile `VoiceCleanupWorker`); whether a job was added.
    pub fn request(
        self: &Arc<Self>,
        jobs: &Jobs,
        asset: &MediaAsset,
        cleanup: Option<VoiceCleanup>,
        noise: Option<f32>,
    ) -> bool {
        if cleanup.is_none() && noise.is_none() {
            return false;
        }
        if self.played(asset, cleanup, noise).is_some() {
            return false;
        }
        if cleanup.is_some_and(|c| !self.is_available(c.engine)) {
            return false;
        }
        let cleaned = cleanup.map_or(String::new(), |c| {
            format!("-{}-{}", engine_name(c.engine), c.percent())
        });
        let gated = noise.map_or(String::new(), |n| {
            format!("-gate{}", NoiseReduction::percent(n))
        });
        let this = self.clone();
        let asset = asset.clone();
        jobs.add(
            format!("voice-{}{cleaned}{gated}", asset.id),
            Priority::Visible,
            move || {
                // A failure is tried once more, as mobile's worker retries once.
                for attempt in 0..2 {
                    match this.prepare(&asset, cleanup, noise, &|| false) {
                        Ok(_) => break,
                        Err(e) => log::warn!(
                            "voice cleanup of {} failed (attempt {}): {e}",
                            asset.id,
                            attempt + 1
                        ),
                    }
                }
            },
        )
    }

    /// Requests every cleanup of `project` that is not ready, such as after the cache was
    /// cleared.
    pub fn request_all(self: &Arc<Self>, jobs: &Jobs, project: &Project) {
        for clip in project.layers.iter().flat_map(|l| &l.clips) {
            let (cleanup, noise) = (clip.audio.voice_cleanup, clip.audio.noise_reduction);
            if cleanup.is_none() && noise.is_none() {
                continue;
            }
            let Some(asset) = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
            else {
                continue;
            };
            if asset.has_audio || clip.r#type == ClipType::Audio {
                self.request(jobs, asset, cleanup, noise);
            }
        }
    }

    /// Does the cleanup and the noise reduction now, and returns what plays; `None` when
    /// neither is set, the media has no sound, the engine's model is missing or `stopped` said
    /// so. Safe to call from several threads: one piece of work per media at a time.
    pub fn prepare(
        &self,
        asset: &MediaAsset,
        cleanup: Option<VoiceCleanup>,
        noise: Option<f32>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, VoiceError> {
        if cleanup.is_none() && noise.is_none() {
            return Ok(None);
        }
        let lock = self.lock_of(&asset.id);
        let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(noise) = noise else {
            return self.prepare_mix(asset, cleanup.expect("a cleanup"), stopped);
        };
        if let Some(gated) = self.gated(asset, cleanup, noise) {
            return Ok(Some(gated));
        }
        let base = match cleanup {
            Some(cleanup) => self.prepare_mix(asset, cleanup, stopped)?,
            None => self.recorded(asset, stopped)?,
        };
        let Some(base) = base else {
            return Ok(None);
        };
        let key = Self::gate_key(asset);
        self.report(&key, 0.0);
        let result = (|| {
            let target = self
                .cache
                .voice_gated(&asset.id, cleanup, NoiseReduction::percent(noise));
            if !self.gate(&base, &target, noise, &key, stopped)? {
                return Ok(None);
            }
            self.cache.voice_ready();
            Ok(Some(target))
        })();
        self.done(&key);
        result
    }

    /// The media's sound as recorded, mono at 48 kHz, decoded once; `None` without sound.
    pub fn recorded_sound(&self, asset: &MediaAsset) -> Result<Option<PathBuf>, VoiceError> {
        let lock = self.lock_of(&asset.id);
        let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.recorded(asset, &|| false)
    }

    fn lock_of(&self, media_id: &str) -> Arc<Mutex<()>> {
        self.state
            .lock()
            .unwrap()
            .locks
            .entry(media_id.to_string())
            .or_default()
            .clone()
    }

    /// The `cleanup` mix of `asset`, made now unless it is there.
    fn prepare_mix(
        &self,
        asset: &MediaAsset,
        cleanup: VoiceCleanup,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, VoiceError> {
        if let Some(mix) = self.mix(asset, cleanup) {
            return Ok(Some(mix));
        }
        if !self.is_available(cleanup.engine) {
            return Ok(None);
        }
        let key = Self::key(asset, cleanup.engine);
        self.report(&key, 0.0);
        let result = (|| {
            let recorded = self.cache.voice_recorded(&asset.id);
            if !recorded.is_file() && !self.decode(asset, &recorded, &key, stopped)? {
                return Ok(None);
            }
            let cleaned = self.cache.voice_cleaned(&asset.id, cleanup.engine);
            if !cleaned.is_file()
                && !self.clean(&recorded, &cleaned, cleanup.engine, &key, stopped)?
            {
                return Ok(None);
            }
            let target = self.cache.voice_mix(&asset.id, cleanup);
            mix(&recorded, &cleaned, cleanup.noisy_share(), &target)?;
            self.cache.voice_ready();
            Ok(Some(target))
        })();
        self.done(&key);
        result
    }

    fn recorded(
        &self,
        asset: &MediaAsset,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, VoiceError> {
        let recorded = self.cache.voice_recorded(&asset.id);
        if recorded.is_file() {
            return Ok(Some(recorded));
        }
        let key = Self::gate_key(asset);
        Ok(self
            .decode(asset, &recorded, &key, stopped)?
            .then_some(recorded))
    }

    /// The media's sound, down-mixed to mono at 48 kHz; false without sound.
    fn decode(
        &self,
        asset: &MediaAsset,
        target: &Path,
        key: &str,
        stopped: &dyn Fn() -> bool,
    ) -> Result<bool, VoiceError> {
        let Some(source) = uri_path(&asset.uri).filter(|p| p.is_file()) else {
            log::warn!("voice cleanup: the media of {} is missing", asset.id);
            return Ok(false);
        };
        let mut progress = |p: f32| self.report(key, DECODE_SHARE * p);
        Ok(write_mono(
            &source,
            0,
            None,
            asset.duration_us,
            target,
            &mut progress,
            stopped,
        )?)
    }

    fn clean(
        &self,
        recorded: &Path,
        target: &Path,
        engine: VoiceEngine,
        key: &str,
        stopped: &dyn Fn() -> bool,
    ) -> Result<bool, VoiceError> {
        let part = with_suffix(target, ".part");
        let mut reader = WavReader::open(recorded)?;
        let frames = reader.frames();
        let mut sink = WavSink {
            writer: WavWriter::create(&part, SAMPLE_RATE)?,
            error: None,
        };
        let started = Instant::now();
        let mut progress = |done: f32| self.report(key, DECODE_SHARE + (1.0 - DECODE_SHARE) * done);
        let engine_error = |e: &dyn std::fmt::Display| VoiceError::Engine(e.to_string());
        match engine {
            VoiceEngine::DeepFilterNet => {
                let model =
                    OnnxDeepFilterModel::installed(&self.models, ModelOptions::new(DEFAULT_DEVICE))
                        .ok_or_else(|| {
                            VoiceError::Engine("DeepFilterNet 3 is not installed".into())
                        })?
                        .map_err(|e| engine_error(&e))?;
                clipra_audio::DeepFilterNet::new(model)
                    .process(&mut reader, frames, &mut sink, &mut progress, stopped)
                    .map_err(|e| engine_error(&e))?;
            }
            VoiceEngine::RnNoise => {
                let mut rnnoise = RnNoise::new().map_err(|e| engine_error(&e))?;
                let Ok(()) =
                    rnnoise.process(&mut reader, frames, &mut sink, &mut progress, stopped);
            }
        }
        if let Some(e) = sink.error {
            std::fs::remove_file(&part).ok();
            return Err(e.into());
        }
        sink.writer.finish()?;
        log::info!(
            "{} cleaned {:.1} s of sound in {:.1} s",
            engine_name(engine),
            frames as f64 / f64::from(SAMPLE_RATE),
            started.elapsed().as_secs_f64()
        );
        if stopped() {
            std::fs::remove_file(&part).ok();
            return Ok(false);
        }
        std::fs::rename(&part, target)?;
        Ok(true)
    }

    /// Noise reduction (#38): learns the sound's noise floor in one pass, then gates it in a
    /// second, at `strength`.
    fn gate(
        &self,
        source: &Path,
        target: &Path,
        strength: f32,
        key: &str,
        stopped: &dyn Fn() -> bool,
    ) -> Result<bool, VoiceError> {
        let mut profile = NoiseProfile::default();
        let mut block = vec![0f32; BLOCK];
        let mut reader = WavReader::open(source)?;
        while !stopped() {
            let Some(n) = reader.read(&mut block) else {
                break;
            };
            profile.add(&block[..n]);
        }
        let part = with_suffix(target, ".part");
        let mut reader = WavReader::open(source)?;
        let total = reader.frames().max(1);
        let mut sink = WavSink {
            writer: WavWriter::create(&part, SAMPLE_RATE)?,
            error: None,
        };
        let mut gate = SpectralGate::new(&profile.floor(), strength);
        let mut done = 0u64;
        while !stopped() {
            let Some(n) = reader.read(&mut block) else {
                break;
            };
            gate.process(&block[..n], |out| {
                clipra_audio::SampleSink::write(&mut sink, out)
            });
            done += n as u64;
            self.report(key, done as f32 / total as f32);
        }
        gate.finish(|out| clipra_audio::SampleSink::write(&mut sink, out));
        if let Some(e) = sink.error {
            std::fs::remove_file(&part).ok();
            return Err(e.into());
        }
        sink.writer.finish()?;
        if stopped() {
            std::fs::remove_file(&part).ok();
            return Ok(false);
        }
        std::fs::rename(&part, target)?;
        Ok(true)
    }

    fn report(&self, key: &str, done: f32) {
        self.state
            .lock()
            .unwrap()
            .running
            .insert(key.to_string(), done);
    }

    fn done(&self, key: &str) {
        self.state.lock().unwrap().running.remove(key);
    }
}

/// The cleaned sound with `noisy_share` of the recorded one mixed back in.
fn mix(recorded: &Path, cleaned: &Path, noisy_share: f32, target: &Path) -> Result<(), VoiceError> {
    let part = with_suffix(target, ".part");
    let mut noisy = WavReader::open(recorded)?;
    let mut clean = WavReader::open(cleaned)?;
    let mut out = WavWriter::create(&part, SAMPLE_RATE)?;
    let mut a = vec![0f32; BLOCK];
    let mut b = vec![0f32; BLOCK];
    while let Some(n) = noisy.read(&mut a) {
        let mut got = 0;
        while got < n {
            match clean.read(&mut b[got..n]) {
                Some(m) if m > 0 => got += m,
                _ => break,
            }
        }
        for i in 0..n {
            let c = if i < got { b[i] } else { 0.0 };
            a[i] = c * (1.0 - noisy_share) + a[i] * noisy_share;
        }
        out.write_samples(&a[..n])?;
    }
    out.finish()?;
    std::fs::rename(&part, target)?;
    Ok(())
}
