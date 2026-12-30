//! The Blur background (#93): behind a picture that doesn't fill the frame, the picture itself,
//! scaled to cover the frame and blurred, in the preview and the export alike, and in a mosaic
//! cell its cell only. The mobile app draws it by the same rules (ideaconnect/clipra#344).

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use clipra_engine::TimelineCompositor;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::render::{MediaResolver, Picture, ProjectRender, RenderTimeline};
use clipra_media::{Demuxer, MediaError, StreamKind, VideoDecoder, to_rgba};
use clipra_model::export::VideoCodec;
use clipra_model::{
    Background, Clip, ClipType, Fit, Format, Keyframed, Layout, MediaAsset, MediaKind, MediaRef,
    Project, Resolution, TextSpec, Transform,
};
use common::*;

const RED: [u8; 3] = [230, 40, 30];
const GREEN: [u8; 3] = [40, 200, 60];
const BLUE: [u8; 3] = [30, 60, 220];
const YELLOW: [u8; 3] = [240, 210, 40];

/// A 16:9 picture, red on its left half and blue on its right.
fn wide() -> Image {
    Image::from_fn(320, 180, |x, _| if x < 160 { RED } else { BLUE })
}

/// A 16:9 picture in quarters: top left red, top right green, bottom left blue, bottom right
/// yellow. Unlike [`wide`], it tells a mirror from a half turn.
fn quartered() -> Image {
    Image::from_fn(320, 180, |x, y| match (x < 160, y < 90) {
        (true, true) => RED,
        (false, true) => GREEN,
        (true, false) => BLUE,
        (false, false) => YELLOW,
    })
}

/// Every photo is [`wide`].
struct Resolver;

impl MediaResolver for Resolver {
    fn source(&self, _asset: &MediaAsset) -> Option<PathBuf> {
        None
    }

    fn image(&self, _asset: &MediaAsset) -> Option<Picture> {
        Some(photo(&wide()))
    }

    fn text(&self, _spec: &Arc<TextSpec>, _card: bool, _w: i32, _h: i32) -> Option<Picture> {
        None
    }
}

/// Every photo is [`quartered`].
struct QuarteredResolver;

impl MediaResolver for QuarteredResolver {
    fn source(&self, _asset: &MediaAsset) -> Option<PathBuf> {
        None
    }

    fn image(&self, _asset: &MediaAsset) -> Option<Picture> {
        Some(photo(&quartered()))
    }

    fn text(&self, _spec: &Arc<TextSpec>, _card: bool, _w: i32, _h: i32) -> Option<Picture> {
        None
    }
}

/// A 9:16 HD project (720 x 1280) with `background` and the wide picture on L1 for a second,
/// shown whole (Fit, so it doesn't cover the frame), in mosaic cell `cell` when there is one.
fn project(background: Background, layout: Layout, cell: Option<i32>) -> Project {
    let mut project = Project {
        format: Format {
            background,
            layout,
            resolution: Resolution::Hd,
            ..Format::default()
        },
        ..Project::new("blur", "Blur")
    };
    project
        .media
        .push(MediaAsset::new("wide", "file://wide", MediaKind::Photo));
    project.layers[0].clips.push(Arc::new(Clip {
        source: Some(MediaRef::new("wide", 0, 0)),
        cell,
        transform: Keyframed::new(Transform {
            fit: Fit::Fit,
            ..Transform::default()
        }),
        ..Clip::new("photo", ClipType::Photo, 0, 1_000_000)
    }));
    project
}

/// `project` drawn at `width` x `height`, as the preview draws it, smaller than the export.
fn drawn(project: &Project, width: i32, height: i32) -> RenderTimeline {
    ProjectRender::timeline_with(project, &Resolver, width, height, 30)
}

/// `project` drawn with [`quartered`] as its picture, as [`drawn`] draws it with [`wide`].
fn drawn_quartered(project: &Project, width: i32, height: i32) -> RenderTimeline {
    ProjectRender::timeline_with(project, &QuarteredResolver, width, height, 30)
}

