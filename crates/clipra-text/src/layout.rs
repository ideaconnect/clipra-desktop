//! Text laid out by parley and placed as Android's `StaticLayout` places it on mobile, so a text
//! clip lands where it did there: lines broken greedily within the wrap width, aligned with the
//! layout's integer rounding, and stacked by the font's rounded ascent and descent with 1.05
//! line spacing between lines (none after the last).

use parley::{
    FontContext, FontData, FontFamily, FontWeight, Layout, LayoutContext, OverflowWrap,
    PositionedLayoutItem, StyleProperty,
};
use vello::Glyph;

use crate::fonts::Family;

/// Android's `StaticLayout` line spacing multiplier, as the mobile text renderer sets it.
const LINE_SPACING: f32 = 1.05;

/// How lines sit in the layout's width (the model's `TextAlign`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

/// Glyphs of one font, size and axis location, at their places in the layout.
#[derive(Clone)]
pub struct GlyphRun {
    pub font: FontData,
    pub size: f32,
    pub coords: Vec<i16>,
    /// Positions in layout pixels: x from the layout's left, y the baseline from its top.
    pub glyphs: Vec<Glyph>,
}

/// One line, in layout pixels (the mobile `Layout.getLine*` values).
#[derive(Clone, Debug)]
pub struct Line {
    /// Where the ink of the line starts and ends (`getLineLeft`, `getLineRight`).
    pub left: f32,
    pub right: f32,
    /// Its band (`getLineTop`, `getLineBottom`): the bottom includes the spacing below it.
    pub top: f32,
    pub bottom: f32,
    pub baseline: f32,
    /// Its characters, as UTF-16 offsets (`getLineStart`, `getLineEnd`).
    pub start: usize,
    pub end: usize,
    /// The caret's x before each character of the line and after its last
    /// (`getPrimaryHorizontal`), by UTF-16 offset.
    carets: Vec<(usize, f32)>,
}

impl Line {
    /// The caret's x at UTF-16 `offset` (`getPrimaryHorizontal`): the nearest character start
    /// at or before it.
    pub fn caret(&self, offset: usize) -> f32 {
        let at = self.carets.partition_point(|(o, _)| *o <= offset);
        self.carets[at.saturating_sub(1)].1
    }
}

/// A laid-out paragraph (the mobile `StaticLayout`).
#[derive(Clone)]
pub struct TextLayout {
    pub runs: Vec<GlyphRun>,
    pub lines: Vec<Line>,
    /// The wrap width and the height of all lines.
    pub width: f32,
    pub height: f32,
    /// The font size in pixels.
    pub em: f32,
    /// Every character with its UTF-16 offset (`layout.text`).
    pub chars: Vec<(usize, char)>,
    /// The text's length in UTF-16 units (`text.length`).
    pub len16: usize,
}

/// What text is drawn in: a family at a weight and pixel size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub family: Family,
    pub weight: i32,
    pub size: f32,
}

/// A run of text shaped on one line: its glyphs from its origin on the baseline, its advance,
/// and its font's ascent and descent (Android's `measureText` and `getFontMetrics`).
#[derive(Clone)]
pub struct Shaped {
    pub runs: Vec<GlyphRun>,
    pub advance: f32,
    /// Above the baseline, positive.
    pub ascent: f32,
    /// Below the baseline, positive.
    pub descent: f32,
}

/// Lays out text with the bundled fonts.
pub struct Layouter {
    fonts: FontContext,
    layouts: LayoutContext<()>,
}

impl Default for Layouter {
    fn default() -> Self {
        Self::new()
    }
}

impl Layouter {
    pub fn new() -> Self {
        Self {
            fonts: crate::fonts::font_context(),
            layouts: LayoutContext::new(),
        }
    }

