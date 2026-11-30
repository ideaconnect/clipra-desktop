//! Export path: GPU pictures through the NV12 bridge into each allowed encoder, with AAC sound,
//! muxed to MP4, then decoded back and checked.

use std::sync::Arc;

use clipra_engine::encode_frame::EncodeBridge;
use clipra_engine::{read_rgba, upload_frame};
use clipra_gpu::SharedDevice;
use clipra_media::{
    AudioDecoder, AudioEncoder, Demuxer, EncoderBackend, HwDevice, MediaError, Muxer, StreamKind,
    VideoCodecKind, VideoDecoder, VideoEncoder, VideoEncoderConfig,
};

const W: u32 = 640;
const H: u32 = 360;
const FPS: i32 = 30;
const FRAMES: i64 = 60;

/// The colour of frame `i`: cycles through red, green, blue and grey every 15 frames.
fn colour(i: i64) -> [f64; 3] {
    match (i / 15) % 4 {
        0 => [0.8, 0.1, 0.1],
        1 => [0.1, 0.8, 0.1],
        2 => [0.1, 0.1, 0.8],
        _ => [0.5, 0.5, 0.5],
    }
}

fn export(
    gpu: &Arc<SharedDevice>,
    hw: Option<&HwDevice>,
    codec: VideoCodecKind,
    path: &std::path::Path,
) -> Option<EncoderBackend> {
    let config = VideoEncoderConfig {
        codec,
        width: W as i32,
        height: H as i32,
        fps: FPS,
        bitrate: 4_000_000,
        gop: FPS,
    };
    let mut video = match VideoEncoder::open(config, hw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{codec:?}: no encoder here ({e})");
            return None;
        }
    };
    let mut audio = AudioEncoder::open(128_000).unwrap();
    let mut muxer = Muxer::create(path).unwrap();
    let vs = muxer.add_video(&video).unwrap();
    let as_ = muxer.add_audio(&audio).unwrap();
    muxer.start().unwrap();
    let mut bridge = EncodeBridge::new(gpu.clone()).unwrap();
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("picture"),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let tone: Vec<f32> = (0..48_000 * 2)
        .flat_map(|n| {
            let s = (n as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3;
            [s, s]
        })
        .collect();
    audio.push(&tone).unwrap();
    audio.finish().unwrap();
    for i in 0..FRAMES {
        let [r, g, b] = colour(i);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        gpu.queue.submit([encoder.finish()]);
        let frame = video.input_frame().unwrap();
        bridge.fill(&view, (W, H), &frame).unwrap();
        video.send(Some((&frame, i))).unwrap();
        while let Ok(Some(p)) = video.receive() {
            muxer.write(vs, p).unwrap();
        }
    }
    video.send(None).unwrap();
    loop {
        match video.receive() {
            Ok(Some(p)) => muxer.write(vs, p).unwrap(),
            Ok(None) => continue,
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    loop {
        match audio.receive() {
            Ok(Some(p)) => muxer.write(as_, p).unwrap(),
            Ok(None) | Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    muxer.finish().unwrap();
    Some(video.backend)
}

fn check_file(gpu: &SharedDevice, path: &std::path::Path, codec: VideoCodecKind) {
    let mut demuxer = Demuxer::open(path).unwrap();
    let vs = demuxer.best_stream(StreamKind::Video).unwrap();
    let as_ = demuxer
        .best_stream(StreamKind::Audio)
        .expect("a sound track");
    let info = demuxer.stream_info(vs);
    if codec == VideoCodecKind::Av1 && info.height != H as i32 {
        // FFmpeg 9.0's av1_vulkan writes the 16-aligned surface size as the render size; our
        // FFmpeg build fixes it (roadmap M11-ffmpeg-build). Accept the padding until then.
        eprintln!(
            "AV1: {}x{} (padded), known FFmpeg issue",
            info.width, info.height
        );
        assert_eq!(
            (info.width, info.height),
            (W as i32, H.next_multiple_of(16) as i32)
        );
    } else {
        assert_eq!((info.width, info.height), (W as i32, H as i32));
    }
    let mut decoder = VideoDecoder::new(&demuxer, vs, None).unwrap();
    let mut audio = AudioDecoder::new(&demuxer, as_).unwrap();
    let (mut frames, mut samples) = (0i64, 0usize);
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) if p.stream_index() == vs => decoder.send(Some(&p)).unwrap(),
                Some(p) if p.stream_index() == as_ => {
                    audio.send(Some(&p)).unwrap();
                    while let Ok(Some(c)) = audio.receive() {
                        samples += c.frames();
                    }
                }
                Some(_) => {}
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(frame)) => {
                if frames % 15 == 7 {
                    // The middle of each colour: compare the picture's mean with what was drawn.
                    let up = upload_frame(gpu, &frame).unwrap();
                    let rgb = to_rgb(gpu, up);
                    let n = (rgb.len() / 4) as f64;
                    let mean = |c: usize| {
                        rgb.iter()
                            .skip(c)
                            .step_by(4)
                            .map(|&v| v as f64)
                            .sum::<f64>()
                            / n
                            / 255.0
                    };
                    let want = colour(frames);
                    for (c, want) in want.iter().enumerate() {
                        assert!(
                            (mean(c) - want).abs() < 0.04,
                            "{codec:?} frame {frames} channel {c}: {} vs {want}",
                            mean(c),
                        );
                    }
                }
                frames += 1;
            }
            Ok(None) => {}
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(frames, FRAMES, "{codec:?}");
    assert!(
        samples > 48_000 * 19 / 10,
        "{codec:?}: {samples} audio frames"
    );
}

fn to_rgb(gpu: &SharedDevice, mut frame: clipra_engine::GpuFrame) -> Vec<u8> {
    use clipra_gpu::nv12::{YuvMatrix, YuvRange, YuvToRgb};
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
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
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let _ = &mut frame;
    convert.encode(
        &gpu.device,
        &mut encoder,
        &frame.y,
        &frame.uv,
        &target.create_view(&Default::default()),
        YuvMatrix::Bt709,
        YuvRange::Limited,
        frame.ten_bit,
    );
    gpu.queue.submit([encoder.finish()]);
    read_rgba(gpu, &target)
}

#[test]
fn every_codec_round_trips() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = HwDevice::vulkan(gpu.clone()).ok();
    let dir = std::env::temp_dir().join(format!("clipra-encode-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut done = 0;
    for codec in [
        VideoCodecKind::H264,
        VideoCodecKind::Hevc,
        VideoCodecKind::Av1,
    ] {
        let path = dir.join(format!("{codec:?}.mp4"));
        if let Some(backend) = export(&gpu, hw.as_ref(), codec, &path) {
            println!(
                "{codec:?}: encoded with {backend:?}, {} bytes",
                std::fs::metadata(&path).unwrap().len()
            );
            check_file(&gpu, &path, codec);
            done += 1;
        }
    }
    if std::env::var_os("KEEP_ENCODED").is_none() {
        std::fs::remove_dir_all(&dir).ok();
    }
    assert!(done > 0, "no encoder at all");
}