fn near(what: &str, actual: [i32; 3], expected: [u8; 3], tolerance: i32) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| (a - e as i32).abs() <= tolerance),
        "{what}: {actual:?}, not {expected:?}"
    );
}

/// The picture's own colours in `frame`, sharp on either side of its middle: the left's and
/// the right's. It fits the width of the frame, letterboxed between `top` and `bottom`.
fn picture_colours(frame: &Image, top: f32, bottom: f32) -> [[u8; 3]; 2] {
    let (w, h) = (frame.width, frame.height);
    let y = (h as f32 * (top + bottom) / 2.0) as u32;
    let margin = w / 40;
    [w / 2 - margin, w / 2 + margin].map(|x| frame.rgb(x, y).map(|c| c as u8))
}

/// The picture fits the width of a 9:16 frame, so it is letterboxed between `top` and `bottom`
/// (fractions of the frame's height): above and below it, the fill is the picture's red on the
/// left and its blue on the right, mixed in the middle.
fn check_fill(what: &str, frame: &Image, top: f32, bottom: f32) {
    let (w, h) = (frame.width, frame.height);
    let [red, blue] = picture_colours(frame, top, bottom);
    let row = |share: f32| (h as f32 * share) as u32;
    for y in [row(top / 2.0), row((1.0 + bottom) / 2.0)] {
        near(
            &format!("{what}: the fill's left at row {y}"),
            frame.rgb(w / 8, y),
            red,
            12,
        );
        near(
            &format!("{what}: the fill's right at row {y}"),
            frame.rgb(w * 7 / 8, y),
            blue,
            12,
        );
        // Blurred: red and blue mix where they meet.
        let [r, _, b] = frame.rgb(w / 2, y);
        assert!(
            (70..190).contains(&r) && (70..190).contains(&b),
            "{what}: the fill's middle at row {y} is {:?}, not a mix",
            frame.rgb(w / 2, y)
        );
        // Still mixed a twenty-seventh of the width from the middle (about three quarters of the
        // blur's deviation). The middle alone doesn't show the blur: the small texture drawn back
        // up mixes it too, but without the blur these show the picture's own colours.
        let [r, _, b] = frame.rgb(w / 2 - w / 27, y);
        assert!(
            (150..=218).contains(&r) && (42..=110).contains(&b),
            "{what}: the fill left of the middle at row {y} is {:?}, not blurred",
            frame.rgb(w / 2 - w / 27, y)
        );
        let [r, _, b] = frame.rgb(w / 2 + w / 27, y);
        assert!(
            (42..=120).contains(&r) && (140..=208).contains(&b),
            "{what}: the fill right of the middle at row {y} is {:?}, not blurred",
            frame.rgb(w / 2 + w / 27, y)
        );
    }
}

/// The picture drawn as it is, red and blue.
fn check_picture(what: &str, frame: &Image, top: f32, bottom: f32) {
    let [red, blue] = picture_colours(frame, top, bottom);
    let as_drawn = |c: [u8; 3]| c.map(|c| c as i32);
    near(
        &format!("{what}: the picture's left"),
        as_drawn(red),
        RED,
        8,
    );
    near(
        &format!("{what}: the picture's right"),
        as_drawn(blue),
        BLUE,
        8,
    );
}

/// The picture's band in a 9:16 frame: 16:9 across the full width.
const TOP: f32 = 0.5 - (9.0 / 16.0) * (9.0 / 16.0) / 2.0;
const BOTTOM: f32 = 1.0 - TOP;

