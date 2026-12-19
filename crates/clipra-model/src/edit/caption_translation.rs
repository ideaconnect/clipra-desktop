//! Captions in more languages (#47): a translation is a copy of the captions on its own layer,
//! in step with them; the language chips show one language's layers and hide the others'.
//!
//! Ported from the mobile `edit/CaptionTranslation.kt`.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::caption_text::CaptionText;
use crate::captions::CaptionSpec;
use crate::clip::{Clip, ClipType};
use crate::edit::edit_command::{EditCommand, EditRejected, NewId, Reason, rejected};
use crate::kotlin::{is_kotlin_whitespace, kotlin_trim, kotlin_trim_end, utf16_len};
use crate::project::{Layer, Project};

impl Project {
    /// The captions as heard (not translations), in time order.
    pub fn original_captions(&self) -> Vec<&Clip> {
        let mut captions: Vec<&Clip> = self
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| {
                c.r#type == ClipType::Caption
                    && c.caption.as_ref().is_none_or(|s| s.language.is_empty())
            })
            .collect();
        captions.sort_by_key(|c| c.start_us);
        captions
    }

    /// The language the captions were heard in: their sources' transcripts' (the most common,
    /// when they differ), or `None` when no transcript says, as for captions imported from an
    /// .srt file.
    pub fn spoken_caption_language(&self) -> Option<String> {
        let languages: Vec<&str> = self
            .original_captions()
            .into_iter()
            .filter_map(|caption| {
                let sources = self.linked_partners(&caption.id);
                self.transcripts
                    .iter()
                    .find(|t| sources.contains(&t.clip_id))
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

    /// The translations' languages, in the order they were made; the captions as heard come
    /// first.
    pub fn translated_caption_languages(&self) -> Vec<String> {
        let mut languages: Vec<String> = Vec::new();
        for clip in self
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
        {
            if let Some(language) = clip.caption.as_ref().map(|c| &c.language)
                && !language.is_empty()
                && !languages.contains(language)
            {
                languages.push(language.clone());
            }
        }
        languages
    }

    /// The language shown: "" for the captions as heard, a translation's language, or `None`
    /// when no caption layer is visible.
    pub fn shown_caption_language(&self) -> Option<String> {
        self.layers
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
    pub fn captions_in(&self, language: &str) -> Vec<&Clip> {
        let mut captions: Vec<&Clip> = self
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| {
                c.r#type == ClipType::Caption
                    && c.caption.as_ref().map_or("", |s| s.language.as_str()) == language
            })
            .collect();
        captions.sort_by_key(|c| c.start_us);
        captions
    }
}

/// Adds the captions in `language` (#47), one undo step: a copy of each caption as heard with
/// its translation from `texts` (by caption id), timed like it and its words sharing that time
/// by length, on a new layer at the top, linked to the same source so it moves and gets cut
/// with it. An earlier translation into `language` is replaced, and the new one is shown.
///
/// Applying it with an empty `language` panics, as the mobile `require` throws.
#[derive(Clone, Debug)]
pub struct TranslateCaptions {
    pub language: String,
    pub texts: HashMap<String, String>,
    pub new_id: NewId,
}

impl TranslateCaptions {
    pub fn new(language: impl Into<String>, texts: HashMap<String, String>) -> Self {
        Self {
            language: language.into(),
            texts,
            new_id: NewId::random(),
        }
    }

    /// The command with its new ids from `new_id`.
    pub fn ids(self, new_id: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            new_id: NewId::from_fn(new_id),
            ..self
        }
    }
}

impl EditCommand for TranslateCaptions {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        assert!(
            !self.language.is_empty(),
            "A translation needs its language"
        );
        let old: HashSet<String> = project
            .captions_in(&self.language)
            .iter()
            .map(|c| c.id.clone())
            .collect();
        let old_layers: HashSet<&str> = project
            .layers
            .iter()
            .filter(|l| l.clips.iter().any(|c| old.contains(&c.id)))
            .map(|l| l.id.as_str())
            .collect();
        let mut edited = project.clone().remove_clips(&old)?;
        edited
            .layers
            .retain(|l| !(old_layers.contains(l.id.as_str()) && l.clips.is_empty()));
        let copies: Vec<(String, Clip)> = edited
            .original_captions()
            .into_iter()
            .filter_map(|caption| {
                let spec = caption.caption.as_ref()?;
                let text = self.texts.get(&caption.id).map_or("", |t| kotlin_trim(t));
                let words = CaptionText::words(text, 0, caption.duration_us);
                if words.is_empty() {
                    return None;
                }
                Some((
                    caption.id.clone(),
                    Clip {
                        id: self.new_id.next(),
                        caption: Some(CaptionSpec {
                            words,
                            language: self.language.clone(),
                            ..spec.clone()
                        }),
                        ..caption.clone()
                    },
                ))
            })
            .collect();
        if copies.is_empty() {
            return rejected(Reason::OutOfRange);
        }
        let copy_of: HashMap<&str, &str> = copies
            .iter()
            .map(|(original, copy)| (original.as_str(), copy.id.as_str()))
            .collect();
        for group in &mut edited.links {
            let added: Vec<String> = group
                .clip_ids
                .iter()
                .filter_map(|id| copy_of.get(id.as_str()).map(|c| c.to_string()))
                .collect();
            if !added.is_empty() {
                Arc::make_mut(group).clip_ids.extend(added);
            }
        }
        let layer = Layer {
            clips: copies
                .iter()
                .map(|(_, copy)| Arc::new(copy.clone()))
                .collect(),
            ..Layer::new(self.new_id.next())
        };
        edited.layers.push(layer);
        ShowCaptionLanguage::new(self.language.clone()).apply(&edited)
    }
}

