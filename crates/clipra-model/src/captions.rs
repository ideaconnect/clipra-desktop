//! Caption clips (#45): their words, style and position, how each style looks
//! ([`CaptionStyles`]), and how timed words become captions ([`CaptionSegments`]).

use serde::{Deserialize, Serialize};

use crate::caption_text::{is_kotlin_whitespace, kotlin_trim, kotlin_trim_end, utf16_len};
use crate::clip::TextFonts;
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

/// How a caption style is drawn (a style's [`CaptionStyles::look`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub font: &'static str,
    pub weight: i32,
    pub uppercase: bool,
    pub size: f32,
    pub base_pt: i32,
    /// A dark box behind each line (Boxed).
    pub r#box: bool,
    /// Shadow blur and offset, in fractions of the font size; 0 for none.
    pub shadow_blur: f32,
    pub shadow_y: f32,
    pub shadow_alpha: f32,
}

/// The caption styles of design/canvas/CaptionsEdit.dc.html, as the renderer draws them. Sizes
/// are fractions of the frame's short side; `base_pt` is what the Size slider shows at scale 1.
/// Colours are ARGB.
pub struct CaptionStyles;

impl CaptionStyles {
    pub const WHITE: i64 = 0xFFFFFFFF;
    pub const ACCENT: i64 = 0xFFFFD23F;
    pub const ON_ACCENT: i64 = 0xFF141210;
    pub const BOX: i64 = 0xB8000000;

    /// Words after the spoken one in Karaoke.
    pub const UPCOMING_ALPHA: f32 = 0.5;

    pub fn look(style: CaptionStyle) -> Look {
        match style {
            CaptionStyle::Clean => Look {
                font: TextFonts::GEIST,
                weight: 700,
                uppercase: false,
                size: 0.072,
                base_pt: 18,
                r#box: false,
                shadow_blur: 0.33,
                shadow_y: 0.08,
                shadow_alpha: 0.85,
            },
            CaptionStyle::BoldPop => Look {
                font: TextFonts::BRICOLAGE,
                weight: 800,
                uppercase: true,
                size: 0.09,
                base_pt: 22,
                r#box: false,
                shadow_blur: 0.67,
                shadow_y: 0.13,
                shadow_alpha: 0.6,
            },
            CaptionStyle::Boxed => Look {
                font: TextFonts::GEIST,
                weight: 600,
                uppercase: false,
                size: 0.072,
                base_pt: 18,
                r#box: true,
                shadow_blur: 0.0,
                shadow_y: 0.0,
                shadow_alpha: 0.0,
            },
            CaptionStyle::Karaoke => Look {
                font: TextFonts::GEIST,
                weight: 800,
                uppercase: false,
                size: 0.078,
                base_pt: 20,
                r#box: false,
                shadow_blur: 0.46,
                shadow_y: 0.08,
                shadow_alpha: 0.9,
            },
            CaptionStyle::Minimal => Look {
                font: TextFonts::GEIST,
                weight: 500,
                uppercase: false,
                size: 0.065,
                base_pt: 16,
                r#box: false,
                shadow_blur: 0.27,
                shadow_y: 0.09,
                shadow_alpha: 0.9,
            },
        }
    }
}

/// Splits timed words into captions (#45): a new caption after a sentence ends, after a pause
/// of [`CaptionSegments::PAUSE_US`] or more, when the text would pass `max_chars` (about two
/// lines), or after [`CaptionSegments::MAX_DURATION_US`]. Then makes every caption readable
/// ([`CaptionSegments::readable`], [`CaptionSegments::shown_until`]).
pub struct CaptionSegments;

/// Whisper's brackets around a note on a sound, by the opening one.
fn closing_tag(open: char) -> Option<char> {
    match open {
        '[' => Some(']'),
        '(' => Some(')'),
        '*' => Some('*'),
        _ => None,
    }
}

const MUSIC: [char; 4] = ['♪', '♫', '♬', '♩'];

const SENTENCE_ENDS: [char; 4] = ['.', '?', '!', '…'];

impl CaptionSegments {
    pub const PAUSE_US: i64 = 600_000;
    pub const MAX_DURATION_US: i64 = 5_000_000;

    /// How long a caption stays after its last word, so its end can be read.
    pub const HOLD_US: i64 = 500_000;

    /// The least a caption stays on screen; broadcast specs ask for about a second.
    pub const MIN_SHOWN_US: i64 = 1_000_000;

    /// A gap shorter than this between two captions only flickers, so it is closed.
    pub const MIN_GAP_US: i64 = 800_000;

    /// Below this a caption flashes past, so it may grow longer to be joined.
    pub const FLASH_US: i64 = 800_000;

    /// The fastest a caption is expected to be read, in characters a second. Faster than
    /// subtitles, since the viewer hears the same words and the highlight keeps their place.
    pub const READING_CPS: i32 = 25;

    /// Whisper's notes on sounds that aren't speech, such as `[MUZYKA]`, `(laughs)` or `♪`:
    /// they are not words anyone says, so captions leave them out.
    pub fn without_sound_tags(words: &[Word]) -> Vec<Word> {
        let mut kept = Vec::with_capacity(words.len());
        let mut inside: Option<char> = None;
        for word in words {
            let text = kotlin_trim(&word.text);
            if let Some(close) = inside {
                if text.ends_with(close) {
                    inside = None;
                }
                continue;
            }
            if !text.is_empty()
                && text
                    .chars()
                    .all(|c| MUSIC.contains(&c) || is_kotlin_whitespace(c))
            {
                continue;
            }
            if let Some(open) = text.chars().next().and_then(closing_tag) {
                if !text.ends_with(open) {
                    inside = Some(open);
                }
                continue;
            }
            kept.push(word.clone());
        }
        kept
    }

