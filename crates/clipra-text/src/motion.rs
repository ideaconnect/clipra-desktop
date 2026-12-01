//! Text in and out (#33), ported from the mobile `TextMotionPainter`: the letters of a laid-out
//! text at a moment of their animation, drawn through `draw` (the text in its effect, #32).
//! Whole-text animations move, scale and fade the text; Typewriter shows it letter by letter;
//! Wave lifts each letter in turn; Glitch jitters it in bands. Distances are in fractions of the
//! frame or ems, so they look the same at any size.
//!
//! Android's `saveLayerAlpha`, `translate` and `clipRect` become vello layers and transforms;
//! a layer's alpha is rounded to the 8 bits Android keeps of it.

use clipra_model::animations::{Animations, TextMotion};
use clipra_model::kotlin::is_kotlin_whitespace;
use vello::Scene;
use vello::kurbo::{Affine, Rect};
use vello::peniko::{BlendMode, Fill};

use crate::layout::TextLayout;

/// Fractions of the frame: how far text rises, slides and drops.
const RISE: f32 = 0.08;
const SLIDE: f32 = 0.6;
const DROP: f32 = 0.35;

/// Wave: how far behind the last letter starts, and how far a letter rises, in ems.
const SPREAD: f32 = 1.2;
const WAVE: f32 = 0.6;

/// Glitch: bands, steps a second of its run, how many flicker, and how far they jump.
const BANDS: i32 = 4;
const STEPS: f32 = 12.0;
const FLICKER: f32 = 0.2;
const JITTER: f32 = 0.5;
const SETTLED: f32 = 0.85;

pub(crate) struct MotionPainter<'a> {
    pub layout: &'a TextLayout,
    pub frame_width: f32,
    pub frame_height: f32,
    /// From layout pixels to the frame, before any motion.
    pub origin: Affine,
}

