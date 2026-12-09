//! SubRip (.srt) captions (#46): what Save .srt writes and Import .srt reads.

use crate::kotlin::{is_blank, is_java_space, kotlin_trim};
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

/// A legacy single-byte Windows code page [`Srt::decode`] falls back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyEncoding {
    Windows1250,
    Windows1252,
}

impl Srt {
    /// The captions shown as cues, in time order, with the words as typed: the language chosen
    /// (#47), or the captions as heard when no caption layer shows.
    pub fn cues(project: &Project) -> Vec<Cue> {
        let language = project.shown_caption_language().unwrap_or_default();
        project
            .captions_in(&language)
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
        project
            .shown_caption_language()
            .filter(|l| !l.is_empty())
            .or_else(|| project.spoken_caption_language())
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

    /// The cues of an .srt file's text, in time order. It reads what players accept too: a
    /// leftover byte order mark character, Windows line ends, a full stop before the
    /// milliseconds, missing numbers, and tags such as `<i>` or `{\an8}`, which are dropped.
    /// Blocks it can't read are skipped. Import .srt decodes the file's bytes first, with
    /// [`Srt::decode`]: UTF-8 with or without a byte order mark; UTF-16 with a mark, or
    /// recognised by its NUL bytes; otherwise Windows-1250 when the language chosen in
    /// Settings, or the system's, is Polish or another Central European language, and
    /// Windows-1252 for any other.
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

    /// `bytes` as text, in whichever encoding the file is written. A byte order mark picks
    /// UTF-8, UTF-16LE or UTF-16BE, and is dropped from the returned text. Without one, bytes
    /// that look like UTF-16 by where their NUL bytes fall are read as UTF-16LE or UTF-16BE;
    /// otherwise strict UTF-8, and `fallback` only when that fails (see
    /// [`Srt::legacy_encoding`]).
    pub fn decode(bytes: &[u8], fallback: LegacyEncoding) -> String {
        if let Some((len, mark)) = byte_order_mark(bytes) {
            return match mark {
                Mark::Utf8 => String::from_utf8_lossy(&bytes[len..]).into_owned(),
                Mark::Utf16(order) => decode_utf16(&bytes[len..], order),
            };
        }
        if let Some(order) = utf16_without_mark(bytes) {
            return decode_utf16(bytes, order);
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => decode_legacy(bytes, fallback),
        }
    }

    /// The legacy single-byte encoding Windows uses for .srt files in `language` (ISO 639-1,
    /// the language chosen in Settings, or the system's): Windows-1250 for Polish and the
    /// other Central European languages Windows reads with code page 1250, Windows-1252 for
    /// any other.
    pub fn legacy_encoding(language: &str) -> LegacyEncoding {
        if CENTRAL_EUROPEAN.contains(&language) {
            LegacyEncoding::Windows1250
        } else {
            LegacyEncoding::Windows1252
        }
    }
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

/// The byte order of a UTF-16 reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Utf16Order {
    Le,
    Be,
}

/// What a leading byte order mark picks.
enum Mark {
    Utf8,
    Utf16(Utf16Order),
}

/// UTF-8, UTF-16LE or UTF-16BE, with the mark's length, when `bytes` starts with one.
fn byte_order_mark(bytes: &[u8]) -> Option<(usize, Mark)> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some((3, Mark::Utf8)),
        [0xFF, 0xFE, ..] => Some((2, Mark::Utf16(Utf16Order::Le))),
        [0xFE, 0xFF, ..] => Some((2, Mark::Utf16(Utf16Order::Be))),
        _ => None,
    }
}

/// UTF-16LE or UTF-16BE, told apart from every other encoding by where its NUL bytes fall:
/// ASCII text in UTF-16LE has a NUL at every odd byte index (the character's high byte),
/// UTF-16BE at every even one. `None` when fewer than a quarter of those bytes are NUL.
fn utf16_without_mark(bytes: &[u8]) -> Option<Utf16Order> {
    let mut even_nuls = 0usize;
    let mut odd_nuls = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b != 0 {
            continue;
        }
        if i % 2 == 0 {
            even_nuls += 1;
        } else {
            odd_nuls += 1;
        }
    }
    let even_count = bytes.len().div_ceil(2);
    let odd_count = bytes.len() / 2;
    if odd_count > 0 && odd_nuls > even_nuls && odd_nuls * 4 >= odd_count {
        Some(Utf16Order::Le)
    } else if even_count > 0 && even_nuls > odd_nuls && even_nuls * 4 >= even_count {
        Some(Utf16Order::Be)
    } else {
        None
    }
}

