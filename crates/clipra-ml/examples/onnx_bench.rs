//! GPU (WebGPU) against CPU for every ONNX model, the numbers ADR 0005 records:
//! `cargo run --release -p clipra-ml --example onnx_bench`.
//!
//! DeepFilterNet 3 cleans mobile's 10 s wind clip (`tests/golden/voice/wind.flac`, from the dev
//! cache's model store); the vision models run on MediaPipe's test portrait squeezed to their
//! input (or a grey picture without it). Each is warmed up once, then the best of several runs
//! is shown, with the CPU at 1 to 16 threads.

use std::path::{Path, PathBuf};
use std::time::Instant;

use clipra_audio::{DeepFilterNet, VoiceDenoiser};
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, StreamKind};
use clipra_ml::deep_filter_net::{FILES, OnnxDeepFilterModel};
use clipra_ml::onnx::{Device, ModelOptions, OnnxRuntime, dev_caches};
use clipra_ml::vision::{FaceDetector, Picture, Range, SelfieSegmenter, resize};
use clipra_ml::{ModelCatalog, ModelStore};

const THREADS: [usize; 5] = [1, 2, 4, 8, 16];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn decode(path: &Path) -> Result<Vec<f32>, MediaError> {
    let mut demuxer = Demuxer::open(path)?;
    let stream = demuxer.best_stream(StreamKind::Audio).expect("sound");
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

/// The best of `runs` timings of `work` in milliseconds, after one run to warm up.
fn best(runs: usize, mut work: impl FnMut()) -> f64 {
    work();
    (0..runs)
        .map(|_| {
            let started = Instant::now();
            work();
            started.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::MAX, f64::min)
}

fn options() -> Vec<(String, ModelOptions)> {
    let mut all = vec![("GPU".to_owned(), ModelOptions::new(Device::Gpu))];
    for threads in THREADS {
        all.push((
            format!("CPU x{threads}"),
            ModelOptions::new(Device::Cpu).with_threads(threads),
        ));
    }
    all
}

fn deep_filter_net() {
    let Some(store) = dev_caches()
        .into_iter()
        .next()
        .map(|c| ModelStore::new(c.join("models")))
    else {
        return;
    };
    let model = &ModelCatalog::get().deep_filter_net;
    let Some(folder) = store
        .file(model, FILES[0])
        .and_then(|f| f.parent().map(Path::to_path_buf))
    else {
        println!("DeepFilterNet 3 is not in the dev cache; see tests/deep_filter_net.rs");
        return;
    };
    let noisy = decode(&root().join("tests/golden/voice/wind.flac")).expect("the wind clip");
    println!("DeepFilterNet 3, 10 s of 48 kHz speech (budget: under 1000 ms):");
    for (name, options) in options() {
        let mut denoiser =
            DeepFilterNet::new(OnnxDeepFilterModel::open(&folder, options).expect("open"));
        let ms = best(5, || {
            let mut at = 0;
            denoiser
                .process(
                    &mut |b: &mut [f32]| {
                        if at >= noisy.len() {
                            return None;
                        }
                        let n = b.len().min(noisy.len() - at);
                        b[..n].copy_from_slice(&noisy[at..at + n]);
                        at += n;
                        Some(n)
                    },
                    noisy.len() as u64,
                    &mut |_: &[f32]| {},
                    &mut |_| {},
                    &|| false,
                )
                .expect("clean");
        });
        println!("  {name:>7}: {ms:7.1} ms");
    }
}

fn vision() {
    let portrait = dev_caches()
        .into_iter()
        .map(|c| c.join("mediapipe/portrait.jpg"))
        .find(|p| p.is_file())
        .and_then(|p| image::open(p).ok())
        .map(|i| i.to_rgba8());
    let (width, height, rgba) = match &portrait {
        Some(image) => (
            image.width() as usize,
            image.height() as usize,
            image.as_raw().clone(),
        ),
        None => (512, 512, vec![128; 512 * 512 * 4]),
    };
    let picture = Picture::new(width, height, &rgba);
    let side = SelfieSegmenter::SIZE;
    let square = resize(&picture, side, side);
    println!("Selfie segmenter, one 256 x 256 frame:");
    for (name, options) in options() {
        let mut segmenter = SelfieSegmenter::new(options).expect("open");
        let mut out = vec![0f32; side * side];
        let ms = best(50, || {
            segmenter.segment(&square, &mut out).expect("segment")
        });
        println!("  {name:>7}: {ms:7.2} ms");
    }
    for range in [Range::Short, Range::Full] {
        println!("BlazeFace {range:?} range, one {width} x {height} picture:");
        for (name, options) in options() {
            let mut detector = FaceDetector::new(range, options).expect("open");
            let ms = best(50, || {
                detector.detect(&picture).expect("detect");
            });
            println!("  {name:>7}: {ms:7.2} ms");
        }
    }
}

fn main() {
    let runtime = OnnxRuntime::get().expect("ONNX Runtime (cargo xtask onnxruntime)");
    println!("ONNX Runtime from {}", runtime.library().display());
    deep_filter_net();
    vision();
}
