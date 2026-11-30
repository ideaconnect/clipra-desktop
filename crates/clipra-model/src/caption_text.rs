//! Editing a caption's words (#46) with their timing kept: retyping a word, and finding and
//! replacing text across words. A change spans whole words; its new words share their time by
//! length, and count as checked (confidence 1).
//!
//! Also the Kotlin string behaviour the caption maths relies on (`length` in UTF-16 units,
//! `trim`, Java's `\s`), shared with `captions` and `srt`.

use std::ops::RangeInclusive;

use crate::project::Word;

pub struct CaptionText;

/// Matches of a query in the words joined by spaces, grouped by the words they touch.
struct Group {
    words: RangeInclusive<usize>,
    /// Character ranges in the joined text, end exclusive.
    hits: Vec<(usize, usize)>,
}

impl CaptionText {
    /// `words` with `text` in place of the word at `index`: spaces make more words, and nothing
    /// takes the word out.
    pub fn retype(words: &[Word], index: usize, text: &str) -> Vec<Word> {
        assert!(index < words.len(), "no word at {index}");
        let mut result = words[..index].to_vec();
        result.extend(respread(&words[index], &words[index], text));
        result.extend_from_slice(&words[index + 1..]);
        result
    }

    /// The words that `query` touches, ignoring case, as ranges of word indices.
    pub fn matches(words: &[Word], query: &str) -> Vec<RangeInclusive<usize>> {
        groups(words, query).into_iter().map(|g| g.words).collect()
    }

    /// `words` with every `find` (ignoring case) replaced by `replacement`, or `None` when it
    /// isn't there. A match may be part of a word or run over several.
    pub fn replace(words: &[Word], find: &str, replacement: &str) -> Option<Vec<Word>> {
        let groups = groups(words, find);
        if groups.is_empty() {
            return None;
        }
        let joined = joined(words);
        let starts = starts(words);
        let mut result = Vec::new();
        let mut next = 0;
        for group in &groups {
            let (first, last) = (*group.words.start(), *group.words.end());
            result.extend_from_slice(&words[next..first]);
            let from = starts[first];
            let to = starts[last] + words[last].text.chars().count();
            let mut text = String::new();
            let mut at = from;
            for &(hit_start, hit_end) in &group.hits {
                text.extend(&joined[at..hit_start]);
                text.push_str(replacement);
                at = hit_end;
            }
            text.extend(&joined[at..to]);
            result.extend(respread(&words[first], &words[last], &text));
            next = last + 1;
        }
        result.extend_from_slice(&words[next..]);
        Some(result)
    }

    /// `text`'s words, sharing the time from `start_us` to `end_us` by their length.
    pub fn words(text: &str, start_us: i64, end_us: i64) -> Vec<Word> {
        let tokens: Vec<&str> = split_java_whitespace(text).collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        let start = start_us;
        let span = end_us - start;
        let total: i64 = tokens.iter().map(|t| utf16_len(t) as i64).sum();
        let mut chars = 0i64;
        tokens
            .into_iter()
            .map(|token| {
                let from = start + span * chars / total;
                chars += utf16_len(token) as i64;
                Word::new(token, from, start + span * chars / total)
            })
            .collect()
    }
}

fn groups(words: &[Word], query: &str) -> Vec<Group> {
    let needle: Vec<char> = kotlin_trim(query).chars().collect();
    if needle.is_empty() || words.is_empty() {
        return Vec::new();
    }
    let joined = joined(words);
    let starts = starts(words);
    let word_at = |char: usize| {
        starts
            .iter()
            .rposition(|&s| s <= char)
            .expect("the first word starts at 0")
    };
    let mut groups: Vec<Group> = Vec::new();
    let mut from = 0;
    while let Some(at) = index_of_ignore_case(&joined, &needle, from) {
        let hit = (at, at + needle.len());
        let span = word_at(hit.0)..=word_at(hit.1 - 1);
        match groups.last_mut() {
            Some(last) if span.start() <= last.words.end() => {
                last.words = *last.words.start()..=(*last.words.end()).max(*span.end());
                last.hits.push(hit);
            }
            _ => groups.push(Group {
                words: span,
                hits: vec![hit],
            }),
        }
        from = hit.1;
    }
    groups
}

/// The words joined by spaces, as characters.
fn joined(words: &[Word]) -> Vec<char> {
    let mut joined = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            joined.push(' ');
        }
        joined.extend(word.text.chars());
    }
    joined
}

/// Where each word starts in [`joined`].
fn starts(words: &[Word]) -> Vec<usize> {
    let mut at = 0;
    words
        .iter()
        .map(|word| {
            let start = at;
            at += word.text.chars().count() + 1;
            start
        })
        .collect()
}

/// `text`'s words over the time from `first`'s start to `last`'s end, by length.
fn respread(first: &Word, last: &Word, text: &str) -> Vec<Word> {
    CaptionText::words(text, first.start_us, last.end_us)
}

/// Kotlin's `indexOf(needle, from, ignoreCase = true)`.
fn index_of_ignore_case(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| {
        haystack[at..at + needle.len()]
            .iter()
            .zip(needle)
            .all(|(&a, &b)| equals_ignore_case(a, b))
    })
}

/// Kotlin's `Char.equals(other, ignoreCase = true)`: the same, or the same in upper case, or in
/// lower case of the upper case.
fn equals_ignore_case(a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    let (upper_a, upper_b) = (simple_upper(a), simple_upper(b));
    upper_a == upper_b || simple_lower(upper_a) == simple_lower(upper_b)
}

/// One character's upper case, as Java's `Character.toUpperCase` (no expansion: ß stays ß).
fn simple_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

fn simple_lower(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// Kotlin's `String.length`: UTF-16 code units.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Kotlin's `Char.isWhitespace()` on the JVM: Unicode space, line and paragraph separators, and
/// the ASCII controls `\t` to `\r` and `\x1C` to `\x1F`.
pub(crate) fn is_kotlin_whitespace(c: char) -> bool {
    matches!(c, '\t'..='\r' | '\x1C'..='\x1F') || (c.is_whitespace() && c != '\u{85}')
}

/// Kotlin's `trim()`.
pub(crate) fn kotlin_trim(text: &str) -> &str {
    text.trim_matches(is_kotlin_whitespace)
}

/// Kotlin's `trimEnd()`.
pub(crate) fn kotlin_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_kotlin_whitespace)
}

/// Java's regex `\s`: ASCII whitespace only, vertical tab included.
pub(crate) fn is_java_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

/// `text.split(Regex("\\s+")).filter { it.isNotEmpty() }`.
pub(crate) fn split_java_whitespace(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_java_space).filter(|t| !t.is_empty())
}
