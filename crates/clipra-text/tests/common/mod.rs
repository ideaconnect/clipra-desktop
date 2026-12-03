//! What the text golden tests share, as in `clipra-gpu`'s tests (ported from the mobile
//! `Offscreen` and `GoldenScenes`): the GPU and a text renderer on it, pictures in memory,
//! frames drawn by the compositor, and how alike two frames are.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use clipra_gpu::compositor::{ClipDraw, Draw, Frame, Layer, Look};
use clipra_gpu::passes::{CopyPass, Passes, TARGET_FORMAT};
use clipra_gpu::{Compositor, SharedDevice, SharedDeviceError, wgpu};
use clipra_model::BlendMode;
use clipra_text::TextRenderer;

pub struct Gpu {
    pub shared: SharedDevice,
    pub passes: Arc<Passes>,
    pub copy: CopyPass,
    pub text: Mutex<TextRenderer>,
}

impl Gpu {
    pub fn device(&self) -> &wgpu::Device {
        &self.shared.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.shared.queue
    }

    /// Runs `f` with the text renderer.
    pub fn text<T>(&self, f: impl FnOnce(&mut TextRenderer) -> T) -> T {
        f(&mut self.text.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// The GPU, or `None` (with a message) on machines without one: tests then have nothing to
/// check. A software rasterizer counts with `CLIPRA_ALLOW_SOFTWARE_GPU=1`.
pub fn gpu() -> Option<&'static Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();
    let gpu =
        GPU.get_or_init(
            || match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
                Ok(shared) => {
                    let passes = Arc::new(Passes::new(&shared.device, TARGET_FORMAT));
                    let copy = CopyPass::new(&shared.device, wgpu::TextureFormat::Rgba8Unorm);
                    let text = Mutex::new(TextRenderer::new(&shared).expect("a text renderer"));
                    println!("GPU: {}", shared.caps.adapter_name);
                    Some(Gpu {
                        shared,
                        passes,
                        copy,
                        text,
                    })
                }
                Err(e @ (SharedDeviceError::NoAdapter | SharedDeviceError::SoftwareOnly(_))) => {
                    eprintln!("skipped, no GPU to draw on: {e}");
                    None
                }
                Err(e) => panic!("{e}"),
            },
        );
    if gpu.is_none() {
        eprintln!("skipped: no GPU");
    }
    gpu.as_ref()
}

/// An 8-bit RGBA picture, top row first, straight alpha (an Android `Bitmap`).
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0; (width * height * 4) as usize],
        }
    }

    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ]
    }

    pub fn rgb(&self, x: u32, y: u32) -> [i32; 3] {
        let p = self.get(x, y);
        [p[0] as i32, p[1] as i32, p[2] as i32]
    }

    pub fn set(&mut self, x: u32, y: u32, p: [u8; 4]) {
        let i = ((y * self.width + x) * 4) as usize;
        self.data[i..i + 4].copy_from_slice(&p);
    }

    /// Pixels between `from` and `to` of the width whose colour `matches`.
    pub fn count(&self, from: f32, to: f32, matches: impl Fn(i32, i32, i32) -> bool) -> usize {
        let (start, end) = (
            (self.width as f32 * from) as u32,
            (self.width as f32 * to) as u32,
        );
        let mut n = 0;
        for y in 0..self.height {
            for x in start..end {
                let [r, g, b] = self.rgb(x, y);
                if matches(r, g, b) {
                    n += 1;
                }
            }
        }
        n
    }

    /// The picture as the mobile compositor sees a drawn bitmap: Android keeps bitmaps
    /// premultiplied, `GLUtils.texImage2D` uploads them so, and the compositor reads its
    /// pictures as straight alpha, so semi-transparent pixels are multiplied by their alpha
    /// twice.
    pub fn as_uploaded_on_mobile(&self) -> Image {
        let mut out = self.clone();
        for p in out.data.as_chunks_mut::<4>().0 {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        out
    }

    pub fn from_pixmap(pixmap: &tiny_skia::Pixmap) -> Image {
        // Opaque pictures only: premultiplied and straight are the same.
        Image {
            width: pixmap.width(),
            height: pixmap.height(),
            data: pixmap.data().to_vec(),
        }
    }
}

pub fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A golden picture of the mobile app, from `tests/golden`.
pub fn golden(path: &str) -> Option<Image> {
    let file = std::fs::File::open(workspace().join("tests/golden").join(path)).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("read the golden's header");
    let mut buf = vec![0; reader.output_buffer_size().expect("golden size")];
    let info = reader.next_frame(&mut buf).expect("decode the golden");
    let (width, height) = (info.width, info.height);
    let data = match info.color_type {
        png::ColorType::Rgba => buf[..(width * height * 4) as usize].to_vec(),
        png::ColorType::Rgb => buf[..(width * height * 3) as usize]
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        other => panic!("golden {path} is {other:?}"),
    };
    Some(Image {
        width,
        height,
        data,
    })
}