#[test]
fn a_blur_project_fills_around_a_picture_with_it_blurred() {
    let Some(gpu) = gpu() else { return };
    let blur = project(Background::Blur, Layout::Single, None);
    // At the output size (the export's) and at a smaller one, as the preview's is.
    let output = drawn(&blur, 720, 1280);
    assert!(output.blurred_fill);
    for (what, frame) in [
        ("output size", render_once(gpu, &output, 500_000)),
        (
            "preview size",
            render_once(gpu, &drawn(&blur, 270, 480), 500_000),
        ),
    ] {
        check_picture(what, &frame, TOP, BOTTOM);
        check_fill(what, &frame, TOP, BOTTOM);
    }
    // Other backgrounds fill with their colour.
    for (background, colour) in [
        (Background::Black, [0, 0, 0]),
        (Background::White, [255, 255, 255]),
        (Background::Yellow, [0xFF, 0xD2, 0x3F]),
    ] {
        let frame = render_once(
            gpu,
            &drawn(&project(background, Layout::Single, None), 270, 480),
            500_000,
        );
        near(&format!("{background:?}"), frame.rgb(30, 40), colour, 2);
        near(&format!("{background:?}"), frame.rgb(240, 440), colour, 2);
    }
    // Nothing to blur (after the photo): the colour, black.
    let after = render_once(gpu, &drawn(&blur, 270, 480), 1_200_000);
    near("after the photo", after.rgb(135, 240), [0, 0, 0], 2);
}

/// #168: the fill follows the clip's own flip and turn, so it continues the sharp picture
/// instead of showing it upright and unmirrored underneath. Every point checked is outside the
/// sharp picture and at least 40 px from a line between two of its quarters, so the blur does
/// not reach it and the fill reads the quarter's colour exactly.
#[test]
fn the_fill_follows_the_clips_flip_and_turn() {
    let Some(gpu) = gpu() else { return };
    let turned = |rotation: f32, flip_horizontal: bool, flip_vertical: bool| {
        let mut project = project(Background::Blur, Layout::Single, None);
        Arc::make_mut(&mut project.layers[0].clips[0]).transform = Keyframed::new(Transform {
            fit: Fit::Fit,
            rotation,
            flip_horizontal,
            flip_vertical,
            ..Transform::default()
        });
        render_once(gpu, &drawn_quartered(&project, 270, 480), 500_000)
    };

    let frame = turned(0.0, true, false);
    near("flipped horizontally", frame.rgb(34, 82), GREEN, 12);
    near("flipped horizontally", frame.rgb(236, 82), RED, 12);
    near("flipped horizontally", frame.rgb(34, 398), YELLOW, 12);
    near("flipped horizontally", frame.rgb(236, 398), BLUE, 12);

    let frame = turned(90.0, false, false);
    near("turned 90", frame.rgb(30, 120), BLUE, 12);
    near("turned 90", frame.rgb(240, 120), RED, 12);
    near("turned 90", frame.rgb(30, 360), YELLOW, 12);
    near("turned 90", frame.rgb(240, 360), GREEN, 12);

    let frame = turned(90.0, true, false);
    near(
        "flipped horizontally, turned 90",
        frame.rgb(30, 120),
        YELLOW,
        12,
    );
    near(
        "flipped horizontally, turned 90",
        frame.rgb(240, 120),
        GREEN,
        12,
    );
    near(
        "flipped horizontally, turned 90",
        frame.rgb(30, 360),
        BLUE,
        12,
    );
    near(
        "flipped horizontally, turned 90",
        frame.rgb(240, 360),
        RED,
        12,
    );

    let frame = turned(30.0, false, false);
    near("turned 30", frame.rgb(180, 82), RED, 12);
    for (x, y) in [(0, 0), (269, 0), (0, 479), (269, 479)] {
        let [r, g, b] = frame.rgb(x, y);
        assert!(
            r >= 100 || g >= 100 || b >= 100,
            "turned 30: corner ({x}, {y}) is black: {:?}",
            frame.rgb(x, y)
        );
    }
}

/// A picture that covers the frame (Fill, the default) hides its fill: the frame is as on Black.
#[test]
fn a_picture_that_covers_the_frame_draws_as_on_black() {
    let Some(gpu) = gpu() else { return };
    let filled = |background| {
        let mut project = project(background, Layout::Single, None);
        Arc::make_mut(&mut project.layers[0].clips[0]).transform =
            Keyframed::new(Transform::default());
        render_once(gpu, &drawn(&project, 270, 480), 500_000)
    };
    assert_similar(
        "covered",
        &filled(Background::Black),
        &filled(Background::Blur),
        0,
        1.0,
    );
}

