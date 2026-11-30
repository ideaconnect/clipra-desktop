//! Mosaic layouts on the GPU (#17), ported from the mobile `MosaicGoldenTest`: a 2x2 project
//! with four clips renders four cells through the same compositor as preview and export, each
//! picture filling its cell and nothing spilling into the next. A moved and enlarged clip is
//! cut at its cell's edges, as a canvas reference of the rule draws it.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use clipra_engine::render::{
    MediaResolver, Picture, ProjectRender, RenderClip, RenderLayer, RenderTimeline,
};
use clipra_model::{
    Cells, Clip, ClipType, EditCommand, Format, Layout, MediaAsset, MediaKind, MediaRef, Project,
    TextSpec, Transform,
};
use common::*;
use tiny_skia::{
    FillRule, FilterQuality, IntSize, Paint, PathBuilder, Pattern, Pixmap, Rect, SpreadMode,
};

const COLOURS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];

/// Each media `m<i>` a wide picture in colour `i`.
struct Resolver;

impl MediaResolver for Resolver {
    fn source(&self, _asset: &MediaAsset) -> Option<PathBuf> {
        None
    }

    fn image(&self, asset: &MediaAsset) -> Option<Picture> {
        let i: usize = asset.id.strip_prefix('m')?.parse().ok()?;
        Some(photo(&Image::solid(320, 240, COLOURS[i])))
    }

    fn text(&self, _spec: &Arc<TextSpec>, _card: bool, _w: i32, _h: i32) -> Option<Picture> {
        None
    }
}

#[test]
fn a_two_by_two_project_shows_four_cells() {
    let Some(gpu) = gpu() else { return };
    // Four wide pictures, one per cell, imported as the editor imports them.
    let mut project = Project {
        format: Format {
            layout: Layout::Grid2x2,
            ..Format::default()
        },
        ..Project::new("mosaic", "Mosaic")
    };
    for i in 0..COLOURS.len() {
        project.media.push(MediaAsset::new(
            format!("m{i}"),
            format!("file://m{i}"),
            MediaKind::Photo,
        ));
        let clip = Clip {
            source: Some(MediaRef::new(format!("m{i}"), 0, 0)),
            ..Clip::new(format!("c{i}"), ClipType::Photo, 0, 1_000_000)
        };
        project = clipra_model::AddToMosaic::new(clip, format!("L{}", i + 2))
            .apply(&project)
            .expect("added to the mosaic");
    }
    let timeline = ProjectRender::timeline_with(
        &project,
        &Resolver,
        540,
        960,
        project.format.frame_rate.fps(),
    );
    let frame = render_once(gpu, &timeline, 500_000);

    let mut expected = Pixmap::new(540, 960).unwrap();
    for (cell, [r, g, b]) in COLOURS.iter().enumerate() {
        let rect = Cells::rect(&project.format, Some(cell as i32)).unwrap();
        let mut paint = Paint::default();
        paint.set_color_rgba8(*r, *g, *b, 255);
        expected.fill_rect(
            Rect::from_ltrb(
                rect.left * 540.0,
                rect.top * 960.0,
                (rect.left + rect.width) * 540.0,
                (rect.top + rect.height) * 960.0,
            )
            .unwrap(),
            &paint,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    assert_similar(
        "mosaic four cells",
        &Image::from_pixmap(&expected),
        &frame,
        8,
        0.995,
    );
}

#[test]
fn a_moved_clip_is_cut_at_its_cell() {
    let Some(gpu) = gpu() else { return };
    let pattern = scenes::quadrants();
    // Cell 1 of a 2x2 9:16 frame: the top right quarter.
    let format = Format {
        layout: Layout::Grid2x2,
        ..Format::default()
    };
    let cell = Cells::rect(&format, Some(1)).unwrap();
    let transform = Transform {
        x: 0.2,
        y: 0.15,
        scale: 1.4,
        rotation: 20.0,
        ..Default::default()
    };
    let clip = RenderClip {
        transform,
        cell: Some(cell),
        ..still("clip", 0, 1_000_000, &pattern)
    };
    let timeline: RenderTimeline =
        timeline(540, 960, 1_000_000, vec![RenderLayer::new(vec![clip])]);
    let frame = render_once(gpu, &timeline, 500_000);

    // The rule: laid out as if the cell were the frame, then cut to the cell.
    let left = cell.left * 540.0;
    let top = cell.top * 960.0;
    let width = cell.width * 540.0;
    let height = cell.height * 960.0;
    let (pw, ph) = (pattern.width as f32, pattern.height as f32);
    let mut expected = Pixmap::new(540, 960).unwrap();
    expected.fill(tiny_skia::Color::BLACK);
    let scale = (width / pw).max(height / ph) * transform.scale;
    let matrix = tiny_skia::Transform::from_translate(-pw / 2.0, -ph / 2.0)
        .post_scale(scale, scale)
        .post_rotate(transform.rotation)
        .post_translate(
            left + width * (0.5 + transform.x),
            top + height * (0.5 + transform.y),
        );
    // The cell, in the pattern's own pixels: the whole pattern, cut by the cell's mask.
    let mut mask = tiny_skia::Mask::new(540, 960).unwrap();
    mask.fill_path(
        &PathBuilder::from_rect(Rect::from_xywh(left, top, width, height).unwrap()),
        FillRule::Winding,
        false,
        tiny_skia::Transform::identity(),
    );
    let source = Pixmap::from_vec(
        pattern.data.clone(),
        IntSize::from_wh(pattern.width, pattern.height).unwrap(),
    )
    .unwrap();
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
        &PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, pw, ph).unwrap()),
        &paint,
        FillRule::Winding,
        matrix,
        Some(&mask),
    );
    assert_similar(
        "mosaic cut to the cell",
        &Image::from_pixmap(&expected),
        &frame,
        16,
        0.995,
    );
    // Nothing outside the cell: the other three quarters are background.
    for (x, y) in [(10, 10), (260, 470), (10, 950), (530, 950), (280, 490)] {
        let [r, g, b] = frame.rgb(x, y);
        assert!(r + g + b < 24, "({x}, {y}) shows the clip");
    }
}
