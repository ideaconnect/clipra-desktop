//! The language each clip of one Auto captions run is heard in, when it is detected (mobile
//! #188). Ported from the mobile `LanguageChoice.kt`. Whisper detects a clip's language from
//! its first 30 s, and on faint voices in the background that is close to a guess: a street
//! clip in a Polish project came out as "¡Vamos a ver, vamos!". So a clip Whisper is sure of
//! keeps its language, and the others take the run's: the language Whisper is surest of, added
//! up over the clips it is sure of.

use std::collections::HashMap;
use std::hash::Hash;

use super::Detection;

pub struct LanguageChoice;

impl LanguageChoice {
    /// Below this, a detection is a guess.
    pub const SURE: f32 = 0.5;

    /// The language for each clip of `detections` (by clip id, in the run's order: of two
    /// languages heard equally surely, the one heard first goes to the guesses).
    pub fn pick<K: Clone + Eq + Hash>(detections: &[(K, Detection)]) -> HashMap<K, String> {
        let sure: Vec<&Detection> = detections
            .iter()
            .map(|(_, d)| d)
            .filter(|d| d.probability >= Self::SURE)
            .collect();
        let pool: Vec<&Detection> = if sure.is_empty() {
            detections.iter().map(|(_, d)| d).collect()
        } else {
            sure
        };
        // Each language with its probabilities added up, in the order first heard.
        let mut totals: Vec<(&str, f64)> = Vec::new();
        for detection in pool {
            match totals.iter_mut().find(|(l, _)| *l == detection.language) {
                Some((_, total)) => *total += f64::from(detection.probability),
                None => totals.push((&detection.language, f64::from(detection.probability))),
            }
        }
        let mut best: Option<(&str, f64)> = None;
        for (language, total) in totals {
            if best.is_none_or(|(_, top)| total > top) {
                best = Some((language, total));
            }
        }
        let Some((run, _)) = best else {
            return HashMap::new();
        };
        detections
            .iter()
            .map(|(clip, heard)| {
                let language = if heard.probability >= Self::SURE {
                    heard.language.clone()
                } else {
                    run.to_owned()
                };
                (clip.clone(), language)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    //! Clips Whisper is unsure of take the language heard clearly in the run.
    use super::*;

    fn heard(language: &str, probability: f32) -> Detection {
        Detection::new(language, probability)
    }

    fn picked(pairs: &[(&'static str, &str)]) -> HashMap<&'static str, String> {
        pairs.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
    }

    #[test]
    fn a_guess_takes_the_language_heard_clearly() {
        // A Polish talk, and street clips with faint voices Whisper took for Spanish and
        // Russian.
        let choice = LanguageChoice::pick(&[
            ("talk", heard("pl", 0.97)),
            ("harbour", heard("es", 0.21)),
            ("cafe", heard("ru", 0.11)),
        ]);
        assert_eq!(
            picked(&[("talk", "pl"), ("harbour", "pl"), ("cafe", "pl")]),
            choice
        );
    }

    #[test]
    fn two_languages_spoken_clearly_stay_apart() {
        let choice = LanguageChoice::pick(&[
            ("interview", heard("en", 0.92)),
            ("answer", heard("pl", 0.88)),
            ("more", heard("pl", 0.81)),
            ("street", heard("de", 0.3)),
        ]);
        // The street clip takes Polish, heard most surely over the run.
        assert_eq!(
            picked(&[
                ("interview", "en"),
                ("answer", "pl"),
                ("more", "pl"),
                ("street", "pl"),
            ]),
            choice
        );
    }

    #[test]
    fn with_nothing_sure_the_likeliest_language_goes_for_all() {
        let choice = LanguageChoice::pick(&[
            ("a", heard("pl", 0.4)),
            ("b", heard("pl", 0.3)),
            ("c", heard("es", 0.45)),
        ]);
        assert_eq!(picked(&[("a", "pl"), ("b", "pl"), ("c", "pl")]), choice);
        let none: [(&str, Detection); 0] = [];
        assert_eq!(HashMap::new(), LanguageChoice::pick(&none));
    }
}
