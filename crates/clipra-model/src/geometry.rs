//! Points in frame pixels, and [`ClipGeometry`]: where a clip's picture sits in the frame,
//! shared by the preview handles and the compositor.

use crate::clip::{Fit, Transform};
use crate::format::Size;

/// A point in frame pixels (x right, y down), or in fractions of a source (u right, v down).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Where a clip's picture lands in the frame (#19). The compositor draws with it and the editor
/// draws the handles with it, so both agree at any size.
///
/// At scale 1 the source covers the frame ([`Fit::Fill`]) or shows whole inside it
/// ([`Fit::Fit`]), centred. [`Transform::scale`] grows it from its centre, [`Transform::x`] and
/// [`Transform::y`] move the centre in fractions of the frame, and [`Transform::rotation`] turns it
/// clockwise by degrees around its centre. Flips mirror the picture in place. The crop trims the
/// source's edges where it is: the rest of the picture keeps its size and position.
pub struct ClipGeometry;

impl ClipGeometry {
    /// The source size at scale 1, before [`Transform::scale`].
    pub fn base_scale(fit: Fit, frame: Size, source: Size) -> f32 {
        if source.width <= 0 || source.height <= 0 {
            return 1.0;
        }
        let horizontal = frame.width as f32 / source.width as f32;
        let vertical = frame.height as f32 / source.height as f32;
        if fit == Fit::Fill {
            horizontal.max(vertical)
        } else {
            horizontal.min(vertical)
        }
    }

    /// The frame point that shows the source point (`u`, `v`), in fractions of the source.
    pub fn to_frame(transform: &Transform, frame: Size, source: Size, u: f32, v: f32) -> Point {
        let (width, height) = drawn_size(transform, frame, source);
        let flipped_u = if transform.flip_horizontal {
            1.0 - u
        } else {
            u
        };
        let flipped_v = if transform.flip_vertical { 1.0 - v } else { v };
        let offset_x = (flipped_u - 0.5) * width;
        let offset_y = (flipped_v - 0.5) * height;
        let angle = (transform.rotation as f64).to_radians();
        let cos = angle.cos() as f32;
        let sin = angle.sin() as f32;
        let centre = Self::centre(transform, frame);
        Point::new(
            centre.x + offset_x * cos - offset_y * sin,
            centre.y + offset_x * sin + offset_y * cos,
        )
    }

    /// The source point (fractions, possibly outside 0 to 1) under the frame `point`.
    pub fn to_source(transform: &Transform, frame: Size, source: Size, point: Point) -> Point {
        let (width, height) = drawn_size(transform, frame, source);
        let centre = Self::centre(transform, frame);
        let dx = point.x - centre.x;
        let dy = point.y - centre.y;
        let angle = (transform.rotation as f64).to_radians();
        let cos = angle.cos() as f32;
        let sin = angle.sin() as f32;
        let offset_x = dx * cos + dy * sin;
        let offset_y = -dx * sin + dy * cos;
        let u = if width == 0.0 {
            0.5
        } else {
            offset_x / width + 0.5
        };
        let v = if height == 0.0 {
            0.5
        } else {
            offset_y / height + 0.5
        };
        Point::new(
            if transform.flip_horizontal {
                1.0 - u
            } else {
                u
            },
            if transform.flip_vertical { 1.0 - v } else { v },
        )
    }

    /// The corners of the picture as drawn (after the crop), by source corner: top-left,
    /// top-right, bottom-left, bottom-right of the source.
    pub fn corners(transform: &Transform, frame: Size, source: Size) -> [Point; 4] {
        let left = transform.crop_left;
        let right = 1.0 - transform.crop_right;
        let top = transform.crop_top;
        let bottom = 1.0 - transform.crop_bottom;
        [
            Self::to_frame(transform, frame, source, left, top),
            Self::to_frame(transform, frame, source, right, top),
            Self::to_frame(transform, frame, source, left, bottom),
            Self::to_frame(transform, frame, source, right, bottom),
        ]
    }

    /// The corners of the whole source, ignoring the crop, in the order of
    /// [`ClipGeometry::corners`].
    pub fn uncropped_corners(transform: &Transform, frame: Size, source: Size) -> [Point; 4] {
        Self::corners(
            &Transform {
                crop_left: 0.0,
                crop_top: 0.0,
                crop_right: 0.0,
                crop_bottom: 0.0,
                ..*transform
            },
            frame,
            source,
        )
    }

    /// Where the picture's centre is, in frame pixels.
    pub fn centre(transform: &Transform, frame: Size) -> Point {
        Point::new(
            frame.width as f32 * (0.5 + transform.x),
            frame.height as f32 * (0.5 + transform.y),
        )
    }

    /// Whether the frame `point` is on the drawn (cropped) picture.
    pub fn contains(transform: &Transform, frame: Size, source: Size, point: Point) -> bool {
        let Point { x: u, y: v } = Self::to_source(transform, frame, source, point);
        (transform.crop_left..=1.0 - transform.crop_right).contains(&u)
            && (transform.crop_top..=1.0 - transform.crop_bottom).contains(&v)
    }

    /// The angle of `point` around `centre`, in degrees clockwise from the x axis.
    pub fn angle(centre: Point, point: Point) -> f32 {
        let radians = ((point.y - centre.y) as f64).atan2((point.x - centre.x) as f64) as f32;
        (radians as f64).to_degrees() as f32
    }

    pub fn distance(a: Point, b: Point) -> f32 {
        ((a.x - b.x) as f64).hypot((a.y - b.y) as f64) as f32
    }
}

fn drawn_size(transform: &Transform, frame: Size, source: Size) -> (f32, f32) {
    let known = source.width > 0 && source.height > 0;
    let source_width = if known { source.width } else { frame.width };
    let source_height = if known { source.height } else { frame.height };
    let scale =
        ClipGeometry::base_scale(transform.fit, frame, Size::new(source_width, source_height))
            * transform.scale;
    (source_width as f32 * scale, source_height as f32 * scale)
}
