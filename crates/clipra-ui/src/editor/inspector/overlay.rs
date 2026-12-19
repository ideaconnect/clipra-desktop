//! The selected clip's handles on the preview (spec section 3; mobile `TransformOverlay.kt`):
//! drag the picture to move it, a corner to scale it, the knob to turn it; while cropping, the
//! corners trim it. A click on another clip's picture selects it, a click on nothing clears
//! the selection. The preview follows a drag through the player's live edits, and letting go
//! makes it one undo step. While the Color tab's before and after split is on (#15), its
//! divider takes the handles' place: a press or a drag on the picture puts it under the
//! pointer, and it is never an edit.
//!
//! Positions are logical pixels from the overlay's top-left corner (the preview above the
//! transport), where the frame sits as Slint lays it out.

use std::rc::Rc;
use std::sync::Arc;

use clipra_model::{
    CellRect, Cells, Clip, ClipGeometry, ClipType, Layer, Point, Project, SetTransform, Size,
    Transform,
};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{EditorVm, normalize_degrees};
use crate::app::Ui;
use crate::{
    InspectorState, OverlayBox, OverlayCursor, OverlayPoint, SplitLabelView, SplitView,
    TransformOverlayView,
};

/// How far from a handle a press still grabs it.
const HANDLE_REACH: f32 = 22.0;
/// The outline and its handles sit this far outside the picture.
const MARGIN: f32 = 4.0;
/// The knob's distance from the picture's edge, and its stem.
const KNOB_DISTANCE: f32 = 29.0;
const STEM_FROM: f32 = 6.0;
const STEM_TO: f32 = 24.0;
const KNOB_RADIUS: f32 = 7.0;
/// A moved picture snaps to the centre this close to it.
const SNAP: f32 = 8.0;
const MIN_SCALE: f32 = 0.05;
const MAX_SCALE: f32 = 20.0;
/// A crop keeps this much of the picture.
const MIN_KEPT: f32 = 0.05;
/// A turn snaps to a quarter turn this close to it, in degrees.
const ANGLE_SNAP: f32 = 3.0;
/// The before and after divider moves this far for Left or Right: a twentieth of the source's
/// width.
pub(super) const SPLIT_STEP: f32 = 0.05;
/// The divider's line, and how far from its middle a press still grabs its round handle (the
/// handle's radius in `overlay.slint`).
const SPLIT_LINE: f32 = 2.0;
const SPLIT_HANDLE_REACH: f32 = 16.0;
/// The Before and After labels sit this far inside the picture's corners (mobile).
const LABEL_INSET: f32 = 6.0;

/// Where the overlay and the frame are on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Viewport {
    pub width: f32,
    pub height: f32,
    pub frame_x: f32,
    pub frame_y: f32,
    pub frame_width: f32,
    pub frame_height: f32,
}

/// Where the frame (or a mosaic cell of it) is in the overlay: `scale` overlay pixels per frame
/// pixel (mobile `FrameBox`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FrameBox {
    left: f32,
    top: f32,
    scale: f32,
    width: f32,
    height: f32,
}

impl FrameBox {
    /// The frame where the viewport has it; for a mosaic `cell` (#17), the cell within it.
    pub fn of(view: &Viewport, frame: Size, cell: Option<CellRect>) -> Self {
        let scale = (view.frame_width / frame.width.max(1) as f32)
            .min(view.frame_height / frame.height.max(1) as f32);
        let width = frame.width as f32 * scale;
        let height = frame.height as f32 * scale;
        let left = view.frame_x + (view.frame_width - width) / 2.0;
        let top = view.frame_y + (view.frame_height - height) / 2.0;
        match cell {
            None => Self {
                left,
                top,
                scale,
                width,
                height,
            },
            Some(c) => Self {
                left: left + c.left * width,
                top: top + c.top * height,
                scale,
                width: c.width * width,
                height: c.height * height,
            },
        }
    }

    fn view(&self, p: Point) -> Point {
        Point::new(self.left + p.x * self.scale, self.top + p.y * self.scale)
    }

    fn frame(&self, p: Point) -> Point {
        Point::new(
            (p.x - self.left) / self.scale,
            (p.y - self.top) / self.scale,
        )
    }
}

/// What a press grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Grab {
    Picture,
    Rotate,
    Corner(usize),
    CropCorner(usize),
}

/// A clip's picture as the handles see it: its transform, the area it is laid out in (the
/// frame or its cell) and its source's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placed {
    pub transform: Transform,
    pub area: Size,
    pub source: Size,
    pub frame_box: FrameBox,
}

impl Placed {
    fn corners(&self) -> [Point; 4] {
        ClipGeometry::corners(&self.transform, self.area, self.source)
            .map(|p| self.frame_box.view(p))
    }

    fn uncropped(&self) -> [Point; 4] {
        ClipGeometry::uncropped_corners(&self.transform, self.area, self.source)
            .map(|p| self.frame_box.view(p))
    }

    fn centre(&self) -> Point {
        self.frame_box
            .view(ClipGeometry::centre(&self.transform, self.area))
    }

    fn contains(&self, at: Point) -> bool {
        ClipGeometry::contains(
            &self.transform,
            self.area,
            self.source,
            self.frame_box.frame(at),
        )
    }
}

fn add(a: Point, b: Point) -> Point {
    Point::new(a.x + b.x, a.y + b.y)
}

fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn times(a: Point, k: f32) -> Point {
    Point::new(a.x * k, a.y * k)
}

