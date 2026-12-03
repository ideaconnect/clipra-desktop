//! #33: a frame decoded by VA-API and imported into the shared Vulkan device as dma-bufs, without
//! a copy, looks the same as the same frame decoded in software and uploaded, through the same
//! YUV to RGB pass; so does one copied through memory on a device that imports no dma-bufs (the
//! fallback). Skipped without VA-API on the GPU (no render node, as on lavapipe in CI) or for a
//! codec it doesn't decode, as the other hardware tests are.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::{FrameImporter, GpuFrame, read_rgba, upload_frame};
use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::YuvToRgb;
use clipra_media::{
    DecodePath, Demuxer, Frame, HwDevice, MediaError, Picture, StreamKind, VideoDecoder, decode_op,
};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

/// The `index`th frame of the file's video, decoded on `path`.
fn decode_nth(file: &Path, index: usize, hw: Option<&HwDevice>, path: DecodePath) -> Frame {
    let mut demuxer = Demuxer::open(file).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::open_with(&demuxer, stream, hw, path).unwrap();
    assert_eq!(decoder.path(), path, "FFmpeg has the decoder on {path:?}");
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

/// `frame` in RGB through the compositor's YUV to RGB pass, read back.
fn to_rgba(gpu: &SharedDevice, importer: &FrameImporter, mut frame: GpuFrame) -> Vec<u8> {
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
    let transition = frame.transition(importer);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    convert.encode(
        &gpu.device,
        &mut encoder,
        &frame.y,
        &frame.uv,
        &target.create_view(&Default::default()),
        &frame.yuv_color(),
    );
    gpu.queue
        .submit(transition.into_iter().chain([encoder.finish()]));
    let pixels = read_rgba(gpu, &target);
    frame.release_after(&gpu.queue);
    pixels
}

/// The average and the largest difference of two pictures of the same size.
fn difference(a: &[u8], b: &[u8]) -> (f64, u8) {
    assert_eq!(a.len(), b.len());
    let (mut total, mut worst) = (0u64, 0u8);
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        total += u64::from(d);
        worst = worst.max(d);
    }
    (total as f64 / a.len() as f64, worst)
}

/// Frame 10 of `file` through VA-API on `gpu`, against the software decode of it. With `shared`,
/// the frame must reach the compositor as the decoder's own picture (imported as dma-bufs);
/// without, the GPU imports none and it is copied through memory.
fn compare_on(gpu: Arc<SharedDevice>, file: &Path, shared: bool) {
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    let Ok(hw) = HwDevice::vulkan(gpu.clone()) else {
        return eprintln!("{name}: skipped, no FFmpeg device on the GPU");
    };
    let Some(va) = hw.vaapi() else {
        return eprintln!("{name}: skipped, no VA-API on this GPU");
    };
    let info = {
        let demuxer = Demuxer::open(file).unwrap();
        demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap())
    };
    let op = decode_op(&info.codec).expect("a codec GPUs decode");
    let ten_bit = Picture::of(&info.pixel_format) == Picture::Yuv420TenBit;
    if !va.decode.decodes(op, ten_bit) {
        return eprintln!("{name}: skipped, VA-API doesn't decode it here");
    }
    let importer = FrameImporter::new(gpu.clone()).unwrap();

    let software = decode_nth(file, 10, None, DecodePath::Software);
    let sw = to_rgba(&gpu, &importer, upload_frame(&gpu, &software).unwrap());
    // The software picture is a real picture, not a blank.
    let mean = sw.iter().map(|&v| f64::from(v)).sum::<f64>() / sw.len() as f64;
    let var = sw
        .iter()
        .map(|&v| (f64::from(v) - mean).powi(2))
        .sum::<f64>()
        / sw.len() as f64;
    assert!(var > 1000.0, "{name}: the picture is flat (variance {var})");

    let decoded = decode_nth(file, 10, Some(&hw), DecodePath::Vaapi);
    assert!(decoded.is_vaapi(), "{name}: expected a VA surface");
    assert_eq!(
        decoded.pts_us(),
        software.pts_us(),
        "{name}: the same frame"
    );
    let gpu_frame = importer.import(decoded).unwrap();
    assert_eq!(
        gpu_frame.is_decoders(),
        shared,
        "{name}: imported without a copy where the GPU imports dma-bufs"
    );
    assert_eq!(gpu_frame.ten_bit, ten_bit);
    assert_eq!(gpu_frame.pts_us, software.pts_us());
    let hw_pixels = to_rgba(&gpu, &importer, gpu_frame);

    let (average, worst) = difference(&sw, &hw_pixels);
    println!(
        "{name} ({}): average difference {average:.3}, worst {worst}",
        if shared { "dma-buf" } else { "memory" }
    );
    // Both decode the same bitstream into the same planes, sampled the same way.
    assert!(average < 1.0, "{name}: average difference {average}");
}

/// On the GPU as it is (imported as dma-bufs where it can), then on a device that imports none.
/// `RUST_LOG=info` shows how the frames went (and wgpu's validation messages, with the layer).
fn compare(file: &Path) {
    let _ = env_logger::builder().is_test(true).try_init();
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(gpu) => gpu,
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let shared = gpu.caps.dmabuf_import;
    compare_on(Arc::new(gpu), file, shared);
    let mut in_memory = SharedDevice::create(SharedDevice::software_allowed_by_env()).unwrap();
    in_memory.caps.dmabuf_import = false;
    compare_on(Arc::new(in_memory), file, false);
}

#[test]
fn h264_vaapi_matches_software() {
    compare(&media("small-h264.mp4"));
}

#[test]
fn hevc_vaapi_matches_software() {
    compare(&media("small-hevc.mp4"));
}

#[test]
fn hevc_10_bit_vaapi_matches_software() {
    compare(&media("small-hevc10.mp4"));
}

/// The H.264 clip made into `name` with the ffmpeg CLI's `args`, for `check`; skipped without
/// the CLI or its encoder.
fn made_with(name: &str, args: &[&str], check: impl FnOnce(&Path)) {
    let dir = std::env::temp_dir().join(format!("clipra-vaapi-decode-{}", std::process::id()));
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
    std::fs::remove_file(&clip).ok();
    // The last test out takes the directory; the others find it in use.
    std::fs::remove_dir(&dir).ok();
}

/// VP9, which Vulkan Video decodes on fewer GPUs than the other codecs, so VA-API is its usual
/// fallback: made from the H.264 clip with the ffmpeg CLI's libvpx (skipped without them).
#[test]
fn vp9_vaapi_matches_software() {
    made_with(
        "small-vp9.webm",
        &["-c:v", "libvpx-vp9", "-crf", "30", "-b:v", "0"],
        compare,
    );
}

/// #73: AV1 decodes on VA-API with FFmpeg's `av1`, not dav1d, the software decoder it is
/// compared with. Made with the ffmpeg CLI's SVT-AV1.
#[test]
fn av1_vaapi_matches_software() {
    made_with(
        "small-av1.mp4",
        &["-c:v", "libsvtav1", "-preset", "10", "-crf", "35"],
        compare,
    );
}

#[test]
fn av1_10_bit_vaapi_matches_software() {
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