/// Saves `image` where a failing test leaves what it drew, and says where.
pub fn save(name: &str, image: &Image) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("text-goldens");
    std::fs::create_dir_all(&dir).expect("make the output folder");
    let path = dir.join(format!("{name}.png"));
    let file = std::fs::File::create(&path).expect("create the png");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("write the png header");
    writer
        .write_image_data(&image.data)
        .expect("write the png data");
    path
}

/// A picture as a texture (`Rgba8Unorm`, as an uploaded Android bitmap).
pub fn upload(gpu: &Gpu, image: &Image) -> wgpu::Texture {
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("picture"),
        size: wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue().write_texture(
        texture.as_image_copy(),
        &image.data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(image.width * 4),
            rows_per_image: Some(image.height),
        },
        texture.size(),
    );
    texture
}

/// Frame-sized pictures drawn over each other by the compositor, L1 first, over black, read
/// back as 8-bit RGBA (the mobile `Offscreen.render` of a timeline of full-frame clips).
pub fn composite(gpu: &Gpu, width: u32, height: u32, pictures: &[&wgpu::Texture]) -> Image {
    let device = gpu.device();
    let views: Vec<wgpu::TextureView> = pictures
        .iter()
        .map(|t| t.create_view(&Default::default()))
        .collect();
    let (w, h) = (width as f32, height as f32);
    let layers = views
        .iter()
        .zip(pictures)
        .map(|(view, picture)| Layer {
            draws: vec![Draw::Clip(ClipDraw {
                picture: view,
                size: [picture.width(), picture.height()],
                corners: [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]],
                crop: [0.0; 4],
                opacity: 1.0,
                blend: BlendMode::Normal,
                cell: None,
                look: Look::default(),
            })],
        })
        .collect();
    let frame = Frame {
        background: [0.0; 3],
        fills: Vec::new(),
        time: 0.5,
        layers,
    };
    let mut compositor = Compositor::new(device, gpu.passes.clone(), width, height);
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("output"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let output_view = output.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    compositor.encode(device, &mut encoder, &frame);
    gpu.copy
        .encode(device, &mut encoder, compositor.output(), &output_view);
    gpu.queue().submit([encoder.finish()]);
    read(gpu, &output)
}

/// Reads an `Rgba8Unorm` texture back.
pub fn read(gpu: &Gpu, texture: &wgpu::Texture) -> Image {
    let (w, h) = (texture.width(), texture.height());
    let padded = (w * 4).div_ceil(256) * 256;
    let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: padded as u64 * h as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        texture.size(),
    );
    gpu.queue().submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map the readback buffer"));
    gpu.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wait for the GPU");
    let data = buffer
        .slice(..)
        .get_mapped_range()
        .expect("map the readback buffer");
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h as usize {
        out.extend_from_slice(&data[row * padded as usize..row * padded as usize + w as usize * 4]);
    }
    Image {
        width: w,
        height: h,
        data: out,
    }
}

/// The share of pixels within `tolerance` on every channel (the mobile `Offscreen.match`).
pub fn matched(expected: &Image, actual: &Image, tolerance: i32) -> f64 {
    assert_eq!(
        (expected.width, expected.height),
        (actual.width, actual.height),
        "frame size"
    );
    let count = (expected.width * expected.height) as usize;
    let close = expected
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(actual.data.as_chunks::<4>().0)
        .filter(|(a, b)| (0..3).all(|c| (a[c] as i32 - b[c] as i32).abs() <= tolerance))
        .count();
    close as f64 / count as f64
}

/// How far apart the colours of two frames are, wherever each colour sits (#200): the earth
/// mover's distance between each channel's histograms, the worst channel, in levels, for the
/// whole frame and the worst cell of a grid (the mobile `Offscreen.likeness`).
#[derive(Clone, Copy, Debug)]
pub struct Likeness {
    pub frame: f64,
    pub region: f64,
}

impl Likeness {
    /// Per-pixel noise (grain), or thin lines that rounding draws or leaves out.
    pub const FINE: Likeness = Likeness {
        frame: 2.0,
        region: 5.0,
    };
    /// Random offsets and shapes: glitch bands, the shake, the ragged edges of burn and ink.
    pub const COARSE: Likeness = Likeness {
        frame: 8.0,
        region: 45.0,
    };

    pub fn within(&self, limit: Likeness) -> bool {
        self.frame <= limit.frame && self.region <= limit.region
    }
}

impl std::fmt::Display for Likeness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "frame {:.2}, region {:.2}", self.frame, self.region)
    }
}

pub fn likeness(expected: &Image, actual: &Image) -> Likeness {
    let (columns, rows) = (3, 4);
    let (width, height) = (expected.width, expected.height);
    assert_eq!((width, height), (actual.width, actual.height), "frame size");
    let mut region = 0.0f64;
    for row in 0..rows {
        for column in 0..columns {
            region = region.max(distance(
                expected,
                actual,
                column * width / columns,
                row * height / rows,
                (column + 1) * width / columns,
                (row + 1) * height / rows,
            ));
        }
    }
    Likeness {
        frame: distance(expected, actual, 0, 0, width, height),
        region,
    }
}

