//! Clip transforms (#19) and mosaic cells (#17), ported from the mobile `TransformGoldenTest`
//! and `MosaicGoldenTest`. Each frame is compared with a reference drawn by a 2D canvas
//! (tiny-skia here, Android's Canvas on mobile: both Skia) from the transform's definition, a
//! separate implementation of the same rules, and preview size with export size.

mod common;

use clipra_gpu::compositor::Draw;
use clipra_model::{Cells, Fit, Format, Layout, Transform};
use common::*;
use tiny_skia::{
    Color, FillRule, FilterQuality, IntSize, Paint, Path, PathBuilder, Pattern, Pixmap, Rect,
    SpreadMode,
};

/// Moved, scaled, turned, mirrored and cropped on every side.
fn transform() -> Transform {
    Transform {
        x: 0.12,
        y: -0.08,
        scale: 0.55,
        rotation: 30.0,
        crop_left: 0.1,
        crop_top: 0.05,
        crop_right: 0.2,
        crop_bottom: 0.15,
        flip_horizontal: true,
        fit: Fit::Fit,
        ..Default::default()
    }
}

fn pixmap(image: &Image) -> Pixmap {
    Pixmap::from_vec(
        image.data.clone(),
        IntSize::from_wh(image.width, image.height).unwrap(),
    )
    .unwrap()
}

fn rect_path(l: f32, t: f32, r: f32, b: f32) -> Path {
    PathBuilder::from_rect(Rect::from_ltrb(l, t, r, b).unwrap())
}

/// Draws `pattern` through `matrix`, cut to `clip` (in the pattern's own pixels), with bilinear
/// filtering and no anti-aliasing, as `Canvas.drawBitmap` with `FILTER_BITMAP_FLAG` does.
fn draw_pattern(target: &mut Pixmap, pattern: &Image, matrix: tiny_skia::Transform, clip: &Path) {
    let source = pixmap(pattern);
    let paint = Paint {
        shader: Pattern::new(
            source.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.0,
            tiny_skia::Transform::identity(),
        ),
        anti_alias: false,
        ..Default::default()
    };
    target.fill_path(clip, &paint, FillRule::Winding, matrix, None);
}

/// The expected frame: `pattern` placed following Transform's definition. Scale 1 fits or
/// covers; the picture is mirrored, scaled, turned clockwise and moved, in that order, then
/// cropped in source pixels.
fn reference(pattern: &Image, t: &Transform, width: u32, height: u32) -> Image {
    let mut output = Pixmap::new(width, height).unwrap();
    output.fill(Color::BLACK);
    let (sw, sh) = (pattern.width as f32, pattern.height as f32);
    let horizontal = width as f32 / sw;
    let vertical = height as f32 / sh;
    let base = if t.fit == Fit::Fit {
        horizontal.min(vertical)
    } else {
        horizontal.max(vertical)
    };
    let scale = base * t.scale;
    let matrix = tiny_skia::Transform::from_translate(-sw / 2.0, -sh / 2.0)
        .post_scale(
            if t.flip_horizontal { -scale } else { scale },
            if t.flip_vertical { -scale } else { scale },
        )
        .post_rotate(t.rotation)
        .post_translate(width as f32 * (0.5 + t.x), height as f32 * (0.5 + t.y));
    let clip = rect_path(
        t.crop_left * sw,
        t.crop_top * sh,
        (1.0 - t.crop_right) * sw,
        (1.0 - t.crop_bottom) * sh,
    );
    draw_pattern(&mut output, pattern, matrix, &clip);
    Image::from_pixmap(&output)
}

fn render_one(gpu: &Gpu, picture: &Texture, t: &Transform, width: u32, height: u32) -> Image {
    let clip = placed(picture, [width, height], t);
    render(
        gpu,
        width,
        height,
        &frame(0.5, vec![layer(Draw::Clip(clip))]),
    )
}

/// At least `share` of the pixels within `tolerance` on every channel.
fn assert_similar(what: &str, expected: &Image, actual: &Image, tolerance: i32, share: f64) {
    let m = matched(expected, actual, tolerance);
    println!("{what}: {m:.4} of pixels match");
    if m < share {
        save(&format!("{what}-expected"), expected);
        save(&format!("{what}-actual"), actual);
    }
    assert!(m >= share, "{what}: only {m:.4} of pixels match");
}

#[test]
fn untransformed_fills_the_frame_upright() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    let picture = upload(gpu, &pattern);
    let rendered = render_one(gpu, &picture, &Transform::default(), 540, 960);
    let expected = reference(&pattern, &Transform::default(), 540, 960);
    assert_similar("transform-fill", &expected, &rendered, 16, 0.995);
}

#[test]
fn photo_matches_the_reference() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    let picture = upload(gpu, &pattern);
    let rendered = render_one(gpu, &picture, &transform(), 1080, 1920);
    let expected = reference(&pattern, &transform(), 1080, 1920);
    assert_similar("transform-photo", &expected, &rendered, 16, 0.995);
}