    fn build(&mut self, text: &str, face: Face) -> Layout<()> {
        let variations = face.family.variations(face.weight);
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, false);
        builder.push_default(StyleProperty::FontFamily(FontFamily::named(
            face.family.name(),
        )));
        builder.push_default(StyleProperty::FontSize(face.size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(
            face.weight.clamp(100, 900) as f32,
        )));
        builder.push_default(StyleProperty::FontVariations((&variations[..]).into()));
        // A word wider than the line breaks where it must, as StaticLayout breaks it.
        builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        builder.build(text)
    }

    /// `text` shaped on one line (no wrapping).
    pub fn shape(&mut self, text: &str, face: Face) -> Shaped {
        let mut layout = self.build(text, face);
        layout.break_all_lines(None);
        let mut runs = Vec::new();
        let mut advance = 0.0;
        let (mut ascent, mut descent) = self.metrics(face);
        if let Some(line) = layout.lines().next() {
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    let metrics = run.run().font_metrics();
                    ascent = metrics.ascent;
                    descent = metrics.descent;
                    runs.push(glyph_run(&run, 0.0, -run.baseline()));
                }
            }
            advance = line.metrics().advance;
        }
        Shaped {
            runs,
            advance,
            ascent,
            descent,
        }
    }

    /// The ascent and descent of `face`'s font, positive.
    pub fn metrics(&mut self, face: Face) -> (f32, f32) {
        let mut layout = self.build("x", face);
        layout.break_all_lines(None);
        layout
            .lines()
            .flat_map(|line| line.runs().collect::<Vec<_>>())
            .next()
            .map(|run| (run.font_metrics().ascent, run.font_metrics().descent))
            .unwrap_or((face.size * 0.8, face.size * 0.2))
    }

    /// `text` wrapped within `wrap` pixels and aligned by `align` (the mobile `StaticLayout`).
    pub fn paragraph(&mut self, text: &str, face: Face, wrap: f32, align: Align) -> TextLayout {
        let mut layout = self.build(text, face);
        layout.break_all_lines(Some(wrap));
        let chars = utf16_chars(text);
        let len16 = text.encode_utf16().count();
        let offset16 = |byte: usize| text[..byte].encode_utf16().count();

        let (ascent, descent) = self.metrics(face);
        // StaticLayout stacks lines by the font's integer metrics.
        let above = -ascent.round();
        let below = descent.round();
        let count = layout.len();
        let mut lines = Vec::with_capacity(count);
        let mut runs = Vec::new();
        let mut top = 0.0f32;
        for (index, line) in layout.lines().enumerate() {
            let metrics = line.metrics();
            let range = line.text_range();
            let last = index + 1 == count;
            let extra = if last {
                0.0
            } else {
                ((below - above) * (LINE_SPACING - 1.0) + 0.5).floor()
            };
            let height = below - above + extra;
            let baseline = top - above;
            // The width without trailing spaces (`getLineMax`), and where the line's text
            // starts as `Layout.drawText` and `getLineStartPos` place it, in whole pixels.
            let max = (metrics.advance - metrics.hanging_advance).max(0.0);
            let (x, left, right) = match align {
                Align::Start => (0.0, 0.0, max),
                Align::Center => {
                    let even = ((max as i32) & !1) as f32;
                    (
                        ((wrap as i32 - even as i32) >> 1) as f32,
                        ((wrap - max) / 2.0).floor(),
                        (wrap - (wrap - max) / 2.0).ceil(),
                    )
                }
                Align::End => (wrap - (max as i32) as f32, wrap - max, wrap),
            };
            // Glyphs, and the caret before every character, from the line's start.
            let mut carets = Vec::new();
            let start_x = metrics.offset;
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    runs.push(glyph_run(&run, x - start_x, top - above - run.baseline()));
                }
            }
            let mut pen = 0.0f32;
            for run in line.runs() {
                for cluster in run.visual_clusters() {
                    let bytes = cluster.text_range();
                    let advance = cluster.advance();
                    let starts: Vec<usize> = chars
                        .iter()
                        .filter(|(o, _)| {
                            let b = byte_of(text, *o);
                            b >= bytes.start && b < bytes.end
                        })
                        .map(|(o, _)| *o)
                        .collect();
                    // A ligature's advance is shared by its characters, as Android shares it.
                    let share = advance / starts.len().max(1) as f32;
                    for (i, o) in starts.iter().enumerate() {
                        carets.push((*o, x + pen + share * i as f32));
                    }
                    pen += advance;
                }
            }
            let start = offset16(range.start);
            let end = offset16(range.end);
            carets.sort_by_key(|(o, _)| *o);
            carets.push((end, x + pen));
            if carets.first().is_none_or(|(o, _)| *o > start) {
                carets.insert(0, (start, x));
            }
            lines.push(Line {
                left,
                right,
                top,
                bottom: top + height,
                baseline,
                start,
                end,
                carets,
            });
            top += height;
        }
        TextLayout {
            runs,
            lines,
            width: wrap,
            height: top,
            em: face.size,
            chars,
            len16,
        }
    }
}

/// The glyphs of a parley run, moved by (`dx`, `dy`) from their place in parley's layout.
fn glyph_run(run: &parley::GlyphRun<'_, ()>, dx: f32, dy: f32) -> GlyphRun {
    let r = run.run();
    GlyphRun {
        font: r.font().clone(),
        size: r.font_size(),
        coords: r.normalized_coords().iter().map(|c| c.to_bits()).collect(),
        glyphs: run
            .positioned_glyphs()
            .map(|g| Glyph {
                id: g.id,
                x: g.x + dx,
                y: g.y + dy,
            })
            .collect(),
    }
}