/// In a mosaic cell the fill is the cell's own; an empty cell stays black.
#[test]
fn a_mosaic_cell_fills_with_its_own_picture() {
    let Some(gpu) = gpu() else { return };
    // Split 2 in 9:16: two cells, one over the other, each 9:8.
    let blur = project(Background::Blur, Layout::Split2, Some(0));
    let frame = render_once(gpu, &drawn(&blur, 360, 640), 500_000);
    let top_cell = Image {
        width: 360,
        height: 320,
        data: frame.data[..(360 * 320 * 4)].to_vec(),
    };
    // The picture across the cell's width: 16:9 in 9:8.
    let top = 0.5 - (9.0 / 16.0) * (8.0 / 9.0) / 2.0;
    check_picture("top cell", &top_cell, top, 1.0 - top);
    check_fill("top cell", &top_cell, top, 1.0 - top);
    for (x, y) in [(20, 340), (180, 480), (340, 630)] {
        near("the empty cell", frame.rgb(x, y), [0, 0, 0], 2);
    }
    // The fill covers its cell, not the frame: below the picture (rows 59 to 261) the cell shows
    // the bottom quarters, which a fill drawn over the frame and cut to the cell leaves out.
    // Every point is at least 130 px from a line between two quarters, so the blur does not
    // reach it (as in `the_fill_follows_the_clips_flip_and_turn`).
    let quarters = render_once(gpu, &drawn_quartered(&blur, 360, 640), 500_000);
    for (what, x, y, colour) in [
        ("above, left", 40, 30, RED),
        ("above, right", 320, 30, GREEN),
        ("below, left", 40, 295, BLUE),
        ("below, right", 320, 295, YELLOW),
    ] {
        let what = format!("the cell's fill {what}");
        near(&what, quarters.rgb(x, y), colour, 12);
    }
}

/// The export draws the fill as the preview does: a frame of the file, decoded.
#[test]
fn the_export_has_the_blurred_fill() {
    let Some(gpu) = gpu() else { return };
    let blur = Arc::new(project(Background::Blur, Layout::Single, None));
    let out = std::env::temp_dir().join(format!("clipra-blur-{}.mp4", std::process::id()));
    let request = ExportRequest {
        timeline: Arc::new(ProjectRender::timeline(&blur, &Resolver)),
        codec: VideoCodec::H264,
        bitrate: 8_000_000,
        fps: 30,
        out: out.clone(),
        extras: Default::default(),
        project: Some(blur),
        cover_us: 0,
    };
    match export(
        &gpu.shared,
        gpu.hw.as_ref(),
        &gpu.importer,
        &mut TimelineCompositor::new(1280),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    ) {
        Ok(_) => {}
        Err(ExportError::Media(e)) => return eprintln!("skipped, no H.264 encoder here: {e}"),
        Err(e) => panic!("{e}"),
    }
    let frame = middle_frame(&out);
    std::fs::remove_file(&out).ok();
    check_fill("export", &frame, TOP, BOTTOM);
}

/// The frame half way through the file at `path`, decoded in software.
fn middle_frame(path: &std::path::Path) -> Image {
    let mut demuxer = Demuxer::open(path).expect("the export opens");
    let stream = demuxer.best_stream(StreamKind::Video).expect("a picture");
    let info = demuxer.stream_info(stream);
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).expect("a decoder");
    let mut frames = 0;
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().expect("a packet") {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p)).unwrap(),
                Some(_) => {}
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(frame)) => {
                if frames == 15 {
                    let (w, h) = (info.width as u32, info.height as u32);
                    let rgba = to_rgba(&frame, w, h).expect("converted");
                    return Image {
                        width: w,
                        height: h,
                        data: rgba.pixels,
                    };
                }
                frames += 1;
            }
            Ok(None) => {}
            Err(MediaError::Eof) => panic!("only {frames} frames"),
            Err(e) => panic!("{e}"),
        }
    }
}
