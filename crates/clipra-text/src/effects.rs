//! The text effects (#32), ported from the mobile `TextEffectPainter`: a laid-out text drawn as
//! the design's CSS draws it (Text board). Text shadows, the last listed first, as copies of the
//! letters moved and blurred; strokes over the letters; boxes and marker bands behind each line;
//! a gradient across the text. Sizes are in ems of the text (the design's pixels at its 30 px
//! preview), so an effect scales with it.

use clipra_model::{TextColors, TextSpec};
use vello::Scene;
use vello::kurbo::{Affine, Cap, Join, Rect, RoundedRect, Stroke};
use vello::peniko::{BlendMode, Brush, Color, Compose, Fill, Gradient, Mix, Style};

use crate::blur::Blurred;
use crate::layout::{GlyphRun, TextLayout};

/// The design draws its text effects on 30 px text.
const DESIGN_EM: f32 = 30.0;

const WHITE: u32 = 0xFFFFFFFF;
const YELLOW: u32 = 0xFFFFD23F;
const ORANGE: u32 = 0xFFFF5A36;
const PINK: u32 = 0xFFFF4FD8;
const INK: u32 = 0xFF141210;

/// An ARGB colour (as the model holds them) as vello's.
pub(crate) fn argb(c: u32) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8)
}

/// One part of an effect, back to front. Distances are in the design's pixels.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    /// A CSS text shadow: the letters in `color`, moved and blurred by `blur` (its radius).
    Shadow {
        dx: f32,
        dy: f32,
        blur: f32,
        color: u32,
    },
    /// The letters' outlines, `width` wide, round joins.
    Stroke {
        color: u32,
        width: f32,
    },
    Fill(u32),
    /// The letters filled with the design's yellow to orange, across the text.
    Gradient,
    /// Behind each line: a box from `from_top` of its height down, `padding` wider each side.
    Lines {
        color: u32,
        padding: f32,
        radius: f32,
        from_top: f32,
    },
    /// A stroke `width` wide with the letters cut out of it, on a layer of its own so the card
    /// shows through.
    Hollow {
        color: u32,
        width: f32,
    },
}

/// What `spec`'s effect draws, back to front (the mobile `TextEffectPainter.draw`).
pub(crate) fn steps(spec: &TextSpec, card: bool) -> Vec<Step> {
    let text = spec.color as u32;
    let shadow = |dx, dy, blur, color| Step::Shadow {
        dx,
        dy,
        blur,
        color,
    };
    match spec.effect.as_deref() {
        // The letters over a stroke twice as wide: the same line outside them, and no lines
        // inside where the font's outlines overlap.
        Some("outline") => vec![
            Step::Stroke {
                color: ORANGE,
                width: 3.0,
            },
            Step::Fill(text),
        ],
        Some("shadow") => vec![
            shadow(0.0, 8.0, 18.0, 0x8C000000),
            shadow(0.0, 3.0, 0.0, 0x59000000),
            Step::Fill(text),
        ],
        Some("glow") => vec![
            shadow(0.0, 0.0, 16.0, 0xB3FFD23F),
            shadow(0.0, 0.0, 6.0, 0xF2FFD23F),
            Step::Fill(WHITE),
        ],
        Some("neon") => vec![
            shadow(0.0, 0.0, 22.0, 0xFFB000FF),
            shadow(0.0, 0.0, 10.0, PINK),
            shadow(0.0, 0.0, 3.0, PINK),
            Step::Fill(0xFFFFE9F7),
        ],
        Some("box") => {
            // White on a yellow card, where yellow would vanish.
            let color = if card && spec.background == Some(TextColors::YELLOW) {
                WHITE
            } else {
                YELLOW
            };
            vec![
                Step::Lines {
                    color,
                    padding: 0.18 * DESIGN_EM,
                    radius: 4.0,
                    from_top: 0.0,
                },
                Step::Fill(INK),
            ]
        }
        Some("gradient") => vec![Step::Gradient],
        Some("extrude") => vec![
            shadow(5.0, 6.0, 8.0, 0x80000000),
            shadow(4.0, 4.0, 0.0, 0xFF846300),
            shadow(3.0, 3.0, 0.0, 0xFF9C7600),
            shadow(2.0, 2.0, 0.0, 0xFFB38800),
            shadow(1.0, 1.0, 0.0, 0xFFC99A00),
            Step::Fill(YELLOW),
        ],
        Some("glitch") => vec![
            shadow(2.0, 0.0, 0.0, 0xFFFF2D55),
            shadow(-2.0, 0.0, 0.0, 0xFF00E5FF),
            Step::Fill(text),
        ],
        Some("hollow") => vec![Step::Hollow {
            color: text,
            width: 3.0,
        }],
        Some("retro") => vec![
            shadow(6.0, 6.0, 0.0, 0xFF3D5AFE),
            shadow(3.0, 3.0, 0.0, ORANGE),
            Step::Fill(YELLOW),
        ],
        Some("marker") => vec![
            Step::Lines {
                color: 0xD9FF5A36,
                padding: 0.1 * DESIGN_EM,
                radius: 0.0,
                from_top: 0.58,
            },
            Step::Fill(text),
        ],
        _ => vec![Step::Fill(text)],
    }
}

