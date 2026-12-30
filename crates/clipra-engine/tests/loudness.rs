//! Loudness normalization (#37), ported from the mobile `LoudnessTest`: clips measured on the
//! machine and exported at a target come out within 1 LU of it, with peaks held near the
//! -1 dBTP ceiling; a voice cleaned up after it was measured still reaches the target, as the
//! export measures what it plays.
//!
//! Each check measures the sound the export's mixer makes (on the CPU, always), and, where there
//! is a GPU and an H.264 encoder, the exported file itself (`CLIPRA_ALLOW_SOFTWARE_GPU=1` lets
//! lavapipe do). The cleaned-up voice needs DeepFilterNet 3 (ONNX Runtime and the model in the
//! dev cache; `CLIPRA_FETCH_MODELS=1` downloads it) and skips without it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_audio::LoudnessMeter;
use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::cache::MediaCache;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::import::file_uri;
use clipra_engine::render::ProjectRender;
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::sound_analysis::{SoundAnalyzer, loudness};
use clipra_engine::sound_prep;
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_engine::wav::WavWriter;
use clipra_engine::{FrameImporter, TimelineCompositor};
use clipra_gpu::SharedDevice;
use clipra_media::{
    AudioDecoder, CHANNELS, Demuxer, HwDevice, MediaError, SAMPLE_RATE, StreamKind,
};
use clipra_ml::onnx::dev_caches;
use clipra_ml::{ModelCatalog, ModelDownloader, ModelStore, OnnxRuntime};
use clipra_model::export::VideoCodec;
use clipra_model::{
    AudioSettings, Clip, ClipType, Layer, LoudnessTargets, MediaAsset, MediaKind, MediaRef,
    Project, VoiceCleanup, VoiceEngine,
};

/// The voice's share in [`windy_voice`]: 6 dB under its wind.
const WINDY_SPEECH: f32 = 0.5;

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(name)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clipra-loudness-{name}-{}-{}",
        std::process::id(),
        clipra_engine::library::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The integrated loudness and true peak of what the export's mixer makes of `timeline`.
fn mixed_loudness(timeline: &Arc<RenderTimeline>) -> (f64, f64) {
    let mut mixer = PreviewMixer::for_export(timeline.clone(), 0);
    let mut meter = LoudnessMeter::new(SAMPLE_RATE, CHANNELS);
    let total = (timeline.duration_us * SAMPLE_RATE as i64 / 1_000_000) as usize;
    let mut done = 0;
    while done < total {
        let n = (total - done).min(4_800);
        let pcm: Vec<i16> = mixer
            .mix(n)
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .collect();
        meter.add(&pcm);
        done += n;
    }
    (
        meter.integrated_lufs().expect("a loudness"),
        meter.true_peak_db(),
    )
}

/// The GPU, its video decoder when it has one, and the frame importer on it.
type Gpu = (Arc<SharedDevice>, Option<Arc<HwDevice>>, Arc<FrameImporter>);

/// The GPU to export on, or `None` (with a message).
fn gpu() -> Option<Gpu> {
    match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(gpu) => {
            let gpu = Arc::new(gpu);
            let hw = HwDevice::vulkan(gpu.clone()).ok().map(Arc::new);
            let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
            Some((gpu, hw, importer))
        }
        Err(e) => {
            println!("no GPU to export on, the mix is checked alone: {e}");
            None
        }
    }
}

