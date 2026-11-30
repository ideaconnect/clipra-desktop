//! Golden-image tests for clip transforms (#19) through the render timeline, ported from the
//! mobile `TransformGoldenTest`. The timeline compositor renders offscreen, and each frame is
//! compared with a reference drawn by a 2D canvas (tiny-skia here, Android's Canvas on mobile:
//! both Skia) from the transform's definition, a separate implementation of the same rules, and
//! preview size with export size. Preview and export use this same compositor, so matching at
//! both sizes means they render transforms identically.

mod common;

use clipra_engine::render::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_model::{Fit, Transform};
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

/// One clip over black, from 0 to 1 s.
fn single(source: RenderSource, transform: Transform, width: i32, height: i32) -> RenderTimeline {
    let clip = RenderClip {
        transform,
        ..RenderClip::new("clip", 0, 1_000_000, source)
    };
    timeline(width, height, 1_000_000, vec![RenderLayer::new(vec![clip])])
}

/// The frame at 0.5 s at `width` x `height`.
fn render(gpu: &'static Gpu, source: RenderSource, t: Transform, width: i32, height: i32) -> Image {
    render_once(gpu, &single(source, t, width, height), 500_000)
}

fn picture(image: &Image) -> RenderSource {
    RenderSource::Image(photo(image))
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

/// The expected frame: `pattern` placed following Transform's definition. Scale 1 fits or
/// covers; the picture is mirrored, scaled, turned clockwise and moved, in that order, then
/// cropped in source pixels; drawn with bilinear filtering and no anti-aliasing, as
/// `Canvas.drawBitmap` with `FILTER_BITMAP_FLAG` does.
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
    output.fill_path(&clip, &paint, FillRule::Winding, matrix, None);
    Image::from_pixmap(&output)
}

#[test]
fn untransformed_fills_the_frame_upright() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    let rendered = render(gpu, picture(&pattern), Transform::default(), 540, 960);
    let expected = reference(&pattern, &Transform::default(), 540, 960);
    assert_similar("timeline fill", &expected, &rendered, 16, 0.995);
}

#[test]
fn photo_matches_the_reference() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    let rendered = render(gpu, picture(&pattern), transform(), 1080, 1920);
    let expected = reference(&pattern, &transform(), 1080, 1920);
    assert_similar("timeline photo", &expected, &rendered, 16, 0.995);
}

#[test]
fn video_matches_the_reference() {
    let Some(gpu) = gpu() else { return };
    let source = RenderSource::video(media("quadrants.mp4"), 0);
    let rendered = render(gpu, source, transform(), 1080, 1920);
    let expected = reference(&scenes::quadrants(), &transform(), 1080, 1920);
    // Video is compressed and subsampled, so colours and edges differ a little more.
    assert_similar("timeline video", &expected, &rendered, 48, 0.985);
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
    let rendered = render(gpu, picture(&pattern), other, 1080, 1920);
    let expected = reference(&pattern, &other, 1080, 1920);
    assert_similar("timeline fill flip", &expected, &rendered, 16, 0.995);
}

#[test]
fn a_wrong_flip_is_caught() {
    let Some(gpu) = gpu() else { return };
    // The comparison must be strict enough to see a mirrored picture.
    let pattern = scenes::quadrants();
    let rendered = render(gpu, picture(&pattern), transform(), 1080, 1920);
    let mirrored = Transform {
        flip_horizontal: false,
        ..transform()
    };
    assert!(matched(&reference(&pattern, &mirrored, 1080, 1920), &rendered, 16) < 0.98);
}

#[test]
fn preview_size_matches_export_size() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    let export = render(gpu, picture(&pattern), transform(), 1080, 1920);
    let preview = render(gpu, picture(&pattern), transform(), 540, 960);
    assert_similar(
        "timeline preview vs export",
        &export.scaled(540, 960),
        &preview,
        24,
        0.99,
    );
}