    /// Joins captions too short to read into a neighbour, as Selfroller does. A caption can only
    /// stay from its first word until the next one starts; when that is less than it needs
    /// ([`CaptionSegments::MIN_SHOWN_US`], or its text at [`CaptionSegments::READING_CPS`]), it
    /// shares a neighbour's time instead. The worst first; between two neighbours, the one on
    /// this side of a pause, then the one before, since a caption that short is usually the end
    /// of a sentence. Joined captions stay within one and a half times `max_chars` (twice, to
    /// save one that would flash past), so they still fit about two lines. Every word keeps its
    /// time, so the highlight stays in sync.
    pub fn readable(segments: &[Vec<Word>], max_chars: i32, end_us: i64) -> Vec<Vec<Word>> {
        let mut lines: Vec<Vec<Word>> =
            segments.iter().filter(|s| !s.is_empty()).cloned().collect();
        loop {
            let ends = Self::shown_until(&lines, end_us);
            let mut starved: Vec<(usize, i64)> = lines
                .iter()
                .enumerate()
                .map(|(i, line)| (i, needed(line) - (ends[i] - line[0].start_us)))
                .filter(|(_, short)| *short > 0)
                .collect();
            starved.sort_by_key(|&(_, short)| std::cmp::Reverse(short));
            let join = starved.iter().find_map(|&(i, _)| {
                let cap = if ends[i] - lines[i][0].start_us < Self::FLASH_US {
                    max_chars * 2
                } else {
                    max_chars * 3 / 2
                };
                partner(&lines, i, cap)
            });
            let Some(join) = join else {
                return lines;
            };
            let next = lines.remove(join + 1);
            lines[join].extend(next);
        }
    }

    /// When each caption leaves the screen: [`CaptionSegments::HOLD_US`] after its last word and
    /// at least [`CaptionSegments::MIN_SHOWN_US`] after it starts, but never once the next one
    /// has started, and never after `end_us` (the end of the clip that speaks it). A gap shorter
    /// than [`CaptionSegments::MIN_GAP_US`] to the next one is closed.
    pub fn shown_until(segments: &[Vec<Word>], end_us: i64) -> Vec<i64> {
        segments
            .iter()
            .enumerate()
            .map(|(i, words)| {
                let start = words[0].start_us;
                let last_end = words[words.len() - 1].end_us;
                let mut end = (last_end + Self::HOLD_US).max(start + Self::MIN_SHOWN_US);
                if let Some(next) = segments.get(i + 1).map(|s| s[0].start_us) {
                    if next - end < Self::MIN_GAP_US {
                        end = next;
                    }
                    end = end.min(next);
                }
                end.min(end_us.max(last_end))
            })
            .collect()
    }

    /// About two lines of characters for a frame of `width` × `height`: Bold pop fits about 18
    /// a line across a portrait frame; wider frames take longer lines, kept short enough to
    /// read.
    pub fn max_chars(width: i32, height: i32) -> i32 {
        if width < height {
            34
        } else if width == height {
            40
        } else {
            48
        }
    }

    pub fn split(words: &[Word], max_chars: i32) -> Vec<Vec<Word>> {
        let mut segments: Vec<Vec<Word>> = Vec::new();
        let mut chars = 0i32;
        for word in words {
            let length = utf16_len(&word.text) as i32;
            let start = match segments.last() {
                None => true,
                Some(current) => match current.last() {
                    None => true,
                    Some(previous) => {
                        word.start_us - previous.end_us >= Self::PAUSE_US
                            || chars + 1 + length > max_chars
                            || word.end_us - current[0].start_us > Self::MAX_DURATION_US
                            || kotlin_trim_end(&previous.text)
                                .chars()
                                .last()
                                .is_some_and(|c| SENTENCE_ENDS.contains(&c))
                    }
                },
            };
            if start {
                segments.push(vec![word.clone()]);
                chars = length;
            } else {
                segments
                    .last_mut()
                    .expect("a caption to add to")
                    .push(word.clone());
                chars += 1 + length;
            }
        }
        segments
    }
}

/// The first index of the pair `i` joins, or `None` when no neighbour has room.
fn partner(lines: &[Vec<Word>], i: usize, cap: i32) -> Option<usize> {
    let fits = |a: usize| chars(&lines[a]) + 1 + chars(&lines[a + 1]) <= cap;
    let paused = |a: usize| {
        lines[a + 1][0].start_us - lines[a][lines[a].len() - 1].end_us
            >= CaptionSegments::MIN_GAP_US
    };
    let options: Vec<usize> = [(i > 0).then(|| i - 1), (i + 1 < lines.len()).then_some(i)]
        .into_iter()
        .flatten()
        .filter(|&a| fits(a))
        .collect();
    options
        .iter()
        .copied()
        .find(|&a| !paused(a))
        .or(options.first().copied())
}

fn needed(words: &[Word]) -> i64 {
    CaptionSegments::MIN_SHOWN_US
        .max(chars(words) as i64 * 1_000_000 / CaptionSegments::READING_CPS as i64)
}

fn chars(words: &[Word]) -> i32 {
    words.iter().map(|w| utf16_len(&w.text) as i32).sum::<i32>() + words.len() as i32 - 1
}
