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
    /// marked) where the clip plays them, and the pauses between words.
    pub fn sources(project: &Project) -> Vec<TranscriptSource> {
        let mut sources: Vec<TranscriptSource> = project
            .transcripts
            .iter()
            .filter_map(|t| source(project, t))
            .collect();
        sources.sort_by_key(|s| s.clip.start_us);
        sources
    }

    pub fn summary(sources: &[TranscriptSource], choices: &CutChoices) -> CutSummary {
        let tokens: Vec<&Token> = sources.iter().flat_map(|s| &s.tokens).collect();
        let cut: Vec<&&Token> = tokens.iter().filter(|t| choices.is_cut(t)).collect();
        CutSummary {
            cuts: cut.len() as i32,
            cut_us: cut.iter().map(|t| t.duration_us()).sum(),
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
    let (_, clip) = project.find_clip(&transcript.clip_id)?;
    let words: Vec<(&Word, RangeInclusive<i64>)> = transcript
        .words
        .iter()
        .filter_map(|word| timeline(clip, word).map(|range| (word, range)))
        .collect();
    let mut tokens = Vec::new();
    for (i, (word, range)) in words.iter().enumerate() {
        let previous = i.checked_sub(1).map(|p| &words[p].1);
        if let Some(previous) = previous
            && range.start() - previous.end() >= TextCuts::MIN_PAUSE_US
        {
            tokens.push(Token {
                id: format!("{}:p{i}", clip.id),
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
            id: format!("{}:w{i}", clip.id),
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
    })
}

/// `word`'s stretch of the timeline in `clip`, or `None` when the clip doesn't play it.
fn timeline(clip: &Clip, word: &Word) -> Option<RangeInclusive<i64>> {
    // At the clip's speed (#22); a reversed clip plays the word end first.
    let a = speed::timeline_at(clip, word.start_us)?;
    let b = speed::timeline_at(clip, word.end_us)?;
    let start = a.min(b);
    let end = a.max(b);
    if end <= clip.start_us || start >= clip.end_us() {
        return None;
    }
    Some(start.max(clip.start_us)..=end.min(clip.end_us()))
}

/// The least of the mobile `SpeedCurve.kt` that [`timeline`] needs: `Clip.timelineAt` and what
/// it calls, ported as is. Duplicated until `speed_curve` is ported; then this goes and
/// `speed_curve`'s own `timeline_at` is used instead.
mod speed {
    use crate::clip::{Clip, Speed};
    use crate::kotlin::round_to_long;

    const CUSTOM: &str = "custom";
    const CUSTOM_DEFAULT: [f32; 3] = [1.0, 0.5, 1.0];
    const MIN_SPEED: f32 = 0.1;
    const MAX_STEPS: i32 = 256;

    /// One step of a clip's ramp: media from `from_us` to `to_us` at `speed`.
    struct Step {
        from_us: f64,
        to_us: f64,
        speed: f64,
    }

    impl Step {
        fn timeline_us(&self) -> f64 {
            (self.to_us - self.from_us) / self.speed
        }
    }

    /// When `media_us` of the clip's media asset plays on the timeline (#22), or `None` when
    /// the clip has no media or holds a frame. Times outside the clip's media fall outside the
    /// clip.
    pub(super) fn timeline_at(clip: &Clip, media_us: i64) -> Option<i64> {
        let media = clip.source.as_ref()?;
        let speed = &clip.speed;
        if speed.ramp.is_none() && speed.rate <= 0.0 {
            return None;
        }
        let span = media.out_point_us - media.in_point_us;
        let forward = if speed.reverse {
            media.out_point_us - media_us
        } else {
            media_us - media.in_point_us
        };
        Some(clip.start_us + timeline_offset(speed, span, forward))
    }

    /// The timeline offset into the clip at which `source_us` of its media (forward) plays.
    fn timeline_offset(speed: &Speed, source_span_us: i64, source_us: i64) -> i64 {
        if speed.ramp.is_none() {
            return if speed.rate <= 0.0 {
                0
            } else {
                round_to_long(source_us as f64 / speed.rate)
            };
        }
        let steps = steps(speed, source_span_us);
        let (Some(first), Some(last)) = (steps.first(), steps.last()) else {
            return 0;
        };
        if source_us <= 0 {
            return round_to_long(source_us as f64 / first.speed);
        }
        let mut at = 0.0f64;
        for step in &steps {
            if (source_us as f64) < step.to_us {
                return round_to_long(at + (source_us as f64 - step.from_us) / step.speed);
            }
            at += step.timeline_us();
        }
        round_to_long(at + (source_us - source_span_us) as f64 / last.speed)
    }

    /// The ramp's speeds, or `None` for a constant speed.
    fn points(speed: &Speed) -> Option<Vec<f32>> {
        let speeds: &[f32] = match speed.ramp.as_deref()? {
            CUSTOM => return Some(speed.custom.clone().unwrap_or(CUSTOM_DEFAULT.to_vec())),
            "montage" => &[1.0, 2.0, 0.5, 2.0, 1.0],
            "hero" => &[1.0, 1.0, 0.25, 1.0, 1.0],
            "bullet" => &[1.0, 0.1, 0.1, 0.1, 1.0],
            "flash_in" => &[4.0, 2.0, 1.0, 1.0, 1.0],
            "flash_out" => &[1.0, 1.0, 1.0, 2.0, 4.0],
            _ => return None,
        };
        Some(speeds.to_vec())
    }

    /// The speed at `u`, a fraction of the whole ramp (0 at its start, 1 at its end).
    fn speed_at(speed: &Speed, u: f32) -> f64 {
        let Some(points) = points(speed) else {
            return speed.rate;
        };
        if points.len() == 1 {
            return points[0] as f64;
        }
        let position = u.clamp(0.0, 1.0) * (points.len() as i32 - 1) as f32;
        let i = (position as i32).min(points.len() as i32 - 2) as usize;
        let t = position - i as f32;
        (points[i] + (points[i + 1] - points[i]) * t) as f64
    }

    /// The steps of the ramp in the clip's window, over its `source_span_us` of media.
    fn steps(speed: &Speed, source_span_us: i64) -> Vec<Step> {
        let from = speed.ramp_from as f64;
        let to = speed.ramp_to as f64;
        if source_span_us <= 0 || to <= from {
            return Vec::new();
        }
        let count = speed.ramp_steps.clamp(1, MAX_STEPS);
        let scale = source_span_us as f64 / (to - from);
        let mut steps = Vec::new();
        for k in (from * count as f64).floor() as i32..(to * count as f64).ceil() as i32 {
            let u0 = from.max(k as f64 / count as f64);
            let u1 = to.min((k + 1) as f64 / count as f64);
            let start = (u0 - from) * scale;
            let end = if u1 >= to {
                source_span_us as f64
            } else {
                (u1 - from) * scale
            };
            // A sliver left by rounding the window's ends plays nothing.
            if end - start < 0.5 {
                continue;
            }
            let middle = ((k as f64 + 0.5) / count as f64) as f32;
            steps.push(Step {
                from_us: start,
                to_us: end,
                speed: speed_at(speed, middle).max(MIN_SPEED as f64),
            });
        }
        steps
    }
}