fn unit(a: Point) -> Point {
    let length = a.x.hypot(a.y);
    if length == 0.0 {
        Point::default()
    } else {
        times(a, 1.0 / length)
    }
}

/// `corners` pushed out by `margin` along the picture's own edges.
fn expand(corners: [Point; 4], margin: f32) -> [Point; 4] {
    let across = unit(sub(corners[1], corners[0]));
    let down = unit(sub(corners[2], corners[0]));
    let (a, d) = (times(across, margin), times(down, margin));
    [
        sub(sub(corners[0], a), d),
        sub(add(corners[1], a), d),
        add(sub(corners[2], a), d),
        add(add(corners[3], a), d),
    ]
}

/// The middle of the picture's upper edge, and the screen's "up" for it.
fn top_of(corners: [Point; 4], rotation: f32) -> (Point, Point) {
    let angle = (rotation as f64).to_radians();
    let up = Point::new(angle.sin() as f32, -angle.cos() as f32);
    let centre = times(
        corners.iter().fold(Point::default(), |s, c| add(s, *c)),
        0.25,
    );
    let extent = corners
        .iter()
        .map(|c| (c.x - centre.x) * up.x + (c.y - centre.y) * up.y)
        .fold(f32::MIN, f32::max);
    (add(centre, times(up, extent)), up)
}

/// The rotate knob and its stem (from, to). Above the picture as on mobile; when that is off
/// the preview, below it, then just inside its upper or lower edge, so it can be reached. A
/// picture bigger than the preview keeps the knob at the preview's edge, without a stem.
pub(super) fn knob(
    corners: [Point; 4],
    rotation: f32,
    view: &Viewport,
) -> (Point, Option<(Point, Point)>) {
    let (top, up) = top_of(corners, rotation);
    let centre = times(
        corners.iter().fold(Point::default(), |s, c| add(s, *c)),
        0.25,
    );
    let bottom = add(centre, sub(centre, top));
    let down = times(up, -1.0);
    let fits = |p: Point| {
        (KNOB_RADIUS..=view.width - KNOB_RADIUS).contains(&p.x)
            && (KNOB_RADIUS..=view.height - KNOB_RADIUS).contains(&p.y)
    };
    let place = |edge: Point, out: Point| {
        (
            add(edge, times(out, KNOB_DISTANCE)),
            Some((
                add(edge, times(out, STEM_FROM)),
                add(edge, times(out, STEM_TO)),
            )),
        )
    };
    for (edge, out) in [(top, up), (bottom, down), (top, down), (bottom, up)] {
        let placed = place(edge, out);
        if fits(placed.0) {
            return placed;
        }
    }
    let (k, _) = place(top, down);
    let clamp = |v: f32, size: f32| v.clamp(KNOB_RADIUS, (size - KNOB_RADIUS).max(KNOB_RADIUS));
    (
        Point::new(clamp(k.x, view.width), clamp(k.y, view.height)),
        None,
    )
}

/// What a press at `at` grabs of the selected clip `placed` (mobile `grabAt`).
pub(super) fn grab_at(placed: &Placed, cropping: bool, view: &Viewport, at: Point) -> Option<Grab> {
    let corners = placed.corners();
    let distance = |p: Point| ClipGeometry::distance(p, at);
    let nearest = |points: [Point; 4]| {
        (0..4)
            .min_by(|&a, &b| distance(points[a]).total_cmp(&distance(points[b])))
            .expect("four corners")
    };
    if cropping {
        let index = nearest(corners);
        return (distance(corners[index]) <= HANDLE_REACH).then_some(Grab::CropCorner(index));
    }
    let (knob, _) = knob(corners, placed.transform.rotation, view);
    if distance(knob) <= HANDLE_REACH {
        return Some(Grab::Rotate);
    }
    let expanded = expand(corners, MARGIN);
    let index = nearest(expanded);
    if distance(expanded[index]) <= HANDLE_REACH {
        return Some(Grab::Corner(index));
    }
    placed.contains(at).then_some(Grab::Picture)
}

/// Snaps to the nearest quarter turn within a few degrees.
pub(super) fn snap_angle(degrees: f32) -> f32 {
    let quarter = (degrees / 90.0).round() * 90.0;
    if (degrees - quarter).abs() < ANGLE_SNAP {
        quarter
    } else {
        degrees
    }
}

/// Moves the crop edges at source corner `index` to `to` (fractions of the source), keeping
/// some picture.
pub(super) fn crop(transform: &Transform, index: usize, to: Point) -> Transform {
    let u = to.x.clamp(0.0, 1.0);
    let v = to.y.clamp(0.0, 1.0);
    let mut result = *transform;
    if index == 0 || index == 2 {
        result.crop_left = u.min(1.0 - result.crop_right - MIN_KEPT);
    } else {
        result.crop_right = (1.0 - u).min(1.0 - result.crop_left - MIN_KEPT);
    }
    if index == 0 || index == 1 {
        result.crop_top = v.min(1.0 - result.crop_bottom - MIN_KEPT);
    } else {
        result.crop_bottom = (1.0 - v).min(1.0 - result.crop_top - MIN_KEPT);
    }
    result
}

/// A drag of the handles under way.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Gesture {
    pub clip_id: String,
    pub grab: Grab,
    pub start: Transform,
    pub down: Point,
    /// The clip's centre on screen when the drag started.
    pub centre: Point,
    pub result: Transform,
}

impl Gesture {
    pub fn new(clip_id: String, grab: Grab, placed: &Placed, down: Point) -> Self {
        Self {
            clip_id,
            grab,
            start: placed.transform,
            down,
            centre: placed.centre(),
            result: placed.transform,
        }
    }

