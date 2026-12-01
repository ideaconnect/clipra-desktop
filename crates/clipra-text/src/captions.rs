//! Caption clips (#45), ported from the mobile `CaptionRenderer`, as
//! design/canvas/CaptionsEdit.dc.html styles them. Words wrap within the title-safe width,
//! shrinking to two lines when the caption asks for it. The spoken word (`current`) is
//! highlighted by style: a yellow word (Clean), a yellow box (Bold pop), a yellow underline
//! (Boxed), or yellow with the words still to come dimmed (Karaoke). Minimal has no highlight.

use clipra_model::captions::{CaptionStyles, Look};
use clipra_model::{CaptionPosition, CaptionSpec, CaptionStyle};
use vello::kurbo::{Rect, RoundedRect};

use crate::fonts::Family;
use crate::layout::{Face, Layouter, Shaped};
use crate::text::SAFE_WIDTH;

/// Captions sit within this share of the frame from the top and bottom edges.
const EDGE: f32 = 0.12;
const LINE_HEIGHT: f32 = 1.25;
const MIN_SHRINK: f32 = 0.4;
const SHRINK_STEP: f32 = 0.9;

/// What a caption draws, back to front, in frame pixels.
#[derive(Clone)]
pub(crate) enum Part {
    /// A filled shape: a line's box (Boxed), the spoken word's box (Bold pop) or underline
    /// (Boxed).
    Shape { shape: RoundedRect, color: u32 },
    /// Word `index` with its left end on the baseline at (`x`, `baseline`), in `color` (ARGB),
    /// over its shadow when it has one.
    Word {
        index: usize,
        x: f32,
        baseline: f32,
        color: u32,
        shadow: bool,
    },
}

/// A caption laid out: its words, what to draw, and the words' shadow.
pub(crate) struct CaptionPlan {
    pub words: Vec<Shaped>,
    pub parts: Vec<Part>,
    /// The font size in pixels.
    pub size: f32,
    /// The shadow's deviation, offset down and colour (ARGB), when the style has one.
    pub shadow: Option<(f32, f32, u32)>,
}

/// Lays out `caption` at `width` x `height` with word `current` spoken (-1: none). `None`
/// without words.
pub(crate) fn plan(
    layouter: &mut Layouter,
    caption: &CaptionSpec,
    current: i32,
    width: u32,
    height: u32,
) -> Option<CaptionPlan> {
    if caption.words.is_empty() {
        return None;
    }
    let (width, height) = (width as f32, height as f32);
    let look = CaptionStyles::look(caption.style);
    let texts: Vec<String> = caption
        .words
        .iter()
        .map(|w| {
            if look.uppercase {
                w.text.to_uppercase()
            } else {
                w.text.clone()
            }
        })
        .collect();
    let family = Family::from_name(look.font);
    let face = |size| Face {
        family,
        weight: look.weight,
        size,
    };
    let wrap = width * SAFE_WIDTH;
    let base = look.size * width.min(height) * caption.scale;
    let mut size = base;
    let shape_all = |layouter: &mut Layouter, size| -> (Vec<Shaped>, f32) {
        let words = texts
            .iter()
            .map(|t| layouter.shape(t, face(size)))
            .collect();
        let space = layouter.shape(" ", face(size)).advance;
        (words, space)
    };
    let (mut words, mut space) = shape_all(layouter, size);
    let mut lines = wrap_words(&words, space, wrap);
    while caption.max_two_lines && lines.len() > 2 && size > base * MIN_SHRINK {
        size *= SHRINK_STEP;
        (words, space) = shape_all(layouter, size);
        lines = wrap_words(&words, space, wrap);
    }
    let (ascent, descent) = layouter.metrics(face(size));
    let line_height = size * LINE_HEIGHT;
    let block = lines.len() as f32 * line_height;
    let top = match caption.position {
        CaptionPosition::Top => height * EDGE,
        CaptionPosition::Middle => (height - block) / 2.0,
        CaptionPosition::Bottom => height * (1.0 - EDGE) - block,
    };
    let mut parts = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let line_width =
            line.iter().map(|&i| words[i].advance).sum::<f32>() + space * (line.len() as f32 - 1.0);
        let mut x = (width - line_width) / 2.0;
        let line_top = top + row as f32 * line_height;
        // Android's ascent is negative.
        let baseline = line_top + (line_height - (descent + ascent)) / 2.0 + ascent;
        if look.r#box {
            let (pad_x, pad_y) = (size * 0.5, size * 0.15);
            parts.push(Part::Shape {
                shape: rounded(
                    x - pad_x,
                    line_top - pad_y,
                    x + line_width + pad_x,
                    line_top + line_height + pad_y,
                    size * 0.15,
                ),
                color: CaptionStyles::BOX as u32,
            });
        }
        for &index in line {
            let word_width = words[index].advance;
            word(
                &mut parts,
                &look,
                caption,
                index,
                current,
                Place {
                    x,
                    baseline,
                    width: word_width,
                    size,
                    ascent,
                    descent,
                },
            );
            x += word_width + space;
        }
    }
    let shadow = (look.shadow_alpha > 0.0 && look.shadow_blur > 0.0).then(|| {
        // Android's shadow layer: a radius it turns into a deviation (0.57735 r + 0.5), in
        // black at the style's alpha.
        let sigma = 0.577_35 * look.shadow_blur * size + 0.5;
        let alpha = (look.shadow_alpha * 255.0) as u32;
        (sigma, look.shadow_y * size, alpha << 24)
    });
    Some(CaptionPlan {
        words,
        parts,
        size,
        shadow,
    })
}

