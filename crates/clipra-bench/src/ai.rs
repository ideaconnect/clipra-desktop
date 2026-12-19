//! The AI features the budgets name: Auto captions (Whisper base on whisper.cpp), AI voice
//! cleanup (DeepFilterNet 3 on ONNX Runtime) and Cutout's person masks (the selfie segmenter on
//! ONNX Runtime), each on its default device (ADR 0005).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clipra_audio::{DeepFilterNet, VoiceDenoiser};
use clipra_engine::cache::MediaCache;
use clipra_engine::cutouts::Cutouts;
use clipra_engine::render::CutoutMasks;
use clipra_engine::transcribe::{TranscribeRequest, transcribe};
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, StreamKind};
use clipra_ml::deep_filter_net::{self, FILES, OnnxDeepFilterModel};
use clipra_ml::onnx::{ModelOptions, OnnxRuntime};
use clipra_ml::whisper::{self, AUTO, Whisper};
use clipra_ml::{ModelCatalog, ModelStore, vision};
use clipra_model::{Clip, ClipType, Layer, MediaRef, Project};

use crate::media;

/// One Auto captions run over the speech clip with Whisper base, as the app runs it (model
/// loaded, sound decoded and transcribed, language detected): how long it took, and where it
/// ran.
pub fn captions(models: &Path, media_dir: &Path, cache: &MediaCache) -> Result<(Duration, String)> {
    if !Whisper::is_available() {
        bail!("this build has no whisper.cpp (CLIPRA_NO_WHISPER)");
    }
    let store = ModelStore::new(models);
    let model = &ModelCatalog::get().whisper_base;
    let name = model
        .download
        .as_ref()
        .context("Whisper base has no download")?
        .installed_name();
    let file = store.file(model, name).with_context(|| {
        format!(
            "Whisper base is not in {} (models/whisper-base)",
            models.display()
        )
    })?;
    let speech = media::file(media_dir, media::SPEECH)?;
    let asset = media::asset(&speech)?;
    let mut clip = Clip::new("speech", ClipType::Audio, 0, asset.duration_us);
    clip.source = Some(MediaRef::new(asset.id.clone(), 0, asset.duration_us));
    let mut project = Project::new("bench-captions", "Bench captions");
    project.media = vec![asset];
    project.layers = vec![Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new("L1")
    }];
    let request = TranscribeRequest {
        clip_ids: vec!["speech".into()],
        model_id: model.id.clone(),
        model_path: file,
        language: AUTO.into(),
        translate: false,
        use_gpu: true,
    };
    let started = Instant::now();
    let transcripts = transcribe(
        &project,
        &request,
        cache,
        &mut |_| {},
        &AtomicBool::new(false),
    )?;
    let elapsed = started.elapsed();
    let words: usize = transcripts.iter().map(|t| t.words.len()).sum();
    if words < 50 {
        bail!("Whisper base heard only {words} words of the speech clip");
    }
    let place = whisper::gpu_devices()
        .first()
        .cloned()
        .unwrap_or_else(|| "the CPU".into());
    Ok((elapsed, place))
}

/// The speech clip as 48 kHz mono, the voice cleanup's input.
fn speech_48k(path: &Path) -> Result<Vec<f32>, MediaError> {
    let mut demuxer = Demuxer::open(path)?;
    let stream = demuxer
        .best_stream(StreamKind::Audio)
        .ok_or_else(|| MediaError::Unsupported("no sound".into()))?;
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

/// One AI voice cleanup of the speech clip with DeepFilterNet 3 on its default device: the
/// network opened and the whole clip cleaned. How long it took, the length of the sound, and
/// where it ran.
pub fn voice_cleanup(models: &Path, media_dir: &Path) -> Result<(Duration, Duration, String)> {
    OnnxRuntime::get().map_err(|e| anyhow::anyhow!("ONNX Runtime: {e}"))?;
    let store = ModelStore::new(models);
    let model = &ModelCatalog::get().deep_filter_net;
    let folder = store
        .file(model, FILES[0])
        .and_then(|f| f.parent().map(Path::to_path_buf))
        .with_context(|| {
            format!(
                "DeepFilterNet 3 is not in {} (models/deepfilternet3)",
                models.display()
            )
        })?;
    let speech = speech_48k(&media::file(media_dir, media::SPEECH)?)?;
    let length = Duration::from_secs_f64(speech.len() as f64 / 48_000.0);
    let started = Instant::now();
    let model =
        OnnxDeepFilterModel::open(&folder, ModelOptions::new(deep_filter_net::DEFAULT_DEVICE))
            .map_err(|e| anyhow::anyhow!("open DeepFilterNet 3: {e}"))?;
    let place = format!("{:?}", model.device());
    let mut denoiser = DeepFilterNet::new(model);
    let mut at = 0;
    let mut cleaned = 0usize;
    denoiser
        .process(
            &mut |b: &mut [f32]| {
                if at >= speech.len() {
                    return None;
                }
                let n = b.len().min(speech.len() - at);
                b[..n].copy_from_slice(&speech[at..at + n]);
                at += n;
                Some(n)
            },
            speech.len() as u64,
            &mut |s: &[f32]| cleaned += s.len(),
            &mut |_| {},
            &|| false,
        )
        .map_err(|e| anyhow::anyhow!("clean: {e}"))?;
    let elapsed = started.elapsed();
    if cleaned != speech.len() {
        bail!("cleaned {cleaned} of {} samples", speech.len());
    }
    Ok((elapsed, length, place))
}

/// Makes the person masks of `path` into `cache` as the Cutout job does: how long it took and
/// how many frames that was.
pub fn cutout_masks(cache: &MediaCache, path: &Path) -> Result<(Duration, u64)> {
    OnnxRuntime::get().map_err(|e| anyhow::anyhow!("ONNX Runtime: {e}"))?;
    let asset = media::asset(path)?;
    std::fs::remove_file(cache.cutout(&asset.id)).ok();
    let cutouts = Cutouts::new(cache.clone(), ModelOptions::new(vision::DEFAULT_DEVICE));
    let started = Instant::now();
    if !cutouts
        .prepare(&asset, path, &|| false)
        .map_err(|e| anyhow::anyhow!("person masks: {e}"))?
    {
        bail!("the person masks of {} were not made", path.display());
    }
    let elapsed = started.elapsed();
    let frames = cutouts
        .masks(&asset.id)
        .map_or(0, |m| CutoutMasks::frames(&m) as u64);
    Ok((elapsed, frames))
}
