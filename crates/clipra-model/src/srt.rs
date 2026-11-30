//! SubRip (.srt) captions (#46): what Save .srt writes and Import .srt reads.

use std::collections::{BTreeSet, HashMap};

use crate::caption_text::{is_java_space, is_kotlin_whitespace, kotlin_trim};
use crate::clip::{Clip, ClipType};
use crate::project::Project;

pub struct Srt;

/// One caption: when it shows on the timeline, and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
}

impl Cue {
    pub fn new(start_us: i64, end_us: i64, text: impl Into<String>) -> Self {
        Self {
            start_us,
            end_us,
            text: text.into(),
        }
    }
}

impl Srt {
    /// The captions shown as cues, in time order, with the words as typed: the language chosen
    /// (#47), or the captions as heard when no caption layer shows.
    pub fn cues(project: &Project) -> Vec<Cue> {
        let language = shown_caption_language(project).unwrap_or_default();
        captions_in(project, &language)
            .into_iter()
            .filter_map(|c| {
                c.caption
                    .as_ref()
                    .map(|caption| Cue::new(c.start_us, c.end_us(), caption.text()))
            })
            .collect()
    }

    /// The language of [`Srt::cues`] (ISO 639-1): the translation's, or the one the captions as
    /// heard were spoken in; `None` when nothing says, as for captions imported from an .srt
    /// file.
    pub fn language(project: &Project) -> Option<String> {
        shown_caption_language(project)
            .filter(|l| !l.is_empty())
            .or_else(|| spoken_caption_language(project))
    }

    pub fn write(cues: &[Cue]) -> String {
        let mut out = String::new();
        for (i, cue) in cues.iter().enumerate() {
            out.push_str(&(i + 1).to_string());
            out.push('\n');
            out.push_str(&Self::time(cue.start_us));
            out.push_str(" --> ");
            out.push_str(&Self::time(cue.end_us));
            out.push('\n');
            out.push_str(kotlin_trim(&cue.text));
            out.push_str("\n\n");
        }
        out
    }

    /// The cues of an .srt file, in time order. It reads what players accept too: a byte order
    /// mark, Windows line ends, a full stop before the milliseconds, missing numbers, and tags
    /// such as `<i>` or `{\an8}`, which are dropped. Blocks it can't read are skipped.
    pub fn read(text: &str) -> Vec<Cue> {
        let text = text
            .strip_prefix('\u{FEFF}')
            .unwrap_or(text)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let lines: Vec<&str> = text.split('\n').collect();
        let mut cues = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let Some((from, to)) = find_timing(lines[i]) else {
                i += 1;
                continue;
            };
            let mut body: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() && !is_blank(lines[i]) {
                // A missing blank line before the next cue's number and timing.
                if find_timing(lines[i]).is_some() {
                    break;
                }
                if i + 1 < lines.len()
                    && kotlin_trim(lines[i]).chars().all(char::is_numeric)
                    && find_timing(lines[i + 1]).is_some()
                {
                    break;
                }
                body.push(lines[i]);
                i += 1;
            }
            let start = parse(&from);
            let end = parse(&to);
            let without_tags = without_tags(&body.join(" "));
            let words = kotlin_trim(&without_tags);
            if let (Some(start), Some(end)) = (start, end)
                && end > start
                && !words.is_empty()
            {
                cues.push(Cue::new(start, end, collapse_spaces(words)));
            }
        }
        cues.sort_by_key(|c| c.start_us);
        cues
    }

    /// "00:00:06,000".
    pub fn time(us: i64) -> String {
        let ms = us / 1_000;
        format!(
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1_000 % 60,
            ms % 1_000
        )
    }
}

fn is_blank(line: &str) -> bool {
    line.chars().all(is_kotlin_whitespace)
}

/// `TIME`, `(\d{1,2}):(\d{2}):(\d{2})[,.](\d{1,3})`, matching all of `value` (trimmed).
fn parse(value: &str) -> Option<i64> {
    let chars: Vec<char> = kotlin_trim(value).chars().collect();
    let (end, [h, m, s, frac]) = clock(&chars, 0, false)?;
    if end != chars.len() {
        return None;
    }
    let number = |range: (usize, usize)| -> i64 {
        chars[range.0..range.1]
            .iter()
            .fold(0, |n, c| n * 10 + c.to_digit(10).map_or(0, i64::from))
    };
    let mut fraction: String = chars[frac.0..frac.1].iter().collect();
    while fraction.len() < 3 {
        fraction.push('0');
    }
    let ms: i64 = fraction[..3].parse().ok()?;
    Some(((number(h) * 3_600 + number(m) * 60 + number(s)) * 1_000 + ms) * 1_000)
}

/// The first `TIMING` in `line`, `(CLOCK)\s*-->\s*(CLOCK)`: its two clocks.
fn find_timing(line: &str) -> Option<(String, String)> {
    let chars: Vec<char> = line.chars().collect();
    (0..chars.len()).find_map(|start| timing_at(&chars, start))
}