/// Where a word goes: its left end, baseline and width, the font size, and the font's ascent
/// and descent (positive), in pixels.
#[derive(Clone, Copy)]
struct Place {
    x: f32,
    baseline: f32,
    width: f32,
    size: f32,
    ascent: f32,
    descent: f32,
}

/// Word `index` and its highlight (the mobile `drawWord`).
fn word(
    parts: &mut Vec<Part>,
    look: &Look,
    caption: &CaptionSpec,
    index: usize,
    current: i32,
    place: Place,
) {
    let Place {
        x,
        baseline,
        width,
        size,
        ascent,
        descent,
    } = place;
    let spoken = caption.highlight && index as i32 == current;
    let mut color = CaptionStyles::WHITE as u32;
    let mut alpha = 1.0f32;
    let mut shadow = look.shadow_alpha > 0.0;
    match caption.style {
        CaptionStyle::Clean => {
            if spoken {
                color = CaptionStyles::ACCENT as u32;
            }
        }
        CaptionStyle::BoldPop => {
            if spoken {
                let pad_x = size * 0.12;
                parts.push(Part::Shape {
                    shape: rounded(
                        x - pad_x,
                        baseline - ascent * 0.85,
                        x + width + pad_x,
                        baseline + descent * 0.8,
                        size * 0.1,
                    ),
                    color: CaptionStyles::ACCENT as u32,
                });
                color = CaptionStyles::ON_ACCENT as u32;
                shadow = false;
            }
        }
        CaptionStyle::Boxed => {
            if spoken {
                let y = baseline + size * 0.12;
                parts.push(Part::Shape {
                    shape: rounded(x, y, x + width, y + size * 0.12, 0.0),
                    color: CaptionStyles::ACCENT as u32,
                });
            }
        }
        CaptionStyle::Karaoke => {
            if caption.highlight {
                if index as i32 == current {
                    color = CaptionStyles::ACCENT as u32;
                }
                if current >= 0 && index as i32 > current {
                    alpha = CaptionStyles::UPCOMING_ALPHA;
                }
            }
        }
        CaptionStyle::Minimal => {}
    }
    // At full strength under dimmed words too: half-white text over a busy picture keeps its
    // dark edge and stays readable (the shadow takes its own colour, not the paint's alpha).
    let byte = (alpha * 255.0) as u32;
    parts.push(Part::Word {
        index,
        x,
        baseline,
        color: (color & 0x00FF_FFFF) | (byte << 24),
        shadow,
    });
}

