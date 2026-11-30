//! The three bundled fonts (OFL, ADR 0004 point 11) and the variable-font axes text is drawn
//! with, as the mobile `TextRenderer.typeface` and `variation` choose them.

use std::sync::Arc;

use clipra_model::TextFonts;
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use parley::{FontContext, FontVariation};

const BRICOLAGE: &[u8] = include_bytes!("../../../assets/fonts/bricolage_grotesque.ttf");
const GEIST: &[u8] = include_bytes!("../../../assets/fonts/geist.ttf");
const GEIST_MONO: &[u8] = include_bytes!("../../../assets/fonts/geist_mono.ttf");

/// A bundled family, by the names text clips and caption styles use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    Bricolage,
    Geist,
    GeistMono,
}

impl Family {
    /// The family of `name`; unknown names fall back to Geist, as on mobile.
    pub fn from_name(name: &str) -> Self {
        match name {
            TextFonts::BRICOLAGE => Self::Bricolage,
            TextFonts::GEIST_MONO => Self::GeistMono,
            _ => Self::Geist,
        }
    }

    /// The family name in the font's own name table.
    pub fn name(self) -> &'static str {
        match self {
            Self::Bricolage => TextFonts::BRICOLAGE,
            Self::Geist => TextFonts::GEIST,
            Self::GeistMono => TextFonts::GEIST_MONO,
        }
    }

    /// The variable-font axes: the weight (100 to 900), and Bricolage's optical size for
    /// display text (the mobile `variation`).
    pub fn variations(self, weight: i32) -> Vec<FontVariation> {
        let mut axes = vec![FontVariation {
            tag: parley::setting::Tag::new(b"wght"),
            value: weight.clamp(100, 900) as f32,
        }];
        if self == Self::Bricolage {
            axes.push(FontVariation {
                tag: parley::setting::Tag::new(b"opsz"),
                value: 48.0,
            });
        }
        axes
    }
}

/// A font context that knows only the bundled fonts: no system fonts, so text looks the same
/// on every machine.
pub fn font_context() -> FontContext {
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    for data in [BRICOLAGE, GEIST, GEIST_MONO] {
        collection.register_fonts(Blob::new(Arc::new(data)), None);
    }
    FontContext {
        collection,
        source_cache: SourceCache::default(),
    }
}