impl MotionPainter<'_> {
    fn em(&self) -> f32 {
        self.layout.em
    }

    fn frame(&self) -> Rect {
        Rect::new(
            0.0,
            0.0,
            f64::from(self.frame_width),
            f64::from(self.frame_height),
        )
    }

    /// A layer at `alpha` (0 to 1, kept to 8 bits as Android keeps it) around `inner`; none
    /// when it is opaque.
    fn with_alpha(&self, scene: &mut Scene, alpha: f32, inner: impl FnOnce(&mut Scene)) {
        let byte = (alpha * 255.0) as i32;
        if byte >= 255 {
            inner(scene);
            return;
        }
        scene.push_layer(
            Fill::NonZero,
            BlendMode::default(),
            byte.max(0) as f32 / 255.0,
            Affine::IDENTITY,
            &self.frame(),
        );
        inner(scene);
        scene.pop_layer();
    }

    /// `inner` cut to `clip` (layout pixels) under `transform` (layout to frame).
    fn clipped(scene: &mut Scene, transform: Affine, clip: Rect, inner: impl FnOnce(&mut Scene)) {
        scene.push_clip_layer(Fill::NonZero, transform, &clip);
        inner(scene);
        scene.pop_layer();
    }

    /// Draws the text at `motion` through `draw` (the scene and the transform from layout
    /// pixels to the frame).
    pub fn draw(&self, scene: &mut Scene, motion: &TextMotion, draw: &dyn Fn(&mut Scene, Affine)) {
        let p = motion.progress;
        if !motion.exit {
            match motion.id.as_str() {
                "typewriter" => return self.typewriter(scene, p, draw),
                "wave" => return self.wave(scene, p, draw),
                "glitch" => return self.glitch(scene, p, draw),
                _ => {}
            }
        }
        let (mut alpha, mut dx, mut dy, mut scale) = (1.0f32, 0.0f32, 0.0f32, 1.0f32);
        let (w, h) = (self.frame_width, self.frame_height);
        if !motion.exit {
            let e = Animations::ease_out(p);
            match motion.id.as_str() {
                "fade_up" => {
                    alpha = e;
                    dy = RISE * h * (1.0 - e);
                }
                "pop" => {
                    scale = Animations::back_out(p).max(0.0);
                    alpha = (p * 3.0).min(1.0);
                }
                "slide" => {
                    dx = -SLIDE * w * (1.0 - e);
                    alpha = (p * 2.0).min(1.0);
                }
                "bounce" => dy = -DROP * h * (1.0 - Animations::bounce_out(p)),
                _ => {}
            }
        } else {
            let e = Animations::ease_in(p);
            match motion.id.as_str() {
                "fade" => alpha = 1.0 - p,
                "pop" => {
                    scale = 1.0 - e;
                    alpha = 1.0 - e;
                }
                "slide" => {
                    dx = SLIDE * w * e;
                    alpha = 1.0 - e;
                }
                _ => {}
            }
        }
        if alpha <= 0.0 || scale <= 0.0 {
            return;
        }
        let (cx, cy) = (
            f64::from(self.layout.width / 2.0),
            f64::from(self.layout.height / 2.0),
        );
        let transform = self.origin
            * Affine::translate((f64::from(dx), f64::from(dy)))
            * Affine::translate((cx, cy))
            * Affine::scale(f64::from(scale))
            * Affine::translate((-cx, -cy));
        self.with_alpha(scene, alpha, |scene| draw(scene, transform));
    }

    /// The first letters, more each frame; a line shows up to the last letter typed.
    fn typewriter(&self, scene: &mut Scene, p: f32, draw: &dyn Fn(&mut Scene, Affine)) {
        let shown = (p * self.layout.len16 as f32) as i64;
        if shown <= 0 {
            return;
        }
        let shown = shown as usize;
        let em = self.em();
        for line in &self.layout.lines {
            if shown <= line.start {
                break;
            }
            let right = if shown >= line.end {
                line.right + em
            } else {
                line.caret(shown)
            };
            let clip = Rect::new(
                f64::from(line.left - em),
                f64::from(line.top - em),
                f64::from(right),
                f64::from(line.bottom + em),
            );
            Self::clipped(scene, self.origin, clip, |scene| draw(scene, self.origin));
        }
    }

    /// Each letter rises and fades in, a little after the one before.
    fn wave(&self, scene: &mut Scene, p: f32, draw: &dyn Fn(&mut Scene, Affine)) {
        let count = self.layout.len16.max(1) as f32;
        let em = self.em();
        let chars = &self.layout.chars;
        for line in &self.layout.lines {
            let top = line.top - em;
            let bottom = line.bottom + em;
            let letters = chars
                .iter()
                .enumerate()
                .filter(|(_, (o, _))| *o >= line.start && *o < line.end);
            for (k, &(i, c)) in letters {
                if is_kotlin_whitespace(c) {
                    continue;
                }
                let own = (p * (1.0 + SPREAD) - SPREAD * i as f32 / count).clamp(0.0, 1.0);
                if own <= 0.0 {
                    continue;
                }
                let left = line.caret(i);
                let right = match chars.get(k + 1) {
                    Some(&(next, _)) if next < line.end => line.caret(next),
                    _ => line.right,
                };
                let lift = WAVE * em * (1.0 - Animations::ease_out(own));
                let transform = self.origin * Affine::translate((0.0, f64::from(lift)));
                let clip = Rect::new(
                    f64::from(left.min(right)),
                    f64::from(top),
                    f64::from(left.max(right)),
                    f64::from(bottom),
                );
                self.with_alpha(scene, own, |scene| {
                    Self::clipped(scene, transform, clip, |scene| draw(scene, transform));
                });
            }
        }
    }

    /// Bands of the text jump sideways and flicker, settling by the end.
    fn glitch(&self, scene: &mut Scene, p: f32, draw: &dyn Fn(&mut Scene, Affine)) {
        if p >= SETTLED {
            draw(scene, self.origin);
            return;
        }
        let step = (p * STEPS) as i32;
        let band = self.layout.height / BANDS as f32;
        let w = self.frame_width;
        for b in 0..BANDS {
            let noise = hash(step.wrapping_mul(BANDS).wrapping_add(b));
            if noise < FLICKER {
                continue;
            }
            let jump = (hash(step.wrapping_mul(31).wrapping_add(b * 7)) - 0.5)
                * JITTER
                * self.em()
                * (1.0 - p);
            let transform = self.origin * Affine::translate((f64::from(jump), 0.0));
            let clip = Rect::new(
                f64::from(-w),
                f64::from(b as f32 * band),
                f64::from(w * 2.0),
                f64::from((b + 1) as f32 * band),
            );
            Self::clipped(scene, transform, clip, |scene| draw(scene, transform));
        }
    }
}

/// A steady pseudo-random number in 0 to 1 for `n`, so a frame always glitches the same (with
/// Kotlin's 32-bit wrapping and unsigned shifts).
fn hash(n: i32) -> f32 {
    let mut x = n.wrapping_mul(374_761_393).wrapping_add(668_265_263);
    x = (x ^ ((x as u32) >> 13) as i32).wrapping_mul(1_274_126_177);
    ((x ^ ((x as u32) >> 16) as i32) & 0xFFFF) as f32 / 65535.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_kotlins() {
        // The Kotlin `hash` of these, with 32-bit Int arithmetic.
        let kotlin = [
            (0, 0xA425 as f32 / 65535.0),
            (1, 0x2688 as f32 / 65535.0),
            (7, 0xCE20 as f32 / 65535.0),
            (-5, 0x01C5 as f32 / 65535.0),
        ];
        for (n, value) in kotlin {
            assert_eq!(hash(n), value, "hash({n})");
        }
    }
}