    /// The transform with the pointer at `at` (mobile `transformGestures`, one pointer).
    pub fn drag(&self, placed: &Placed, at: Point) -> Transform {
        let start = self.start;
        let frame_box = &placed.frame_box;
        match self.grab {
            Grab::Picture => {
                let x = start.x + (at.x - self.down.x) / frame_box.width;
                let y = start.y + (at.y - self.down.y) / frame_box.height;
                let snap_x = SNAP / frame_box.width;
                let snap_y = SNAP / frame_box.height;
                Transform {
                    x: if x.abs() < snap_x { 0.0 } else { x },
                    y: if y.abs() < snap_y { 0.0 } else { y },
                    ..start
                }
            }
            Grab::Rotate => {
                let turn = ClipGeometry::angle(self.centre, at)
                    - ClipGeometry::angle(self.centre, self.down);
                Transform {
                    rotation: snap_angle(normalize_degrees(start.rotation + turn)),
                    ..start
                }
            }
            Grab::Corner(_) => {
                let from = ClipGeometry::distance(self.down, self.centre);
                let to = ClipGeometry::distance(at, self.centre);
                let factor = if from > 0.0 { to / from } else { 1.0 };
                Transform {
                    scale: (start.scale * factor).clamp(MIN_SCALE, MAX_SCALE),
                    ..start
                }
            }
            Grab::CropCorner(index) => {
                let to = ClipGeometry::to_source(
                    &start,
                    placed.area,
                    placed.source,
                    frame_box.frame(at),
                );
                crop(&start, index, to)
            }
        }
    }
}

/// The source size the handles lay a clip out with (mobile `sourceSize`): its media's shape as
/// shown, or the frame for text.
pub(super) fn source_size(project: &Project, clip: &Clip) -> Size {
    clip.source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id))
        .map(|a| a.display_size())
        .filter(|s| s.width > 0 && s.height > 0)
        .unwrap_or_else(|| project.format.output_size())
}

/// Whether a clip has handles: it has a picture of its own (mobile `isVisual`, adjustment
/// clips aside).
pub(super) fn has_handles(clip: &Clip) -> bool {
    !matches!(clip.r#type, ClipType::Audio | ClipType::Adjustment)
}

/// `clip` placed in `view` with `transform`.
pub(super) fn placed(
    project: &Project,
    clip: &Clip,
    transform: Transform,
    view: &Viewport,
) -> Placed {
    let frame = project.format.output_size();
    let cell = Cells::rect(&project.format, clip.cell);
    Placed {
        transform,
        area: Cells::size(frame, cell),
        source: source_size(project, clip),
        frame_box: FrameBox::of(view, frame, cell),
    }
}

/// The topmost clip whose picture is under `at` at `time_us`, on a shown layer. Text and
/// captions are left out: their picture is the whole frame, and they would cover the clips
/// under them.
pub(super) fn clip_at<'p>(
    project: &'p Project,
    time_us: i64,
    view: &Viewport,
    at: Point,
) -> Option<&'p Clip> {
    project
        .layers
        .iter()
        .rev()
        .filter(|l: &&Layer| !l.hidden)
        .flat_map(|l| l.clips.iter().map(Arc::as_ref))
        .filter(|c| c.contains(time_us) && has_handles(c))
        .filter(|c| !matches!(c.r#type, ClipType::Text | ClipType::Caption))
        .find(|c| {
            let transform = c.transform_at(time_us - c.start_us);
            placed(project, c, transform, view).contains(at)
        })
}

/// The pointer's shape over what a press would grab.
fn cursor(grab: Grab, placed: &Placed) -> OverlayCursor {
    match grab {
        Grab::Picture => OverlayCursor::Move,
        Grab::Rotate => OverlayCursor::Rotate,
        Grab::CropCorner(_) => OverlayCursor::Crop,
        Grab::Corner(i) => {
            let d = sub(placed.corners()[i], placed.centre());
            if d.x * d.y > 0.0 {
                OverlayCursor::ResizeNwse
            } else {
                OverlayCursor::ResizeNesw
            }
        }
    }
}

fn point(p: Point) -> OverlayPoint {
    OverlayPoint { x: p.x, y: p.y }
}

/// The box through four corners (source top-left, top-right, bottom-left, bottom-right),
/// grown by `margin` on each side.
fn box_of(corners: [Point; 4], margin: f32) -> OverlayBox {
    let centre = times(
        corners.iter().fold(Point::default(), |s, c| add(s, *c)),
        0.25,
    );
    OverlayBox {
        x: centre.x,
        y: centre.y,
        width: ClipGeometry::distance(corners[0], corners[1]) + 2.0 * margin,
        height: ClipGeometry::distance(corners[0], corners[2]) + 2.0 * margin,
    }
}

/// What the overlay draws for `placed`.
pub(super) fn view_of(placed: &Placed, cropping: bool, view: &Viewport) -> TransformOverlayView {
    let corners = placed.corners();
    let rotation = placed.transform.rotation;
    let handles = if cropping {
        corners
    } else {
        expand(corners, MARGIN)
    };
    let (knob, stem) = knob(corners, rotation, view);
    TransformOverlayView {
        visible: true,
        cropping,
        rotation,
        outline: box_of(corners, if cropping { 0.0 } else { MARGIN }),
        whole: box_of(placed.uncropped(), 0.0),
        corners: ModelRc::new(VecModel::from(handles.map(point).to_vec())),
        show_knob: !cropping,
        knob: point(knob),
        stem: match stem {
            Some((from, to)) => OverlayBox {
                x: (from.x + to.x) / 2.0,
                y: (from.y + to.y) / 2.0,
                width: 1.5,
                height: STEM_TO - STEM_FROM,
            },
            None => OverlayBox::default(),
        },
    }
}

// The before and after split (#15; mobile `SplitOverlay`). The grade pass leaves the source
// ungraded left of the split's `u` before the picture is placed, so the divider follows the
// picture through `ClipGeometry`: flipped, Before is on the right; turned, the divider is too.

/// The part of the source the picture shows across: from the crop's left edge to its right.
fn shown_across(transform: &Transform) -> (f32, f32) {
    (transform.crop_left, 1.0 - transform.crop_right)
}

/// `u` kept on the part of the source the picture shows (0..1 when it is not cropped).
fn on_picture(transform: &Transform, u: f32) -> f32 {
    let (left, right) = shown_across(transform);
    u.max(left).min(right)
}

/// Where a split that is turned on starts: the middle of the picture, 0.5 when it is not
/// cropped (mobile).
pub(super) fn split_start(transform: &Transform) -> f32 {
    let (left, right) = shown_across(transform);
    (left + right) / 2.0
}

/// The split under the pointer at `at`: the source's `u` there, kept on the picture (mobile:
/// `toSource(...).x`, clamped).
pub(super) fn split_under(placed: &Placed, at: Point) -> f32 {
    let u = ClipGeometry::to_source(
        &placed.transform,
        placed.area,
        placed.source,
        placed.frame_box.frame(at),
    )
    .x;
    on_picture(&placed.transform, u)
}

/// The split `steps` keyboard steps on from `split` (negative: towards the source's left).
pub(super) fn split_stepped(transform: &Transform, split: f32, steps: i32) -> f32 {
    on_picture(transform, split + steps as f32 * SPLIT_STEP)
}

/// Where a label goes: a point just inside a corner of the picture, and which way the label
/// goes from it so that it stays on the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LabelPlace {
    pub at: Point,
    /// The label's right edge is at `at` (the corner is on the picture's right).
    pub end: bool,
    /// The label's bottom edge is at `at` (the corner is on the picture's lower side).
    pub below: bool,
}

