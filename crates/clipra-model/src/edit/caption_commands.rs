//! Caption commands (#45, #46). Ported from the mobile `edit/CaptionCommands.kt`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::caption_text::CaptionText;
use crate::captions::{CaptionPosition, CaptionSegments, CaptionSpec, CaptionStyle};
use crate::clip::{Clip, ClipType};
use crate::edit::caption_translation::ShowCaptionLanguage;
use crate::edit::clip_commands::{IN_SYNC_US, MIN_CLIP_US, SetTranscripts};
use crate::edit::edit_command::{EditCommand, EditRejected, NewId, Reason, rejected};
use crate::kotlin::coerce_in;
use crate::project::{
    CaptionOptions, Layer, LinkGroup, Project, Transcript, Word, WordKind, shared,
};
use crate::srt::Cue;

/// Turns the transcripts of `source_clip_ids` into caption clips (#45), one undo step:
/// - words go from the source's media time to the timeline, leaving out what the source clip
///   doesn't play, Whisper's notes on sounds (`[MUZYKA]`), and fillers when the project's
///   caption options say so;
/// - they are split into captions of about two lines, each on screen long enough to be read;
/// - the captions go on a new layer at the top (or the top layer when it already holds only
///   captions and the options say not to add one), each linked to its source clip so it moves,
///   cuts and goes with it.
///
/// Captions made earlier from the same sources are replaced, with their translations (#181):
/// the new ones take the captions' look and the layer the old ones were on, layers the old ones
/// leave empty go, and the captions as heard are shown.
#[derive(Clone, Debug)]
pub struct CreateCaptions {
    pub source_clip_ids: Vec<String>,
    pub style: CaptionStyle,
    pub new_id: NewId,
}