/// A CSS blur radius in pixels as the deviation the mobile app blurs with: CSS takes half the
/// radius, and Android's `BlurMaskFilter` gets it as a radius it turns back into a deviation
/// (0.57735 r + 0.5), at least half a pixel of radius.
pub(crate) fn css_sigma(radius: f32) -> f32 {
    let sigma = radius / 2.0;
    let skia_radius = ((sigma - 0.5) / 0.577_35).max(0.5);
    0.577_35 * skia_radius + 0.5
}

/// The ink of a layout, with room for glyphs that reach past their line: an em around it.
pub(crate) fn ink_bounds(layout: &TextLayout) -> Rect {
    let em = f64::from(layout.em);
    let left = layout.lines.iter().map(|l| l.left).fold(f32::MAX, f32::min);
    let right = layout
        .lines
        .iter()
        .map(|l| l.right)
        .fold(f32::MIN, f32::max);
    let (left, right) = if left <= right {
        (f64::from(left), f64::from(right))
    } else {
        (0.0, f64::from(layout.width))
    };
    Rect::new(left - em, -em, right + em, f64::from(layout.height) + em)
}

/// Glyphs filled by the non-zero rule.
pub(crate) const FILL: Style = Style::Fill(Fill::NonZero);

/// Glyph runs drawn with `transform` in `brush` and `style`.
pub(crate) fn draw_runs(
    scene: &mut Scene,
    runs: &[GlyphRun],
    transform: Affine,
    brush: &Brush,
    style: &Style,
) {
    for run in runs {
        scene
            .draw_glyphs(&run.font)
            .font_size(run.size)
            .normalized_coords(&run.coords)
            .transform(transform)
            .brush(brush)
            .hint(false)
            .draw(style, run.glyphs.iter().copied());
    }
}

/// Draws a laid-out text in its effect.
pub(crate) struct EffectPainter<'a> {
    pub layout: &'a TextLayout,
    pub steps: &'a [Step],
    /// The blurred copy of the letters for each blurred shadow, by step.
    pub blurred: &'a [Option<Blurred>],
    /// The frame, for layers.
    pub frame: Rect,
}

impl EffectPainter<'_> {
    /// [`px`] of the design's 30 px text, in pixels of this text.
    fn px(&self, px: f32) -> f64 {
        f64::from(px / DESIGN_EM * self.layout.em)
    }

    /// Draws the text with `transform` from layout pixels to the frame.
    pub fn draw(&self, scene: &mut Scene, transform: Affine) {
        let runs = &self.layout.runs;
        for (index, step) in self.steps.iter().enumerate() {
            match *step {
                Step::Shadow {
                    dx,
                    dy,
                    blur,
                    color,
                } => {
                    let moved = transform * Affine::translate((self.px(dx), self.px(dy)));
                    match &self.blurred[index] {
                        Some(blurred) if blur > 0.0 => blurred.draw(scene, 0, moved),
                        _ => draw_runs(scene, runs, moved, &Brush::Solid(argb(color)), &FILL),
                    }
                }
                Step::Stroke { color, width } => {
                    draw_runs(
                        scene,
                        runs,
                        transform,
                        &Brush::Solid(argb(color)),
                        &Style::Stroke(self.stroke(width)),
                    );
                }
                Step::Fill(color) => {
                    draw_runs(scene, runs, transform, &Brush::Solid(argb(color)), &FILL);
                }
                Step::Gradient => {
                    let lines = &self.layout.lines;
                    let left = lines.iter().map(|l| l.left).fold(f32::MAX, f32::min);
                    let right = lines.iter().map(|l| l.right).fold(f32::MIN, f32::max);
                    let gradient =
                        Gradient::new_linear((f64::from(left), 0.0), (f64::from(right), 0.0))
                            .with_stops([argb(YELLOW), argb(ORANGE)]);
                    draw_runs(scene, runs, transform, &Brush::Gradient(gradient), &FILL);
                }
                Step::Lines {
                    color,
                    padding,
                    radius,
                    from_top,
                } => {
                    let pad = self.px(padding);
                    let corner = self.px(radius);
                    for line in &self.layout.lines {
                        let (top, bottom) = (f64::from(line.top), f64::from(line.bottom));
                        let rect = Rect::new(
                            f64::from(line.left) - pad,
                            top + (bottom - top) * f64::from(from_top),
                            f64::from(line.right) + pad,
                            bottom,
                        );
                        scene.fill(
                            Fill::NonZero,
                            transform,
                            argb(color),
                            None,
                            &RoundedRect::from_rect(rect, corner),
                        );
                    }
                }
                Step::Hollow { color, width } => {
                    scene.push_layer(
                        Fill::NonZero,
                        BlendMode::default(),
                        1.0,
                        Affine::IDENTITY,
                        &self.frame,
                    );
                    draw_runs(
                        scene,
                        runs,
                        transform,
                        &Brush::Solid(argb(color)),
                        &Style::Stroke(self.stroke(width)),
                    );
                    scene.push_layer(
                        Fill::NonZero,
                        BlendMode::new(Mix::Normal, Compose::DestOut),
                        1.0,
                        Affine::IDENTITY,
                        &self.frame,
                    );
                    draw_runs(scene, runs, transform, &Brush::Solid(argb(WHITE)), &FILL);
                    scene.pop_layer();
                    scene.pop_layer();
                }
            }
        }
    }

    /// Android's stroke: round joins, butt caps (glyph outlines are closed).
    fn stroke(&self, width: f32) -> Stroke {
        Stroke::new(self.px(width))
            .with_join(Join::Round)
            .with_caps(Cap::Butt)
    }
}
