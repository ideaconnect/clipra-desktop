//! The mask on the preview, as geometry (mobile `MaskOverlay.kt`: `MaskSpace`, `FrameBox`,
//! `knob` and `maskGestures`): where its outline, handles and knob are in the overlay, which of
//! them a press grabs, and the mask a drag makes.
//!
//! Positions are logical pixels from the overlay's top-left corner (the preview above the
//! transport), where the frame sits as Slint lays it out.

use std::f32::consts::PI;

use clipra_model::{CellRect, Cells, ClipGeometry, Mask, MaskShape, Point, Size, Transform};

/// The knob's distance beyond the top handle.
pub(crate) const KNOB_DISTANCE: f32 = 26.0;
/// How far from a handle or the knob a press still grabs it.
pub(crate) const REACH: f32 = 22.0;
/// The mask's size, in fractions of the picture, stays within these.
pub(crate) const MIN_SIZE: f32 = 0.03;
pub(crate) const MAX_SIZE: f32 = 2.0;
/// The chip sits this far under the mask's lowest point.
pub(crate) const CHIP_GAP: f32 = 12.0;
/// The dashed line where the feather ends: dashes and gaps.
const DASH: f32 = 4.0;
const GAP: f32 = 3.0;

/// Where the overlay and the frame are on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Viewport {
    pub width: f32,
    pub height: f32,
    pub frame_x: f32,
    pub frame_y: f32,
    pub frame_width: f32,
    pub frame_height: f32,
}

/// Where the frame is in the overlay: `scale` overlay pixels per frame pixel; for a clip in a
/// mosaic cell (#17), the cell within it (mobile `FrameBox`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameBox {
    left: f32,
    top: f32,
    scale: f32,
}

impl FrameBox {
    pub fn of(view: &Viewport, frame: Size, cell: Option<CellRect>) -> Self {
        let scale = (view.frame_width / frame.width.max(1) as f32)
            .min(view.frame_height / frame.height.max(1) as f32);
        let origin = Cells::origin(frame, cell);
        Self {
            left: view.frame_x
                + (view.frame_width - frame.width as f32 * scale) / 2.0
                + origin.x * scale,
            top: view.frame_y
                + (view.frame_height - frame.height as f32 * scale) / 2.0
                + origin.y * scale,
            scale,
        }
    }

    /// The overlay point showing frame point `p`.
    pub fn view(&self, p: Point) -> Point {
        Point::new(self.left + p.x * self.scale, self.top + p.y * self.scale)
    }

    /// The frame point under overlay point `p`.
    pub fn frame(&self, p: Point) -> Point {
        Point::new(
            (p.x - self.left) / self.scale,
            (p.y - self.top) / self.scale,
        )
    }
}

/// The mask's own space: picture pixels from its centre along its turned axes, mapped into the
/// frame (or the clip's cell) through the clip's transform (mobile `MaskSpace`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MaskSpace {
    pub mask: Mask,
    transform: Transform,
    frame: Size,
    source: Size,
    /// Picture pixels across and down.
    pub width: f32,
    pub height: f32,
    cos: f32,
    sin: f32,
    pub half_width: f32,
    pub half_height: f32,
    pub feather_px: f32,
}

impl MaskSpace {
    /// `mask` on a clip placed with `transform` in `frame` (the cell's size for a mosaic clip),
    /// its picture `source` large (zero when it has none of its own: the frame then).
    pub fn new(mask: &Mask, transform: Transform, frame: Size, source: Size) -> Self {
        let width = if source.width > 0 {
            source.width
        } else {
            frame.width
        } as f32;
        let height = if source.height > 0 {
            source.height
        } else {
            frame.height
        } as f32;
        let angle = (mask.rotation as f64).to_radians();
        Self {
            mask: mask.clone(),
            transform,
            frame,
            source,
            width,
            height,
            cos: angle.cos() as f32,
            sin: angle.sin() as f32,
            half_width: mask.width * width / 2.0,
            half_height: mask.height * height / 2.0,
            feather_px: mask.feather * width.min(height),
        }
    }

    /// The frame point at (`x`, `y`) from the mask's centre, along its axes.
    pub fn frame_point(&self, x: f32, y: f32) -> Point {
        let px = self.mask.x * self.width + x * self.cos - y * self.sin;
        let py = self.mask.y * self.height + x * self.sin + y * self.cos;
        ClipGeometry::to_frame(
            &self.transform,
            self.frame,
            self.source,
            px / self.width,
            py / self.height,
        )
    }

