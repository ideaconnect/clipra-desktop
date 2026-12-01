//! Offline caption translation (mobile #47, ADR 0005, mobile ADR 0007): Marian NMT, the
//! browsermt fork, with Mozilla's Firefox Translations models, on the CPU (ADR 0005 records the
//! exception: no vendor-neutral GPU runtime runs these models). Nothing leaves the machine.
//!
//! - [`Marian`]: one translation direction, through our own FFI (`translate/ffi.rs`, over
//!   `native/marian/clipra_marian.cpp`), ported from the mobile `ml:translate`.
//! - [`CaptionTranslator`]: the routes between languages, through English when a pair has no
//!   model of its own, ported from the mobile `CaptionTranslator`.
//! - [`LineTranslator`]: what a direction does, so the routes can be tested, and another runtime
//!   could stand in for Marian, without the models.
//!
//! A build with `CLIPRA_NO_MARIAN=1` has no Marian: [`Marian::open`] then fails with
//! [`TranslateError::NotAvailable`], and everything else here still works.

use std::path::Path;

use clipra_model::CaptionSentences;
use clipra_model::kotlin::utf16_len;

use crate::catalog::{AiModel, ModelCatalog};
use crate::store::ModelStore;

#[cfg(clipra_marian)]
#[path = "translate/ffi.rs"]
mod imp;
#[cfg(not(clipra_marian))]
#[path = "translate/stub.rs"]
mod imp;

/// Mozilla trains to and from English, so a pair without English goes through it.
pub const ENGLISH: &str = "en";

#[derive(Debug, thiserror::Error)]
pub enum TranslateError {
    /// This build has no Marian (`CLIPRA_NO_MARIAN=1`).
    #[error("Marian is not part of this build")]
    NotAvailable,
    #[error("No translation from {0} to {1}")]
    NoRoute(String, String),
    #[error("{0} is not installed")]
    NotInstalled(String),
    /// Marian refused the model or the text, with its reason.
    #[error("Marian: {0}")]
    Marian(String),
    #[error("{got} lines back for {sent}")]
    Lines { got: usize, sent: usize },
    #[error("Translation cancelled")]
    Cancelled,
}

/// Opens the direction of a model of a route.
pub type OpenDirection<'a> =
    dyn FnMut(&AiModel) -> Result<Box<dyn LineTranslator>, TranslateError> + 'a;

/// Translates lines of text in one direction: one sentence or caption per line, the result a
/// line for each.
pub trait LineTranslator {
    fn translate(&mut self, lines: &[String]) -> Result<Vec<String>, TranslateError>;
}

/// One translation direction on Marian (mobile `Marian`): a Firefox Translations model, its
/// SentencePiece vocabulary and its lexical shortlist, run on the CPU. Translate from one thread
/// at a time.
pub struct Marian {
    handle: imp::Handle,
}

impl Marian {
    /// Whether this build has Marian.
    pub fn is_available() -> bool {
        imp::AVAILABLE
    }

    /// Loads a direction on `threads` CPU threads; slow (a second or more), so call it off the
    /// UI thread.
    pub fn open(
        model: &Path,
        vocab: &Path,
        shortlist: &Path,
        threads: usize,
    ) -> Result<Marian, TranslateError> {
        Ok(Marian {
            handle: imp::Handle::open(model, vocab, shortlist, threads.max(1))?,
        })
    }
}

impl LineTranslator for Marian {
    /// Translates `lines` in one batch. Line breaks inside a line become spaces.
    fn translate(&mut self, lines: &[String]) -> Result<Vec<String>, TranslateError> {
        if lines.is_empty() {
            return Ok(Vec::new());
        }
        let input = join_lines(lines);
        let output = self.handle.translate(&input)?;
        split_lines(&output, lines.len())
    }
}

/// `lines` as Marian reads them: one per line, each on one line and trimmed.
fn join_lines(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| l.replace(['\n', '\r'], " ").trim().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Marian's output as `sent` lines.
fn split_lines(output: &str, sent: usize) -> Result<Vec<String>, TranslateError> {
    let lines: Vec<String> = output.split('\n').map(str::to_owned).collect();
    if lines.len() != sent {
        return Err(TranslateError::Lines {
            got: lines.len(),
            sent,
        });
    }
    Ok(lines)
}

/// The routes between caption languages over the catalog's translation directions, and the
/// translation itself with the models in `store` (mobile `CaptionTranslator`).
pub struct CaptionTranslator<'a> {
    store: &'a ModelStore,
}

impl<'a> CaptionTranslator<'a> {
    pub fn new(store: &'a ModelStore) -> Self {
        Self { store }
    }

