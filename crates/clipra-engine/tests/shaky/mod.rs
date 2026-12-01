//! Handheld-looking test footage with known motion (the mobile `StabilizerTest`'s clip): a still
//! picture shaken ten times a second around a slow pan to the right, zoomed in to keep its edges
//! hidden, encoded as H.264. Mobile shakes MediaPipe's test portrait through its own export; here
//! the picture is made (soft coloured blobs of all sizes, like the detail of a street) and moved
//! by the same keyframes, so the footage needs no download and no compositor.

#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use clipra_engine::encode_frame::EncodeBridge;
use clipra_gpu::SharedDevice;
use clipra_media::{HwDevice, MediaError, Muxer, VideoCodecKind, VideoEncoder, VideoEncoderConfig};
use clipra_model::kotlin::sin;
use clipra_model::{Clip, ClipType, Easing, Keyframe, Keyframed, MediaRef, Transform};

pub const FPS: i32 = 30;

/// The photo clip of the mobile test: shaken around a slow pan by 31 keyframes, 3 s.
pub fn shaken_photo() -> Clip {
    shaken_photo_for(3)
}

/// The mobile test's shake and pan kept up for `seconds`.
pub fn shaken_photo_for(seconds: i64) -> Clip {
    let shake = Keyframed::with_keyframes(
        Transform {
            scale: 1.15,
            ..Transform::default()
        },
        (0..=seconds * 10)
            .map(|i| {
                let t = i as f32 / 10.0;
                Keyframe::with_easing(
                    i * 100_000,
                    Transform {
                        x: 0.02 * t + 0.012 * sin(t * 17.0) + 0.006 * sin(t * 41.0),
                        y: 0.008 * sin(t * 13.0 + 1.0),
                        scale: 1.15,
                        ..Transform::default()
                    },
                    Easing::Linear,
                )
            })
            .collect(),
    );
    let mut photo = Clip::new("p", ClipType::Photo, 0, seconds * 1_000_000);
    photo.source = Some(MediaRef::new("portrait", 0, 0));
    photo.transform = shake;
    photo
}

/// A small deterministic generator (SplitMix64) for the picture.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// The picture, `width` x `height` RGB from 0 to 1: soft blobs of all sizes and colours, as
/// dense at the analysis size as the mobile estimator test's scene.
pub fn picture(width: usize, height: usize) -> Vec<[f32; 3]> {
    let scale = width as f32 / 320.0;
    let area = (width as f32 / scale + 80.0) * (height as f32 / scale + 80.0);
    let count = (area * 260.0 / (400.0 * 260.0)) as usize;
    let mut random = Random(7);
    let mut out = vec![[0.5f32; 3]; width * height];
    for _ in 0..count {
        let bx = random.next() * (width as f32 + 80.0 * scale) - 40.0 * scale;
        let by = random.next() * (height as f32 + 80.0 * scale) - 40.0 * scale;
        let r = (2.0 + random.next() * 10.0) * scale;
        let a = random.next() * 2.0 - 1.0;
        let tint = [
            0.6 + 0.8 * random.next(),
            0.6 + 0.8 * random.next(),
            0.6 + 0.8 * random.next(),
        ];
        let reach = 3.0 * r;
        let x0 = (bx - reach).max(0.0) as usize;
        let x1 = ((bx + reach).ceil() as usize).min(width);
        let y0 = (by - reach).max(0.0) as usize;
        let y1 = ((by + reach).ceil() as usize).min(height);
        for y in y0..y1 {
            for x in x0..x1 {
                let (dx, dy) = (x as f32 - bx, y as f32 - by);
                let d2 = (dx * dx + dy * dy) / (r * r);
                if d2 < 9.0 {
                    let v = 0.25 * a * (-d2).exp();
                    let p = &mut out[y * width + x];
                    for c in 0..3 {
                        p[c] += v * tint[c];
                    }
                }
            }
        }
    }
    for p in &mut out {
        for c in p.iter_mut() {
            *c = c.clamp(0.0, 1.0);
        }
    }
    out
}

