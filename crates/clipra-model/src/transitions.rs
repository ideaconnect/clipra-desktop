//! Transition ids, easing, the cuts between clips and the keep-on-cut rule (#26, #218).

use std::collections::HashSet;
use std::sync::Arc;

use crate::clip::{Clip, ClipType};
use crate::kotlin::coerce_in;
use crate::project::{Easing, Project, Transition};

/// The 24 transitions of spec section 7 (#26), by id: 8 basic, 9 motion and 7 stylized. A
/// transition sits on a cut, centred on it: the outgoing clip plays on past the cut and the
/// incoming one starts early, each for half the duration.
pub struct Transitions;

impl Transitions {
    pub const BASIC: [&'static str; 8] = [
        "dissolve",
        "fade-black",
        "fade-white",
        "wipe-left",
        "wipe-down",
        "clock",
        "iris",
        "split",
    ];

    pub const MOTION: [&'static str; 9] = [
        "slide-left",
        "slide-up",
        "push",
        "zoom-in",
        "zoom-out",
        "whip-pan",
        "spin",
        "shake",
        "cube",
    ];

    pub const STYLIZED: [&'static str; 7] = [
        "glitch",
        "flash",
        "blur",
        "pixelate",
        "light-leak",
        "film-burn",
        "ink",
    ];

    /// `BASIC`, then `MOTION`, then `STYLIZED`.
    pub const ALL: [&'static str; 24] = [
        "dissolve",
        "fade-black",
        "fade-white",
        "wipe-left",
        "wipe-down",
        "clock",
        "iris",
        "split",
        "slide-left",
        "slide-up",
        "push",
        "zoom-in",
        "zoom-out",
        "whip-pan",
        "spin",
        "shake",
        "cube",
        "glitch",
        "flash",
        "blur",
        "pixelate",
        "light-leak",
        "film-burn",
        "ink",
    ];

    pub const DEFAULT_DURATION_US: i64 = 600_000;
    pub const MIN_DURATION_US: i64 = 100_000;
    pub const MAX_DURATION_US: i64 = 2_000_000;

    pub fn is_transition(r#type: &str) -> bool {
        Self::ALL.contains(&r#type)
    }

    /// Progress 0 to 1 through a transition, shaped by `easing`. Ease in-out is smoothstep, as
    /// gentle as CSS's ease-in-out: a cubic curve barely moves in its first and last thirds, so a
    /// 0.6 s dissolve showed as a hard cut with a few blended frames.
    pub fn ease(easing: Easing, linear: f32) -> f32 {
        let p = coerce_in(linear, 0.0, 1.0);
        match easing {
            Easing::Linear => p,
            Easing::EaseInOut => p * p * (3.0 - 2.0 * p),
            Easing::EaseOut => 1.0 - (1.0 - p) * (1.0 - p),
        }
    }
}

/// A cut on a layer: `from` ends where `to` starts, with no gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut<'a> {
    pub layer_id: &'a str,
    pub from: &'a Clip,
    pub to: &'a Clip,
}

impl Cut<'_> {
    pub fn time_us(&self) -> i64 {
        self.from.end_us()
    }
}

/// Clips that can take transitions: those with a picture of their own. An adjustment clip has
/// none (#23): it changes the layers below it, and a transition there dropped its look (#160).
fn has_picture(clip: &Clip) -> bool {
    clip.r#type != ClipType::Audio
        && clip.r#type != ClipType::Caption
        && clip.r#type != ClipType::Adjustment
}