/// What the preview draws of the split at `split`: the divider from the picture's upper edge
/// to its lower one, its handle in the middle, Before by the upper corner of the ungraded side
/// and After by the graded side's, and whether the source's left is on the screen's right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SplitMarks {
    pub top: Point,
    pub bottom: Point,
    pub handle: Point,
    pub before: LabelPlace,
    pub after: LabelPlace,
    pub reversed: bool,
}

pub(super) fn split_marks(placed: &Placed, split: f32) -> SplitMarks {
    let t = &placed.transform;
    let on_screen = |u: f32, v: f32| {
        placed
            .frame_box
            .view(ClipGeometry::to_frame(t, placed.area, placed.source, u, v))
    };
    let (left, right) = shown_across(t);
    let (upper, lower) = (t.crop_top, 1.0 - t.crop_bottom);
    let top = on_screen(split, upper);
    let bottom = on_screen(split, lower);
    // The labels go along the edge that is higher on screen: the source's bottom edge when it
    // is flipped upside down.
    let middle = (left + right) / 2.0;
    let label_edge = if on_screen(middle, lower).y < on_screen(middle, upper).y - 0.5 {
        lower
    } else {
        upper
    };
    let centre = times(
        placed
            .corners()
            .iter()
            .fold(Point::default(), |s, c| add(s, *c)),
        0.25,
    );
    let label = |corner: Point| {
        let end = corner.x > centre.x + 0.5;
        let below = corner.y > centre.y + 0.5;
        LabelPlace {
            at: Point::new(
                corner.x + if end { -LABEL_INSET } else { LABEL_INSET },
                corner.y + if below { -LABEL_INSET } else { LABEL_INSET },
            ),
            end,
            below,
        }
    };
    SplitMarks {
        top,
        bottom,
        handle: times(add(top, bottom), 0.5),
        before: label(on_screen(left, label_edge)),
        after: label(on_screen(right, label_edge)),
        reversed: on_screen(right, upper).x < on_screen(left, upper).x - 0.5,
    }
}

/// What the overlay draws of the split at `split` over `placed`.
pub(super) fn split_view(placed: &Placed, split: f32) -> SplitView {
    let marks = split_marks(placed, split);
    let label = |place: LabelPlace| SplitLabelView {
        x: place.at.x,
        y: place.at.y,
        end: place.end,
        below: place.below,
    };
    SplitView {
        visible: true,
        line: OverlayBox {
            x: marks.handle.x,
            y: marks.handle.y,
            width: SPLIT_LINE,
            height: ClipGeometry::distance(marks.top, marks.bottom),
        },
        rotation: placed.transform.rotation,
        before: label(marks.before),
        after: label(marks.after),
        at: split,
        step: SPLIT_STEP,
        reversed: marks.reversed,
    }
}

/// What a press on the preview takes of the selected clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Press {
    /// The before and after divider: it goes where the pointer is.
    Divider,
    Handles(Grab),
}

/// What a press at `at` takes of the selected clip `placed`. With the before and after split
/// on (`split`), the divider, from anywhere on the picture or on its handle, and the hidden
/// handles nothing; otherwise the handles ([`grab_at`]).
pub(super) fn press_at(
    placed: &Placed,
    cropping: bool,
    split: Option<f32>,
    view: &Viewport,
    at: Point,
) -> Option<Press> {
    match split {
        Some(split) => {
            let handle = split_marks(placed, split).handle;
            (placed.contains(at) || ClipGeometry::distance(handle, at) <= SPLIT_HANDLE_REACH)
                .then_some(Press::Divider)
        }
        None => grab_at(placed, cropping, view, at).map(Press::Handles),
    }
}