impl Project {
    /// The captions made from `source_clip_ids` (#181, #414): the linked partners of each
    /// source that are captions, translations included. What [`CreateCaptions`] replaces, and
    /// what Auto captions warns about before a layer they are on is locked (mobile's
    /// `captionsMadeFrom`, ideaconnect/clipra#414).
    pub fn captions_made_from(&self, source_clip_ids: &[String]) -> HashSet<String> {
        source_clip_ids
            .iter()
            .flat_map(|id| self.linked_partners(id))
            .filter(|id| {
                self.find_clip(id)
                    .is_some_and(|(_, c)| c.r#type == ClipType::Caption)
            })
            .collect()
    }
}

impl CreateCaptions {
    pub fn new<S: Into<String>>(source_clip_ids: impl IntoIterator<Item = S>) -> Self {
        Self {
            source_clip_ids: source_clip_ids.into_iter().map(Into::into).collect(),
            style: CaptionStyle::BoldPop,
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

    /// `word` on the timeline, or `None` when `source` doesn't play it.
    fn timeline_word(source: &Clip, word: &Word) -> Option<Word> {
        // At the clip's speed (#22); a reversed clip plays the word end first.
        let a = source.timeline_at(word.start_us)?;
        let b = source.timeline_at(word.end_us)?;
        let start = a.min(b);
        let end = a.max(b);
        if end <= source.start_us || start >= source.end_us() {
            return None;
        }
        Some(Word {
            start_us: start.max(source.start_us),
            end_us: end.min(source.end_us()),
            ..word.clone()
        })
    }

    fn caption_clip(
        &self,
        segment: &[Word],
        end_us: i64,
        highlight: bool,
        look: Option<&CaptionSpec>,
    ) -> Clip {
        let start = segment[0].start_us;
        let base = look.cloned().unwrap_or_else(|| CaptionSpec {
            style: self.style,
            ..CaptionSpec::new(Vec::new())
        });
        Clip {
            caption: Some(CaptionSpec {
                words: segment
                    .iter()
                    .map(|w| Word {
                        start_us: w.start_us - start,
                        end_us: w.end_us - start,
                        ..w.clone()
                    })
                    .collect(),
                highlight,
                language: String::new(),
                ..base
            }),
            ..Clip::new(
                self.new_id.next(),
                ClipType::Caption,
                start,
                (end_us - start).max(1),
            )
        }
    }
}

impl EditCommand for CreateCaptions {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let options = project.caption_options;
        let size = project.format.output_size();
        let max_chars = CaptionSegments::max_chars(size.width, size.height);
        let old = project.captions_made_from(&self.source_clip_ids);
        // Every caption shares one look (SetCaptionLook), so new ones take it.
        let look = project
            .original_captions()
            .first()
            .and_then(|c| c.caption.clone());
        let old_layers: HashSet<String> = project
            .layers
            .iter()
            .filter(|l| l.clips.iter().any(|c| old.contains(&c.id)))
            .map(|l| l.id.clone())
            .collect();
        let home_id = project
            .layers
            .iter()
            .find(|l| {
                l.clips.iter().any(|c| {
                    old.contains(&c.id) && c.caption.as_ref().is_none_or(|s| s.language.is_empty())
                })
            })
            .map(|l| l.id.clone());
        let mut edited = if old.is_empty() {
            project.clone()
        } else {
            project.clone().remove_clips(&old)?
        };
        let mut captions: Vec<(String, Vec<Clip>)> = Vec::new();
        for source_id in &self.source_clip_ids {
            let Some((_, source)) = edited.find_clip(source_id) else {
                continue;
            };
            let Some(transcript) = edited.transcripts.iter().find(|t| t.clip_id == *source_id)
            else {
                continue;
            };
            let mut words: Vec<Word> = CaptionSegments::without_sound_tags(&transcript.words)
                .iter()
                .filter(|w| !(options.remove_fillers && w.kind == WordKind::Filler))
                .filter_map(|w| Self::timeline_word(source, w))
                .collect();
            // A reversed clip says them last first (#148).
            words.sort_by_key(|w| w.start_us);
            let segments = CaptionSegments::readable(
                &CaptionSegments::split(&words, max_chars),
                max_chars,
                source.end_us(),
            );
            let ends = CaptionSegments::shown_until(&segments, source.end_us());
            let clips = segments
                .iter()
                .enumerate()
                .map(|(i, segment)| {
                    self.caption_clip(segment, ends[i], options.highlight_words, look.as_ref())
                })
                .collect();
            captions.push((source_id.clone(), clips));
        }
        let mut all: Vec<Arc<Clip>> = captions
            .iter()
            .flat_map(|(_, c)| c.iter().cloned().map(Arc::new))
            .collect();
        all.sort_by_key(|c| c.start_us);
        if !all.is_empty() {
            let free = |layer: &Layer| {
                !layer.locked
                    && !all
                        .iter()
                        .any(|c| layer.clips.iter().any(|it| it.overlaps(c)))
            };
            // The old captions' layer takes the new ones, whatever else is on it.
            let home = edited
                .layers
                .iter()
                .find(|l| Some(&l.id) == home_id.as_ref())
                .filter(|l| free(l));
            let top = edited.layers.last().filter(|layer| {
                !options.new_layer
                    && free(layer)
                    && layer.clips.iter().all(|c| c.r#type == ClipType::Caption)
            });
            let target = home.or(top).map(|l| l.id.clone());
            edited = match target {
                Some(target) => edited.update_layer(&target, |mut layer| {
                    layer.clips.extend(all.iter().cloned());
                    layer.clips.sort_by_key(|c| c.start_us);
                    layer
                }),
                None => {
                    let layer = Layer {
                        clips: all.clone(),
                        ..Layer::new(self.new_id.next())
                    };
                    edited.layers.push(layer);
                    edited
                }
            };
        }
        let links: Vec<LinkGroup> = captions
            .iter()
            .filter(|(_, clips)| !clips.is_empty())
            .map(|(source_id, clips)| LinkGroup {
                id: self.new_id.next(),
                clip_ids: std::iter::once(source_id.clone())
                    .chain(clips.iter().map(|c| c.id.clone()))
                    .collect(),
            })
            .collect();
        edited
            .layers
            .retain(|l| !(old_layers.contains(&l.id) && l.clips.is_empty()));
        edited.links.extend(links.into_iter().map(Arc::new));
        if old.is_empty() {
            Ok(edited)
        } else {
            ShowCaptionLanguage::new("").apply(&edited)
        }
    }
}

/// Auto captions' answer (#387): what was heard in `clip_ids` of `started` (the project when the
/// run began), stored and made into captions ([`SetTranscripts`], [`CreateCaptions`]) only for the
/// clips of the project as it is now that it still fits ([`Self::fitting`]). A clip it doesn't fit
/// keeps the transcript and the captions it has. With no clip left the edit is refused
/// ([`Reason::ClipNotFound`]). The check and the edit are one command, so they see the same project.
#[derive(Clone, Debug)]
pub struct CaptionsIfTheyFit {
    pub started: Arc<Project>,
    pub clip_ids: Vec<String>,
    pub transcripts: Vec<Transcript>,
    pub options: CaptionOptions,
    pub new_id: NewId,
}

impl CaptionsIfTheyFit {
    pub fn new(
        started: Arc<Project>,
        clip_ids: Vec<String>,
        transcripts: Vec<Transcript>,
        options: CaptionOptions,
    ) -> Self {
        Self {
            started,
            clip_ids,
            transcripts,
            options,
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

    /// The clips of `now` that the words fit, each with the clip of the run they were heard in:
    /// that clip itself while it plays the same media (words are timed on the media, so a trim or
    /// a new speed keeps them), and the parts split off it since, and copies of them.
    pub fn fitting(&self, now: &Project) -> Vec<(String, String)> {
        let mut fitting: Vec<(String, String)> = Vec::new();
        for id in &self.clip_ids {
            let Some((_, heard)) = self.started.find_clip(id) else {
                continue;
            };
            for clip in now.layers.iter().flat_map(|l| &l.clips) {
                let fits = if clip.id == *id {
                    media_of(clip) == media_of(heard)
                } else {
                    // The cheap test first: most clips of a captioned project are captions.
                    Self::is_part(clip, heard)
                        && self.started.find_clip(&clip.id).is_none()
                        && !fitting.iter().any(|(it, _)| *it == clip.id)
                };
                if fits {
                    fitting.push((clip.id.clone(), id.clone()));
                }
            }
        }
        fitting
    }

    /// Whether `clip` plays a part of what `heard` played, as a clip of the same type. A detached
    /// sound is of another type: its words stay with the video. A still plays no stretch.
    fn is_part(clip: &Clip, heard: &Clip) -> bool {
        let (Some(part), Some(whole)) = (&clip.source, &heard.source) else {
            return false;
        };
        clip.r#type == heard.r#type
            && part.media_id == whole.media_id
            && part.in_point_us < part.out_point_us
            && whole.in_point_us <= part.in_point_us
            && part.out_point_us <= whole.out_point_us
    }
}

fn media_of(clip: &Clip) -> Option<&str> {
    clip.source.as_ref().map(|s| s.media_id.as_str())
}

impl EditCommand for CaptionsIfTheyFit {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let fitting = self.fitting(project);
        if fitting.is_empty() {
            return Err(EditRejected::with_message(
                Reason::ClipNotFound,
                "every clip that was heard is gone or plays other media now",
            ));
        }
        let transcripts = fitting
            .iter()
            .filter_map(|(clip_id, heard)| {
                let transcript = self.transcripts.iter().find(|t| t.clip_id == *heard)?;
                Some(Transcript {
                    clip_id: clip_id.clone(),
                    ..transcript.clone()
                })
            })
            .collect();
        let edited = SetTranscripts::new(transcripts, self.options).apply(project)?;
        CreateCaptions {
            new_id: self.new_id.clone(),
            ..CreateCaptions::new(fitting.into_iter().map(|(clip_id, _)| clip_id))
        }
        .apply(&edited)
    }
}

/// When the clips say the words of their transcripts, which tells whose a caption is (#296):
/// [`CreateCaptions`] makes none without a transcript, and every word of a caption is one of it.
pub(crate) struct SpokenWords<'a> {
    /// The start of every word on the timeline, the earliest first, with the id of its clip.
    starts: Vec<(i64, &'a str)>,
}

impl<'a> SpokenWords<'a> {
    /// The words of all transcripts of `project`, whose clips are `by_id`.
    pub(crate) fn new(project: &Project, by_id: &HashMap<&'a str, &'a Clip>) -> Self {
        let mut starts: Vec<(i64, &str)> = Vec::new();
        for transcript in &project.transcripts {
            let Some(clip) = by_id.get(transcript.clip_id.as_str()) else {
                continue;
            };
            let words = transcript.words.iter();
            let played = words.filter_map(|w| CreateCaptions::timeline_word(clip, w));
            starts.extend(played.map(|w| (w.start_us, clip.id.as_str())));
        }
        starts.sort_unstable();
        Self { starts }
    }

    /// The clip of `clips` that says `caption`: one of its words starts where the first word of the
    /// caption does, give or take the roundings of a few speed changes ([`IN_SYNC_US`]). Where none
    /// has that word, as when the clip was trimmed after its captions were made, the next one tells.
    pub(crate) fn speaker<'c>(&self, caption: &Clip, clips: &[&'c Clip]) -> Option<&'c Clip> {
        let words = caption.caption.iter().flat_map(|c| &c.words);
        let mut starts = words.map(|w| caption.start_us + w.start_us);
        starts.find_map(|at_us| {
            let near = self.starting_at(at_us);
            let says = |c: &&&Clip| near.iter().any(|(_, id)| *id == c.id);
            clips.iter().find(says).copied()
        })
    }