impl Project {
    /// Every cut between two picture clips, layer by layer, in time order.
    pub fn cuts(&self) -> Vec<Cut<'_>> {
        let mut cuts = Vec::new();
        for layer in &self.layers {
            let mut clips: Vec<&Clip> = layer
                .clips
                .iter()
                .filter(|c| has_picture(c))
                .map(Arc::as_ref)
                .collect();
            clips.sort_by_key(|c| c.start_us);
            for pair in clips.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if a.end_us() == b.start_us {
                    cuts.push(Cut {
                        layer_id: &layer.id,
                        from: a,
                        to: b,
                    });
                }
            }
        }
        cuts
    }

    /// The cut where `clip_id` ends, if the next clip on its layer starts right there.
    pub fn cut_after(&self, clip_id: &str) -> Option<Cut<'_>> {
        self.cuts().into_iter().find(|c| c.from.id == clip_id)
    }

    /// The transition on `cut`, if it has one.
    pub fn transition_on(&self, cut: &Cut<'_>) -> Option<&Transition> {
        self.transitions
            .iter()
            .find(|t| t.layer_id == cut.layer_id && t.cut_time_us == cut.time_us())
    }

    /// The longest transition that fits on `cut`, half of it in each clip. A clip with a
    /// transition on its other cut too gives this one up to half of itself, or what the other
    /// leaves when that is more, so the two never play at once (#318, mobile #516). `cuts` is
    /// this project's.
    pub fn max_transition_us(&self, cut: &Cut<'_>, cuts: &[Cut<'_>]) -> i64 {
        let room = |clip: &Clip, other_end: Option<&Cut<'_>>| {
            let Some((c, other)) = other_end.and_then(|c| Some((c, self.transition_on(c)?))) else {
                return clip.duration_us;
            };
            // What the other one can play at most: it may come in longer than its own clips
            // allow (mobile #530).
            let other_us = other
                .duration_us
                .min(2 * c.from.duration_us.min(c.to.duration_us));
            // Rounded up: a transition's odd microsecond plays after its cut.
            (clip.duration_us / 2).max(clip.duration_us - (other_us + 1) / 2)
        };
        let from = room(cut.from, cuts.iter().find(|c| c.to.id == cut.from.id));
        let to = room(cut.to, cuts.iter().find(|c| c.from.id == cut.to.id));
        2 * from.min(to)
    }

    /// This project with every transition on a cut held to
    /// [`max_transition_us`](Self::max_transition_us). Each is fitted beside the others' lengths
    /// as they come in, held to their own clips, not beside one already shortened.
    pub(crate) fn with_transitions_fitted(mut self) -> Project {
        let cuts = self.cuts();
        let fitted: Vec<i64> = self
            .transitions
            .iter()
            .map(|t| {
                at(&cuts, &t.layer_id, t.cut_time_us).map_or(t.duration_us, |cut| {
                    t.duration_us.min(self.max_transition_us(&cut, &cuts))
                })
            })
            .collect();
        for (transition, duration_us) in self.transitions.iter_mut().zip(fitted) {
            transition.duration_us = duration_us;
        }
        self
    }

    /// This project, edited from `before`, with every transition kept on its cut (#218). A
    /// transition follows its two clips when the edit moves their cut (a ripple, a speed change),
    /// and stays on the part of the outgoing clip that still ends there when that clip is split.
    /// It goes when the two clips no longer meet, so it never comes back on other clips that
    /// meet at its old time later. A transition the edit put on a cut stays there. Each one is
    /// fitted to its clips and to the one on a clip's other cut, as `SetTransition` fits it.
    ///
    /// The undo history runs this after every edit.
    pub fn keep_transitions_on_their_cuts(&self, before: &Project) -> Project {
        if self.transitions.is_empty() {
            return self.clone();
        }
        let cuts_before = before.cuts();
        let cuts_now = self.cuts();
        let clips_before: HashSet<&str> = before
            .layers
            .iter()
            .flat_map(|layer| layer.clips.iter().map(|c| c.id.as_str()))
            .collect();
        let kept: Vec<(Transition, bool)> = self
            .transitions
            .iter()
            .filter_map(|transition| {
                let old = before.transitions.iter().find(|t| t.id == transition.id);
                let placed_by_edit = old.is_none_or(|old| {
                    old.layer_id != transition.layer_id || old.cut_time_us != transition.cut_time_us
                });
                let cut = if placed_by_edit {
                    at(&cuts_now, &transition.layer_id, transition.cut_time_us)
                } else {
                    // One already off its cut before the edit (saved by an older version) goes
                    // too.
                    at(&cuts_before, &transition.layer_id, transition.cut_time_us).and_then(|was| {
                        cuts_now
                            .iter()
                            .find(|c| c.from.id == was.from.id && c.to.id == was.to.id)
                            .or_else(|| {
                                cuts_now.iter().find(|c| {
                                    c.to.id == was.to.id
                                        && !clips_before.contains(c.from.id.as_str())
                                        && is_part_of(c.from, was.from)
                                })
                            })
                            .copied()
                    })
                };
                cut.map(|c| {
                    let moved = Transition {
                        layer_id: c.layer_id.to_string(),
                        cut_time_us: c.time_us(),
                        ..transition.clone()
                    };
                    (moved, placed_by_edit)
                })
            })
            .collect();
        // One cut takes one transition, the edit's own first.
        let taken: HashSet<(&str, i64)> = kept
            .iter()
            .filter(|(_, placed_by_edit)| *placed_by_edit)
            .map(|(t, _)| (t.layer_id.as_str(), t.cut_time_us))
            .collect();
        let mut seen: HashSet<(&str, i64)> = HashSet::new();
        let on_cuts: Vec<Transition> = kept
            .iter()
            .filter(|(t, placed_by_edit)| {
                *placed_by_edit || !taken.contains(&(t.layer_id.as_str(), t.cut_time_us))
            })
            .map(|(t, _)| t)
            .filter(|t| seen.insert((t.layer_id.as_str(), t.cut_time_us)))
            .cloned()
            .collect();
        let mut project = self.clone();
        if on_cuts != self.transitions {
            project.transitions = on_cuts;
        }
        project.with_transitions_fitted()
    }
}

fn at<'a>(cuts: &[Cut<'a>], layer_id: &str, time_us: i64) -> Option<Cut<'a>> {
    cuts.iter()
        .find(|c| c.layer_id == layer_id && c.time_us() == time_us)
        .copied()
}

/// Whether `part`, new after an edit, is a part of `clip`, as a split's right part is.
fn is_part_of(part: &Clip, clip: &Clip) -> bool {
    part.r#type == clip.r#type
        && part.source.as_ref().map(|s| &s.media_id) == clip.source.as_ref().map(|s| &s.media_id)
}