impl EditorVm {
    /// The selected clip as the handles show it now, if it has them: on screen at the playhead,
    /// the preview paused. During a drag, with the drag's transform.
    fn handled(&self) -> Option<(String, Placed)> {
        let view = self.inspector.viewport?;
        if self.player.is_playing() {
            return None;
        }
        let project = self.project();
        let id = self.selected()?;
        let (_, clip) = project.find_clip(&id)?;
        let t = self.playhead();
        if !has_handles(clip) || !clip.contains(t) {
            return None;
        }
        let transform = match &self.inspector.gesture {
            Some(g) if g.clip_id == id => g.result,
            _ => clip.transform_at(t - clip.start_us),
        };
        Some((id, placed(&project, clip, transform, &view)))
    }

    /// Draws the handles again, or the before and after split in their place.
    pub(super) fn refresh_overlay(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<InspectorState>();
        let (handles, split) = match (self.handled(), self.inspector.viewport) {
            (Some((id, placed)), Some(view)) => match self.split_of(&id) {
                Some(split) => (TransformOverlayView::default(), split_view(&placed, split)),
                None => (
                    view_of(&placed, self.inspector.cropping, &view),
                    SplitView::default(),
                ),
            },
            _ => (TransformOverlayView::default(), SplitView::default()),
        };
        state.set_overlay(handles);
        state.set_split(split);
    }

    pub(super) fn overlay_resized(&mut self, ui: &Rc<Ui>, viewport: Viewport) {
        if self.inspector.viewport != Some(viewport) {
            self.inspector.viewport = Some(viewport);
            self.refresh_overlay(ui);
        }
    }

    pub(super) fn overlay_pressed(&mut self, ui: &Rc<Ui>, at: Point) {
        let Some(view) = self.inspector.viewport else {
            return;
        };
        if self.player.is_playing() {
            return;
        }
        self.inspector.gesture = None;
        self.inspector.dividing = false;
        // The selected clip's handles and picture come first (with the split on, its divider).
        if let Some((id, placed)) = self.handled() {
            match press_at(
                &placed,
                self.inspector.cropping,
                self.split_of(&id),
                &view,
                at,
            ) {
                Some(Press::Divider) => {
                    self.inspector.dividing = true;
                    self.divider_moved(ui, at);
                    return;
                }
                Some(Press::Handles(grab)) => {
                    self.inspector.gesture = Some(Gesture::new(id, grab, &placed, at));
                    return;
                }
                None => {}
            }
        }
        let project = self.project();
        let t = self.playhead();
        match clip_at(&project, t, &view, at) {
            // Another clip: select it, and a drag moves it.
            Some(clip) => {
                let id = clip.id.clone();
                let placed = placed(&project, clip, clip.transform_at(t - clip.start_us), &view);
                self.select(ui, id.clone());
                self.inspector.gesture = Some(Gesture::new(id, Grab::Picture, &placed, at));
            }
            None => {
                if !self.selection.is_empty() {
                    self.selection.clear();
                    self.refresh(ui);
                }
            }
        }
    }

    pub(super) fn overlay_moved(&mut self, ui: &Rc<Ui>, at: Point) {
        if self.inspector.dividing {
            self.divider_moved(ui, at);
            return;
        }
        let Some(view) = self.inspector.viewport else {
            return;
        };
        let Some(gesture) = self.inspector.gesture.clone() else {
            return;
        };
        let project = self.project();
        let Some((_, clip)) = project.find_clip(&gesture.clip_id) else {
            self.inspector.gesture = None;
            return;
        };
        let placed = placed(&project, clip, gesture.start, &view);
        let result = gesture.drag(&placed, at);
        if result == gesture.result {
            return;
        }
        if let Some(g) = self.inspector.gesture.as_mut() {
            g.result = result;
        }
        let id = gesture.clip_id.clone();
        self.set_live(|live| live.set_transform(&id, result));
        self.refresh_overlay(ui);
        self.refresh_transform_fields(ui, &result);
    }

    pub(super) fn overlay_released(&mut self, ui: &Rc<Ui>, at: Point) {
        self.overlay_moved(ui, at);
        // The divider is no edit: letting go leaves it where it is.
        self.inspector.dividing = false;
        let Some(gesture) = self.inspector.gesture.take() else {
            return;
        };
        self.clear_live();
        if gesture.result != gesture.start {
            self.set_transform_of(ui, &gesture.clip_id, gesture.result);
        } else {
            self.refresh_overlay(ui);
        }
    }

    pub(super) fn overlay_hovered(&mut self, ui: &Rc<Ui>, at: Point) {
        let Some(view) = self.inspector.viewport else {
            return;
        };
        let cursor = match self.handled() {
            Some((id, placed)) => match press_at(
                &placed,
                self.inspector.cropping,
                self.split_of(&id),
                &view,
                at,
            ) {
                Some(Press::Divider) => OverlayCursor::Split,
                Some(Press::Handles(grab)) => cursor(grab, &placed),
                None => OverlayCursor::None,
            },
            None => OverlayCursor::None,
        };
        let state = ui.window.global::<InspectorState>();
        if state.get_overlay_cursor() != cursor {
            state.set_overlay_cursor(cursor);
        }
    }

