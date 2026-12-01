//! Clipra Desktop.
//!
//! `clipra` opens the app; `clipra <files>` opens a new project with those files in it.
//! `clipra --check-ai` says whether the AI features work here: it loads ONNX Runtime and runs
//! the built-in models on the CPU, without a window or a GPU, says whether whisper.cpp and
//! Marian are built in, and runs the downloaded Whisper and translation models on the CPU.
//! Developer spikes stay behind flags: `clipra --spike <video>` plays a
//! video decoded with Vulkan Video on the shared device (M1), `clipra --timeline-spike` scrolls
//! a 500-clip timeline and logs its frame rate.

use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use anyhow::Context;
use clipra_engine::FrameImporter;
use clipra_gpu::SharedDevice;
use clipra_media::{Demuxer, HwDevice, MediaError, StreamKind, VideoDecoder};
use clipra_platform::AppDirs;

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    clipra_media::init_logging(false);
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("Clipra {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help") => {
            println!(
                "Clipra {}\n\nUsage: clipra [files] | --version | --check-ai | --spike <video> | --timeline-spike",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        Some("--check-ai") => {
            let models = clipra_ml::ModelStore::new(AppDirs::system().models());
            let report = clipra_ml::check::check_ai(&models).context("the AI check failed")?;
            for line in report {
                println!("{line}");
            }
            return Ok(());
        }
        _ => {}
    }

    let gpu = Arc::new(SharedDevice::create(
        SharedDevice::software_allowed_by_env(),
    )?);
    clipra_ui::use_shared_device(&gpu)?;
    match args.first().map(String::as_str) {
        Some("--timeline-spike") => {
            clipra_ui::spike::timeline(8)?;
            Ok(())
        }
        Some("--spike") => {
            let path = args.get(1).context("usage: clipra --spike <video>")?;
            play_spike(gpu, path.clone())
        }
        _ => {
            let dirs = AppDirs::system();
            dirs.create().context("create the app's folders")?;
            let ctx = clipra_ui::app::AppContext::new(gpu, dirs)?;
            let files = args
                .iter()
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_file());
            clipra_ui::app::run(ctx, files.collect())?;
            Ok(())
        }
    }
}

/// The M1 spike: decodes `path` on the GPU and shows it, looping.
fn play_spike(gpu: Arc<SharedDevice>, path: String) -> anyhow::Result<()> {
    let hw = Arc::new(HwDevice::vulkan(gpu.clone())?);
    let importer = Arc::new(FrameImporter::new(gpu.clone())?);

    let probe = Demuxer::open(path.as_ref()).with_context(|| format!("open {path}"))?;
    let stream = probe
        .best_stream(StreamKind::Video)
        .context("no video stream")?;
    let info = probe.stream_info(stream);
    drop(probe);
    let label = format!(
        "{}x{} {} {:.0} fps · {}",
        info.width,
        info.height,
        info.codec.to_uppercase(),
        info.frame_rate.0 as f64 / info.frame_rate.1 as f64,
        if gpu.caps.has_video_decode() {
            "Vulkan Video"
        } else {
            "software"
        }
    );

    let (tx, rx) = sync_channel(4);
    let decode_importer = importer.clone();
    std::thread::Builder::new()
        .name("decode".into())
        .spawn(move || -> anyhow::Result<()> {
            loop {
                let mut demuxer = Demuxer::open(path.as_ref())?;
                let mut decoder = VideoDecoder::new(&demuxer, stream, Some(&hw))?;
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
                        Ok(Some(frame)) if frame.is_vulkan() => {
                            if tx.send(decode_importer.import(frame)?).is_err() {
                                return Ok(());
                            }
                        }
                        Ok(Some(_)) => anyhow::bail!("the spike plays hardware-decoded video only"),
                        Ok(None) => {}
                        Err(MediaError::Eof) => break,
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        })?;

    clipra_ui::spike::play(gpu, importer, rx, label)?;
    Ok(())
}