    /// The words that start at `at_us`, to [`IN_SYNC_US`].
    fn starting_at(&self, at_us: i64) -> &[(i64, &'a str)] {
        let before = |by_us: i64| self.starts.partition_point(|(us, _)| *us < at_us + by_us);
        &self.starts[before(-IN_SYNC_US)..before(IN_SYNC_US + 1)]
    }
}

/// Restyles every caption clip (#45, CaptionsEdit): any of `style`, `position`, `scale`
/// (0.5 to 2), `highlight` and `max_two_lines` that is set. One undo step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetCaptionLook {
    pub style: Option<CaptionStyle>,
    pub position: Option<CaptionPosition>,
    pub scale: Option<f32>,
    pub highlight: Option<bool>,
    pub max_two_lines: Option<bool>,
}

impl SetCaptionLook {
    pub const MIN_SCALE: f32 = 0.5;
    pub const MAX_SCALE: f32 = 2.0;
}

impl EditCommand for SetCaptionLook {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        for layer in edited.layers.iter_mut().filter(|l| !l.locked) {
            for clip in layer.clips.iter_mut().filter(|c| c.caption.is_some()) {
                let Some(caption) = Arc::make_mut(clip).caption.as_mut() else {
                    continue;
                };
                caption.style = self.style.unwrap_or(caption.style);
                caption.position = self.position.unwrap_or(caption.position);
                caption.scale = coerce_in(
                    self.scale.unwrap_or(caption.scale),
                    Self::MIN_SCALE,
                    Self::MAX_SCALE,
                );
                caption.highlight = self.highlight.unwrap_or(caption.highlight);
                caption.max_two_lines = self.max_two_lines.unwrap_or(caption.max_two_lines);
            }
        }
        Ok(edited)
    }
}

