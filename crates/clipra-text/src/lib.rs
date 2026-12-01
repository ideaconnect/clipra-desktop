//! Text and caption layout and GPU rendering (docs/architecture.md, section 8; ADR 0004 point
//! 11), ported from the mobile `TextRenderer`, `TextEffectPainter`, `TextMotionPainter` and
//! `CaptionRenderer`.
//!
//! - parley lays out text with the three bundled variable fonts ([`fonts`]), placed as Android's
//!   `StaticLayout` places it on mobile ([`layout`]).
//! - vello draws the glyphs, strokes, gradients and boxes on the shared device, and the layers,
//!   clips and transforms of per-letter animations.
//! - Shadows, glows and neon are blurred by our own WGSL passes and drawn back by vello as images
//!   (`blur`).
//!
//! [`TextRenderer`] is what the compositor calls: `render_text` and `render_caption` give a
//! frame-sized, straight-alpha [`PICTURE_FORMAT`] texture, cached by its description.

mod blur;
mod captions;
mod effects;
pub mod fonts;
pub mod layout;
mod motion;
mod renderer;
mod text;

pub use renderer::{PICTURE_FORMAT, TextError, TextRenderer};
pub use text::{SAFE_WIDTH, bounds as text_bounds};
pub use vello::wgpu;
