//! The cells of a mosaic (split-screen) layout (#17), as the design draws them
//! (design/canvas/NewProject.dc.html): Split 2 and Split 3 stack in a portrait frame and sit side
//! by side in a landscape or square one; 2×2 and 3×3 are grids. Cells tile the frame without
//! gaps and are numbered row by row from the top left.
//!
//! A clip in a cell is laid out as if the cell were its frame (`ClipGeometry` with the cell's
//! size), so Fill covers the cell, and nothing of it shows outside the cell.

use crate::format::{Format, Layout, Size};
use crate::geometry::Point;
use crate::kotlin::round_to_int_f32;

/// A region of the frame in fractions of it: `left` and `top` from its top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

pub struct Cells;

impl Cells {
    /// Columns and rows of `format`'s layout.
    pub fn grid(format: &Format) -> (i32, i32) {
        let portrait = format.ratio.height() > format.ratio.width();
        match format.layout {
            Layout::Single => (1, 1),
            Layout::Split2 => {
                if portrait {
                    (1, 2)
                } else {
                    (2, 1)
                }
            }
            Layout::Split3 => {
                if portrait {
                    (1, 3)
                } else {
                    (3, 1)
                }
            }
            Layout::Grid2x2 => (2, 2),
            Layout::Grid3x3 => (3, 3),
        }
    }

    /// The region of `cell` in `format`, or `None` for the whole frame: a Single layout, or a
    /// clip in no cell. A cell the layout doesn't have folds back into it, so a clip keeps its
    /// cell when the layout changes and returns to it when the layout changes back.
    pub fn rect(format: &Format, cell: Option<i32>) -> Option<CellRect> {
        let cell = cell?;
        if format.layout == Layout::Single {
            return None;
        }
        let (columns, rows) = Self::grid(format);
        let index = cell.rem_euclid(columns * rows);
        let width = 1.0 / columns as f32;
        let height = 1.0 / rows as f32;
        Some(CellRect {
            left: (index % columns) as f32 * width,
            top: (index / columns) as f32 * height,
            width,
            height,
        })
    }

    /// The cell's size in frame pixels; the whole `frame` for no cell.
    pub fn size(frame: Size, cell: Option<CellRect>) -> Size {
        match cell {
            None => frame,
            Some(c) => Size::new(
                round_to_int_f32(frame.width as f32 * c.width),
                round_to_int_f32(frame.height as f32 * c.height),
            ),
        }
    }

    /// Where the cell's top-left corner is, in frame pixels.
    pub fn origin(frame: Size, cell: Option<CellRect>) -> Point {
        match cell {
            None => Point::new(0.0, 0.0),
            Some(c) => Point::new(frame.width as f32 * c.left, frame.height as f32 * c.top),
        }
    }

    /// The cell under `point` (frame pixels), or `None` in a Single layout.
    pub fn at(format: &Format, frame: Size, point: Point) -> Option<i32> {
        if format.layout == Layout::Single {
            return None;
        }
        let (columns, rows) = Self::grid(format);
        let column = ((point.x / frame.width as f32 * columns as f32) as i32).clamp(0, columns - 1);
        let row = ((point.y / frame.height as f32 * rows as f32) as i32).clamp(0, rows - 1);
        Some(row * columns + column)
    }
}
