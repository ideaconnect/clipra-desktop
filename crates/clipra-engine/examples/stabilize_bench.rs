//! Stabilization's analysis (#54), GPU against CPU (ADR 0005: GPU first, measured): the whole
//! analysis of a clip on each path, the decoding alone, and the motion estimation alone on the
//! grey pictures. Without files, makes shaky clips first: 1080p H.264 of 10 s, clean and with
//! sensor noise, and 4K HEVC of 5 s with noise.
//!
//! `cargo run --release -p clipra-engine --example stabilize_bench -- [<file>...] [--runs N]`

#[path = "../tests/shaky/mod.rs"]
mod shaky;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use clipra_engine::motion::{Gray, MotionEstimator};
use clipra_engine::motion_gpu::{BATCH, GpuMotionEstimator};
use clipra_engine::stabilize::{Device, analyse, analysis_size};
use clipra_engine::{FrameImporter, upload_frame};
use clipra_gpu::SharedDevice;
use clipra_media::{
    Demuxer, Frame, HwDevice, MediaError, StreamKind, VideoCodecKind, VideoDecoder, to_rgba,
};

/// Every frame of `path`, decoded on `hw` (or in software), handed to `each`.
fn decode(path: &Path, hw: Option<&HwDevice>, mut each: impl FnMut(Frame)) -> usize {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, hw).unwrap();
    let (mut eof, mut count) = (false, 0);
    loop {
        match decoder.receive() {
            Ok(Some(frame)) => {
                count += 1;
                each(frame);
                continue;
            }
            Ok(None) if eof => return count,
            Ok(None) => {}
            Err(MediaError::Eof) => return count,
            Err(e) => panic!("{e}"),
        }
        match demuxer.read().unwrap() {
            Some(p) if p.stream_index() == stream => decoder.send(Some(&p)).unwrap(),
            Some(_) => {}
            None => {
                decoder.send(None).unwrap();
                eof = true;
            }
        }
    }
}

/// The CPU time of the whole process so far, in seconds, where the system tells it (Linux).
fn cpu_seconds() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<&str> = stat.get(stat.rfind(')')? + 2..)?.split(' ').collect();
    // utime and stime, fields 14 and 15, in ticks of 1/100 s.
    let ticks = fields.get(11)?.parse::<f64>().ok()? + fields.get(12)?.parse::<f64>().ok()?;
    Some(ticks / 100.0)
}

/// The best of `runs` timings of `work`, in seconds.
fn best(runs: usize, mut work: impl FnMut()) -> f64 {
    (0..runs)
        .map(|_| {
            let started = Instant::now();
            work();
            started.elapsed().as_secs_f64()
        })
        .fold(f64::INFINITY, f64::min)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runs = args
        .iter()
        .position(|a| a == "--runs")
        .and_then(|i| args.get(i + 1))
        .and_then(|n| n.parse().ok())
        .unwrap_or(3);
    clipra_media::init_logging(false);
    let gpu =
        Arc::new(SharedDevice::create(SharedDevice::software_allowed_by_env()).expect("a GPU"));
    let hw = HwDevice::vulkan(gpu.clone()).ok();
    println!(
        "GPU: {} ({}), video: {:?}",
        gpu.caps.adapter_name,
        gpu.caps.driver_info,
        gpu.caps.video.names()
    );
    let mut files: Vec<PathBuf> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && (*i == 0 || args[i - 1] != "--runs"))
        .map(|(_, a)| PathBuf::from(a))
        .collect();
    if files.is_empty() {
        let clips = [
            ("1080p-h264", (1920, 1080), VideoCodecKind::H264, 0.0, 10),
            (
                "1080p-h264-noise",
                (1920, 1080),
                VideoCodecKind::H264,
                6.0,
                10,
            ),
            ("4k-hevc-noise", (3840, 2160), VideoCodecKind::Hevc, 6.0, 5),
        ];
        for (name, size, codec, noise, seconds) in clips {
            let path = std::env::temp_dir().join(format!("clipra-stabilize-bench-{name}.mp4"));
            if !path.exists() {
                let started = Instant::now();
                let encoder = shaky::write_clip_with(
                    &gpu,
                    hw.as_ref(),
                    &shaky::shaken_photo_for(seconds),
                    size,
                    codec,
                    noise,
                    &path,
                );
                println!(
                    "made {} with {encoder} in {:.1} s",
                    path.display(),
                    started.elapsed().as_secs_f64()
                );
            }
            files.push(path);
        }
    }
    for path in files {
        bench(&gpu, hw.as_ref(), &path, runs);
    }
}