#[test]
fn fill_and_flip_vertically_match_the_reference() {
    let Some(gpu) = gpu() else { return };
    let other = Transform {
        scale: 1.3,
        rotation: -100.0,
        flip_vertical: true,
        y: 0.1,
        ..Default::default()
    };
    let pattern = scenes::quadrants();
    let picture = upload(gpu, &pattern);
    let rendered = render_one(gpu, &picture, &other, 1080, 1920);
    let expected = reference(&pattern, &other, 1080, 1920);
    assert_similar("transform-fill-flip", &expected, &rendered, 16, 0.995);
}

#[test]
fn a_wrong_flip_is_caught() {
    let Some(gpu) = gpu() else { return };
    // The comparison must be strict enough to see a mirrored picture.
    let pattern = scenes::quadrants();
    let picture = upload(gpu, &pattern);
    let rendered = render_one(gpu, &picture, &transform(), 1080, 1920);
    let mirrored = reference(
        &pattern,
        &Transform {
            flip_horizontal: false,
            ..transform()
        },
        1080,
        1920,
    );
    assert!(matched(&mirrored, &rendered, 16) < 0.98);
}

#[test]
fn preview_size_matches_export_size() {
    let Some(gpu) = gpu() else { return };
    let picture = upload(gpu, &scenes::quadrants());
    let export = render_one(gpu, &picture, &transform(), 1080, 1920);
    let preview = render_one(gpu, &picture, &transform(), 540, 960);
    assert_similar(
        "transform-preview-vs-export",
        &export.scaled(540, 960),
        &preview,
        24,
        0.99,
    );
}

#[test]
fn video_matches_the_reference() {
    let Some(gpu) = gpu() else { return };
    let Some(video) = video::first_frame(gpu, "quadrants.mp4") else {
        return;
    };
    let rendered = render_one(gpu, &video, &transform(), 1080, 1920);
    let expected = reference(&scenes::quadrants(), &transform(), 1080, 1920);
    // Video is compressed and subsampled, so colours and edges differ a little more.
    assert_similar("transform-video", &expected, &rendered, 48, 0.985);
}

// Mosaic layouts on the GPU (#17).

fn grid() -> Format {
    Format {
        layout: Layout::Grid2x2,
        ..Default::default()
    }
}

fn cell_of(format: &Format, i: i32) -> [f32; 4] {
    let c = Cells::rect(format, Some(i)).unwrap();
    [c.left, c.top, c.width, c.height]
}

#[test]
fn a_two_by_two_project_shows_four_cells() {
    let Some(gpu) = gpu() else { return };
    // Four wide pictures, one per cell, each filling its cell as a clip added to the mosaic.
    let colours = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];
    let pictures: Vec<Texture> = colours
        .iter()
        .map(|c| upload(gpu, &Image::solid(320, 240, *c)))
        .collect();
    let format = grid();
    let layers = pictures
        .iter()
        .enumerate()
        .map(|(i, p)| {
            layer(Draw::Clip(placed_in(
                p,
                [540, 960],
                &Transform::default(),
                Some(cell_of(&format, i as i32)),
            )))
        })
        .collect();
    let rendered = render(gpu, 540, 960, &frame(0.5, layers));
    let mut expected = Pixmap::new(540, 960).unwrap();
    for (i, [r, g, b]) in colours.iter().enumerate() {
        let [left, top, width, height] = cell_of(&format, i as i32);
        let mut paint = Paint::default();
        paint.set_color_rgba8(*r, *g, *b, 255);
        expected.fill_rect(
            Rect::from_ltrb(
                left * 540.0,
                top * 960.0,
                (left + width) * 540.0,
                (top + height) * 960.0,
            )
            .unwrap(),
            &paint,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    assert_similar(
        "mosaic-four-cells",
        &Image::from_pixmap(&expected),
        &rendered,
        8,
        0.995,
    );
}

#[test]
fn a_moved_clip_is_cut_at_its_cell() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    let picture = upload(gpu, &pattern);
    // Cell 1 of a 2 x 2 9:16 frame: the top right quarter.
    let cell = cell_of(&grid(), 1);
    let t = Transform {
        x: 0.2,
        y: 0.15,
        scale: 1.4,
        rotation: 20.0,
        ..Default::default()
    };
    let clip = placed_in(&picture, [540, 960], &t, Some(cell));
    let rendered = render(gpu, 540, 960, &frame(0.5, vec![layer(Draw::Clip(clip))]));

    // The rule: laid out as if the cell were the frame, then cut to the cell.
    let [l, t0, w, h] = cell;
    let (left, top, width, height) = (l * 540.0, t0 * 960.0, w * 540.0, h * 960.0);
    let mut expected = Pixmap::new(540, 960).unwrap();
    expected.fill(Color::BLACK);
    let (pw, ph) = (pattern.width as f32, pattern.height as f32);
    let scale = (width / pw).max(height / ph) * t.scale;
    let matrix = tiny_skia::Transform::from_translate(-pw / 2.0, -ph / 2.0)
        .post_scale(scale, scale)
        .post_rotate(t.rotation)
        .post_translate(left + width * (0.5 + t.x), top + height * (0.5 + t.y));
    // The cell, in the pattern's own pixels: the whole pattern, cut by the cell's mask.
    let mut mask = tiny_skia::Mask::new(540, 960).unwrap();
    mask.fill_path(
        &rect_path(left, top, left + width, top + height),
        FillRule::Winding,
        false,
        tiny_skia::Transform::identity(),
    );
    let source = pixmap(&pattern);
    let paint = Paint {
        shader: Pattern::new(
            source.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.0,
            tiny_skia::Transform::identity(),
        ),
        anti_alias: false,
        ..Default::default()
    };
    expected.fill_path(
        &rect_path(0.0, 0.0, pw, ph),
        &paint,
        FillRule::Winding,
        matrix,
        Some(&mask),
    );
    assert_similar(
        "mosaic-cut-to-the-cell",
        &Image::from_pixmap(&expected),
        &rendered,
        16,
        0.995,
    );
    // Nothing outside the cell: the other three quarters are background.
    for (x, y) in [(10, 10), (260, 470), (10, 950), (530, 950), (280, 490)] {
        let p = rendered.rgb(x, y);
        assert!(p[0] + p[1] + p[2] < 24, "({x}, {y}) shows the clip");
    }
}

