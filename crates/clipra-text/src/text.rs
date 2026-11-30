//! Where a text clip's words go in its frame, as the mobile `TextRenderer` places them: centred,
//! wrapped to the title-safe width, at `TextSpec::size` of the frame's height.

use clipra_model::kotlin::is_blank;
use clipra_model::{TextAlign, TextSpec};

use crate::fonts::Family;
use crate::layout::{Align, Face, Layouter, TextLayout};

/// Title-safe width: text wraps within 90% of the frame.
pub const SAFE_WIDTH: f32 = 0.9;

/// `spec` laid out for a `width` x `height` frame, with where its top-left goes in the frame;
/// `None` without words.
pub(crate) fn layout(
    layouter: &mut Layouter,
    spec: &TextSpec,
    width: u32,
    height: u32,
) -> Option<(TextLayout, [f32; 2])> {
    if is_blank(&spec.text) {
        return None;
    }
    let wrap = ((width as f32 * SAFE_WIDTH) as i32).max(1) as f32;
    let face = Face {
        family: Family::from_name(&spec.font),
        weight: spec.weight,
        size: spec.size * height as f32,
    };
    let align = match spec.align {
        TextAlign::Start => Align::Start,
        TextAlign::Center => Align::Center,
        TextAlign::End => Align::End,
    };
    let layout = layouter.paragraph(&spec.text, face, wrap, align);
    let origin = [
        (width as f32 - wrap) / 2.0,
        (height as f32 - layout.height) / 2.0,
    ];
    Some((layout, origin))
}

/// Where `spec`'s words show in a `width` x `height` frame, as fractions of it (left, top,
/// right, bottom), before the clip's transform: what Auto-reframe keeps inside a new frame
/// (#53). `None` without words.
pub(crate) fn bounds(
    layouter: &mut Layouter,
    spec: &TextSpec,
    width: u32,
    height: u32,
) -> Option<[f32; 4]> {
    let (layout, [left, top]) = layout(layouter, spec, width, height)?;
    let min = layout.lines.iter().map(|l| l.left).fold(f32::MAX, f32::min);
    let max = layout
        .lines
        .iter()
        .map(|l| l.right)
        .fold(f32::MIN, f32::max);
    let (w, h) = (width as f32, height as f32);
    Some([
        (left + min) / w,
        top / h,
        (left + max) / w,
        (top + layout.height) / h,
    ])
}

#[cfg(test)]
mod tests {
    use clipra_model::TextFonts;

    use super::*;

    #[test]
    fn text_is_centred_within_the_safe_width() {
        let mut layouter = Layouter::new();
        let spec = TextSpec {
            font: TextFonts::BRICOLAGE.into(),
            weight: 800,
            size: 0.2,
            ..TextSpec::new("DAY TWO")
        };
        let [l, t, r, b] = bounds(&mut layouter, &spec, 640, 360).unwrap();
        assert!(((l + r) / 2.0 - 0.5).abs() < 0.01, "{l} {r}");
        assert!(((t + b) / 2.0 - 0.5).abs() < 0.01, "{t} {b}");
        assert!(r - l < SAFE_WIDTH);
        assert!(bounds(&mut layouter, &TextSpec::new("  \n "), 640, 360).is_none());

        // A long text wraps within the safe width.
        let long = TextSpec {
            size: 0.1,
            ..TextSpec::new("A long line of words that cannot fit on one line of the frame")
        };
        let (layout, _) = layout(&mut layouter, &long, 640, 360).unwrap();
        assert!(layout.lines.len() > 1);
        assert!(layout.lines.iter().all(|l| l.right <= layout.width + 1.0));
    }
}
