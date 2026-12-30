//! M1 acceptance: a frame decoded by Vulkan Video and imported without a copy looks the same as
//! the same frame decoded in software and uploaded, through the same YUV to RGB pass. Skipped
//! for a codec the GPU's video queues don't decode.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::{FrameImporter, GpuFrame, read_rgba, upload_frame};
use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::YuvToRgb;
use clipra_media::{
    Demuxer, Frame, HwDevice, MediaError, Picture, StreamKind, VideoDecoder, decode_op,
};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

fn gpu() -> Option<Arc<SharedDevice>> {
    match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(gpu) => Some(Arc::new(gpu)),
        Err(e) => {
            eprintln!("no GPU to test on: {e}");
            None
        }
    }
}

/// The `index`th frame of the file's video, decoded on `hw` or in software.
fn decode_nth(path: &Path, index: usize, hw: Option<&HwDevice>) -> Frame {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, hw).unwrap();
    let mut seen = 0;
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
        loop {
            match decoder.receive() {
                Ok(Some(frame)) => {
                    if seen == index {
                        return frame;
                    }
                    seen += 1;
                }
                Ok(None) => break,
                Err(MediaError::Eof) => panic!("the file has only {seen} frames"),
                Err(e) => panic!("{e}"),
            }
        }
    }
}

fn to_rgba(gpu: &SharedDevice, importer: Option<&FrameImporter>, mut frame: GpuFrame) -> Vec<u8> {
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rgb"),
        size: wgpu::Extent3d {
            width: frame.width,
            height: frame.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let convert = YuvToRgb::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
    let transition = importer.and_then(|i| frame.transition(i));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    convert.encode(
        &gpu.device,
        &mut encoder,
        &frame.planes(),
        &target.create_view(&Default::default()),
        &frame.yuv_color(),
    );
    gpu.queue
        .submit(transition.into_iter().chain([encoder.finish()]));
    let pixels = read_rgba(gpu, &target);
    drop(frame);
    pixels
}

fn compare(path: &Path) {
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    let Some(gpu) = gpu() else { return };
    let software = decode_nth(path, 10, None);
    let sw = to_rgba(&gpu, None, upload_frame(&gpu, &software).unwrap());

    // The software picture is a real picture, not a blank.
    let mean = sw.iter().map(|&v| v as f64).sum::<f64>() / sw.len() as f64;
    let var = sw.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / sw.len() as f64;
    assert!(var > 1000.0, "{name}: the picture is flat (variance {var})");

    let info = {
        let demuxer = Demuxer::open(path).unwrap();
        demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap())
    };
    let op = decode_op(&info.codec).expect("a codec GPUs decode");
    let Ok(hw) = HwDevice::vulkan(gpu.clone()) else {
        return eprintln!("{name}: no FFmpeg device on the GPU, software path checked only");
    };
    // What the app takes to Vulkan Video here (not AV1 with an FFmpeg before 9.1).
    if !hw.decode_support().vulkan.has(op) {
        eprintln!(
            "{name}: no {} on Vulkan Video on {}, software path checked only",
            info.codec, gpu.caps.adapter_name
        );
        return;
    }
    let importer = FrameImporter::new(gpu.clone()).unwrap();
    let decoded = decode_nth(path, 10, Some(&hw));
    // Vulkan Video is taken by codec; a GPU that decodes it at 8 bits only refuses 10.
    if !decoded.is_vulkan() && Picture::of(&info.pixel_format) == Picture::Yuv420TenBit {
        eprintln!(
            "{name}: {} decodes {} at 8 bits only, software path checked only",
            gpu.caps.adapter_name, info.codec
        );
        return;
    }
    assert!(
        decoded.is_vulkan(),
        "{name}: expected a hardware-decoded frame"
    );
    let gpu_frame = importer.import(decoded).unwrap();
    let hw_pixels = to_rgba(&gpu, Some(&importer), gpu_frame);

    assert_eq!(sw.len(), hw_pixels.len());
    let (mut total, mut worst) = (0u64, 0u8);
    for (a, b) in sw.iter().zip(&hw_pixels) {
        let d = a.abs_diff(*b);
        total += d as u64;
        worst = worst.max(d);
    }
    let average = total as f64 / sw.len() as f64;
    println!("{name}: average difference {average:.3}, worst {worst}");
    // Both paths decode the same bitstream; only chroma sampling at the edges may differ.
    assert!(average < 1.0, "{name}: average difference {average}");
}

/// The H.264 clip made into `name` with the ffmpeg CLI's `args`, for `check`; skipped without
/// the CLI or its encoder.
fn made_with(name: &str, args: &[&str], check: impl FnOnce(&Path)) {
    // A directory per clip: tests run side by side.
    let dir = std::env::temp_dir().join(format!(
        "clipra-decode-parity-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join(name);
    let status = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(media("small-h264.mp4"))
        .arg("-an")
        .args(args)
        .arg(&clip)
        .status();
    if status.is_ok_and(|s| s.success()) {
        check(&clip);
    } else {
        eprintln!("{name}: skipped, no ffmpeg CLI with {args:?} to make it");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn h264_hardware_matches_software() {
    compare(&media("small-h264.mp4"));
}

#[test]
fn hevc_hardware_matches_software() {
    compare(&media("small-hevc.mp4"));
}

/// #422: 316 x 236 is no multiple of 16, and both codecs store these as 320 x 240, so Vulkan
/// Video's image holds more than the picture. Made with the ffmpeg CLI:
/// `ffmpeg -i small-h264.mp4 -an -vf crop=316:236 -frames:v 15 -c:v libx264 -crf 20 -bitexact
/// small-h264-padded.mp4` and `ffmpeg -i small-hevc.mp4 -an -vf crop=316:236 -frames:v 15
/// -c:v libx265 -crf 20 -tag:v hvc1 -bitexact small-hevc-padded.mp4`.
#[test]
fn h264_hardware_matches_software_beside_the_padding() {
    compare(&media("small-h264-padded.mp4"));
}

#[test]
fn hevc_hardware_matches_software_beside_the_padding() {
    compare(&media("small-hevc-padded.mp4"));
}

#[test]
fn hevc_10_bit_hardware_matches_software() {
    compare(&media("small-hevc10.mp4"));
}

/// #73: AV1 decodes on the GPU with FFmpeg's `av1`, not dav1d, the software decoder it is
/// compared with. Made with the ffmpeg CLI's SVT-AV1.
#[test]
fn av1_hardware_matches_software() {
    made_with(
        "small-av1.mp4",
        &["-c:v", "libsvtav1", "-preset", "10", "-crf", "35"],
        compare,
    );
}

#[test]
fn av1_10_bit_hardware_matches_software() {
    made_with(
        "small-av1-10.mp4",
        &[
            "-c:v",
            "libsvtav1",
            "-preset",
            "10",
            "-crf",
            "35",
            "-pix_fmt",
            "yuv420p10le",
        ],
        compare,
    );
}
