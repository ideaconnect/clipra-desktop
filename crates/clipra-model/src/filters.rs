//! The 24 filters of spec section 6 (#25): 13 looks and 11 stylized, stored as an [`Effect`]
//! whose type is the filter's id. A clip's effect stack (#29) holds any of them, each type once,
//! in the order they apply; the Filters board picks the first.

use crate::clip::{Clip, Effect};

pub struct Filters;

impl Filters {
    pub const LOOKS: [&'static str; 13] = [
        "vivid",
        "warm",
        "cool",
        "cinematic",
        "matte",
        "mono",
        "noir",
        "sepia",
        "vintage",
        "film",
        "night",
        "neon",
        "pastel",
    ];

    pub const STYLIZED: [&'static str; 11] = [
        "mosaic",
        "blur",
        "glitch",
        "vhs",
        "grain",
        "vignette",
        "rgb-split",
        "light-leak",
        "halftone",
        "duotone",
        "soft-glow",
    ];

    /// `LOOKS`, then `STYLIZED`.
    pub const ALL: [&'static str; 24] = [
        "vivid",
        "warm",
        "cool",
        "cinematic",
        "matte",
        "mono",
        "noir",
        "sepia",
        "vintage",
        "film",
        "night",
        "neon",
        "pastel",
        "mosaic",
        "blur",
        "glitch",
        "vhs",
        "grain",
        "vignette",
        "rgb-split",
        "light-leak",
        "halftone",
        "duotone",
        "soft-glow",
    ];

    /// Strength of a newly picked filter.
    pub const DEFAULT_STRENGTH: f32 = 0.8;

    /// Strength of an effect a mask adds (#239): full, so a Mosaic or Blur mask hides what it
    /// covers instead of letting the picture show through.
    pub const MASK_STRENGTH: f32 = 1.0;

    /// Mosaic's block size, a fraction of the clip's shorter side (adjusted on the Masks
    /// screen).
    pub const MOSAIC_SIZE: &'static str = "size";
    pub const DEFAULT_MOSAIC_SIZE: f32 = 0.08;

    pub fn is_filter(r#type: &str) -> bool {
        Self::ALL.contains(&r#type)
    }
}

impl Clip {
    /// The clip's first filter, the one the Filters board shows and picks, if it has one.
    pub fn filter(&self) -> Option<&Effect> {
        self.effects.iter().find(|e| Filters::is_filter(&e.r#type))
    }
}