/// The first frame of a test video (in tests/golden, as the mobile assets keep it), decoded in software by FFmpeg and converted to RGB on the
/// GPU, for tests that need a decoded frame.
mod video {
    use clipra_gpu::nv12::{Planes, YuvColor, YuvMatrix, YuvRange, YuvToRgb};
    use clipra_gpu::wgpu;
    use clipra_media::{Demuxer, StreamKind, VideoDecoder};

    use super::{Gpu, Texture};

    pub fn first_frame(gpu: &Gpu, name: &str) -> Option<Texture> {
        let path = super::workspace().join("tests/golden").join(name);
        if !path.exists() {
            eprintln!("skipped: no {}", path.display());
            return None;
        }
        let mut demuxer = Demuxer::open(&path).expect("open the video");
        let stream = demuxer
            .best_stream(StreamKind::Video)
            .expect("a video stream");
        let mut decoder = VideoDecoder::new(&demuxer, stream, None).expect("a decoder");
        let frame = loop {
            let packet = demuxer.read().expect("read a packet");
            match &packet {
                Some(p) if p.stream_index() != stream => continue,
                _ => {}
            }
            decoder.send(packet.as_ref()).expect("decode");
            if let Some(frame) = decoder.receive().expect("a frame") {
                break frame;
            }
        };
        let (w, h) = (frame.width() as u32, frame.height() as u32);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        // 8-bit 4:2:0 in planes; the chroma interleaved as NV12.
        let (y, ys) = frame.plane(0).expect("luma");
        let (u, us) = frame.plane(1).expect("cb");
        let (v, vs) = frame.plane(2).expect("cr");
        let mut luma = Vec::with_capacity((w * h) as usize);
        for row in 0..h as usize {
            luma.extend_from_slice(&y[row * ys..row * ys + w as usize]);
        }
        let mut chroma = Vec::with_capacity((cw * ch * 2) as usize);
        for row in 0..ch as usize {
            for col in 0..cw as usize {
                chroma.push(u[row * us + col]);
                chroma.push(v[row * vs + col]);
            }
        }
        let plane = |w: u32, h: u32, format, data: &[u8], texel: u32| {
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("plane"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            gpu.queue().write_texture(
                texture.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * texel),
                    rows_per_image: Some(h),
                },
                texture.size(),
            );
            texture.create_view(&Default::default())
        };
        let y_view = plane(w, h, wgpu::TextureFormat::R8Unorm, &luma, 1);
        let uv_view = plane(cw, ch, wgpu::TextureFormat::Rg8Unorm, &chroma, 2);
        let rgb = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("decoded"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = rgb.create_view(&Default::default());
        let color = frame.color();
        // AVColorSpace: BT.470BG and SMPTE 170M are BT.601, 9 and 10 BT.2020. Untagged
        // (the mobile test video) is BT.601 at SD sizes and BT.709 above, as players read it.
        let matrix = match color.matrix {
            5 | 6 => YuvMatrix::Bt601,
            9 | 10 => YuvMatrix::Bt2020,
            1 => YuvMatrix::Bt709,
            _ if h < 720 => YuvMatrix::Bt601,
            _ => YuvMatrix::Bt709,
        };
        let range = if color.is_full_range() {
            YuvRange::Full
        } else {
            YuvRange::Limited
        };
        let convert = YuvToRgb::new(gpu.device(), wgpu::TextureFormat::Rgba16Float);
        let mut encoder = gpu.device().create_command_encoder(&Default::default());
        convert.encode(
            gpu.device(),
            &mut encoder,
            &Planes {
                y: &y_view,
                uv: &uv_view,
                picture: [w, h],
            },
            &view,
            &YuvColor {
                matrix,
                range,
                ..YuvColor::default()
            },
        );
        gpu.queue().submit([encoder.finish()]);
        Some(Texture {
            texture: rgb,
            view,
            size: [w, h],
        })
    }
}
