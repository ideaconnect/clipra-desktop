//! Caption clips (#45): their words, style and position. The caption maths (`CaptionStyles`,
//! cue building) is ported alongside.

use serde::{Deserialize, Serialize};

use crate::project::Word;

/// How captions look (#45, CaptionsEdit board).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CaptionStyle {
    Clean,
    #[default]
    BoldPop,
    Boxed,
    Karaoke,
    Minimal,
}

/// Where captions sit in the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CaptionPosition {
    Top,
    Middle,
    #[default]
    Bottom,
}

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}

/// A caption clip (#45): its `words`, timed from the clip's start, so the caption moves with
/// its clip; how it looks; where it sits; and its `scale` on the style's own size. `highlight`
/// marks the word being spoken; `max_two_lines` shrinks long captions to fit two lines. A
/// translation (#47) has its `language` (ISO 639-1); captions as heard have none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptionSpec {
    pub words: Vec<Word>,
    #[serde(default)]
    pub style: CaptionStyle,
    #[serde(default)]
    pub position: CaptionPosition,
    #[serde(default = "one")]
    pub scale: f32,
    #[serde(default = "yes")]
    pub highlight: bool,
    #[serde(default = "yes", rename = "maxTwoLines")]
    pub max_two_lines: bool,
    #[serde(default)]
    pub language: String,
}

impl CaptionSpec {
    pub fn new(words: Vec<Word>) -> Self {
        Self {
            words,
            style: CaptionStyle::BoldPop,
            position: CaptionPosition::Bottom,
            scale: 1.0,
            highlight: true,
            max_two_lines: true,
            language: String::new(),
        }
    }

    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}
