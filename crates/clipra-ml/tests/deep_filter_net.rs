//! AI voice cleanup (#39) with DeepFilterNet 3 on ONNX Runtime, through `clipra-audio`'s
//! libDF port (`VoiceDenoiser`):
//!
//! - the English golden clip (`tests/media/speech-english-16k.wav`, 42 s of a public domain
//!   LibriVox reading) at 48 kHz with seeded noise (pink rumble, 50 Hz hum and hiss) at 0 dB SNR
//!   comes out cleaner, as long as it went in and in sync with it;
//! - mobile's wind and traffic test set (`tests/golden/voice/`, the mobile
//!   `VoiceCleanupTest.deepFilterNetClearlyImprovesWindAndTraffic`): SI-SDR against the clean
//!   speech rises by more than 6 dB;
//! - the GPU (WebGPU) and the CPU give the same sound, and how long each takes for 10 s.
//!
//! The model lives in the dev cache in the `ModelStore` layout (`$CLIPRA_DEV_CACHE`, default
//! `~/.cache/clipra-dev`, then `models/`): with `CLIPRA_FETCH_MODELS=1` the test downloads it
//! there from its official source (8 MB). Without it, or without ONNX Runtime (`cargo xtask
//! onnxruntime`), the tests skip with a message. The numbers go to stdout:
//! `cargo test -p clipra-ml --release --test deep_filter_net -- --nocapture --test-threads=1`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use clipra_audio::{DeepFilterNet, Resampler, SampleSource, VoiceDenoiser};
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, StreamKind};
use clipra_ml::deep_filter_net::{DEFAULT_DEVICE, FILES, OnnxDeepFilterModel};
use clipra_ml::onnx::{Device, ModelOptions, OnnxRuntime, dev_caches};
use clipra_ml::{ModelCatalog, ModelDownloader, ModelStore};

const RATE: u32 = 48_000;

/// One test at a time: the GPU, and the times mean something.
static GPU: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock().unwrap_or_else(|e| e.into_inner())
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The folder with DeepFilterNet 3's files, installing it first if allowed; `None` (with a
/// message) when it or the runtime is not there.
fn model_folder() -> Option<PathBuf> {
    if let Err(e) = OnnxRuntime::get() {
        println!("Skipped: {e}");
        return None;
    }
    let Some(cache) = dev_caches().into_iter().next() else {
        println!("Skipped: no cache folder for the models");
        return None;
    };
    let store = ModelStore::new(cache.join("models"));
    let model = &ModelCatalog::get().deep_filter_net;
    let fetch = std::env::var("CLIPRA_FETCH_MODELS").is_ok_and(|v| !v.is_empty() && v != "0");
    let complete = store.partial_bytes(model) == model.download_bytes();
    if !store.is_installed(model) && (fetch || complete) {
        println!("Installing {} into {}", model.name, store.root().display());
        ModelDownloader::new(&store)
            .download(model, &mut |_| {}, &|| false)
            .expect("download DeepFilterNet 3");
    }
    match store.file(model, FILES[0]) {
        Some(file) => file.parent().map(Path::to_path_buf),
        None => {
            println!(
                "Skipped: DeepFilterNet 3 is not in {}; set CLIPRA_FETCH_MODELS=1 to download it",
                store.root().display()
            );
            None
        }
    }
}

/// The English golden clip, 16 kHz mono, -1 to 1.
fn speech_16k() -> Vec<f32> {
    let wav = std::fs::read(root().join("tests/media/speech-english-16k.wav")).expect("the clip");
    let data = wav
        .windows(4)
        .position(|w| w == b"data")
        .expect("a data chunk");
    let (samples, _) = wav[data + 8..].as_chunks::<2>();
    samples
        .iter()
        .map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0)
        .collect()
}

/// `samples` from a slice, at most 1000 at a time.
fn source(samples: &[f32]) -> impl FnMut(&mut [f32]) -> Option<usize> + '_ {
    let mut position = 0;
    move |buffer: &mut [f32]| {
        if position >= samples.len() {
            return None;
        }
        let n = buffer.len().min(samples.len() - position).min(1_000);
        buffer[..n].copy_from_slice(&samples[position..position + n]);
        position += n;
        Some(n)
    }
}

