//! Clipra's project model, ported from the mobile `core:model` (`ideaconnect/clipra` at
//! `ac5c58b`). It reads and writes the mobile project format (ADR 0003), holds the edit
//! commands and undo history, and every pure piece of timeline, look, caption and export maths.
//!
//! Nothing here does I/O, starts threads or touches the GPU. Times are microseconds (`i64`),
//! colours are ARGB held in an `i64` (a Kotlin `Long` in the JSON).

pub mod animations;
pub mod caption_sources;
pub mod caption_text;
pub mod captions;
pub mod cells;
pub mod clip;
pub mod color_math;
pub mod cube_lut;
pub mod cutout_math;
pub mod edit;
pub mod export;
pub mod face_tracking;
pub mod fillers;
pub mod filters;
pub mod format;
pub mod geometry;
pub mod json;
pub mod keyframes;
pub mod kotlin;
pub mod project;
pub mod reframe;
pub mod speed_curve;
pub mod srt;
pub mod stabilizing;
pub mod text_cuts;
pub mod text_templates;
pub mod time;
pub mod tone_mapping;
pub mod transitions;

pub use caption_text::CaptionText;
pub use captions::{CaptionPosition, CaptionSegments, CaptionSpec, CaptionStyle};
pub use cells::{CellRect, Cells};
pub use clip::*;
pub use edit::*;
pub use face_tracking::{FaceBox, FaceSample, FaceTracking};
pub use fillers::Fillers;
pub use filters::Filters;
pub use format::{AspectRatio, Background, Format, FrameRate, Layout, Resolution, Size};
pub use geometry::{ClipGeometry, Point};
pub use json::{ProjectJson, ProjectJsonError, SCHEMA_VERSION};
pub use keyframes::Keyframes;
pub use project::{
    CaptionOptions, Easing, Layer, LinkGroup, MediaAsset, MediaKind, Project, Transcript,
    Transition, Word, WordKind, shared,
};
pub use speed_curve::SpeedCurve;
pub use srt::{Cue, LegacyEncoding, Srt};
pub use text_cuts::{CutChoices, TextCuts};
pub use text_templates::{TextTemplate, TextTemplates};
pub use time::Microseconds;
pub use tone_mapping::{HdrSignal, HdrTransfer, ToneMapping};
pub use transitions::{Cut, Transitions};