/// Exports `timeline` and gives the export's loudness and true peak over `duration_us`; `None`
/// without a GPU or an H.264 encoder.
fn exported_loudness(timeline: &Arc<RenderTimeline>, name: &str) -> Option<(f32, f32)> {
    let (gpu, hw, importer) = gpu()?;
    let dir = scratch(name);
    let out = dir.join(format!("{name}.mp4"));
    let request = ExportRequest {
        timeline: timeline.clone(),
        codec: VideoCodec::H264,
        bitrate: 1_000_000,
        fps: timeline.frame_rate,
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    let result = export(
        &gpu,
        hw.as_ref(),
        &importer,
        &mut TimelineCompositor::new(1920),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    );
    match result {
        Ok(_) => {}
        Err(ExportError::Media(e)) => {
            println!("no H.264 encoder here, the mix is checked alone: {e}");
            std::fs::remove_dir_all(dir).ok();
            return None;
        }
        Err(e) => panic!("{e}"),
    }
    let measured = loudness(&out, 0, timeline.duration_us).unwrap();
    // The export keeps the sound's two channels.
    let demuxer = Demuxer::open(&out).unwrap();
    assert!(demuxer.best_stream(StreamKind::Audio).is_some());
    std::fs::remove_dir_all(dir).ok();
    measured
}

/// A timeline of `file`'s first `duration_us` with `audio`.
fn timeline_of(file: &Path, duration_us: i64, audio: AudioSettings) -> Arc<RenderTimeline> {
    let clip = RenderClip {
        audio,
        ..RenderClip::new("sound", 0, duration_us, RenderSource::audio(file, 0))
    };
    Arc::new(RenderTimeline {
        width: 320,
        height: 240,
        frame_rate: 30,
        duration_us,
        background: 0xFF000000,
        blurred_fill: false,
        layers: vec![RenderLayer::new(vec![clip])],
    })
}

/// Normalizes `file` to `target`, exports it, checks the loudness and returns the true peak.
fn check(file: &Path, duration_us: i64, target: i32) -> f64 {
    let (lufs, peak) = loudness(file, 0, duration_us).unwrap().unwrap();
    let audio = AudioSettings {
        loudness_target: Some(target),
        measured_lufs: Some(lufs),
        true_peak_db: Some(peak),
        ..AudioSettings::default()
    };
    let timeline = timeline_of(file, duration_us, audio);
    let (mixed, mixed_peak) = mixed_loudness(&timeline);
    let name = file.file_stem().unwrap().to_string_lossy();
    println!(
        "{name} at {target}: measured {lufs:.2} LUFS, peak {peak:.2}; mix {mixed:.2} LUFS, peak \
         {mixed_peak:.2}"
    );
    assert!(
        (mixed - f64::from(target)).abs() <= 1.0,
        "{name}: the mix is {mixed} LUFS for {target}"
    );
    if let Some((exported, exported_peak)) =
        exported_loudness(&timeline, &format!("{name}{target}"))
    {
        println!("{name} at {target}: export {exported:.2} LUFS, peak {exported_peak:.2}");
        assert!(
            (f64::from(exported) - f64::from(target)).abs() <= 1.0,
            "{name}: the export is {exported} LUFS for {target}"
        );
        return f64::from(exported_peak);
    }
    mixed_peak
}

#[test]
fn a_quiet_tone_reaches_each_target() {
    let tone = golden("loudness/tone.m4a");
    for target in [LoudnessTargets::SOCIAL, LoudnessTargets::BROADCAST] {
        check(&tone, 3_000_000, target);
    }
}

#[test]
fn speech_with_loud_peaks_reaches_the_target_under_the_ceiling() {
    let speech = golden("loudness/speechy.m4a");
    let peak = check(&speech, 12_000_000, LoudnessTargets::SOCIAL);
    // AAC encoding may overshoot the limiter's ceiling a little.
    assert!(peak < 0.0, "peak {peak} dBTP");
}

/// The first channel of a sound file, decoded at 48 kHz.
fn decode(path: &Path) -> Vec<f32> {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
    let mut decoder = AudioDecoder::new(&demuxer, stream).unwrap();
    let mut out = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p)).unwrap(),
                Some(_) => continue,
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(chunk)) => out.extend(chunk.samples.iter().step_by(CHANNELS)),
            Ok(None) => {}
            Err(MediaError::Eof) => return out,
            Err(e) => panic!("{e}"),
        }
    }
}

/// The voice cleanup test's voice 6 dB under its wind: `wind.flac` is `speech.flac` plus the
/// wind, so the wind is their difference, and the voice is turned down by half.
fn windy_voice(dir: &Path) -> PathBuf {
    let speech = decode(&golden("voice/speech.flac"));
    let wind = decode(&golden("voice/wind.flac"));
    let mixed: Vec<f32> = speech
        .iter()
        .zip(&wind)
        .map(|(s, w)| WINDY_SPEECH * s + (w - s))
        .collect();
    let file = dir.join("windy-voice.wav");
    let mut writer = WavWriter::create(&file, SAMPLE_RATE).unwrap();
    writer.write_samples(&mixed).unwrap();
    writer.finish().unwrap();
    file
}