/// Every character of `text` with its UTF-16 offset.
fn utf16_chars(text: &str) -> Vec<(usize, char)> {
    let mut at = 0;
    text.chars()
        .map(|c| {
            let item = (at, c);
            at += c.len_utf16();
            item
        })
        .collect()
}

/// The byte offset of UTF-16 offset `offset16` in `text`.
fn byte_of(text: &str, offset16: usize) -> usize {
    let mut at = 0;
    for (byte, c) in text.char_indices() {
        if at >= offset16 {
            return byte;
        }
        at += c.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bricolage(size: f32) -> Face {
        Face {
            family: Family::Bricolage,
            weight: 800,
            size,
        }
    }

    #[test]
    fn a_line_sits_as_static_layout_places_it() {
        let mut layouter = Layouter::new();
        let text = layouter.paragraph("DAY TWO", bricolage(72.0), 576.0, Align::Center);
        // Bricolage's ascent and descent are 0.93 and 0.27 em: 67 and 19 pixels, rounded.
        assert_eq!(text.lines.len(), 1);
        assert_eq!(text.height, 86.0);
        let line = &text.lines[0];
        assert_eq!((line.top, line.baseline, line.bottom), (0.0, 67.0, 86.0));
        // Centred on a whole pixel, the even part of the line's width taken.
        let width = line.caret(7) - line.caret(0);
        let even = ((width as i32) & !1) as f32;
        assert_eq!(line.caret(0), ((576 - even as i32) >> 1) as f32);
        assert_eq!(line.left, ((576.0 - width) / 2.0).floor());
        assert_eq!(line.right, (576.0 - (576.0 - width) / 2.0).ceil());
        assert_eq!((line.start, line.end), (0, 7));
        // The carets step through the letters.
        assert!((0..7).all(|i| line.caret(i) < line.caret(i + 1)));
        assert_eq!(text.runs[0].glyphs[0].x, line.caret(0));
        assert_eq!(text.runs[0].glyphs[0].y, 67.0);
    }

    #[test]
    fn lines_wrap_and_stack_with_their_spacing() {
        let mut layouter = Layouter::new();
        let face = bricolage(40.0);
        let text = layouter.paragraph(
            "Hello wonderful world of text wrap",
            face,
            300.0,
            Align::Start,
        );
        assert!(text.lines.len() > 1);
        // 37 + 11 pixels a line, and 5% of that between lines (StaticLayout's 1.05 spacing,
        // rounded); nothing after the last.
        let band = 37.0 + 11.0;
        let spaced = band + (band * 0.05 + 0.5f32).floor();
        for pair in text.lines.windows(2) {
            assert_eq!(pair[1].top - pair[0].top, spaced);
            assert_eq!(pair[0].bottom, pair[1].top);
            assert_eq!(pair[1].start, pair[0].end);
        }
        let last = text.lines.last().unwrap();
        assert_eq!(last.bottom - last.top, band);
        assert_eq!(text.height, last.bottom);
        // Start-aligned lines start at 0 and stay within the width.
        assert!(text.lines.iter().all(|l| l.left == 0.0 && l.right <= 300.0));
    }

    #[test]
    fn lines_align_to_the_end() {
        let mut layouter = Layouter::new();
        let text = layouter.paragraph("Hi", bricolage(40.0), 300.0, Align::End);
        let line = &text.lines[0];
        assert_eq!(line.right, 300.0);
        assert_eq!(
            line.caret(0),
            300.0 - (line.caret(2) - line.caret(0)) as i32 as f32
        );
    }

    #[test]
    fn a_word_wider_than_the_line_breaks_inside() {
        let mut layouter = Layouter::new();
        let text = layouter.paragraph("Supercalifragilistic", bricolage(40.0), 120.0, Align::Start);
        assert!(text.lines.len() > 1);
    }

    #[test]
    fn carets_count_utf16_and_share_ligatures() {
        let mut layouter = Layouter::new();
        let text = layouter.paragraph("a😀b", bricolage(40.0), 600.0, Align::Start);
        // The emoji is two UTF-16 units: the text is 4 long and "b" starts at 3.
        assert_eq!(text.len16, 4);
        assert_eq!(
            text.chars.iter().map(|(o, _)| *o).collect::<Vec<_>>(),
            [0, 1, 3]
        );
        let line = &text.lines[0];
        assert_eq!(line.end, 4);
        assert!(line.caret(3) > line.caret(1));
    }
}