fn timing_at(chars: &[char], start: usize) -> Option<(String, String)> {
    // The first clock's fraction can only give way to a space or the arrow, so it takes every
    // digit there is, as the backtracking regex would.
    let (first_end, _) = clock(chars, start, true)?;
    let mut at = first_end;
    while at < chars.len() && is_java_space(chars[at]) {
        at += 1;
    }
    if chars.get(at..at + 3) != Some(&['-', '-', '>'][..]) {
        return None;
    }
    at += 3;
    while at < chars.len() && is_java_space(chars[at]) {
        at += 1;
    }
    let (second_end, _) = clock(chars, at, false)?;
    Some((
        chars[start..first_end].iter().collect(),
        chars[at..second_end].iter().collect(),
    ))
}

/// `CLOCK`, `\d{1,2}:\d{2}:\d{2}[,.]\d{1,3}`, at `start`: where it ends and where its hours,
/// minutes, seconds and fraction are. With `whole_fraction`, a fraction followed by more digits
/// doesn't match.
fn clock(
    chars: &[char],
    start: usize,
    whole_fraction: bool,
) -> Option<(usize, [(usize, usize); 4])> {
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let is = |i: usize, c: &[char]| chars.get(i).is_some_and(|x| c.contains(x));
    // \d{1,2} then ':' - two digits when two are followed by ':', else one.
    let hours = if digit(start) && digit(start + 1) && is(start + 2, &[':']) {
        2
    } else if digit(start) && is(start + 1, &[':']) {
        1
    } else {
        return None;
    };
    let h = (start, start + hours);
    let m = (h.1 + 1, h.1 + 3);
    if !(digit(m.0) && digit(m.0 + 1) && is(m.1, &[':'])) {
        return None;
    }
    let s = (m.1 + 1, m.1 + 3);
    if !(digit(s.0) && digit(s.0 + 1) && is(s.1, &[',', '.'])) {
        return None;
    }
    let frac_start = s.1 + 1;
    let mut frac_end = frac_start;
    while frac_end < frac_start + 3 && digit(frac_end) {
        frac_end += 1;
    }
    if frac_end == frac_start || (whole_fraction && digit(frac_end)) {
        return None;
    }
    Some((frac_end, [h, m, s, (frac_start, frac_end)]))
}

/// `text` without `TAGS`, `<[^>]*>|\{\\[^}]*\}`.
fn without_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let close = match chars[i] {
            '<' => chars[i + 1..]
                .iter()
                .position(|&c| c == '>')
                .map(|p| i + 1 + p),
            '{' if chars.get(i + 1) == Some(&'\\') => chars[i + 2..]
                .iter()
                .position(|&c| c == '}')
                .map(|p| i + 2 + p),
            _ => None,
        };
        match close {
            Some(end) => i = end + 1,
            None => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

/// `text.replace(Regex("\\s+"), " ")`.
fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_java_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

// From the mobile `edit/CaptionTranslation.kt` and `edit/Links.kt`, which the edit commands
// share; only what Save .srt needs.

/// The captions as heard (not translations), in time order.
fn original_captions(project: &Project) -> Vec<&Clip> {
    let mut captions: Vec<&Clip> = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| {
            c.r#type == ClipType::Caption
                && c.caption.as_ref().is_none_or(|s| s.language.is_empty())
        })
        .collect();
    captions.sort_by_key(|c| c.start_us);
    captions
}

/// The other clips in `clip_id`'s link groups.
fn linked_partners<'a>(project: &'a Project, clip_id: &str) -> BTreeSet<&'a str> {
    project
        .links
        .iter()
        .filter(|g| g.clip_ids.iter().any(|id| id == clip_id))
        .flat_map(|g| g.clip_ids.iter().map(String::as_str))
        .filter(|id| *id != clip_id)
        .collect()
}

/// The language the captions were heard in: their sources' transcripts' (the most common, when
/// they differ), or `None` when no transcript says, as for captions imported from an .srt file.
fn spoken_caption_language(project: &Project) -> Option<String> {
    let languages: Vec<&str> = original_captions(project)
        .into_iter()
        .filter_map(|caption| {
            let sources = linked_partners(project, &caption.id);
            project
                .transcripts
                .iter()
                .find(|t| sources.contains(t.clip_id.as_str()))
                .map(|t| t.language.as_str())
                .filter(|l| !l.is_empty())
        })
        .collect();
    // The most common; between as common, the first heard.
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for language in languages {
        let count = counts.entry(language).or_insert(0);
        if *count == 0 {
            order.push(language);
        }
        *count += 1;
    }
    let mut best: Option<(&str, usize)> = None;
    for language in order {
        let count = counts[language];
        if best.is_none_or(|(_, most)| count > most) {
            best = Some((language, count));
        }
    }
    best.map(|(language, _)| language.to_string())
}

/// The language shown: "" for the captions as heard, a translation's language, or `None` when
/// no caption layer is visible.
fn shown_caption_language(project: &Project) -> Option<String> {
    project
        .layers
        .iter()
        .find(|l| !l.hidden && l.clips.iter().any(|c| c.r#type == ClipType::Caption))?
        .clips
        .iter()
        .find(|c| c.r#type == ClipType::Caption)?
        .caption
        .as_ref()
        .map(|c| c.language.clone())
}

/// The captions in `language` ("" for the captions as heard), in time order.
fn captions_in<'a>(project: &'a Project, language: &str) -> Vec<&'a Clip> {
    let mut captions: Vec<&Clip> = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| {
            c.r#type == ClipType::Caption
                && c.caption.as_ref().map_or("", |s| s.language.as_str()) == language
        })
        .collect();
    captions.sort_by_key(|c| c.start_us);
    captions
}