fn resample(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    let mut resampler = Resampler::new(source(samples), from, to);
    let mut out = Vec::new();
    let mut block = vec![0f32; 4_096];
    while let Some(n) = resampler.read(&mut block) {
        out.extend_from_slice(&block[..n]);
    }
    out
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

/// A seeded pseudo-random generator (xorshift), -1 to 1.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

/// Noise for `len` samples at 48 kHz: pink rumble (Paul Kellet's filter), a 50 Hz hum with its
/// harmonics and some hiss, scaled to the power of `speech` (0 dB SNR).
fn noise_like(speech: &[f32]) -> Vec<f32> {
    let mut white = Noise(0x2545_f491_4f6c_dd1d);
    let mut b = [0f32; 7];
    let raw: Vec<f32> = (0..speech.len())
        .map(|i| {
            let w = white.next();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.153_852;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let pink = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
            b[6] = w * 0.115926;
            let t = i as f32 / RATE as f32;
            let hum: f32 = (1..=4)
                .map(|h| (2.0 * std::f32::consts::PI * 50.0 * h as f32 * t).sin() / h as f32)
                .sum();
            0.15 * pink + 0.3 * hum + 0.2 * white.next()
        })
        .collect();
    let power = |s: &[f32]| s.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>();
    let gain = (power(speech) / power(&raw)).sqrt() as f32;
    raw.iter().map(|v| v * gain).collect()
}

/// Cleans `input` and gives the output and the seconds it took.
fn clean(
    denoiser: &mut impl VoiceDenoiser<Error = impl std::fmt::Debug>,
    input: &[f32],
) -> (Vec<f32>, f64) {
    let mut out = Vec::with_capacity(input.len());
    let started = Instant::now();
    denoiser
        .process(
            &mut source(input),
            input.len() as u64,
            &mut |samples: &[f32]| out.extend_from_slice(samples),
            &mut |_| {},
            &|| false,
        )
        .expect("clean the sound");
    (out, started.elapsed().as_secs_f64())
}

/// Scale-invariant signal-to-distortion ratio of `estimate` against `reference`, in dB (the
/// mobile test's `siSdr`).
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

/// The plain signal-to-noise ratio of `estimate` against `reference`, in dB.
fn snr(estimate: &[f32], reference: &[f32]) -> f64 {
    let mut signal = 0.0;
    let mut noise = 0.0;
    for (&e, &r) in estimate.iter().zip(reference) {
        signal += f64::from(r) * f64::from(r);
        noise += (f64::from(e) - f64::from(r)).powi(2);
    }
    10.0 * (signal / noise).log10()
}

/// The lag (in samples, -`reach` to `reach`) at which `a` best matches `b`, over one second
/// from `from`.
fn best_lag(a: &[f32], b: &[f32], from: usize, reach: i64) -> i64 {
    let window = RATE as usize;
    (-reach..=reach)
        .max_by(|&x, &y| {
            let score = |lag: i64| {
                (from..from + window)
                    .map(|i| {
                        let j = (i as i64 + lag) as usize;
                        f64::from(a[j]) * f64::from(b[i])
                    })
                    .sum::<f64>()
            };
            score(x).total_cmp(&score(y))
        })
        .unwrap()
}

#[test]
fn deep_filter_net_cleans_noisy_speech_and_keeps_its_length_and_sync() {
    let _gpu = one_at_a_time();
    let Some(folder) = model_folder() else {
        return;
    };
    let speech = resample(&speech_16k(), 16_000, RATE);
    let noise = noise_like(&speech);
    let noisy: Vec<f32> = speech.iter().zip(&noise).map(|(s, n)| s + n).collect();
    let model = OnnxDeepFilterModel::open(&folder, ModelOptions::new(DEFAULT_DEVICE)).unwrap();
    let device = model.device();
    let mut denoiser = DeepFilterNet::new(model);
    let (out, seconds) = clean(&mut denoiser, &noisy);

    assert_eq!(noisy.len(), out.len(), "as long as it went in");
    let (before, after) = (snr(&noisy, &speech), snr(&out, &speech));
    let (si_before, si_after) = (si_sdr(&noisy, &speech), si_sdr(&out, &speech));
    println!(
        "DeepFilterNet ({}) on {:.1} s at 0 dB: SNR {before:.1} -> {after:.1} dB, SI-SDR \
         {si_before:.1} -> {si_after:.1} dB, {seconds:.2} s",
        device.name(),
        speech.len() as f64 / f64::from(RATE)
    );
    assert!(after - before > 6.0, "SNR rose by {:.1} dB", after - before);
    assert!(
        si_after - si_before > 6.0,
        "SI-SDR rose by {:.1} dB",
        si_after - si_before
    );
    // In sync with the speech at the start, the middle and the end: within a sample (the
    // network's own phase), where a stage out of step would be a hop (480 samples) off.
    for from in [
        5 * RATE as usize,
        speech.len() / 2,
        speech.len() - 3 * RATE as usize,
    ] {
        let lag = best_lag(&out, &speech, from, 1_000);
        assert!(lag.abs() <= 1, "{lag} samples off at {from}");
    }
}

#[test]
fn deep_filter_net_clearly_improves_wind_and_traffic() {
    let _gpu = one_at_a_time();
    let Some(folder) = model_folder() else {
        return;
    };
    let voice = root().join("tests/golden/voice");
    let clean_speech = decode(&voice.join("speech.flac")).unwrap();
    let mut model = DeepFilterNet::new(
        OnnxDeepFilterModel::open(&folder, ModelOptions::new(DEFAULT_DEVICE)).unwrap(),
    );
    for noise in ["wind.flac", "traffic.flac"] {
        let noisy = decode(&voice.join(noise)).unwrap();
        let (out, seconds) = clean(&mut model, &noisy);
        assert_eq!(noisy.len(), out.len());
        let before = si_sdr(&noisy, &clean_speech);
        let after = si_sdr(&out, &clean_speech);
        println!(
            "DeepFilterNet {noise}: {before:.1} -> {after:.1} dB SI-SDR, {seconds:.2} s for 10 s"
        );
        assert!(
            after - before > 6.0,
            "{noise} improved by {} dB",
            after - before
        );
    }
}

/// GPU (WebGPU) against CPU on the 10 s wind clip: the same sound, and the time of each (the
/// numbers ADR 0005 records). Each runs once to warm up, then three times.
#[test]
fn the_gpu_and_the_cpu_give_the_same_sound() {
    let _gpu = one_at_a_time();
    let Some(folder) = model_folder() else {
        return;
    };
    let noisy = decode(&root().join("tests/golden/voice/wind.flac")).unwrap();
    let mut outputs = Vec::new();
    for device in [Device::Gpu, Device::Cpu] {
        let model = OnnxDeepFilterModel::open(&folder, ModelOptions::new(device)).unwrap();
        let ran = model.device();
        let mut denoiser = DeepFilterNet::new(model);
        let (out, warm_up) = clean(&mut denoiser, &noisy);
        let times: Vec<f64> = (0..3).map(|_| clean(&mut denoiser, &noisy).1).collect();
        let best = times.iter().copied().fold(f64::MAX, f64::min);
        println!(
            "DeepFilterNet on the {}: {warm_up:.3} s the first time, then {:?} s (best {best:.3} s) for 10 s",
            ran.name(),
            times
                .iter()
                .map(|t| (t * 1000.0).round() / 1000.0)
                .collect::<Vec<_>>()
        );
        outputs.push((ran, out));
    }
    let (gpu, cpu) = (&outputs[0], &outputs[1]);
    if gpu.0 == Device::Gpu {
        let worst = gpu
            .1
            .iter()
            .zip(&cpu.1)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        let agreement = si_sdr(&gpu.1, &cpu.1);
        println!("GPU against CPU: largest difference {worst:.2e}, {agreement:.1} dB SI-SDR");
        assert!(
            agreement > 40.0,
            "the GPU's sound is the CPU's ({agreement:.1} dB)"
        );
    } else {
        println!("No GPU path here; only the CPU ran");
    }
}