/// Retypes the word at `index` of caption `clip_id` (#46); a caption left with no words goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditCaptionWord {
    pub clip_id: String,
    pub index: i32,
    pub text: String,
}

impl EditCaptionWord {
    pub fn new(clip_id: impl Into<String>, index: i32, text: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
            index,
            text: text.into(),
        }
    }
}

impl EditCommand for EditCaptionWord {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let Some(caption) = &clip.caption else {
            return rejected(Reason::OutOfRange);
        };
        if self.index < 0 || self.index as usize >= caption.words.len() {
            return rejected(Reason::OutOfRange);
        }
        let words = CaptionText::retype(&caption.words, self.index as usize, &self.text);
        if words.is_empty() {
            return project
                .clone()
                .remove_clips(&HashSet::from([self.clip_id.clone()]));
        }
        Ok(project.clone().replace_clip(&Clip {
            caption: Some(CaptionSpec {
                words,
                ..caption.clone()
            }),
            ..clip.clone()
        }))
    }
}

/// Splits caption `clip_id` where the word at `index` starts (#46): the second caption starts
/// with that word, and stays linked to the same source. Both keep every keyframe, so each goes on
/// with the animation (#338).
#[derive(Clone, Debug)]
pub struct SplitCaption {
    pub clip_id: String,
    pub index: i32,
    pub new_id: NewId,
}