    /// The divider of the split goes under the pointer at `at`.
    fn divider_moved(&mut self, ui: &Rc<Ui>, at: Point) {
        let Some((id, placed)) = self.handled() else {
            self.inspector.dividing = false;
            return;
        };
        if self.split_of(&id).is_some() {
            self.move_split(ui, split_under(&placed, at));
        } else {
            self.inspector.dividing = false;
        }
    }

    /// Left or Right on the divider's handle (or a screen reader's step): `steps` steps across
    /// the source.
    pub(super) fn split_keyed(&mut self, ui: &Rc<Ui>, steps: i32) {
        if let Some((id, placed)) = self.handled()
            && let Some(split) = self.split_of(&id)
        {
            self.move_split(ui, split_stepped(&placed.transform, split, steps));
        }
    }

    /// Sets the transform of `clip_id` at the playhead: on an animated clip, the keyframe there
    /// (mobile `setTransform`).
    pub(super) fn set_transform_of(&mut self, ui: &Rc<Ui>, clip_id: &str, transform: Transform) {
        let project = self.project();
        let Some((_, clip)) = project.find_clip(clip_id) else {
            return;
        };
        let at = self.playhead().clamp(clip.start_us, clip.end_us());
        self.edit(ui, SetTransform::new(clip_id, transform).at(at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AspectRatio, Format, Layout, MediaAsset, MediaKind, MediaRef, Resolution};

    /// A 1920 × 1080 frame shown at 960 × 540, 20 px in from the overlay's corner.
    fn view() -> Viewport {
        Viewport {
            width: 1000.0,
            height: 600.0,
            frame_x: 20.0,
            frame_y: 30.0,
            frame_width: 960.0,
            frame_height: 540.0,
        }
    }

    fn hd() -> Size {
        Size::new(1920, 1080)
    }

    fn placed_at(transform: Transform) -> Placed {
        Placed {
            transform,
            area: hd(),
            source: hd(),
            frame_box: FrameBox::of(&view(), hd(), None),
        }
    }

    fn near(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01
    }

    #[test]
    fn the_frame_box_maps_frame_pixels_to_the_overlay() {
        let b = FrameBox::of(&view(), hd(), None);
        assert!(near(b.view(Point::new(0.0, 0.0)), Point::new(20.0, 30.0)));
        assert!(near(
            b.view(Point::new(1920.0, 1080.0)),
            Point::new(980.0, 570.0)
        ));
        assert!(near(
            b.frame(Point::new(500.0, 300.0)),
            Point::new(960.0, 540.0)
        ));
        // A cell of a 2×2 mosaic: its own top-left, the same scale.
        let cell = Cells::rect(
            &Format {
                layout: Layout::Grid2x2,
                ..Format::default()
            },
            Some(3),
        );
        let c = FrameBox::of(&view(), hd(), cell);
        assert!(near(c.view(Point::new(0.0, 0.0)), Point::new(500.0, 300.0)));
        assert_eq!((c.width, c.height), (480.0, 270.0));
    }

    #[test]
    fn presses_grab_the_knob_corners_or_picture() {
        let half = placed_at(Transform {
            scale: 0.5,
            ..Transform::default()
        });
        // The picture spans 260..740 × 165..435; the knob sits 29 px above its top edge.
        let v = view();
        assert_eq!(
            grab_at(&half, false, &v, Point::new(500.0, 136.0)),
            Some(Grab::Rotate)
        );
        assert_eq!(
            grab_at(&half, false, &v, Point::new(258.0, 163.0)),
            Some(Grab::Corner(0))
        );
        assert_eq!(
            grab_at(&half, false, &v, Point::new(745.0, 440.0)),
            Some(Grab::Corner(3))
        );
        assert_eq!(
            grab_at(&half, false, &v, Point::new(400.0, 300.0)),
            Some(Grab::Picture)
        );
        assert_eq!(grab_at(&half, false, &v, Point::new(100.0, 300.0)), None);
        // While cropping only the corners take a press.
        assert_eq!(
            grab_at(&half, true, &v, Point::new(262.0, 433.0)),
            Some(Grab::CropCorner(2))
        );
        assert_eq!(grab_at(&half, true, &v, Point::new(400.0, 300.0)), None);
    }

    #[test]
    fn the_knob_stays_on_the_preview() {
        let v = view();
        // A small picture: above it.
        let small = placed_at(Transform {
            scale: 0.5,
            ..Transform::default()
        });
        let (k, _) = knob(small.corners(), 0.0, &v);
        assert!(near(k, Point::new(500.0, 136.0)));
        // A full-frame picture with no room above or below: just inside its top edge.
        let full = placed_at(Transform::default());
        let (k, stem) = knob(full.corners(), 0.0, &v);
        assert!(near(k, Point::new(500.0, 59.0)));
        let (from, to) = stem.unwrap();
        assert!(near(from, Point::new(500.0, 36.0)));
        assert!(near(to, Point::new(500.0, 54.0)));
        // Bigger than the preview: at its edge, without a stem.
        let zoomed = placed_at(Transform {
            scale: 3.0,
            ..Transform::default()
        });
        let (k, stem) = knob(zoomed.corners(), 0.0, &v);
        assert!(near(k, Point::new(500.0, 7.0)));
        assert_eq!(stem, None);
        // Turned a quarter, "up" points right.
        let turned = placed_at(Transform {
            scale: 0.4,
            rotation: 90.0,
            ..Transform::default()
        });
        let (k, _) = knob(turned.corners(), 90.0, &v);
        assert!(near(k, Point::new(500.0 + 108.0 + 29.0, 300.0)));
    }

    #[test]
    fn dragging_moves_scales_turns_and_crops() {
        let start = Transform {
            scale: 0.5,
            ..Transform::default()
        };
        let placed = placed_at(start);
        let at = |grab, down| Gesture::new("a".into(), grab, &placed, down);

        // 96 px right of 960 is a tenth of the frame; 3 px down snaps back to the centre.
        let moved =
            at(Grab::Picture, Point::new(400.0, 300.0)).drag(&placed, Point::new(496.0, 303.0));
        assert!((moved.x - 0.1).abs() < 1e-5);
        assert_eq!(moved.y, 0.0);

        // A corner twice as far from the centre doubles the scale.
        let scaled =
            at(Grab::Corner(3), Point::new(740.0, 435.0)).drag(&placed, Point::new(980.0, 570.0));
        assert!((scaled.scale - 1.0).abs() < 1e-4);
        let tiny =
            at(Grab::Corner(3), Point::new(740.0, 435.0)).drag(&placed, Point::new(500.5, 300.5));
        assert_eq!(tiny.scale, MIN_SCALE);

        // From above the centre to its right: a quarter turn clockwise, snapped.
        let turned =
            at(Grab::Rotate, Point::new(500.0, 136.0)).drag(&placed, Point::new(700.0, 302.0));
        assert_eq!(turned.rotation, 90.0);
        let slight =
            at(Grab::Rotate, Point::new(500.0, 136.0)).drag(&placed, Point::new(560.0, 136.0));
        assert!(slight.rotation > 15.0 && slight.rotation < 30.0);

        // The top-left corner dragged a quarter of the picture in crops a quarter.
        let cropped = at(Grab::CropCorner(0), Point::new(260.0, 165.0))
            .drag(&placed, Point::new(380.0, 232.5));
        assert!((cropped.crop_left - 0.25).abs() < 1e-4);
        assert!((cropped.crop_top - 0.25).abs() < 1e-4);
        assert_eq!(cropped.crop_right, 0.0);
    }

    #[test]
    fn crops_keep_some_picture_and_angles_snap() {
        let t = Transform {
            crop_right: 0.5,
            ..Transform::default()
        };
        let c = crop(&t, 0, Point::new(0.9, -1.0));
        assert!((c.crop_left - 0.45).abs() < 1e-6);
        assert_eq!(c.crop_top, 0.0);
        assert_eq!(snap_angle(88.0), 90.0);
        assert_eq!(snap_angle(-2.5), 0.0);
        assert_eq!(snap_angle(45.0), 45.0);
        assert_eq!(snap_angle(183.0), 183.0);
    }

    #[test]
    fn a_click_finds_the_topmost_picture() {
        let mut project = Project::new("p", "P");
        project.format = Format {
            ratio: AspectRatio::Landscape16x9,
            resolution: Resolution::Fhd,
            ..Format::default()
        };
        let mut asset = MediaAsset::new("m", "file:///m.mp4", MediaKind::Video);
        asset.width = 1920;
        asset.height = 1080;
        project.media.push(asset);
        let video = |id: &str, scale: f32| {
            let mut c = Clip::new(id, ClipType::Video, 0, 2_000_000);
            c.source = Some(MediaRef::new("m", 0, 2_000_000));
            c.transform.value.scale = scale;
            c
        };
        let mut text = Clip::new("t", ClipType::Text, 0, 2_000_000);
        text.text = Some(clipra_model::TextSpec::new("Hi"));
        let mut l1 = Layer::new("L1");
        l1.clips.push(Arc::new(video("main", 1.0)));
        let mut l2 = Layer::new("L2");
        l2.clips.push(Arc::new(video("pip", 0.3)));
        let mut l3 = Layer::new("L3");
        l3.clips.push(Arc::new(text));
        project.layers = vec![l1, l2, l3];

        let v = view();
        fn id(project: &Project, x: f32, y: f32) -> Option<&str> {
            clip_at(project, 1_000_000, &view(), Point::new(x, y)).map(|c| c.id.as_str())
        }
        assert_eq!(id(&project, 500.0, 300.0), Some("pip"));
        assert_eq!(id(&project, 100.0, 100.0), Some("main"));
        assert_eq!(id(&project, 5.0, 5.0), None);
        assert_eq!(
            clip_at(&project, 3_000_000, &v, Point::new(500.0, 300.0)),
            None
        );
        project.layers[1].hidden = true;
        assert_eq!(id(&project, 500.0, 300.0), Some("main"));
    }

    // The before and after split.

    fn label(x: f32, y: f32, end: bool, below: bool) -> LabelPlace {
        LabelPlace {
            at: Point::new(x, y),
            end,
            below,
        }
    }

    #[test]
    fn the_split_crosses_a_plain_picture_with_before_on_the_left() {
        // The whole frame: 20..980 × 30..570 on the overlay.
        let marks = split_marks(&placed_at(Transform::default()), 0.5);
        assert!(near(marks.top, Point::new(500.0, 30.0)));
        assert!(near(marks.bottom, Point::new(500.0, 570.0)));
        assert!(near(marks.handle, Point::new(500.0, 300.0)));
        assert_eq!(marks.before, label(26.0, 36.0, false, false));
        assert_eq!(marks.after, label(974.0, 36.0, true, false));
        assert!(!marks.reversed);
        // A quarter across, a quarter of the way along.
        let quarter = split_marks(&placed_at(Transform::default()), 0.25);
        assert!(near(quarter.top, Point::new(260.0, 30.0)));

        let view = split_view(&placed_at(Transform::default()), 0.25);
        assert!(view.visible);
        assert_eq!((view.line.x, view.line.y), (260.0, 300.0));
        assert_eq!((view.line.width, view.line.height), (SPLIT_LINE, 540.0));
        assert_eq!((view.rotation, view.at, view.step), (0.0, 0.25, SPLIT_STEP));
        assert!(!view.reversed);
    }

    #[test]
    fn a_flipped_picture_shows_before_on_the_right() {
        let flipped = placed_at(Transform {
            flip_horizontal: true,
            ..Transform::default()
        });
        // The ungraded 30% of the source is the right 30% of the picture.
        let marks = split_marks(&flipped, 0.3);
        assert!(near(marks.top, Point::new(692.0, 30.0)));
        assert_eq!(marks.before, label(974.0, 36.0, true, false));
        assert_eq!(marks.after, label(26.0, 36.0, false, false));
        assert!(marks.reversed);
        // Upside down, the labels stay along the top of the screen.
        let upside_down = placed_at(Transform {
            flip_vertical: true,
            ..Transform::default()
        });
        let marks = split_marks(&upside_down, 0.5);
        assert_eq!(marks.before, label(26.0, 36.0, false, false));
        assert!(near(marks.top, Point::new(500.0, 570.0)));
        assert!(!marks.reversed);
    }

    #[test]
    fn a_turned_picture_turns_the_split() {
        // Half the frame, turned a quarter clockwise: 480 × 270 standing as 270 × 480 around
        // the centre, the source's top edge on the right.
        let turned = placed_at(Transform {
            scale: 0.5,
            rotation: 90.0,
            ..Transform::default()
        });
        let marks = split_marks(&turned, 0.5);
        assert!(near(marks.top, Point::new(635.0, 300.0)));
        assert!(near(marks.bottom, Point::new(365.0, 300.0)));
        assert!(near(marks.handle, Point::new(500.0, 300.0)));
        assert_eq!(marks.before, label(629.0, 66.0, true, false));
        assert_eq!(marks.after, label(629.0, 534.0, true, true));
        assert!(!marks.reversed);
        let view = split_view(&turned, 0.5);
        assert_eq!(view.rotation, 90.0);
        assert!((view.line.height - 270.0).abs() < 0.01);
    }

    #[test]
    fn a_drag_puts_the_split_under_the_pointer_on_the_picture() {
        let plain = placed_at(Transform::default());
        assert!((split_under(&plain, Point::new(260.0, 300.0)) - 0.25).abs() < 1e-5);
        // Off the picture it stays at its edge.
        assert_eq!(split_under(&plain, Point::new(0.0, 300.0)), 0.0);
        assert_eq!(split_under(&plain, Point::new(2000.0, 900.0)), 1.0);
        let flipped = placed_at(Transform {
            flip_horizontal: true,
            ..Transform::default()
        });
        assert!((split_under(&flipped, Point::new(260.0, 300.0)) - 0.75).abs() < 1e-5);
        // A cropped picture keeps it on what it shows, and starts in its middle.
        let cropped = Transform {
            crop_left: 0.2,
            crop_right: 0.4,
            ..Transform::default()
        };
        assert!((split_under(&placed_at(cropped), Point::new(20.0, 300.0)) - 0.2).abs() < 1e-6);
        assert!((split_under(&placed_at(cropped), Point::new(980.0, 300.0)) - 0.6).abs() < 1e-6);
        assert_eq!(split_start(&Transform::default()), 0.5);
        assert!((split_start(&cropped) - 0.4).abs() < 1e-6);
    }

    #[test]
    fn the_keyboard_moves_the_split_a_step_at_a_time() {
        let t = Transform::default();
        assert!((split_stepped(&t, 0.5, 1) - 0.55).abs() < 1e-6);
        assert!((split_stepped(&t, 0.5, -2) - 0.4).abs() < 1e-6);
        assert_eq!(split_stepped(&t, 0.98, 1), 1.0);
        assert_eq!(split_stepped(&t, 0.02, -1), 0.0);
    }

    #[test]
    fn with_the_split_on_the_picture_moves_the_divider_not_the_clip() {
        let half = placed_at(Transform {
            scale: 0.5,
            ..Transform::default()
        });
        let v = view();
        let press = |split, x, y| press_at(&half, false, split, &v, Point::new(x, y));
        // Without the split: the picture moves, a corner scales, the knob turns.
        assert_eq!(
            press(None, 400.0, 300.0),
            Some(Press::Handles(Grab::Picture))
        );
        assert_eq!(
            press(None, 258.0, 163.0),
            Some(Press::Handles(Grab::Corner(0)))
        );
        assert_eq!(
            press(None, 500.0, 136.0),
            Some(Press::Handles(Grab::Rotate))
        );
        // With it: anywhere on the picture takes the divider; the hidden handles take nothing.
        assert_eq!(press(Some(0.5), 400.0, 300.0), Some(Press::Divider));
        assert_eq!(press(Some(0.5), 700.0, 200.0), Some(Press::Divider));
        assert_eq!(press(Some(0.5), 258.0, 163.0), None);
        assert_eq!(press(Some(0.5), 500.0, 136.0), None);
        assert_eq!(press(Some(0.5), 100.0, 300.0), None);
        // The handle of a divider at the picture's edge reaches past it.
        assert_eq!(press(Some(0.0), 250.0, 300.0), Some(Press::Divider));
        assert_eq!(press(Some(0.5), 250.0, 300.0), None);
    }
}