    /// Every language some model translates from or into, by ISO 639-1 code.
    pub fn languages() -> Vec<String> {
        let mut languages: Vec<String> = Vec::new();
        for model in ModelCatalog::get().translations() {
            for language in model.name.split('-') {
                if !languages.iter().any(|l| l == language) {
                    languages.push(language.to_owned());
                }
            }
        }
        languages
    }

    /// The models that take `from` to `to`, in order; `None` when no route exists.
    pub fn route(from: &str, to: &str) -> Option<Vec<&'static AiModel>> {
        if from == to {
            return None;
        }
        let catalog = ModelCatalog::get();
        if let Some(model) = catalog.translation(from, to) {
            return Some(vec![model]);
        }
        let to_english = catalog.translation(from, ENGLISH)?;
        let from_english = catalog.translation(ENGLISH, to)?;
        Some(vec![to_english, from_english])
    }

    /// The languages `from` can be translated into.
    pub fn targets(from: &str) -> Vec<String> {
        Self::languages()
            .into_iter()
            .filter(|to| Self::route(from, to).is_some())
            .collect()
    }

    /// Whether every model of the route from `from` to `to` is installed.
    pub fn is_ready(&self, from: &str, to: &str) -> bool {
        Self::route(from, to).is_some_and(|route| route.iter().all(|m| self.store.is_installed(m)))
    }

    /// The bytes the route from `from` to `to` still has to download.
    pub fn missing_bytes(&self, from: &str, to: &str) -> u64 {
        Self::route(from, to)
            .unwrap_or_default()
            .iter()
            .filter(|m| !self.store.is_installed(m))
            .map(|m| m.download_bytes())
            .sum()
    }

    /// Translates `lines` from `from` to `to` with Marian, one line per caption, keeping their
    /// order. The models must be installed ([`Self::is_ready`]); `cancelled` is asked between
    /// the steps of a route. Slow: call it off the UI thread.
    pub fn translate(
        &self,
        lines: &[String],
        from: &str,
        to: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<String>, TranslateError> {
        let store = self.store;
        Self::translate_with(lines, from, to, cancelled, &mut |model| {
            let file = |name: &str| {
                store
                    .file(model, name)
                    .ok_or_else(|| TranslateError::NotInstalled(model.id.clone()))
            };
            let names: Vec<&str> = model.files().map(|f| f.installed_name()).collect();
            let [weights, vocab, shortlist] = names.as_slice() else {
                return Err(TranslateError::NotInstalled(model.id.clone()));
            };
            let marian = Marian::open(&file(weights)?, &file(vocab)?, &file(shortlist)?, 1)?;
            Ok(Box::new(marian) as Box<dyn LineTranslator>)
        })
    }

    /// Translates `lines` from `from` to `to` with the directions `open` gives for each model of
    /// the route, in turn.
    pub fn translate_with(
        lines: &[String],
        from: &str,
        to: &str,
        cancelled: &dyn Fn() -> bool,
        open: &mut OpenDirection<'_>,
    ) -> Result<Vec<String>, TranslateError> {
        let route = Self::route(from, to)
            .ok_or_else(|| TranslateError::NoRoute(from.to_owned(), to.to_owned()))?;
        let mut text = lines.to_vec();
        for model in route {
            if cancelled() {
                return Err(TranslateError::Cancelled);
            }
            let mut direction = open(model)?;
            text = direction.translate(&text)?;
        }
        Ok(text)
    }

    /// Translates captions `texts` (mobile #47): they go to Marian as whole sentences
    /// (`CaptionSentences`) and each translated sentence is shared back over its captions, one
    /// piece per caption, in their order. As [`Self::translate`]: the models must be installed.
    pub fn translate_captions(
        &self,
        texts: &[String],
        from: &str,
        to: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<String>, TranslateError> {
        let (lines, lengths) = sentences(texts);
        self.translate(&lines, from, to, cancelled)
            .map(|lines| shared(&lines, &lengths))
    }
}

/// The captions `texts` as whole sentences (mobile `CaptionSentences`): the sentences to
/// translate, and how to share each translation back over its captions.
fn sentences(texts: &[String]) -> (Vec<String>, Vec<Vec<i32>>) {
    let groups = CaptionSentences::group(texts);
    let lines = groups
        .iter()
        .map(|run| {
            run.clone()
                .map(|i| texts[i].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let lengths = groups
        .iter()
        .map(|run| run.clone().map(|i| utf16_len(&texts[i]) as i32).collect())
        .collect();
    (lines, lengths)
}

/// The translated `lines` shared back over the captions, one piece per caption.
fn shared(lines: &[String], lengths: &[Vec<i32>]) -> Vec<String> {
    lines
        .iter()
        .zip(lengths)
        .flat_map(|(line, lengths)| CaptionSentences::split(line, lengths))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_go_as_sentences_and_come_back_per_caption() {
        let texts: Vec<String> = [
            "We finally made it",
            "to Lisbon.",
            "The light here is unreal",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (lines, lengths) = sentences(&texts);
        assert_eq!(
            vec!["We finally made it to Lisbon.", "The light here is unreal"],
            lines
        );
        assert_eq!(vec![vec![18, 10], vec![24]], lengths);
        let back = shared(
            &[
                "W końcu dotarliśmy do Lizbony.".to_string(),
                "Światło tutaj jest nierealne".to_string(),
            ],
            &lengths,
        );
        assert_eq!(3, back.len());
        assert_eq!("Światło tutaj jest nierealne", back[2]);
        assert_eq!(
            "W końcu dotarliśmy do Lizbony.",
            format!("{} {}", back[0], back[1])
        );
    }

    /// Tags each line with the model that translated it.
    struct Tagging(String);

    impl LineTranslator for Tagging {
        fn translate(&mut self, lines: &[String]) -> Result<Vec<String>, TranslateError> {
            Ok(lines.iter().map(|l| format!("{l} [{}]", self.0)).collect())
        }
    }

    fn tagging(model: &AiModel) -> Result<Box<dyn LineTranslator>, TranslateError> {
        Ok(Box::new(Tagging(model.name.clone())))
    }

    #[test]
    fn languages_come_from_the_catalog() {
        assert_eq!(vec!["en", "pl", "de"], CaptionTranslator::languages());
    }

    #[test]
    fn a_pair_without_english_goes_through_it() {
        let direct = CaptionTranslator::route("en", "pl").unwrap();
        assert_eq!(
            vec!["en-pl"],
            direct.iter().map(|m| &m.name).collect::<Vec<_>>()
        );
        let pivot = CaptionTranslator::route("pl", "de").unwrap();
        assert_eq!(
            vec!["pl-en", "en-de"],
            pivot.iter().map(|m| &m.name).collect::<Vec<_>>()
        );
        assert!(CaptionTranslator::route("pl", "pl").is_none());
        assert!(CaptionTranslator::route("pl", "fr").is_none());
        assert_eq!(vec!["en", "de"], CaptionTranslator::targets("pl"));
        assert_eq!(vec!["pl", "de"], CaptionTranslator::targets("en"));
        assert!(CaptionTranslator::targets("fr").is_empty());
    }

    #[test]
    fn each_model_of_the_route_translates_in_turn() {
        let lines = vec!["Cześć".to_owned(), "wam".to_owned()];
        let out =
            CaptionTranslator::translate_with(&lines, "pl", "de", &|| false, &mut tagging).unwrap();
        assert_eq!(vec!["Cześć [pl-en] [en-de]", "wam [pl-en] [en-de]"], out);
        let none = CaptionTranslator::translate_with(&lines, "pl", "fr", &|| false, &mut tagging);
        assert!(matches!(none, Err(TranslateError::NoRoute(_, _))));
        let stopped = CaptionTranslator::translate_with(&lines, "pl", "de", &|| true, &mut tagging);
        assert!(matches!(stopped, Err(TranslateError::Cancelled)));
    }

    #[test]
    fn nothing_installed_is_not_ready() {
        let dir = std::env::temp_dir().join(format!("clipra-translate-{}", std::process::id()));
        let store = ModelStore::new(&dir);
        let translator = CaptionTranslator::new(&store);
        assert!(!translator.is_ready("en", "pl"));
        let catalog = ModelCatalog::get();
        assert_eq!(
            catalog.translate_pl_en.download_bytes() + catalog.translate_en_de.download_bytes(),
            translator.missing_bytes("pl", "de")
        );
    }

    #[test]
    fn lines_go_to_marian_one_per_line() {
        let lines = vec!["One\nline".to_owned(), "  two ".to_owned()];
        assert_eq!("One line\ntwo", join_lines(&lines));
        assert_eq!(vec!["a", "b"], split_lines("a\nb", 2).unwrap());
        assert!(matches!(
            split_lines("a", 2),
            Err(TranslateError::Lines { got: 1, sent: 2 })
        ));
    }

    #[test]
    fn a_build_without_marian_says_so() {
        if Marian::is_available() {
            return;
        }
        let missing = Path::new("missing");
        assert!(matches!(
            Marian::open(missing, missing, missing, 1),
            Err(TranslateError::NotAvailable)
        ));
    }
}