fn distance(a: &Image, b: &Image, left: u32, top: u32, right: u32, bottom: u32) -> f64 {
    let count = ((right - left) * (bottom - top)) as f64;
    let mut worst = 0.0f64;
    for channel in 0..3 {
        // a counts up and b counts down, so the running sum is the gap between the two
        // cumulative histograms; in one dimension its area is the earth mover's distance.
        let mut histogram = [0i64; 256];
        for y in top..bottom {
            for x in left..right {
                histogram[a.get(x, y)[channel] as usize] += 1;
                histogram[b.get(x, y)[channel] as usize] -= 1;
            }
        }
        let mut gap = 0i64;
        let mut area = 0i64;
        for level in histogram.iter().take(255) {
            gap += level;
            area += gap.abs();
        }
        worst = worst.max(area as f64 / count);
    }
    worst
}

/// The design's preview scene (design/canvas/Filters.dc.html), drawn as the mobile
/// `GoldenScenes.sunset` draws it with Android's Canvas (Skia); tiny-skia is a port of the same
/// rasterizer.
pub mod scenes {
    use tiny_skia::{
        Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, Rect,
        SpreadMode, Transform,
    };

    use super::Image;

    fn argb(c: u32) -> Color {
        Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
    }

    fn solid(color: u32) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color(argb(color));
        paint.anti_alias = true;
        paint
    }

    fn oval(pixmap: &mut Pixmap, l: f32, t: f32, r: f32, b: f32, color: u32) {
        let path = PathBuilder::from_oval(Rect::from_ltrb(l, t, r, b).unwrap()).unwrap();
        pixmap.fill_path(
            &path,
            &solid(color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    /// `Canvas.drawRoundRect`: elliptical corners (`rx`, `ry`), as cubic quarter ellipses.
    #[allow(clippy::too_many_arguments)]
    fn round_rect(pixmap: &mut Pixmap, l: f32, t: f32, r: f32, b: f32, rx: f32, ry: f32, c: u32) {
        // Skia shrinks radii that don't fit.
        let scale = ((r - l) / (2.0 * rx)).min((b - t) / (2.0 * ry)).min(1.0);
        let (rx, ry) = (rx * scale, ry * scale);
        let k = 0.552_284_8;
        let mut p = PathBuilder::new();
        p.move_to(l + rx, t);
        p.line_to(r - rx, t);
        p.cubic_to(r - rx + rx * k, t, r, t + ry - ry * k, r, t + ry);
        p.line_to(r, b - ry);
        p.cubic_to(r, b - ry + ry * k, r - rx + rx * k, b, r - rx, b);
        p.line_to(l + rx, b);
        p.cubic_to(l + rx - rx * k, b, l, b - ry + ry * k, l, b - ry);
        p.line_to(l, t + ry);
        p.cubic_to(l, t + ry - ry * k, l + rx - rx * k, t, l + rx, t);
        p.close();
        pixmap.fill_path(
            &p.finish().unwrap(),
            &solid(c),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    /// The design's preview scene: a sunset sky, the sun, two hills and a person.
    pub fn sunset(width: u32, height: u32) -> Image {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let (w, h) = (width as f32, height as f32);
        let mut paint = Paint {
            shader: LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(0.0, h),
                [0xFF23305C, 0xFF6B4D7A, 0xFFD9785A, 0xFFF3B064]
                    .iter()
                    .zip([0.0, 0.36, 0.66, 1.0])
                    .map(|(c, p)| GradientStop::new(p, argb(*c)))
                    .collect(),
                SpreadMode::Pad,
                Transform::identity(),
            )
            .expect("a gradient"),
            ..Default::default()
        };
        paint.anti_alias = true;
        pixmap.fill_rect(
            Rect::from_ltrb(0.0, 0.0, w, h).unwrap(),
            &paint,
            Transform::identity(),
            None,
        );
        let sun = 0.24 * w;
        let p = &mut pixmap;
        oval(
            p,
            0.62 * w,
            0.30 * h,
            0.62 * w + sun,
            0.30 * h + sun,
            0xFFFFE6A8,
        );
        oval(p, -0.30 * w, 0.64 * h, 0.65 * w, 1.14 * h, 0xFF4A3355);
        oval(p, 0.25 * w, 0.72 * h, 1.40 * w, 1.22 * h, 0xFF22192E);
        round_rect(
            p,
            0.21 * w,
            0.74 * h,
            0.79 * w,
            1.06 * h,
            0.28 * w,
            0.15 * h,
            0xFF2F4A7A,
        );
        p.fill_rect(
            Rect::from_ltrb(0.45 * w, 0.66 * h, 0.55 * w, 0.76 * h).unwrap(),
            &solid(0xFFB97A5B),
            Transform::identity(),
            None,
        );
        oval(p, 0.37 * w, 0.50 * h, 0.63 * w, 0.68 * h, 0xFFC98B6B);
        round_rect(
            p,
            0.36 * w,
            0.485 * h,
            0.64 * w,
            0.57 * h,
            0.14 * w,
            0.04 * h,
            0xFF2B1E1A,
        );
        Image::from_pixmap(&pixmap)
    }
}
