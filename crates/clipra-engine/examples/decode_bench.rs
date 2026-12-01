//! M1 spike: decodes a video on the shared Vulkan device, imports every frame into wgpu
//! without a copy and converts it to RGB, then reports the frame rate.
//!
//! `cargo run --release -p clipra-engine --example decode_bench -- <file> [--software]`

use std::sync::Arc;
use std::time::Instant;

use clipra_engine::FrameImporter;
use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::{YuvMatrix, YuvRange, YuvToRgb};
use clipra_media::{Demuxer, HwDevice, MediaError, StreamKind, VideoDecoder};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let path = std::env::args().nth(1).expect("a video file");
    let software = std::env::args().any(|a| a == "--software");
    clipra_media::init_logging(false);

    let gpu = Arc::new(SharedDevice::create(
        SharedDevice::software_allowed_by_env(),
    )?);
    println!(
        "GPU: {} ({}), video: {:?}",
        gpu.caps.adapter_name,
        gpu.caps.driver_info,
        gpu.caps.video.names()
    );
    let hw = HwDevice::vulkan(gpu.clone())?;
    let importer = FrameImporter::new(gpu.clone())?;

    let mut demuxer = Demuxer::open(path.as_ref())?;
    let stream = demuxer
        .best_stream(StreamKind::Video)
        .expect("a video stream");
    let info = demuxer.stream_info(stream);
    println!(
        "{}: {} {}x{} {}/{} fps, {}",
        path,
        info.codec,
        info.width,
        info.height,
        info.frame_rate.0,
        info.frame_rate.1,
        info.pixel_format
    );
    let mut decoder = VideoDecoder::new(&demuxer, stream, (!software).then_some(&hw))?;

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rgb"),
        size: wgpu::Extent3d {
            width: info.width as u32,
            height: info.height as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let convert = YuvToRgb::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);

    let start = Instant::now();
    let (mut frames, mut on_gpu, mut eof) = (0u32, 0u32, false);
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
        loop {
            let frame = match decoder.receive() {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(MediaError::Eof) => {
                    gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
                    let secs = start.elapsed().as_secs_f64();
                    println!(
                        "{frames} frames ({on_gpu} on the GPU) in {secs:.2} s: {:.1} fps",
                        frames as f64 / secs
                    );
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            frames += 1;
            if frame.is_vulkan() {
                on_gpu += 1;
                let mut gpu_frame = importer.import(frame)?;
                let transition = gpu_frame.transition(&importer);
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                let range = if gpu_frame.color.is_full_range() {
                    YuvRange::Full
                } else {
                    YuvRange::Limited
                };
                convert.encode(
                    &gpu.device,
                    &mut encoder,
                    &gpu_frame.y,
                    &gpu_frame.uv,
                    &target_view,
                    YuvMatrix::Bt709,
                    range,
                    gpu_frame.ten_bit,
                );
                gpu.queue
                    .submit(transition.into_iter().chain([encoder.finish()]));
                gpu_frame.release_after(&gpu.queue);
                let _ = gpu.device.poll(wgpu::PollType::Poll);
            }
        }
        if eof {
            continue;
        }
    }
}