impl SplitCaption {
    pub fn new(clip_id: impl Into<String>, index: i32) -> Self {
        Self {
            clip_id: clip_id.into(),
            index,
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

impl EditCommand for SplitCaption {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let Some(caption) = &clip.caption else {
            return rejected(Reason::OutOfRange);
        };
        let words = &caption.words;
        if self.index < 1 || self.index as usize >= words.len() {
            return rejected(Reason::OutOfRange);
        }
        let index = self.index as usize;
        let cut = words[index].start_us;
        if cut < MIN_CLIP_US || clip.duration_us - cut < MIN_CLIP_US {
            return rejected(Reason::OutOfRange);
        }
        let left = Clip {
            duration_us: cut,
            caption: Some(CaptionSpec {
                words: words[..index]
                    .iter()
                    .map(|w| Word {
                        end_us: w.end_us.min(cut),
                        ..w.clone()
                    })
                    .collect(),
                ..caption.clone()
            }),
            ..clip.clone()
        };
        let right = Clip {
            id: self.new_id.next(),
            start_us: clip.start_us + cut,
            duration_us: clip.duration_us - cut,
            caption: Some(CaptionSpec {
                words: words[index..]
                    .iter()
                    .map(|w| Word {
                        start_us: w.start_us - cut,
                        end_us: w.end_us - cut,
                        ..w.clone()
                    })
                    .collect(),
                ..caption.clone()
            }),
            ..clip.clone()
        }
        .with_keyframes_shifted(-cut);
        let mut edited = project
            .clone()
            .replace_clip(&left)
            .with_clip_on(&layer.id, &right)?;
        for group in &mut edited.links {
            if group.clip_ids.contains(&self.clip_id) {
                Arc::make_mut(group).clip_ids.push(right.id.clone());
            }
        }
        Ok(edited)
    }
}

/// Joins caption `clip_id` with the next caption on its layer (#46), keeping every word's time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeCaptions {
    pub clip_id: String,
}

impl MergeCaptions {
    pub fn new(clip_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
        }
    }
}

impl EditCommand for MergeCaptions {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let Some(caption) = &clip.caption else {
            return rejected(Reason::OutOfRange);
        };
        let next = layer
            .clips
            .iter()
            .filter(|c| c.start_us >= clip.end_us())
            .min_by_key(|c| c.start_us);
        let Some((next, next_caption)) = next.and_then(|n| n.caption.as_ref().map(|c| (n, c)))
        else {
            return rejected(Reason::OutOfRange);
        };
        let offset = next.start_us - clip.start_us;
        let mut words = caption.words.clone();
        words.extend(next_caption.words.iter().map(|w| Word {
            start_us: w.start_us + offset,
            end_us: w.end_us + offset,
            ..w.clone()
        }));
        let merged = Clip {
            duration_us: next.end_us() - clip.start_us,
            caption: Some(CaptionSpec {
                words,
                ..caption.clone()
            }),
            ..clip.clone()
        };
        Ok(project
            .clone()
            .remove_clips(&HashSet::from([next.id.clone()]))?
            .replace_clip(&merged))
    }
}

/// Replaces `find` with `replacement` in every caption (#46), ignoring case; a match may run
/// over several words. Captions left with no words go. One undo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceInCaptions {
    pub find: String,
    pub replacement: String,
}