    /// The inverse of [`Self::frame_point`].
    pub fn local(&self, point: Point) -> Point {
        let uv = ClipGeometry::to_source(&self.transform, self.frame, self.source, point);
        let dx = uv.x * self.width - self.mask.x * self.width;
        let dy = uv.y * self.height - self.mask.y * self.height;
        Point::new(
            dx * self.cos + dy * self.sin,
            -dx * self.sin + dy * self.cos,
        )
    }

    /// The picture point (fractions) under frame `point`.
    pub fn source_point(&self, point: Point) -> Point {
        ClipGeometry::to_source(&self.transform, self.frame, self.source, point)
    }

    /// The outline grown by `grow` pixels: an oval, or a rectangle with rounded corners.
    pub fn outline(&self, grow: f32) -> Vec<Point> {
        let w = self.half_width + grow;
        let h = self.half_height + grow;
        if self.mask.shape == MaskShape::Oval {
            return (0..64)
                .map(|i| {
                    let t = 2.0 * PI * i as f32 / 64.0;
                    self.frame_point(w * t.cos(), h * t.sin())
                })
                .collect();
        }
        let r = (self.mask.corner_radius * self.width.min(self.height) + grow)
            .clamp(0.0, w.min(h).max(0.0));
        let corners = [
            ((w - r, -h + r), -PI / 2.0),
            ((w - r, h - r), 0.0),
            ((-w + r, h - r), PI / 2.0),
            ((-w + r, -h + r), PI),
        ];
        corners
            .iter()
            .flat_map(|&((cx, cy), start)| {
                (0..9).map(move |i| {
                    let t = start + PI / 2.0 * i as f32 / 8.0;
                    (cx + r * t.cos(), cy + r * t.sin())
                })
            })
            .map(|(x, y)| self.frame_point(x, y))
            .collect()
    }

    /// The side handles: right, left, top, bottom.
    pub fn handles(&self) -> [Point; 4] {
        [
            self.frame_point(self.half_width, 0.0),
            self.frame_point(-self.half_width, 0.0),
            self.frame_point(0.0, -self.half_height),
            self.frame_point(0.0, self.half_height),
        ]
    }

    /// Whether frame `point` is inside the mask's shape.
    pub fn contains(&self, point: Point) -> bool {
        let local = self.local(point);
        let x = local.x / self.half_width.max(1.0);
        let y = local.y / self.half_height.max(1.0);
        if self.mask.shape == MaskShape::Oval {
            x * x + y * y <= 1.0
        } else {
            x.abs() <= 1.0 && y.abs() <= 1.0
        }
    }
}

/// The top handle and the knob beyond it, away from the mask's centre, in the overlay.
pub(crate) fn knob(space: &MaskSpace, frame_box: &FrameBox) -> (Point, Point) {
    let top = frame_box.view(space.handles()[2]);
    let centre = frame_box.view(space.frame_point(0.0, 0.0));
    let (dx, dy) = (top.x - centre.x, top.y - centre.y);
    let length = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = if length > 0.0 {
        (dx / length, dy / length)
    } else {
        (0.0, -1.0)
    };
    (
        top,
        Point::new(top.x + ux * KNOB_DISTANCE, top.y + uy * KNOB_DISTANCE),
    )
}

/// What a press grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grab {
    Move,
    Turn,
    /// Side handle 0 to 3: right, left, top, bottom.
    Side(usize),
}

/// What a press at overlay point `at` grabs: the knob, a side handle, the inside, or nothing.
pub(crate) fn grab_at(space: &MaskSpace, frame_box: &FrameBox, at: Point) -> Option<Grab> {
    if space.mask.shape == MaskShape::None {
        return None;
    }
    let (_, knob) = knob(space, frame_box);
    let handles = space.handles().map(|h| frame_box.view(h));
    let nearest = (0..4)
        .min_by(|&a, &b| distance(handles[a], at).total_cmp(&distance(handles[b], at)))
        .unwrap_or(0);
    if distance(knob, at) <= REACH {
        Some(Grab::Turn)
    } else if distance(handles[nearest], at) <= REACH {
        Some(Grab::Side(nearest))
    } else if space.contains(frame_box.frame(at)) {
        Some(Grab::Move)
    } else {
        None
    }
}

