//! Edit by text's cuts (#48). Ported from the mobile `edit/CutTimeRanges.kt`.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::clip::Clip;
use crate::edit::edit_command::{EditCommand, EditRejected, NewId};
use crate::project::{Project, Transcript};

/// Edit by text (#48): removes `ranges` of the timeline from every unlocked layer and closes the
/// gaps, so everything after a cut (captions, music, overlays) moves up with it and stays in
/// sync. A clip across a cut is split around it; one partly inside loses that part. Caption words
/// follow their clip, and split parts keep their links and transcripts. One undo step.
#[derive(Clone, Debug)]
pub struct CutTimeRanges {
    pub ranges: Vec<RangeInclusive<i64>>,
    pub new_id: NewId,
}

impl CutTimeRanges {
    pub fn new(ranges: Vec<RangeInclusive<i64>>) -> Self {
        Self {
            ranges,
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

    fn cut(&self, project: Project, from: i64, to: i64) -> Result<Project, EditRejected> {
        let length = to - from;
        let mut edited = project;
        let mut gone: HashSet<String> = HashSet::new();
        // Left id to new right id.
        let mut parts: Vec<(String, String)> = Vec::new();
        for layer in edited.layers.iter_mut().filter(|l| !l.locked) {
            let mut clips = Vec::with_capacity(layer.clips.len());
            for clip in std::mem::take(&mut layer.clips) {
                if clip.end_us() <= from {
                    clips.push(clip);
                } else if clip.start_us >= to {
                    let mut moved = clip;
                    Arc::make_mut(&mut moved).start_us -= length;
                    clips.push(moved);
                } else if clip.start_us >= from && clip.end_us() <= to {
                    gone.insert(clip.id.clone());
                } else if clip.start_us < from && clip.end_us() > to {
                    let right = Clip {
                        start_us: from,
                        ..after(&clip, to, self.new_id.next())
                    };
                    parts.push((clip.id.clone(), right.id.clone()));
                    clips.push(Arc::new(before(&clip, from)));
                    clips.push(Arc::new(right));
                } else if clip.start_us < from {
                    clips.push(Arc::new(before(&clip, from)));
                } else {
                    clips.push(Arc::new(Clip {
                        start_us: from,
                        ..after(&clip, to, clip.id.clone())
                    }));
                }
            }
            layer.clips = clips;
        }
        // A caption whose words were all cut has nothing left to show.
        gone.extend(
            edited
                .layers
                .iter()
                .flat_map(|l| &l.clips)
                .filter(|c| c.caption.as_ref().is_some_and(|s| s.words.is_empty()))
                .map(|c| c.id.clone()),
        );
        if !gone.is_empty() {
            edited = edited.remove_clips(&gone)?;
        }
        // A split part goes with its partners and keeps its transcript (media time).
        for (left, right) in &parts {
            for group in &mut edited.links {
                if group.clip_ids.contains(left) {
                    Arc::make_mut(group).clip_ids.push(right.clone());
                }
            }
            let kept: Vec<Arc<Transcript>> = edited
                .transcripts
                .iter()
                .filter(|t| t.clip_id == *left)
                .map(|t| {
                    Arc::new(Transcript {
                        clip_id: right.clone(),
                        ..Transcript::clone(t)
                    })
                })
                .collect();
            edited.transcripts.extend(kept);
        }
        Ok(edited)
    }
}

impl EditCommand for CutTimeRanges {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        // From the last cut back, so earlier times stay where they are.
        let mut ranges: Vec<&RangeInclusive<i64>> =
            self.ranges.iter().filter(|r| r.end() > r.start()).collect();
        ranges.sort_by_key(|r| Reverse(*r.start()));
        let mut edited = project.clone();
        for range in ranges {
            edited = self.cut(edited, *range.start(), *range.end())?;
        }
        Ok(edited)
    }
}

/// The part of `clip` before `at_us` on the timeline, at its speed (#22).
fn before(clip: &Clip, at_us: i64) -> Clip {
    let cut = at_us - clip.start_us;
    let mut part = clip.played(0, cut);
    if let Some(c) = &mut part.caption {
        c.words.retain(|w| w.start_us < cut);
        for w in &mut c.words {
            w.end_us = w.end_us.min(cut);
        }
    }
    part
}

/// The part of `clip` from `at_us` on, as `id`; its start is still to be placed.
fn after(clip: &Clip, at_us: i64, id: String) -> Clip {
    let cut = at_us - clip.start_us;
    // Its keyframes (#21) keep their places in the picture's time.
    let mut part = clip
        .played(cut, clip.duration_us)
        .with_keyframes_shifted(-cut);
    part.id = id;
    if let Some(c) = &mut part.caption {
        c.words.retain(|w| w.end_us > cut);
        for w in &mut c.words {
            w.start_us = (w.start_us - cut).max(0);
            w.end_us -= cut;
        }
    }
    part
}