/// `photo` at `transform` on a `width` x `height` frame as RGBA: the picture fills the frame,
/// is zoomed by the transform's scale about its centre and moved by its x and y (fractions of
/// the frame's width and height).
/// With `noise`, each value is moved by up to that many levels of 255, differently in each
/// frame (`seed`), as a camera's sensor does.
fn render(
    photo: &[[f32; 3]],
    width: usize,
    height: usize,
    transform: &Transform,
    noise: f32,
    seed: u64,
) -> Vec<u8> {
    let mut out = vec![255u8; width * height * 4];
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let (mx, my) = (transform.x * width as f32, transform.y * height as f32);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows = height.div_ceil(threads);
    std::thread::scope(|scope| {
        for (band, chunk) in out.chunks_mut(rows * width * 4).enumerate() {
            scope.spawn(move || {
                for (k, px) in chunk.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let i = band * rows * width + k;
                    let (x, y) = ((i % width) as f32 + 0.5, (i / width) as f32 + 0.5);
                    let sx = ((x - cx - mx) / transform.scale + cx - 0.5)
                        .clamp(0.0, width as f32 - 1.001);
                    let sy = ((y - cy - my) / transform.scale + cy - 0.5)
                        .clamp(0.0, height as f32 - 1.001);
                    let (x0, y0) = (sx as usize, sy as usize);
                    let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
                    let at = |xx: usize, yy: usize| photo[yy * width + xx];
                    let (a, b) = (at(x0, y0), at(x0 + 1, y0));
                    let (c, d) = (at(x0, y0 + 1), at(x0 + 1, y0 + 1));
                    let mut grain = Random(seed ^ (i as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
                    for ch in 0..3 {
                        let top = a[ch] + (b[ch] - a[ch]) * fx;
                        let bottom = c[ch] + (d[ch] - c[ch]) * fx;
                        let shift = if noise > 0.0 {
                            (grain.next() * 2.0 - 1.0) * noise
                        } else {
                            0.0
                        };
                        px[ch] = ((top + (bottom - top) * fy) * 255.0 + shift)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
    });
    out
}

/// Writes `clip`'s picture moving by its transform as an H.264 file at `path`, `width` x
/// `height` at 30 fps for the clip's duration; the encoder used.
pub fn write_clip(
    gpu: &Arc<SharedDevice>,
    hw: Option<&HwDevice>,
    clip: &Clip,
    width: u32,
    height: u32,
    path: &Path,
) -> &'static str {
    write_clip_with(
        gpu,
        hw,
        clip,
        (width, height),
        VideoCodecKind::H264,
        0.0,
        path,
    )
}

/// [`write_clip`] in `codec` with sensor `noise` (levels of 255).
pub fn write_clip_with(
    gpu: &Arc<SharedDevice>,
    hw: Option<&HwDevice>,
    clip: &Clip,
    (width, height): (u32, u32),
    codec: VideoCodecKind,
    noise: f32,
    path: &Path,
) -> &'static str {
    let photo = picture(width as usize, height as usize);
    let config = VideoEncoderConfig {
        codec,
        width: width as i32,
        height: height as i32,
        fps: FPS,
        bitrate: (width as i64 * height as i64 * 8).max(16_000_000),
        gop: FPS,
    };
    let mut video = VideoEncoder::open(config, hw).expect("an encoder");
    let mut muxer = Muxer::create(path).unwrap();
    let stream = muxer.add_video(&video).unwrap();
    muxer.start().unwrap();
    let mut bridge = EncodeBridge::new(gpu.clone()).unwrap();
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shaky frame"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let frames = clip.duration_us * FPS as i64 / 1_000_000;
    for i in 0..frames {
        let time_us = i * 1_000_000 / FPS as i64;
        let rgba = render(
            &photo,
            width as usize,
            height as usize,
            &clip.transform_at(time_us),
            noise,
            i as u64,
        );
        gpu.queue.write_texture(
            target.as_image_copy(),
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            target.size(),
        );
        let input = video.input_frame().unwrap();
        bridge.fill(&view, (width, height), &input).unwrap();
        video.send(Some((&input, i))).unwrap();
        while let Ok(Some(p)) = video.receive() {
            muxer.write(stream, p).unwrap();
        }
    }
    video.send(None).unwrap();
    loop {
        match video.receive() {
            Ok(Some(p)) => muxer.write(stream, p).unwrap(),
            Ok(None) => continue,
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    muxer.finish().unwrap();
    video.name
}
