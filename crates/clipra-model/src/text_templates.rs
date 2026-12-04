//! Text templates (#34): the built-in looks of spec section 10, and the user's saved ones as
//! JSON.
//!
//! Ported from the mobile `TextTemplates.kt`.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::clip::{
    Clip, ClipType, Keyframed, TextAlign, TextColors, TextFonts, TextSpec, Transform,
};
use crate::format::Background;

/// A text look to start from (#34): `spec`'s font, weight, size, colours, alignment and effect,
/// and, for words over a video, where they sit (`y`, from the frame's middle, as
/// `Transform::y`). `spec`'s words are what the template's tile shows; applying it keeps the
/// clip's own words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextTemplate {
    pub id: String,
    pub spec: TextSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
}

impl TextTemplate {
    pub fn new(id: impl Into<String>, spec: TextSpec, y: Option<f32>) -> Self {
        Self {
            id: id.into(),
            spec,
            y,
        }
    }

    /// How long new text lasts on the timeline (mobile `NEW_TEXT_US`).
    pub const NEW_TEXT_US: i64 = 3_000_000;

    /// New text clip `id` of `words` in this look at `at_us`: a full-frame card when it has a
    /// card colour, otherwise over the video where the template puts it (mobile
    /// `TextViewModel.addText`).
    pub fn new_clip(&self, id: impl Into<String>, words: &str, at_us: i64) -> Clip {
        let spec = TextSpec {
            text: words.to_string(),
            ..self.spec.clone()
        };
        let card = spec.background.is_some();
        let r#type = if card {
            ClipType::TextCard
        } else {
            ClipType::Text
        };
        let mut clip = Clip::new(id, r#type, at_us.max(0), Self::NEW_TEXT_US);
        clip.text = Some(spec);
        clip.transform = Keyframed::new(Transform {
            y: if card { 0.0 } else { self.y.unwrap_or(0.0) },
            ..Transform::default()
        });
        clip
    }

    /// This template in a project with `background` (#93): the built-in Text card in the
    /// project's colour (black for Blur) with words that stand out on it, as the spec's default
    /// colour of text cards; every other template, the saved ones too, as it is.
    pub fn on(&self, background: Background) -> TextTemplate {
        if self.id != TextTemplates::CARD {
            return self.clone();
        }
        TextTemplate {
            spec: TextSpec {
                color: background.words_color(),
                background: Some(background.color()),
                ..self.spec.clone()
            },
            ..self.clone()
        }
    }
}

/// The built-in templates of spec section 10, and the user's saved ones as JSON.
pub struct TextTemplates;

static BUILT_IN: LazyLock<Vec<TextTemplate>> = LazyLock::new(|| {
    vec![
        TextTemplate::new(
            TextTemplates::CARD,
            TextSpec {
                font: TextFonts::BRICOLAGE.to_string(),
                weight: 800,
                size: 0.09,
                color: TextColors::WHITE,
                background: Some(TextColors::BLACK),
                ..TextSpec::new("DAY TWO")
            },
            None,
        ),
        TextTemplate::new(
            "title",
            TextSpec {
                font: TextFonts::BRICOLAGE.to_string(),
                weight: 800,
                size: 0.1,
                color: TextColors::WHITE,
                effect: Some("shadow".to_string()),
                ..TextSpec::new("TITLE")
            },
            None,
        ),
        TextTemplate::new(
            "lower_third",
            TextSpec {
                font: TextFonts::GEIST.to_string(),
                weight: 700,
                size: 0.045,
                color: TextColors::WHITE,
                align: TextAlign::Start,
                effect: Some("box".to_string()),
                ..TextSpec::new("Lisbon, PT")
            },
            Some(0.3),
        ),
        TextTemplate::new(
            "subtitle",
            TextSpec {
                font: TextFonts::GEIST.to_string(),
                weight: 500,
                size: 0.04,
                color: TextColors::WHITE,
                effect: Some("shadow".to_string()),
                ..TextSpec::new("Subtitle")
            },
            Some(0.38),
        ),
        TextTemplate::new(
            "callout",
            TextSpec {
                font: TextFonts::BRICOLAGE.to_string(),
                weight: 800,
                size: 0.06,
                color: TextColors::WHITE,
                effect: Some("marker".to_string()),
                ..TextSpec::new("Look!")
            },
            None,
        ),
        TextTemplate::new(
            "end_credits",
            TextSpec {
                font: TextFonts::GEIST.to_string(),
                weight: 500,
                size: 0.045,
                color: TextColors::WHITE,
                ..TextSpec::new("The end")
            },
            None,
        ),
    ]
});

impl TextTemplates {
    /// Ids of templates the user saved start with this.
    pub const SAVED: &'static str = "saved:";

    /// The id of the built-in Text card, which takes the project's background (#93).
    pub const CARD: &'static str = "card";

    /// Text card, Title, Lower third, Subtitle, Callout and End credits, as the board orders
    /// them. The Text card is black, as in a Black project; [`TextTemplates::built_in_on`] gives
    /// it a project's colour.
    pub fn built_in() -> &'static [TextTemplate] {
        &BUILT_IN
    }

    /// The built-in templates in a project with `background` (#93): the Text card in the
    /// project's colour ([`TextTemplate::on`]).
    pub fn built_in_on(background: Background) -> Vec<TextTemplate> {
        BUILT_IN.iter().map(|t| t.on(background)).collect()
    }

    /// `clip`'s look as a template to save, its words kept as the tile's sample.
    pub fn of(clip: &Clip, id: &str) -> Option<TextTemplate> {
        let spec = clip.text.clone()?;
        let y = clip.transform.value.y;
        let y = (clip.r#type == ClipType::Text && y != 0.0).then_some(y);
        Some(TextTemplate::new(format!("{}{id}", Self::SAVED), spec, y))
    }

    /// The templates as JSON, for the user's saved templates (kept outside `project.json`).
    /// The mobile app writes them without the fields at their defaults; it reads these, with
    /// every field written, all the same.
    pub fn encode(templates: &[TextTemplate]) -> String {
        serde_json::to_string(templates).expect("text templates always serialize")
    }

    /// The saved templates in `text`; none when it is missing or can't be read.
    pub fn decode(text: Option<&str>) -> Vec<TextTemplate> {
        match text {
            Some(text) if !text.trim().is_empty() => serde_json::from_str(text).unwrap_or_default(),
            _ => Vec::new(),
        }
    }
}
