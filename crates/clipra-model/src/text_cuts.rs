//! Edit by text (#48): what a transcript shows, as design/canvas/Transcript.dc.html has it, which
//! of its words and pauses are cut, and the stretches of the timeline that go.
//!
//! Ported from the mobile `TextCuts.kt`.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use crate::clip::Clip;
use crate::project::{Project, Transcript, Word, WordKind};

/// Edit by text (#48): what a transcript shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Word,
    Filler,
    Pause,
}

/// A word, a filler or a pause, from `start_us` to `end_us` on the timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub id: String,
    pub kind: TokenKind,
    pub text: String,
    pub start_us: i64,
    pub end_us: i64,
}

impl Token {
    pub fn duration_us(&self) -> i64 {
        self.end_us - self.start_us
    }
}

/// The tokens of one source clip, in time order.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptSource {
    pub clip: Clip,
    pub tokens: Vec<Token>,
    /// The words can't be cut: the clip's layer is locked, or its detached sound (or the video
    /// it came from) plays along on a locked one.
    pub locked: bool,
}

/// Which tokens are cut: fillers and pauses over `threshold_us` when their switches are on,
/// unless `restored`; anything else that was tapped (`cut`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutChoices {
    pub fillers: bool,
    pub pauses: bool,
    pub threshold_us: i64,
    pub restored: BTreeSet<String>,
    pub cut: BTreeSet<String>,
}

impl Default for CutChoices {
    fn default() -> Self {
        Self {
            fillers: true,
            pauses: true,
            threshold_us: Self::DEFAULT_THRESHOLD_US,
            restored: BTreeSet::new(),
            cut: BTreeSet::new(),
        }
    }
}

impl CutChoices {
    pub const DEFAULT_THRESHOLD_US: i64 = 500_000;
    pub const MIN_THRESHOLD_US: i64 = 300_000;
    pub const MAX_THRESHOLD_US: i64 = 2_000_000;

    /// Whether the switches cut `token` on their own.
    pub fn is_auto(&self, token: &Token) -> bool {
        (token.kind == TokenKind::Filler && self.fillers)
            || (token.kind == TokenKind::Pause
                && self.pauses
                && token.duration_us() > self.threshold_us)
    }

    pub fn is_cut(&self, token: &Token) -> bool {
        if self.is_auto(token) {
            !self.restored.contains(&token.id)
        } else {
            self.cut.contains(&token.id)
        }
    }

    /// Taps `token`: cuts it, or restores it.
    pub fn toggle(&self, token: &Token) -> CutChoices {
        let mut choices = self.clone();
        let set = if self.is_auto(token) {
            &mut choices.restored
        } else {
            &mut choices.cut
        };
        if !set.remove(&token.id) {
            set.insert(token.id.clone());
        }
        choices
    }
}

/// What the cuts add up to (the Length card and the switches' notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CutSummary {
    pub cuts: i32,
    pub cut_us: i64,
    pub fillers: i32,
    pub long_pauses: i32,
}

/// Builds the tokens, totals the cuts and turns them into timeline ranges.
pub struct TextCuts;

impl TextCuts {
    /// Gaps shorter than this are not shown as pauses: the slider starts here.
    pub const MIN_PAUSE_US: i64 = CutChoices::MIN_THRESHOLD_US;

    /// The transcribed clips of `project` as tokens on the timeline: their words (fillers
    /// marked) where the clip plays them, and the pauses between words. Locked clips included.
    pub fn transcribed(project: &Project) -> Vec<TranscriptSource> {
        let mut sources: Vec<TranscriptSource> = project
            .transcripts
            .iter()
            .filter_map(|t| source(project, t))
            .collect();
        sources.sort_by_key(|s| s.clip.start_us);
        sources
    }

    /// The clips of [`Self::transcribed`] whose words can be cut: the ones not locked.
    pub fn sources(project: &Project) -> Vec<TranscriptSource> {
        let mut sources = Self::transcribed(project);
        sources.retain(|s| !s.locked);
        sources
    }

    /// Whether there are `transcribed` clips, and every one is locked.
    pub fn all_locked(transcribed: &[TranscriptSource]) -> bool {
        !transcribed.is_empty() && transcribed.iter().all(|s| s.locked)
    }

