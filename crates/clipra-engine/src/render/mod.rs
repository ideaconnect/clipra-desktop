//! The render timeline (docs/architecture.md, section 6): what the layer compositor draws and
//! the mixer plays at each moment of a project. [`ProjectRender::timeline`] maps a project to a
//! [`RenderTimeline`]: per layer, L1 first, the clips that render with their source times
//! (through speed curves and reverse), transforms, keyframes, effects, masks, grades, cutouts,
//! stabilization, ducking and transitions. The compositor walks it from L1 up.
//!
//! Ported from the mobile `core/engine/render` package (`RenderTimeline.kt`, `ProjectRender.kt`,
//! `LiveEdits.kt`, and the gain of `ClipGain.kt`). Everything here is pure: no I/O, threads or
//! GPU. Media is found through a [`MediaResolver`], pictures are [`Picture`] descriptions the
//! renderer draws later, and media analysis comes in as [`CutoutMasks`] and [`CameraMotion`].

pub mod clip_gain;
pub mod live_edits;
pub mod media;
pub mod project_render;
pub mod timeline;

pub use clip_gain::ClipGain;
pub use live_edits::{LiveColor, LiveEdits};
pub use media::{CameraMotion, CutoutMasks, MASK_SIZE};
pub use project_render::{MediaResolver, ProjectRender, built_in_lut};
pub use timeline::{
    LayerDraw, Picture, Region, RenderClip, RenderCutout, RenderDuck, RenderLayer, RenderSource,
    RenderTimeline, RenderTransition,
};
