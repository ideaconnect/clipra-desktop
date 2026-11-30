//! Clipra Desktop.
//!
//! For now this is the M1 spike: `clipra <video>` plays a video decoded with Vulkan Video on
//! the shared device, in a Slint window rendered with the same device.

use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use anyhow::Context;
use clipra_engine::FrameImporter;
use clipra_gpu::SharedDevice;
use clipra_media::{Demuxer, HwDevice, MediaError, StreamKind, VideoDecoder};

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    clipra_media::init_logging(false);
    let Some(path) = std::env::args().nth(1) else {
        println!(
            "Clipra {} - usage: clipra <video>",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    };

    let gpu = Arc::new(SharedDevice::create(
        SharedDevice::software_allowed_by_env(),
    )?);
    clipra_ui::use_shared_device(&gpu)?;
    if path == "--timeline-spike" {
        clipra_ui::spike::timeline(8)?;
        return Ok(());
    }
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