fn rounded(left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> RoundedRect {
    RoundedRect::from_rect(
        Rect::new(
            f64::from(left),
            f64::from(top),
            f64::from(right),
            f64::from(bottom),
        ),
        f64::from(radius),
    )
}

/// Word indices per line, wrapped within `wrap` pixels.
fn wrap_words(words: &[Shaped], space: f32, wrap: f32) -> Vec<Vec<usize>> {
    let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0.0f32;
    for (index, word) in words.iter().enumerate() {
        let w = word.advance;
        let line = lines.last_mut().expect("a line");
        if !line.is_empty() && used + space + w > wrap {
            lines.push(vec![index]);
            used = w;
        } else {
            used += if line.is_empty() { w } else { space + w };
            line.push(index);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use clipra_model::Word;

    use super::*;

    fn caption(text: &str) -> CaptionSpec {
        CaptionSpec::new(
            text.split(' ')
                .enumerate()
                .map(|(i, t)| Word::new(t, i as i64 * 300_000, i as i64 * 300_000 + 250_000))
                .collect(),
        )
    }

    fn lines(plan: &CaptionPlan) -> usize {
        let mut baselines: Vec<i32> = plan
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Word { baseline, .. } => Some(*baseline as i32),
                Part::Shape { .. } => None,
            })
            .collect();
        baselines.dedup();
        baselines.len()
    }

    #[test]
    fn a_long_caption_shrinks_to_two_lines() {
        let mut layouter = Layouter::new();
        let long = caption("Tomorrow we are taking the old yellow tram all the way up to Alfama");
        let two = plan(&mut layouter, &long, -1, 270, 480).unwrap();
        let free = plan(
            &mut layouter,
            &CaptionSpec {
                max_two_lines: false,
                ..long
            },
            -1,
            270,
            480,
        )
        .unwrap();
        assert_eq!(lines(&two), 2);
        assert!(lines(&free) > 2);
        assert!(two.size < free.size);
    }

    #[test]
    fn the_spoken_word_is_highlighted_by_style() {
        let mut layouter = Layouter::new();
        let words = caption("We finally made it to Lisbon");
        let color_of = |plan: &CaptionPlan, index: usize| {
            plan.parts
                .iter()
                .find_map(|p| match p {
                    Part::Word {
                        index: i, color, ..
                    } if *i == index => Some(*color),
                    _ => None,
                })
                .unwrap()
        };
        let clean = CaptionSpec {
            style: CaptionStyle::Clean,
            ..words.clone()
        };
        let p = plan(&mut layouter, &clean, 5, 270, 480).unwrap();
        assert_eq!(color_of(&p, 5), CaptionStyles::ACCENT as u32);
        assert_eq!(color_of(&p, 4), CaptionStyles::WHITE as u32);

        let karaoke = CaptionSpec {
            style: CaptionStyle::Karaoke,
            ..words.clone()
        };
        let p = plan(&mut layouter, &karaoke, 2, 270, 480).unwrap();
        assert_eq!(color_of(&p, 1), 0xFFFFFFFF);
        assert_eq!(color_of(&p, 2), CaptionStyles::ACCENT as u32);
        assert_eq!(color_of(&p, 3), 0x7FFFFFFF);

        // Bold pop draws a box under the spoken word and no shadow for it.
        let p = plan(&mut layouter, &words, 5, 270, 480).unwrap();
        assert_eq!(color_of(&p, 5), CaptionStyles::ON_ACCENT as u32);
        assert!(p.parts.iter().any(|part| matches!(
            part,
            Part::Shape { color, .. } if *color == CaptionStyles::ACCENT as u32
        )));
        assert!(p.parts.iter().any(|part| matches!(
            part,
            Part::Word {
                index: 5,
                shadow: false,
                ..
            }
        )));

        // Minimal highlights nothing.
        let minimal = CaptionSpec {
            style: CaptionStyle::Minimal,
            ..words
        };
        let p = plan(&mut layouter, &minimal, 5, 270, 480).unwrap();
        assert_eq!(color_of(&p, 5), CaptionStyles::WHITE as u32);
    }
}