impl ReplaceInCaptions {
    pub fn new(find: impl Into<String>, replacement: impl Into<String>) -> Self {
        Self {
            find: find.into(),
            replacement: replacement.into(),
        }
    }
}

impl EditCommand for ReplaceInCaptions {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        let mut emptied = HashSet::new();
        for layer in &project.layers {
            for clip in &layer.clips {
                let Some(caption) = &clip.caption else {
                    continue;
                };
                let Some(words) =
                    CaptionText::replace(&caption.words, &self.find, &self.replacement)
                else {
                    continue;
                };
                layer.require_unlocked()?;
                if words.is_empty() {
                    emptied.insert(clip.id.clone());
                } else {
                    edited = edited.replace_clip(&Clip {
                        caption: Some(CaptionSpec {
                            words,
                            ..caption.clone()
                        }),
                        ..Clip::clone(clip)
                    });
                }
            }
        }
        if emptied.is_empty() {
            Ok(edited)
        } else {
            edited.remove_clips(&emptied)
        }
    }
}

/// Puts the captions of an .srt file in place of the project's captions (#46), one undo step:
/// on the layer that held them when it is free, or on a new layer at the top. They take the look
/// the captions had, and each cue's words share its time by length. Overlapping cues end where
/// the next begins.
#[derive(Clone, Debug)]
pub struct ImportCaptions {
    pub cues: Vec<Cue>,
    pub new_id: NewId,
}

impl ImportCaptions {
    pub fn new(cues: Vec<Cue>) -> Self {
        Self {
            cues,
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

impl EditCommand for ImportCaptions {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let existing: Vec<(&Layer, &Clip)> = project
            .layers
            .iter()
            .flat_map(|l| {
                l.clips
                    .iter()
                    .filter(|c| c.r#type == ClipType::Caption)
                    .map(move |c| (l, &**c))
            })
            .collect();
        let look = existing
            .iter()
            .find_map(|(_, c)| c.caption.clone())
            .unwrap_or_else(|| CaptionSpec::new(Vec::new()));
        let mut sorted: Vec<&Cue> = self.cues.iter().collect();
        sorted.sort_by_key(|c| c.start_us);
        let clips: Vec<Clip> = sorted
            .iter()
            .enumerate()
            .filter_map(|(i, cue)| {
                let end = cue
                    .end_us
                    .min(sorted.get(i + 1).map_or(i64::MAX, |n| n.start_us));
                let duration = end - cue.start_us;
                if cue.start_us < 0 || duration < MIN_CLIP_US {
                    return None;
                }
                let words = CaptionText::words(&cue.text, 0, duration);
                if words.is_empty() {
                    return None;
                }
                Some(Clip {
                    caption: Some(CaptionSpec {
                        words,
                        ..look.clone()
                    }),
                    ..Clip::new(
                        self.new_id.next(),
                        ClipType::Caption,
                        cue.start_us,
                        duration,
                    )
                })
            })
            .collect();
        if clips.is_empty() {
            return rejected(Reason::OutOfRange);
        }
        let gone: HashSet<String> = existing.iter().map(|(_, c)| c.id.clone()).collect();
        let mut edited = project.clone().remove_clips(&gone)?;
        let home_id = existing.first().map(|(l, _)| l.id.clone());
        let home = edited
            .layers
            .iter()
            .find(|l| Some(&l.id) == home_id.as_ref());
        let fits = home.is_some_and(|home| {
            !home.locked
                && !clips
                    .iter()
                    .any(|c| home.clips.iter().any(|it| it.overlaps(c)))
        });
        if fits {
            let home_id = home_id.expect("a home layer");
            Ok(edited.update_layer(&home_id, |mut layer| {
                layer.clips.extend(clips.iter().cloned().map(Arc::new));
                layer.clips.sort_by_key(|c| c.start_us);
                layer
            }))
        } else {
            edited.layers.push(Layer {
                clips: shared(clips),
                ..Layer::new(self.new_id.next())
            });
            Ok(edited)
        }
    }
}