fn bench(gpu: &Arc<SharedDevice>, hw: Option<&HwDevice>, path: &Path, runs: usize) {
    println!();
    let demuxer = Demuxer::open(path).unwrap();
    let info = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    let (aw, ah) = analysis_size(info.width as usize, info.height as usize);
    println!(
        "{}: {} {}x{}, analysed at {aw}x{ah}, best of {runs}",
        path.display(),
        info.codec,
        info.width,
        info.height
    );

    // Decoding alone.
    let importer = FrameImporter::new(gpu.clone()).unwrap();
    let mut frames = 0;
    let hw_decode = best(runs, || {
        frames = decode(path, hw, |f| {
            if f.is_vulkan() {
                drop(importer.import(f).unwrap());
            }
        })
    });
    let sw_decode = best(runs, || {
        decode(path, None, drop);
    });
    let per = |s: f64| s * 1000.0 / frames as f64;
    println!("{frames} frames");
    println!(
        "decode, GPU (Vulkan Video, imported):    {:6.3} s  {:5.2} ms/frame",
        hw_decode,
        per(hw_decode)
    );
    println!(
        "decode, software:                        {:6.3} s  {:5.2} ms/frame",
        sw_decode,
        per(sw_decode)
    );
    let sw_upload = best(runs, || {
        decode(path, None, |f| {
            drop(upload_frame(gpu, &f).unwrap());
        });
    });
    println!(
        "decode, software, uploaded:              {:6.3} s  {:5.2} ms/frame",
        sw_upload,
        per(sw_upload)
    );

    // The whole analysis on each path.
    let mut paths = vec![
        (
            "analysis, GPU decode + GPU estimate:    ",
            Device::Gpu { gpu, hw },
        ),
        (
            "analysis, CPU decode + GPU estimate:    ",
            Device::Gpu { gpu, hw: None },
        ),
        ("analysis, CPU decode + CPU estimate:    ", Device::Cpu),
    ];
    if hw.is_none() {
        paths.remove(0);
    }
    for (name, device) in paths {
        let mut steps = 0;
        let cpu_before = cpu_seconds();
        let seconds = best(runs, || {
            let a = analyse(path, 0, device, &mut |_| {}, &|| false)
                .unwrap()
                .unwrap();
            steps = a.motion.steps.len();
        });
        let cpu = cpu_before
            .zip(cpu_seconds())
            .map_or(String::new(), |(a, b)| {
                format!(
                    ", CPU time {:.2} ms/frame",
                    (b - a) * 1000.0 / (runs * frames) as f64
                )
            });
        println!(
            "{name} {:6.3} s  {:5.2} ms/frame  ({steps} steps{cpu})",
            seconds,
            per(seconds)
        );
    }

    // The estimation alone, on the grey pictures.
    let mut pictures = Vec::new();
    decode(path, None, |f| {
        let rgba = to_rgba(&f, aw as u32, ah as u32).unwrap();
        pictures.push(Gray::from_rgba(&rgba.pixels, aw, ah));
    });
    let one_thread = best(runs, || {
        let estimator = MotionEstimator::new();
        let mut before = estimator.prepare(pictures[0].clone());
        for p in &pictures[1..] {
            let next = estimator.prepare(p.clone());
            std::hint::black_box(MotionEstimator::new().estimate(&before, &next));
            before = next;
        }
    });
    println!(
        "estimate, CPU, 1 thread:                 {:6.3} s  {:5.2} ms/frame",
        one_thread,
        per(one_thread)
    );
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    for t in [6, threads] {
        let seconds = best(runs, || {
            let chunk = pictures.len().div_ceil(t);
            std::thread::scope(|s| {
                for part in pictures.chunks(chunk) {
                    s.spawn(move || {
                        let estimator = MotionEstimator::new();
                        let mut before = estimator.prepare(part[0].clone());
                        for p in &part[1..] {
                            let next = estimator.prepare(p.clone());
                            std::hint::black_box(MotionEstimator::new().estimate(&before, &next));
                            before = next;
                        }
                    });
                }
            });
        });
        println!(
            "estimate, CPU, {t:2} threads:               {:6.3} s  {:5.2} ms/frame",
            seconds,
            per(seconds)
        );
    }
    let mut estimator = None;
    let setup = best(runs, || {
        estimator = Some(GpuMotionEstimator::new(gpu.clone(), aw, ah, BATCH).unwrap());
    });
    println!("estimate, GPU, setting up (once a clip): {:6.3} s", setup);
    let mut estimator = estimator.unwrap();
    let on_gpu = best(runs, || {
        std::hint::black_box(estimator.estimate_all(&pictures).unwrap());
    });
    println!(
        "estimate, GPU (+ CPU RANSAC):            {:6.3} s  {:5.2} ms/frame",
        on_gpu,
        per(on_gpu)
    );
    let mut pairs_only = 0.0;
    let gpu_tracking = best(runs, || {
        estimator.reset();
        let started = Instant::now();
        for chunk in pictures.chunks(estimator.batch()) {
            for p in chunk {
                estimator.push_gray(p).unwrap();
            }
            std::hint::black_box(estimator.run().unwrap());
        }
        pairs_only = started.elapsed().as_secs_f64();
    });
    println!(
        "estimate, GPU, without RANSAC:           {:6.3} s  {:5.2} ms/frame",
        gpu_tracking,
        per(pairs_only.min(gpu_tracking))
    );
}
