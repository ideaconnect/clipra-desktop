//! The mobile `ClipGeometryTest`: where a clip's picture lands in the frame (#19).

use clipra_model::geometry::ClipGeometry;
use clipra_model::*;

const FRAME: Size = Size::new(1080, 1920);

// A 16:9 video in a 9:16 frame.
const LANDSCAPE: Size = Size::new(1920, 1080);

fn assert_point(expected: Point, actual: Point) {
    assert!(
        (expected.x - actual.x).abs() <= 0.01,
        "x: {expected:?} vs {actual:?}"
    );
    assert!(
        (expected.y - actual.y).abs() <= 0.01,
        "y: {expected:?} vs {actual:?}"
    );
}

fn fit() -> Transform {
    Transform {
        fit: Fit::Fit,
        ..Transform::default()
    }
}

#[test]
fn fill_covers_the_frame_and_fit_shows_the_whole_source() {
    assert!(
        (1920.0 / 1080.0 - ClipGeometry::base_scale(Fit::Fill, FRAME, LANDSCAPE)).abs() <= 1e-4
    );
    assert!((1080.0 / 1920.0 - ClipGeometry::base_scale(Fit::Fit, FRAME, LANDSCAPE)).abs() <= 1e-4);
}

#[test]
fn default_transform_fills_the_frame_centred() {
    let corners = ClipGeometry::corners(&Transform::default(), FRAME, LANDSCAPE);
    // 1920 x 1080 scaled to 3413.3 x 1920, centred: it spills over left and right.
    let half_width = 1920.0f32 * (1920.0 / 1080.0) / 2.0;
    assert_point(Point::new(540.0 - half_width, 0.0), corners[0]);
    assert_point(Point::new(540.0 + half_width, 0.0), corners[1]);
    assert_point(Point::new(540.0 - half_width, 1920.0), corners[2]);
    assert_point(Point::new(540.0 + half_width, 1920.0), corners[3]);
}

#[test]
fn fit_letterboxes() {
    let corners = ClipGeometry::corners(&fit(), FRAME, LANDSCAPE);
    // 1080 x 607.5, centred vertically.
    assert_point(Point::new(0.0, 960.0 - 303.75), corners[0]);
    assert_point(Point::new(1080.0, 960.0 + 303.75), corners[3]);
}

#[test]
fn position_and_scale_move_from_the_centre() {
    let transform = Transform {
        x: 0.25,
        y: -0.1,
        scale: 0.5,
        ..fit()
    };
    let corners = ClipGeometry::corners(&transform, FRAME, LANDSCAPE);
    // Centre at (810, 768); size 540 x 303.75.
    assert_point(Point::new(810.0 - 270.0, 768.0 - 151.875), corners[0]);
    assert_point(Point::new(810.0 + 270.0, 768.0 + 151.875), corners[3]);
}

#[test]
fn rotation_turns_clockwise() {
    let square = Size::new(100, 100);
    let transform = Transform {
        rotation: 90.0,
        scale: 0.5,
        ..fit()
    };
    let corners = ClipGeometry::corners(&transform, Size::new(1000, 1000), square);
    // 500 x 500 around (500, 500): turned a quarter clockwise, the source's top-left corner
    // lands at the top right.
    assert_point(Point::new(750.0, 250.0), corners[0]);
    assert_point(Point::new(750.0, 750.0), corners[1]);
    assert_point(Point::new(250.0, 250.0), corners[2]);
}

#[test]
fn flip_mirrors_in_place() {
    let square = Size::new(100, 100);
    let transform = Transform {
        flip_horizontal: true,
        scale: 0.5,
        ..fit()
    };
    let corners = ClipGeometry::corners(&transform, Size::new(1000, 1000), square);
    assert_point(Point::new(750.0, 250.0), corners[0]);
    assert_point(Point::new(250.0, 250.0), corners[1]);
}

#[test]
fn crop_trims_edges_without_moving_the_picture() {
    let square = Size::new(100, 100);
    let transform = Transform {
        scale: 0.5,
        crop_left: 0.2,
        crop_bottom: 0.1,
        ..fit()
    };
    let corners = ClipGeometry::corners(&transform, Size::new(1000, 1000), square);
    assert_point(Point::new(350.0, 250.0), corners[0]);
    assert_point(Point::new(750.0, 700.0), corners[3]);
    let whole = ClipGeometry::uncropped_corners(&transform, Size::new(1000, 1000), square);
    assert_point(Point::new(250.0, 250.0), whole[0]);
}

#[test]
fn to_source_inverts_to_frame() {
    let transform = Transform {
        x: 0.1,
        y: 0.2,
        scale: 0.7,
        rotation: 33.0,
        flip_horizontal: true,
        flip_vertical: true,
        ..Transform::default()
    };
    let point = ClipGeometry::to_frame(&transform, FRAME, LANDSCAPE, 0.3, 0.8);
    assert_point(
        Point::new(0.3, 0.8),
        ClipGeometry::to_source(&transform, FRAME, LANDSCAPE, point),
    );
}

#[test]
fn contains_honours_the_crop() {
    let transform = Transform {
        scale: 0.5,
        crop_left: 0.5,
        ..fit()
    };
    let square = Size::new(100, 100);
    let size = Size::new(1000, 1000);
    assert!(ClipGeometry::contains(
        &transform,
        size,
        square,
        Point::new(600.0, 500.0)
    ));
    assert!(!ClipGeometry::contains(
        &transform,
        size,
        square,
        Point::new(400.0, 500.0)
    ));
    assert!(!ClipGeometry::contains(
        &transform,
        size,
        square,
        Point::new(100.0, 500.0)
    ));
}

#[test]
fn unknown_source_size_acts_like_the_frame() {
    let corners = ClipGeometry::corners(&Transform::default(), FRAME, Size::new(0, 0));
    assert_point(Point::new(0.0, 0.0), corners[0]);
    assert_point(Point::new(1080.0, 1920.0), corners[3]);
}