    pub fn summary(sources: &[TranscriptSource], choices: &CutChoices) -> CutSummary {
        let tokens: Vec<&Token> = sources.iter().flat_map(|s| &s.tokens).collect();
        let cut: Vec<&&Token> = tokens.iter().filter(|t| choices.is_cut(t)).collect();
        CutSummary {
            cuts: cut.len() as i32,
            // What goes, with the gaps between the tokens cut together.
            cut_us: Self::ranges(sources, choices)
                .iter()
                .map(|r| r.end() - r.start())
                .sum(),
            fillers: tokens
                .iter()
                .filter(|t| t.kind == TokenKind::Filler)
                .count() as i32,
            long_pauses: tokens
                .iter()
                .filter(|t| t.kind == TokenKind::Pause && t.duration_us() > choices.threshold_us)
                .count() as i32,
        }
    }

    /// The cut stretches of the timeline in time order. Tokens cut one after another make one
    /// stretch, with the short gaps between them (too short to be pauses), so no slivers stay.
    pub fn ranges(sources: &[TranscriptSource], choices: &CutChoices) -> Vec<RangeInclusive<i64>> {
        let mut runs: Vec<RangeInclusive<i64>> = Vec::new();
        for source in sources {
            let mut run: Option<RangeInclusive<i64>> = None;
            for token in &source.tokens {
                run = if choices.is_cut(token) {
                    Some(match run {
                        Some(r) => *r.start()..=token.end_us,
                        None => token.start_us..=token.end_us,
                    })
                } else {
                    runs.extend(run);
                    None
                };
            }
            runs.extend(run);
        }
        runs.sort_by_key(|r| *r.start());
        let mut ranges: Vec<RangeInclusive<i64>> = Vec::new();
        for range in runs {
            match ranges.last_mut() {
                Some(last) if range.start() <= last.end() => {
                    *last = *last.start()..=(*last.end()).max(*range.end());
                }
                _ => ranges.push(range),
            }
        }
        ranges
    }
}

fn source(project: &Project, transcript: &Transcript) -> Option<TranscriptSource> {
    let (layer, clip) = project.find_clip(&transcript.clip_id)?;
    // Each word the clip plays with its number in the transcript, which its id keeps through
    // Reverse and trims.
    let mut words: Vec<(usize, &Word, RangeInclusive<i64>)> = transcript
        .words
        .iter()
        .enumerate()
        .filter_map(|(n, word)| timeline(clip, word).map(|range| (n, word, range)))
        .collect();
    // In the order they are heard: a reversed clip plays the last one first. The end puts a
    // word with no length before one that starts with it.
    words.sort_by_key(|(_, _, range)| (*range.start(), *range.end()));
    let mut tokens = Vec::new();
    for (i, (n, word, range)) in words.iter().enumerate() {
        let previous = i.checked_sub(1).map(|p| &words[p]);
        if let Some((m, _, previous)) = previous
            && range.start() - previous.end() >= TextCuts::MIN_PAUSE_US
        {
            tokens.push(Token {
                id: format!("{}:p{}", clip.id, n.max(m)),
                kind: TokenKind::Pause,
                text: String::new(),
                start_us: *previous.end(),
                end_us: *range.start(),
            });
        }
        let kind = if word.kind == WordKind::Filler {
            TokenKind::Filler
        } else {
            TokenKind::Word
        };
        tokens.push(Token {
            id: format!("{}:w{n}", clip.id),
            kind,
            text: word.text.clone(),
            start_us: *range.start(),
            end_us: *range.end(),
        });
    }
    if tokens.is_empty() {
        return None;
    }
    Some(TranscriptSource {
        clip: clip.clone(),
        tokens,
        locked: layer.locked || heard_from_a_locked_layer(project, clip),
    })
}

/// Whether a clip linked to `clip` plays the same media at the same time on a locked layer: its
/// detached sound, or the video it came from.
fn heard_from_a_locked_layer(project: &Project, clip: &Clip) -> bool {
    let media = |c: &Clip| c.source.as_ref().map(|s| s.media_id.clone());
    project
        .layers
        .iter()
        .filter(|l| l.locked)
        .flat_map(|l| &l.clips)
        .any(|it| {
            it.overlaps(clip)
                && media(it) == media(clip)
                && project.linked_partners(&clip.id).contains(&it.id)
        })
}

/// `word`'s stretch of the timeline in `clip`, or `None` when the clip doesn't play it.
fn timeline(clip: &Clip, word: &Word) -> Option<RangeInclusive<i64>> {
    // At the clip's speed (#22); a reversed clip plays the word end first.
    let a = clip.timeline_at(word.start_us)?;
    let b = clip.timeline_at(word.end_us)?;
    let start = a.min(b);
    let end = a.max(b);
    if end <= clip.start_us || start >= clip.end_us() {
        return None;
    }
    Some(start.max(clip.start_us)..=end.min(clip.end_us()))
}