/// A drag of the mask under way.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gesture {
    pub grab: Grab,
    /// The mask when it was grabbed, and its space.
    pub space: MaskSpace,
    /// Where the press was, in the overlay and in the picture.
    down: Point,
    down_source: Point,
    /// The mask's centre in the overlay.
    centre: Point,
}

impl Gesture {
    pub fn start(space: MaskSpace, frame_box: &FrameBox, grab: Grab, down: Point) -> Self {
        let down_source = space.source_point(frame_box.frame(down));
        let centre = frame_box.view(space.frame_point(0.0, 0.0));
        Self {
            grab,
            space,
            down,
            down_source,
            centre,
        }
    }

    /// The mask with the pointer at overlay point `at`.
    pub fn drag(&self, frame_box: &FrameBox, at: Point) -> Mask {
        let start = &self.space.mask;
        match self.grab {
            Grab::Move => {
                let uv = self.space.source_point(frame_box.frame(at));
                Mask {
                    x: (start.x + uv.x - self.down_source.x).clamp(0.0, 1.0),
                    y: (start.y + uv.y - self.down_source.y).clamp(0.0, 1.0),
                    width: start.width.clamp(MIN_SIZE, MAX_SIZE),
                    height: start.height.clamp(MIN_SIZE, MAX_SIZE),
                    ..start.clone()
                }
            }
            Grab::Turn => {
                let turn = angle(self.centre, at) - angle(self.centre, self.down);
                Mask {
                    rotation: normalize(start.rotation + turn),
                    ..start.clone()
                }
            }
            Grab::Side(index) => {
                let local = self.space.local(frame_box.frame(at));
                if index < 2 {
                    Mask {
                        width: (2.0 * local.x.abs() / self.space.width).clamp(MIN_SIZE, MAX_SIZE),
                        ..start.clone()
                    }
                } else {
                    Mask {
                        height: (2.0 * local.y.abs() / self.space.height).clamp(MIN_SIZE, MAX_SIZE),
                        ..start.clone()
                    }
                }
            }
        }
    }
}

/// Which way a side handle stretches on screen: across (`true`) or down.
pub(crate) fn stretches_across(space: &MaskSpace, frame_box: &FrameBox, side: usize) -> bool {
    let handle = frame_box.view(space.handles()[side]);
    let centre = frame_box.view(space.frame_point(0.0, 0.0));
    (handle.x - centre.x).abs() >= (handle.y - centre.y).abs()
}

fn distance(a: Point, b: Point) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn angle(centre: Point, point: Point) -> f32 {
    (point.y - centre.y).atan2(point.x - centre.x).to_degrees()
}

/// Degrees from -180 (excluded) to 180 (mobile `normalize`).
pub(crate) fn normalize(degrees: f32) -> f32 {
    let mut value = degrees % 360.0;
    if value > 180.0 {
        value -= 360.0;
    }
    if value <= -180.0 {
        value += 360.0;
    }
    value
}

/// A closed outline as SVG path commands.
pub(crate) fn closed_path(points: &[Point]) -> String {
    let mut path = String::new();
    for (i, p) in points.iter().enumerate() {
        let command = if i == 0 { 'M' } else { 'L' };
        path.push_str(&format!("{command} {:.1} {:.1} ", p.x, p.y));
    }
    if !points.is_empty() {
        path.push('Z');
    }
    path
}

/// A closed outline drawn dashed, as SVG path commands: a 4 px dash every 7 px along it.
pub(crate) fn dashed_path(points: &[Point]) -> String {
    let mut path = String::new();
    if points.len() < 2 {
        return path;
    }
    // Where along the pattern the walk is, and whether a dash is being drawn; it starts with a
    // dash, as mobile's `dashPathEffect`.
    let mut along = 0.0f32;
    let mut drawing = true;
    let ring = points.iter().zip(points.iter().cycle().skip(1));
    for (&a, &b) in ring {
        let length = distance(a, b);
        let mut walked = 0.0f32;
        while walked < length {
            let left = if drawing { DASH - along } else { GAP - along };
            let step = left.min(length - walked);
            let from = lerp(a, b, walked / length);
            walked += step;
            along += step;
            let to = lerp(a, b, walked / length);
            if drawing {
                path.push_str(&format!(
                    "M {:.1} {:.1} L {:.1} {:.1} ",
                    from.x, from.y, to.x, to.y
                ));
            }
            if along >= if drawing { DASH } else { GAP } - 1e-4 {
                along = 0.0;
                drawing = !drawing;
            }
        }
    }
    path
}