/// Shows the captions in `language` ("" for the captions as heard) and hides the other
/// languages' caption layers (#47). Layers with anything besides captions stay as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowCaptionLanguage {
    pub language: String,
}

impl ShowCaptionLanguage {
    pub fn new(language: impl Into<String>) -> Self {
        Self {
            language: language.into(),
        }
    }
}

impl EditCommand for ShowCaptionLanguage {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        for layer in &mut edited.layers {
            let captions: Vec<&Clip> = layer
                .clips
                .iter()
                .filter(|c| c.r#type == ClipType::Caption)
                .map(Arc::as_ref)
                .collect();
            if captions.is_empty() || captions.len() != layer.clips.len() {
                continue;
            }
            let hidden = !captions
                .iter()
                .any(|c| c.caption.as_ref().map_or("", |s| s.language.as_str()) == self.language);
            layer.hidden = hidden;
        }
        Ok(edited)
    }
}

/// Captions go to the translator as whole sentences (#47). A caption often ends mid-sentence,
/// and a fragment translated alone reads wrong: "chociaż będziemy rozmawiać o" came back as
/// "Although we will talk about", capital and all. So consecutive captions are joined up to a
/// sentence's end ([`CaptionSentences::group`]), and each translated sentence is shared back over
/// its captions by their length ([`CaptionSentences::split`]).
pub struct CaptionSentences;

const ENDS: [char; 4] = ['.', '?', '!', '…'];

impl CaptionSentences {
    /// At most this many captions go into one piece, so a long run without full stops stays
    /// short.
    pub const MAX_CAPTIONS: usize = 6;

    /// Runs of consecutive caption indices, each ending where a sentence ends.
    pub fn group<S: AsRef<str>>(texts: &[S]) -> Vec<RangeInclusive<usize>> {
        let mut groups = Vec::new();
        let mut start = 0;
        for (i, text) in texts.iter().enumerate() {
            let trimmed =
                kotlin_trim_end(text.as_ref()).trim_end_matches(['"', '\'', ')', '”', '»']);
            let ends = trimmed.chars().last().is_some_and(|c| ENDS.contains(&c));
            if ends || i - start + 1 >= Self::MAX_CAPTIONS || i == texts.len() - 1 {
                groups.push(start..=i);
                start = i + 1;
            }
        }
        groups
    }

    /// `translation` split at word breaks into one piece per caption, each about as long, as a
    /// share of the whole, as the caption it replaces (`lengths`, in characters). Every piece
    /// gets a word while there are words enough.
    pub fn split(translation: &str, lengths: &[i32]) -> Vec<String> {
        let words: Vec<&str> = translation
            .split(' ')
            .filter(|w| !w.chars().all(is_kotlin_whitespace))
            .collect();
        if lengths.len() <= 1 {
            return vec![words.join(" ")];
        }
        if words.len() <= lengths.len() {
            return (0..lengths.len())
                .map(|i| words.get(i).map_or_else(String::new, |w| w.to_string()))
                .collect();
        }
        let length = |w: &str| utf16_len(w) as i32;
        let total = lengths.iter().sum::<i32>().max(1);
        let chars: i32 = words.iter().map(|w| length(w) + 1).sum();
        let mut pieces = Vec::new();
        let mut next = 0;
        let mut shared = 0;
        for i in 0..lengths.len() {
            let left = lengths.len() - i - 1;
            let last = if left == 0 {
                words.len()
            } else {
                shared += lengths[i];
                let goal = chars as f64 * shared as f64 / total as f64;
                let mut end = next;
                let mut used: i32 = words[..next].iter().map(|w| length(w) + 1).sum();
                // Take each word whose middle falls within the piece's share, leaving one for
                // each piece still to come.
                while end < words.len() - left
                    && (end == next || used as f64 + (length(words[end]) + 1) as f64 / 2.0 <= goal)
                {
                    used += length(words[end]) + 1;
                    end += 1;
                }
                end
            };
            pieces.push(words[next..last].join(" "));
            next = last;
        }
        pieces
    }
}
