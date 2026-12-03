//! Export path: GPU pictures through the NV12 bridge into each allowed encoder, with AAC sound,
//! muxed to MP4, then decoded back and checked quarter by quarter (a picture laid out wrong on
//! the way, in tiles or rows, mixes the quarters' colours).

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

/// The colour of quarter `q` (0 top left, 1 top right, 2 bottom left, 3 bottom right) of frame
/// `i`: the four colours, each quarter a step on from the one before.
fn quarter_colour(i: i64, q: i64) -> [f64; 3] {
    colour(i + q * 15)
}

/// Frame `i` as 8-bit RGBA, W x H.
fn picture(i: i64) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let q = i64::from(x >= W / 2) + 2 * i64::from(y >= H / 2);
            let [r, g, b] = quarter_colour(i, q);
            pixels.extend([r, g, b].map(|c| (c * 255.0).round() as u8));
            pixels.push(255);
        }
    }
    pixels
}

/// What an export used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Encoded {
    backend: EncoderBackend,
    /// The encoder's input frames were on the GPU (Vulkan images), not in memory.
    input_on_gpu: bool,
}

/// Encodes the test clip into `path` with the encoder `open` gives for its configuration;
/// `None` when it gives none.
fn export(
    gpu: &Arc<SharedDevice>,
    codec: VideoCodecKind,
    path: &std::path::Path,
    open: impl FnOnce(VideoEncoderConfig) -> Result<VideoEncoder, MediaError>,
) -> Option<Encoded> {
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
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut input_on_gpu = true;
    let tone: Vec<f32> = (0..48_000 * 2)
        .flat_map(|n| {
            let s = (n as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3;
            [s, s]
        })
        .collect();
    audio.push(&tone).unwrap();
    audio.finish().unwrap();
    for i in 0..FRAMES {
        gpu.queue.write_texture(
            target.as_image_copy(),
            &picture(i),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 4),
                rows_per_image: None,
            },
            target.size(),
        );
        let frame = video.input_frame().unwrap();
        input_on_gpu &= frame.is_vulkan();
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
    Some(Encoded {
        backend: video.backend,
        input_on_gpu,
    })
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
                    // The middle of each colour: compare each quarter's mean, away from its
                    // edges, with what was drawn.
                    let up = upload_frame(gpu, &frame).unwrap();
                    let rgb = to_rgb(gpu, up);
                    let (w, h) = (W as usize, H as usize);
                    let margin = 16;
                    for q in 0..4 {
                        let (x0, y0) = ((q % 2) * w / 2, (q / 2) * h / 2);
                        let xs = x0 + margin..x0 + w / 2 - margin;
                        let ys = y0 + margin..y0 + h / 2 - margin;
                        let n = (xs.len() * ys.len()) as f64;
                        let mean = |c: usize| {
                            ys.clone()
                                .flat_map(|y| xs.clone().map(move |x| (y * w + x) * 4 + c))
                                .map(|i| rgb[i] as f64)
                                .sum::<f64>()
                                / n
                                / 255.0
                        };
                        let want = quarter_colour(frames, q as i64);
                        for (c, want) in want.iter().enumerate() {
                            assert!(
                                (mean(c) - want).abs() < 0.04,
                                "{codec:?} frame {frames} quarter {q} channel {c}: {} vs {want}",
                                mean(c),
                            );
                        }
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
        if let Some(encoded) = export(&gpu, codec, &path, |config| {
            VideoEncoder::open(config, hw.as_ref())
        }) {
            println!(
                "{codec:?}: encoded with {encoded:?}, {} bytes",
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

/// Set in the processes `vaapi_encoders_round_trip` starts: `<input>:<codec>`, the input `gpu` or
/// `memory` and the codec as `{:?}` prints it.
const VAAPI_CASE: &str = "CLIPRA_TEST_VAAPI_CASE";

/// #22 and #53: a short clip through each VA-API encoder this machine has, muxed, then decoded
/// back and checked. Where the GPU shares NV12 images as dma-bufs, the encoder takes Vulkan
/// images mapped to its surfaces (#53, nothing read back); then the same again on a device that
/// shares none, which takes NV12 frames in memory and uploads them (#22, the fallback). 360 lines
/// are no whole number of any codec's blocks, so the mapped images are larger than the picture.
/// Skipped without VA-API on the GPU (no render node, as on lavapipe in CI), as the other
/// hardware tests are.
///
/// Each encoder runs in a process of its own (this test again, with [`VAAPI_CASE`] set), so the
/// test checks Clipra's path and not what an earlier encoder left behind. Mesa's radeonsi takes
/// an encode session's session buffer from its buffer cache without clearing it, so a session
/// can get one that an earlier session in the process used, and the reference machine's VCN
/// faults on what is left in it (#58, [`vaapi_encoders_in_one_process`]).
#[test]
fn vaapi_encoders_round_trip() {
    if let Ok(case) = std::env::var(VAAPI_CASE) {
        return vaapi_case(&case);
    }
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
    let inputs: &[&str] = if gpu.caps.nv12_dmabuf_modifiers.is_empty() {
        &["memory"]
    } else {
        &["gpu", "memory"]
    };
    for codec in CODECS {
        if !VideoEncoder::available(codec, Some(&hw))
            .iter()
            .any(|e| e.backend == EncoderBackend::Vaapi)
        {
            println!("{codec:?}: VA-API doesn't encode it here");
            continue;
        }
        for input in inputs {
            let case = format!("{input}:{codec:?}");
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["vaapi_encoders_round_trip", "--exact", "--nocapture"])
                .env(VAAPI_CASE, &case)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            // The child's own lines, without libtest's report of its one test.
            for line in stdout.lines() {
                if !(line.is_empty() || line.starts_with("running ") || line.starts_with("test ")) {
                    println!("{line}");
                }
            }
            eprint!("{}", String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success(), "{case}: {}", out.status);
            // A child that ran no test, or skipped the encoder, exits 0 too.
            assert!(
                stdout.contains(&format!("{codec:?}: encoded with")),
                "{case}: the child encoded nothing"
            );
        }
    }
}

/// #58: the VA-API encoders one after another in one process, as several exports in one session
/// of the app run them: with their input on the GPU where it can be, then in memory, as the round
/// trip ran them before #58. On the reference machine (Radeon 8060S, VCN 4.0.6, encode firmware 1.24,
/// Mesa 26.2.8) AV1 after H.264 and HEVC faults the VCN and Mesa aborts the process: AV1's
/// session gets the session buffer that H.264's session left in radeonsi's buffer cache,
/// uncleared, and the firmware reads what is left in it as addresses. Ignored because it resets
/// the GPU's video engine where Mesa has the bug; run it with `--ignored` to see whether a Mesa
/// update fixed it.
#[test]
#[ignore = "faults the VCN on the reference machine until Mesa clears encode session buffers (#58)"]
fn vaapi_encoders_in_one_process() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => g,
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let on_gpu = !gpu.caps.nv12_dmabuf_modifiers.is_empty();
    vaapi_round_trip(Arc::new(gpu), on_gpu, &CODECS);
    let mut in_memory = SharedDevice::create(SharedDevice::software_allowed_by_env()).unwrap();
    in_memory.caps.nv12_dmabuf_modifiers.clear();
    vaapi_round_trip(Arc::new(in_memory), false, &CODECS);
}

/// The codecs Clipra exports, in the order the VA-API tests encode them.
const CODECS: [VideoCodecKind; 3] = [
    VideoCodecKind::H264,
    VideoCodecKind::Hevc,
    VideoCodecKind::Av1,
];

/// One round trip of `vaapi_encoders_round_trip`, in a process of its own ([`VAAPI_CASE`]).
fn vaapi_case(case: &str) {
    let (input, name) = case.split_once(':').expect(VAAPI_CASE);
    let codec = CODECS
        .into_iter()
        .find(|c| format!("{c:?}") == name)
        .unwrap_or_else(|| panic!("{VAAPI_CASE}: no codec {name}"));
    let mut gpu = SharedDevice::create(SharedDevice::software_allowed_by_env()).unwrap();
    let on_gpu = match input {
        "gpu" => true,
        "memory" => {
            gpu.caps.nv12_dmabuf_modifiers.clear();
            false
        }
        _ => panic!("{VAAPI_CASE}: no input {input}"),
    };
    vaapi_round_trip(Arc::new(gpu), on_gpu, &[codec]);
}

/// Each of `codecs` that VA-API encodes on `gpu` round trips, one after another, with its input
/// on the GPU or in memory as `on_gpu` says.
fn vaapi_round_trip(gpu: Arc<SharedDevice>, on_gpu: bool, codecs: &[VideoCodecKind]) {
    let Ok(hw) = HwDevice::vulkan(gpu.clone()) else {
        return eprintln!("skipped: no FFmpeg device on the GPU");
    };
    let Some(va) = hw.vaapi() else {
        return eprintln!("skipped: no VA-API on this GPU");
    };
    println!("VA-API on {}: {:?}", va.node.display(), va.encode);
    let dir = std::env::temp_dir().join(format!("clipra-vaapi-{}-{on_gpu}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for &codec in codecs {
        let Some(encoder) = VideoEncoder::available(codec, Some(&hw))
            .into_iter()
            .find(|e| e.backend == EncoderBackend::Vaapi)
        else {
            println!("{codec:?}: VA-API doesn't encode it here");
            continue;
        };
        let path = dir.join(format!("{codec:?}.mp4"));
        let encoded = export(&gpu, codec, &path, |config| {
            VideoEncoder::open_with(encoder, config, Some(&hw))
        });
        assert_eq!(
            encoded,
            Some(Encoded {
                backend: EncoderBackend::Vaapi,
                input_on_gpu: on_gpu,
            }),
            "{codec:?}: VA-API's input on the GPU should be {on_gpu}, the GPU sharing NV12 \
             images as dma-bufs with the modifiers {:x?} (the log says why not)",
            gpu.caps.nv12_dmabuf_modifiers
        );
        println!(
            "{codec:?}: encoded with {}, input on the GPU: {on_gpu}, {} bytes",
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