fn lerp(a: Point, b: Point, t: f32) -> Point {
    Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::Fit;

    fn hd() -> Size {
        Size::new(1920, 1080)
    }

    /// A 960 × 540 frame at (20, 10) in a 1000 × 600 overlay: half scale.
    fn view() -> Viewport {
        Viewport {
            width: 1000.0,
            height: 600.0,
            frame_x: 20.0,
            frame_y: 10.0,
            frame_width: 960.0,
            frame_height: 540.0,
        }
    }

    fn oval() -> Mask {
        Mask {
            shape: MaskShape::Oval,
            x: 0.5,
            y: 0.5,
            width: 0.25,
            height: 0.5,
            ..Mask::default()
        }
    }

    fn near(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 0.05 && (a.y - b.y).abs() < 0.05
    }

    #[test]
    fn the_frame_box_maps_both_ways() {
        let b = FrameBox::of(&view(), hd(), None);
        assert!(near(b.view(Point::new(0.0, 0.0)), Point::new(20.0, 10.0)));
        assert!(near(
            b.view(Point::new(1920.0, 1080.0)),
            Point::new(980.0, 550.0)
        ));
        assert!(near(
            b.frame(Point::new(500.0, 280.0)),
            Point::new(960.0, 540.0)
        ));
    }

    #[test]
    fn an_oval_on_a_full_frame_clip() {
        let space = MaskSpace::new(&oval(), Transform::default(), hd(), hd());
        // A quarter of 1920 across, half of 1080 down, round the centre.
        assert!(near(space.frame_point(0.0, 0.0), Point::new(960.0, 540.0)));
        let [right, left, top, bottom] = space.handles();
        assert!(near(right, Point::new(960.0 + 240.0, 540.0)));
        assert!(near(left, Point::new(960.0 - 240.0, 540.0)));
        assert!(near(top, Point::new(960.0, 540.0 - 270.0)));
        assert!(near(bottom, Point::new(960.0, 540.0 + 270.0)));
        assert_eq!(64, space.outline(0.0).len());
        assert!(space.contains(Point::new(960.0, 540.0)));
        assert!(space.contains(Point::new(1150.0, 540.0)));
        assert!(!space.contains(Point::new(1150.0, 300.0)));
        // The local point of a frame point is where it came from.
        let p = space.frame_point(100.0, -50.0);
        assert!(near(space.local(p), Point::new(100.0, -50.0)));
    }

    #[test]
    fn the_mask_follows_the_clip() {
        // The clip at half size, moved right by a quarter of the frame.
        let transform = Transform {
            x: 0.25,
            scale: 0.5,
            fit: Fit::Fit,
            ..Transform::default()
        };
        let space = MaskSpace::new(&oval(), transform, hd(), hd());
        assert!(near(
            space.frame_point(0.0, 0.0),
            Point::new(960.0 + 480.0, 540.0)
        ));
        assert!(near(space.handles()[0], Point::new(1440.0 + 120.0, 540.0)));
    }

    #[test]
    fn a_turned_rectangle_with_round_corners() {
        let mask = Mask {
            shape: MaskShape::Rectangle,
            rotation: 90.0,
            corner_radius: 0.05,
            ..oval()
        };
        let space = MaskSpace::new(&mask, Transform::default(), hd(), hd());
        // Turned a quarter: the right handle is below the centre.
        assert!(near(space.handles()[0], Point::new(960.0, 540.0 + 240.0)));
        assert_eq!(36, space.outline(0.0).len());
        assert!(space.contains(Point::new(960.0, 540.0 + 200.0)));
        assert!(!space.contains(Point::new(960.0, 540.0 + 260.0)));
        assert!(space.contains(Point::new(960.0 + 260.0, 540.0)));
        assert!(!space.contains(Point::new(960.0 + 300.0, 540.0)));
    }

    #[test]
    fn presses_grab_the_knob_a_side_or_the_inside() {
        let b = FrameBox::of(&view(), hd(), None);
        let space = MaskSpace::new(&oval(), Transform::default(), hd(), hd());
        let (top, knob) = knob(&space, &b);
        // The top handle at (500, 145) on screen, the knob 26 px above it.
        assert!(near(top, Point::new(500.0, 145.0)));
        assert!(near(knob, Point::new(500.0, 119.0)));
        assert_eq!(
            Some(Grab::Turn),
            grab_at(&space, &b, Point::new(502.0, 117.0))
        );
        assert_eq!(
            Some(Grab::Side(0)),
            grab_at(&space, &b, Point::new(618.0, 282.0))
        );
        assert_eq!(
            Some(Grab::Move),
            grab_at(&space, &b, Point::new(500.0, 300.0))
        );
        assert_eq!(None, grab_at(&space, &b, Point::new(900.0, 500.0)));
        let none = MaskSpace::new(&Mask::default(), Transform::default(), hd(), hd());
        assert_eq!(None, grab_at(&none, &b, Point::new(500.0, 280.0)));
    }

    #[test]
    fn drags_move_stretch_and_turn() {
        let b = FrameBox::of(&view(), hd(), None);
        let space = MaskSpace::new(&oval(), Transform::default(), hd(), hd());
        // 96 overlay pixels right are a tenth of the frame.
        let moved = Gesture::start(space.clone(), &b, Grab::Move, Point::new(500.0, 280.0))
            .drag(&b, Point::new(596.0, 280.0));
        assert!((moved.x - 0.6).abs() < 1e-4 && (moved.y - 0.5).abs() < 1e-4);
        // Off the frame, the centre stops at its edge.
        let far = Gesture::start(space.clone(), &b, Grab::Move, Point::new(500.0, 280.0))
            .drag(&b, Point::new(5000.0, 280.0));
        assert_eq!(1.0, far.x);
        // The right handle pulled to 240 frame pixels from the centre: half the width.
        let stretched = Gesture::start(space.clone(), &b, Grab::Side(0), Point::new(620.0, 280.0))
            .drag(&b, Point::new(500.0 + 120.0 + 60.0, 280.0));
        assert!(
            (stretched.width - 0.375).abs() < 1e-4,
            "{}",
            stretched.width
        );
        assert_eq!(oval().height, stretched.height);
        // The knob taken round a quarter, clockwise.
        let turned = Gesture::start(space.clone(), &b, Grab::Turn, Point::new(500.0, 119.0))
            .drag(&b, Point::new(661.0, 280.0));
        assert!((turned.rotation - 90.0).abs() < 0.01, "{}", turned.rotation);
        // A side can't go below the smallest size.
        let squeezed = Gesture::start(space, &b, Grab::Side(2), Point::new(500.0, 145.0))
            .drag(&b, Point::new(500.0, 280.0));
        assert_eq!(MIN_SIZE, squeezed.height);
    }

    #[test]
    fn side_handles_stretch_the_way_they_face() {
        let b = FrameBox::of(&view(), hd(), None);
        let space = MaskSpace::new(&oval(), Transform::default(), hd(), hd());
        assert!(stretches_across(&space, &b, 0));
        assert!(!stretches_across(&space, &b, 2));
    }

    #[test]
    fn degrees_wrap_round() {
        assert_eq!(-170.0, normalize(190.0));
        assert_eq!(180.0, normalize(-180.0));
        assert_eq!(45.0, normalize(405.0));
    }

    #[test]
    fn paths_close_and_dash() {
        let square = [
            Point::new(0.0, 0.0),
            Point::new(14.0, 0.0),
            Point::new(14.0, 14.0),
            Point::new(0.0, 14.0),
        ];
        assert_eq!(
            "M 0.0 0.0 L 14.0 0.0 L 14.0 14.0 L 0.0 14.0 Z",
            closed_path(&square)
        );
        // 56 px round: a dash and a gap every 7 px, eight dashes.
        let dashed = dashed_path(&square);
        assert_eq!(8, dashed.matches('M').count(), "{dashed}");
        assert!(
            dashed.starts_with("M 0.0 0.0 L 4.0 0.0 M 7.0 0.0 L 11.0 0.0"),
            "{dashed}"
        );
        assert_eq!("", dashed_path(&square[..1]));
    }
}
