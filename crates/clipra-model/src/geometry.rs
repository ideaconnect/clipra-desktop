//! Points in frame pixels, and (to be ported) `ClipGeometry`: where a clip's picture sits in the
//! frame, shared by the preview handles and the compositor.

/// A point in frame pixels, from the top-left corner.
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