/// `bytes` as UTF-16 of `order`: an unpaired surrogate becomes U+FFFD, and so does one odd
/// last byte.
fn decode_utf16(bytes: &[u8], order: Utf16Order) -> String {
    let (chunks, remainder) = bytes.as_chunks::<2>();
    let units = chunks.iter().map(|&pair| match order {
        Utf16Order::Le => u16::from_le_bytes(pair),
        Utf16Order::Be => u16::from_be_bytes(pair),
    });
    let mut text: String = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !remainder.is_empty() {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

/// `bytes` as `fallback`'s single-byte table: every byte below 0x80 is its own code point,
/// 0x80 to 0xFF are the table's 128 entries.
fn decode_legacy(bytes: &[u8], fallback: LegacyEncoding) -> String {
    let table = match fallback {
        LegacyEncoding::Windows1250 => &WINDOWS_1250,
        LegacyEncoding::Windows1252 => &WINDOWS_1252,
    };
    bytes
        .iter()
        .map(|&b| {
            if b < 0x80 {
                b as char
            } else {
                table[(b - 0x80) as usize]
            }
        })
        .collect()
}

/// Languages Windows reads and writes legacy single-byte text in code page 1250.
const CENTRAL_EUROPEAN: [&str; 9] = ["pl", "cs", "sk", "hu", "sl", "hr", "bs", "ro", "sq"];

/// Windows-1250, bytes 0x80 to 0xFF; generated from Python's `cp1250` codec, checked against
/// Java 21's `windows-1250` decoder. The five undefined bytes (0x81, 0x83, 0x88, 0x90, 0x98)
/// are U+FFFD.
#[rustfmt::skip]
const WINDOWS_1250: [char; 128] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{FFFD}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{FFFD}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{015A}', '\u{0164}', '\u{017D}', '\u{0179}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{FFFD}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{015B}', '\u{0165}', '\u{017E}', '\u{017A}',
    '\u{00A0}', '\u{02C7}', '\u{02D8}', '\u{0141}', '\u{00A4}', '\u{0104}', '\u{00A6}', '\u{00A7}',
    '\u{00A8}', '\u{00A9}', '\u{015E}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{017B}',
    '\u{00B0}', '\u{00B1}', '\u{02DB}', '\u{0142}', '\u{00B4}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{00B8}', '\u{0105}', '\u{015F}', '\u{00BB}', '\u{013D}', '\u{02DD}', '\u{013E}', '\u{017C}',
    '\u{0154}', '\u{00C1}', '\u{00C2}', '\u{0102}', '\u{00C4}', '\u{0139}', '\u{0106}', '\u{00C7}',
    '\u{010C}', '\u{00C9}', '\u{0118}', '\u{00CB}', '\u{011A}', '\u{00CD}', '\u{00CE}', '\u{010E}',
    '\u{0110}', '\u{0143}', '\u{0147}', '\u{00D3}', '\u{00D4}', '\u{0150}', '\u{00D6}', '\u{00D7}',
    '\u{0158}', '\u{016E}', '\u{00DA}', '\u{0170}', '\u{00DC}', '\u{00DD}', '\u{0162}', '\u{00DF}',
    '\u{0155}', '\u{00E1}', '\u{00E2}', '\u{0103}', '\u{00E4}', '\u{013A}', '\u{0107}', '\u{00E7}',
    '\u{010D}', '\u{00E9}', '\u{0119}', '\u{00EB}', '\u{011B}', '\u{00ED}', '\u{00EE}', '\u{010F}',
    '\u{0111}', '\u{0144}', '\u{0148}', '\u{00F3}', '\u{00F4}', '\u{0151}', '\u{00F6}', '\u{00F7}',
    '\u{0159}', '\u{016F}', '\u{00FA}', '\u{0171}', '\u{00FC}', '\u{00FD}', '\u{0163}', '\u{02D9}',
];

/// Windows-1252, bytes 0x80 to 0xFF; generated from Python's `cp1252` codec, checked against
/// Java 21's `windows-1252` decoder. The five undefined bytes (0x81, 0x8D, 0x8F, 0x90, 0x9D)
/// are U+FFFD.
#[rustfmt::skip]
const WINDOWS_1252: [char; 128] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    '\u{00A0}', '\u{00A1}', '\u{00A2}', '\u{00A3}', '\u{00A4}', '\u{00A5}', '\u{00A6}', '\u{00A7}',
    '\u{00A8}', '\u{00A9}', '\u{00AA}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{00AF}',
    '\u{00B0}', '\u{00B1}', '\u{00B2}', '\u{00B3}', '\u{00B4}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{00B8}', '\u{00B9}', '\u{00BA}', '\u{00BB}', '\u{00BC}', '\u{00BD}', '\u{00BE}', '\u{00BF}',
    '\u{00C0}', '\u{00C1}', '\u{00C2}', '\u{00C3}', '\u{00C4}', '\u{00C5}', '\u{00C6}', '\u{00C7}',
    '\u{00C8}', '\u{00C9}', '\u{00CA}', '\u{00CB}', '\u{00CC}', '\u{00CD}', '\u{00CE}', '\u{00CF}',
    '\u{00D0}', '\u{00D1}', '\u{00D2}', '\u{00D3}', '\u{00D4}', '\u{00D5}', '\u{00D6}', '\u{00D7}',
    '\u{00D8}', '\u{00D9}', '\u{00DA}', '\u{00DB}', '\u{00DC}', '\u{00DD}', '\u{00DE}', '\u{00DF}',
    '\u{00E0}', '\u{00E1}', '\u{00E2}', '\u{00E3}', '\u{00E4}', '\u{00E5}', '\u{00E6}', '\u{00E7}',
    '\u{00E8}', '\u{00E9}', '\u{00EA}', '\u{00EB}', '\u{00EC}', '\u{00ED}', '\u{00EE}', '\u{00EF}',
    '\u{00F0}', '\u{00F1}', '\u{00F2}', '\u{00F3}', '\u{00F4}', '\u{00F5}', '\u{00F6}', '\u{00F7}',
    '\u{00F8}', '\u{00F9}', '\u{00FA}', '\u{00FB}', '\u{00FC}', '\u{00FD}', '\u{00FE}', '\u{00FF}',
];