/// The model store with DeepFilterNet 3 in the dev cache; `None` (with a message) when it or
/// the runtime is not there.
fn deep_filter_store() -> Option<ModelStore> {
    if let Err(e) = OnnxRuntime::get() {
        println!("Skipped: {e}");
        return None;
    }
    let store = ModelStore::new(dev_caches().into_iter().next()?.join("models"));
    let model = &ModelCatalog::get().deep_filter_net;
    let fetch = std::env::var("CLIPRA_FETCH_MODELS").is_ok_and(|v| !v.is_empty() && v != "0");
    if !store.is_installed(model) && fetch {
        ModelDownloader::new(&store)
            .download(model, &mut |_| {}, &|| false)
            .expect("download DeepFilterNet 3");
    }
    if !store.is_installed(model) {
        println!("Skipped: DeepFilterNet 3 is not installed; CLIPRA_FETCH_MODELS=1 downloads it");
        return None;
    }
    Some(store)
}

/// A voice in strong wind, cleaned up with DeepFilterNet and normalized from the loudness of its
/// recording, as a clip keeps it when its cleanup finishes after it was measured: the export
/// measures what it plays and still reaches the target (mobile #35). On phone footage the
/// cleanup took up to 23 LU away, and the export missed the target by as much.
#[test]
fn a_cleaned_up_voice_reaches_the_target_from_its_recordings_loudness() {
    let Some(store) = deep_filter_store() else {
        return;
    };
    let dir = scratch("windy");
    let windy = windy_voice(&dir);
    let duration_us = 10_000_000;
    let asset = MediaAsset {
        display_name: "windy-voice.wav".into(),
        duration_us,
        has_audio: true,
        ..MediaAsset::new("loudness-windy", file_uri(&windy), MediaKind::Audio)
    };
    let (recorded, recorded_peak) = loudness(&windy, 0, duration_us).unwrap().unwrap();
    let cleanup = VoiceCleanup {
        engine: VoiceEngine::DeepFilterNet,
        ..VoiceCleanup::default()
    };
    let voice = Clip {
        source: Some(MediaRef::new(&asset.id, 0, duration_us)),
        audio: AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            measured_lufs: Some(recorded),
            true_peak_db: Some(recorded_peak),
            voice_cleanup: Some(cleanup),
            ..AudioSettings::default()
        },
        ..Clip::new("voice", ClipType::Audio, 0, duration_us)
    };
    let project = Project {
        media: vec![asset.clone()],
        layers: vec![Layer {
            clips: vec![Arc::new(voice)],
            ..Layer::new("L1")
        }],
        ..Project::new("loudness-windy", "Windy voice")
    };
    let cache = MediaCache::new(dir.join("cache"));
    let cleaner = VoiceCleaner::new(cache.clone(), store);
    let analyzer = SoundAnalyzer::new(cache.clone());

    let prepared = sound_prep::prepare(&project, &cleaner, &analyzer, &cache, &|| false).unwrap();
    let resolver = DesktopResolver::new(cache.clone(), dir.join("luts"), Purpose::Export);
    let timeline = Arc::new(ProjectRender::timeline_with(
        &prepared, &resolver, 320, 240, 30,
    ));

    let mix = cleaner.mix(&asset, cleanup).expect("the cleaned voice");
    let (cleaned, _) = loudness(&mix, 0, duration_us).unwrap().unwrap();
    let (mixed, mixed_peak) = mixed_loudness(&timeline);
    println!(
        "windy voice: recorded {recorded:.2} LUFS, cleaned {cleaned:.2} LUFS; mix {mixed:.2} \
         LUFS, peak {mixed_peak:.2}"
    );
    // Normalizing from the recording would miss the target by this much.
    let removed = recorded - cleaned;
    assert!(removed > 3.0, "the cleanup took {removed} LU away");
    let target = f64::from(LoudnessTargets::SOCIAL);
    assert!((mixed - target).abs() <= 1.0, "the mix is {mixed} LUFS");
    if let Some((exported, peak)) = exported_loudness(&timeline, "windy") {
        println!("windy voice: export {exported:.2} LUFS, peak {peak:.2}");
        assert!(
            (f64::from(exported) - target).abs() <= 1.0,
            "the export is {exported} LUFS"
        );
        assert!(peak < 0.0, "peak {peak} dBTP");
    }
    std::fs::remove_dir_all(dir).ok();
}
