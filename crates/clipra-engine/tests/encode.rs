//! Export path: GPU pictures through the NV12 bridge into each allowed encoder, with AAC sound,
//! muxed to MP4, then decoded back and checked.

use std::collections::HashSet;
use std::sync::Arc;

use clipra_engine::encode_frame::EncodeBridge;
use clipra_engine::{read_rgba, upload_frame};
use clipra_gpu::SharedDevice;
use clipra_media::{
    AudioDecoder, AudioEncoder, Demuxer, EncoderBackend, Frame, HwDevice, MediaError, Muxer,
    StreamKind, VideoCodecKind, VideoDecoder, VideoEncoder, VideoEncoderConfig, sys,
};
use wgpu::util::DeviceExt;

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

/// Encodes the test clip into `path` with the encoder `open` gives for its configuration;
/// `None` when it gives none.
fn export(
    gpu: &Arc<SharedDevice>,
    codec: VideoCodecKind,
    path: &std::path::Path,
    open: impl FnOnce(VideoEncoderConfig) -> Result<VideoEncoder, MediaError>,
) -> Option<EncoderBackend> {
    let config = VideoEncoderConfig {
        codec,
        width: W as i32,
        height: H as i32,
        fps: FPS,
        bitrate: 4_000_000,
        gop: FPS,
    };
    let mut video = match open(config) {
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
    // Hardware AV1 encoders may code in larger blocks (RADV: 16 lines); the file then crops the
    // padding, so the stream reads at its own size.
    assert_eq!((info.width, info.height), (W as i32, H as i32));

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
    use clipra_gpu::nv12::YuvToRgb;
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
        &frame.yuv_color(),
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
        if let Some(backend) = export(&gpu, codec, &path, |config| {
            VideoEncoder::open(config, hw.as_ref())
        }) {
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

/// #22: a short clip through each VA-API encoder this machine has, uploaded from NV12 in
/// memory, muxed, then decoded back and checked. Skipped without VA-API on the GPU (no render
/// node, as on lavapipe in CI), as the other hardware tests are.
#[test]
fn vaapi_encoders_round_trip() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let Ok(hw) = HwDevice::vulkan(gpu.clone()) else {
        return eprintln!("skipped: no FFmpeg device on the GPU");
    };
    let Some(va) = hw.vaapi() else {
        return eprintln!("skipped: no VA-API on this GPU");
    };
    println!("VA-API on {}: {:?}", va.node.display(), va.encode);
    let dir = std::env::temp_dir().join(format!("clipra-vaapi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for codec in [
        VideoCodecKind::H264,
        VideoCodecKind::Hevc,
        VideoCodecKind::Av1,
    ] {
        let Some(encoder) = VideoEncoder::available(codec, Some(&hw))
            .into_iter()
            .find(|e| e.backend == EncoderBackend::Vaapi)
        else {
            println!("{codec:?}: VA-API doesn't encode it here");
            continue;
        };
        let path = dir.join(format!("{codec:?}.mp4"));
        let backend = export(&gpu, codec, &path, |config| {
            VideoEncoder::open_with(encoder, config, Some(&hw))
        });
        assert_eq!(backend, Some(EncoderBackend::Vaapi), "{codec:?}");
        println!(
            "{codec:?}: encoded with {}, {} bytes",
            encoder.name,
            std::fs::metadata(&path).unwrap().len()
        );
        check_file(&gpu, &path, codec);
    }
    if std::env::var_os("KEEP_ENCODED").is_none() {
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// #22: `fill` into an NV12 frame in memory (a VA-API encoder's input) gives the samples it
/// gives a planar frame (a software encoder's), the chroma interleaved, each row to the frame's
/// own line size.
#[test]
fn nv12_frames_in_memory_get_the_planar_samples_interleaved() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    // 100 is no multiple of FFmpeg's line alignment, so both frames' rows are padded.
    let (w, h) = (100u32, 36u32);
    let pixels: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                ((x * 7 + y * 13) % 256) as u8,
                255,
            ]
        })
        .collect();
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            label: Some("picture"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &pixels,
    );
    let view = texture.create_view(&Default::default());
    let mut bridge = EncodeBridge::new(gpu.clone()).unwrap();
    let planar =
        Frame::in_memory(sys::AVPixelFormat::AV_PIX_FMT_YUV420P, w as i32, h as i32).unwrap();
    let nv12 = Frame::in_memory(sys::AVPixelFormat::AV_PIX_FMT_NV12, w as i32, h as i32).unwrap();
    bridge.fill(&view, (w, h), &planar).unwrap();
    bridge.fill(&view, (w, h), &nv12).unwrap();

    let (w, h) = (w as usize, h as usize);
    let rows = |frame: &Frame, plane: usize, width: usize, height: usize| -> Vec<Vec<u8>> {
        let (data, stride) = frame.plane(plane).unwrap();
        assert!(stride > width, "plane {plane}: rows of {stride} bytes");
        (0..height)
            .map(|row| data[row * stride..row * stride + width].to_vec())
            .collect()
    };
    assert_eq!(rows(&nv12, 0, w, h), rows(&planar, 0, w, h));
    let (u, v) = (
        rows(&planar, 1, w / 2, h / 2),
        rows(&planar, 2, w / 2, h / 2),
    );
    let uv = rows(&nv12, 1, w, h / 2);
    for row in 0..h / 2 {
        let interleaved: Vec<u8> = u[row]
            .iter()
            .zip(&v[row])
            .flat_map(|(&cb, &cr)| [cb, cr])
            .collect();
        assert_eq!(uv[row], interleaved, "chroma row {row}");
    }
    // The picture varies, so swapped or shifted samples would show.
    for plane in [&u, &v] {
        let values: HashSet<u8> = plane.iter().flatten().copied().collect();
        assert!(values.len() > 8, "{} chroma values", values.len());
    }
}
