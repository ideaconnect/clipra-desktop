//! Filler words per language, for "Remove filler words" and edit by text (#44, #48).

use crate::project::{Word, WordKind};

pub struct Fillers;

const COMMON: &[&str] = &["hmm", "hm", "mm", "mmm", "uh", "um"];

fn by_language(language: &str) -> &'static [&'static str] {
    match language {
        "en" => &["umm", "uhh", "uhm", "er", "erm", "ah", "eh"],
        "pl" => &["yyy", "yy", "eee", "ee", "eh", "ehm", "yhm", "aaa"],
        "de" => &["äh", "ähm", "öhm", "hm"],
        "es" => &["eh", "em", "este"],
        "fr" => &["euh", "heu", "bah"],
        _ => &[],
    }
}

/// Filler phrases (#76); they count only as asides, see [`Fillers::with_phrases`].
fn phrases(language: &str) -> Option<&'static [&'static [&'static str]]> {
    match language {
        "en" => Some(&[&["you", "know"], &["i", "mean"]]),
        "pl" => Some(&[&["no", "wiesz"], &["wiesz"], &["w", "sensie"], &["jakby"]]),
        _ => None,
    }
}

impl Fillers {
    /// Whether `word` (any case, with its punctuation) is a filler in `language`.
    pub fn is_filler(word: &str, language: &str) -> bool {
        let bare = bare(word);
        if bare.is_empty() {
            return false;
        }
        COMMON.contains(&bare.as_str()) || by_language(language).contains(&bare.as_str())
    }

    /// Merges filler phrases such as "you know" into one filler word, so cutting it is one
    /// click and one cut. A phrase counts only as an aside, set off by punctuation on both
    /// sides, as Whisper writes them ("It was, you know, great"): "Do you know where" stays
    /// speech.
    pub fn with_phrases(words: &[Word], language: &str) -> Vec<Word> {
        let Some(candidates) = phrases(language) else {
            return words.to_vec();
        };
        let mut merged = Vec::with_capacity(words.len());
        let mut i = 0;
        while i < words.len() {
            let Some(phrase) = candidates.iter().find(|p| is_aside(words, i, p)) else {
                merged.push(words[i].clone());
                i += 1;
                continue;
            };
            let parts = &words[i..i + phrase.len()];
            merged.push(Word {
                text: parts
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                start_us: parts[0].start_us,
                end_us: parts[parts.len() - 1].end_us,
                confidence: parts
                    .iter()
                    .map(|w| w.confidence)
                    .fold(f32::INFINITY, f32::min),
                kind: WordKind::Filler,
            });
            i += phrase.len();
        }
        merged
    }
}

fn is_aside(words: &[Word], at: usize, phrase: &[&str]) -> bool {
    if at == 0 || at + phrase.len() > words.len() {
        return false;
    }
    if (0..phrase.len()).any(|k| bare(&words[at + k].text) != phrase[k]) {
        return false;
    }
    ends_clause(&words[at - 1].text) && ends_clause(&words[at + phrase.len() - 1].text)
}

fn ends_clause(text: &str) -> bool {
    text.trim_end()
        .chars()
        .last()
        .is_some_and(|c| ",.;:!?…".contains(c))
}

/// Lowercase, without the non-letters at either end (Kotlin `trim { !it.isLetter() }`).
pub(crate) fn bare(word: &str) -> String {
    word.to_lowercase()
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &[&str]) -> Vec<Word> {
        text.iter()
            .enumerate()
            .map(|(i, w)| {
                let start = i as i64 * 500_000;
                Word::with(*w, start, start + 400_000, 0.9, WordKind::Word)
            })
            .collect()
    }

    fn texts(words: &[Word]) -> Vec<&str> {
        words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn single_fillers_in_both_languages() {
        for w in ["um", "Uh,", "erm", "hmm..."] {
            assert!(Fillers::is_filler(w, "en"), "{w}");
        }
        for w in ["yyy", "Eee,", "ehm", "yhm"] {
            assert!(Fillers::is_filler(w, "pl"), "{w}");
        }
        assert!(!Fillers::is_filler("yyy", "en"));
        assert!(!Fillers::is_filler("Lisbon", "en"));
    }

    #[test]
    fn an_aside_becomes_one_filler() {
        let merged =
            Fillers::with_phrases(&words(&["It", "was,", "you", "know,", "amazing."]), "en");
        assert_eq!(texts(&merged), ["It", "was,", "you know,", "amazing."]);
        let aside = &merged[2];
        assert_eq!(aside.kind, WordKind::Filler);
        assert_eq!(aside.start_us, 1_000_000);
        assert_eq!(aside.end_us, 1_900_000);
    }

    #[test]
    fn speech_is_not_a_filler() {
        let question = words(&["Do", "you", "know", "where", "it", "is?"]);
        assert_eq!(Fillers::with_phrases(&question, "en"), question);
        // At the very start there is nothing to set it off.
        let start = words(&["You", "know,", "Lisbon", "is", "warm."]);
        assert_eq!(Fillers::with_phrases(&start, "en"), start);
    }

    #[test]
    fn polish_asides() {
        let merged = Fillers::with_phrases(
            &words(&[
                "To",
                "było,",
                "no",
                "wiesz,",
                "piękne.",
                "A",
                "potem,",
                "jakby,",
                "wróciliśmy.",
            ]),
            "pl",
        );
        assert_eq!(
            texts(&merged),
            [
                "To",
                "było,",
                "no wiesz,",
                "piękne.",
                "A",
                "potem,",
                "jakby,",
                "wróciliśmy."
            ]
        );
        assert_eq!(
            merged.iter().filter(|w| w.kind == WordKind::Filler).count(),
            2
        );
        // English phrases mean nothing in Polish.
        let english = words(&["Było,", "you", "know,", "super."]);
        assert_eq!(Fillers::with_phrases(&english, "pl"), english);
    }
}
