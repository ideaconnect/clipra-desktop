//! The keyframe commands (#21). Ported from the mobile `edit/KeyframeCommands.kt`.

use crate::clip::{Clip, Keyframe, Keyframed, Mask};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::project::{Easing, Project};

/// What a keyframe holds: the clip's place and opacity (Layers board), or its mask (Masks).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyframeTarget {
    Transform,
    Mask,
}

/// The keyframe button (#21): at `at_us` (timeline time), adds a keyframe holding the clip's
/// values there, or deletes the one already there. [`KeyframeTarget::Transform`] keys the
/// transform and the opacity together; [`KeyframeTarget::Mask`] the mask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToggleKeyframe {
    pub clip_id: String,
    pub at_us: i64,
    pub target: KeyframeTarget,
}

impl ToggleKeyframe {
    pub fn new(clip_id: impl Into<String>, at_us: i64, target: KeyframeTarget) -> Self {
        Self {
            clip_id: clip_id.into(),
            at_us,
            target,
        }
    }
}

impl EditCommand for ToggleKeyframe {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let time = self.at_us - clip.start_us;
        if !(0..=clip.duration_us).contains(&time) {
            return rejected(Reason::OutOfRange);
        }
        let updated = match self.target {
            KeyframeTarget::Transform => {
                let there = clip.transform.keyframe_at(time).is_some()
                    || clip.opacity.keyframe_at(time).is_some();
                if there {
                    Clip {
                        transform: clip.transform.without_keyframe(time),
                        opacity: clip.opacity.without_keyframe(time),
                        ..clip.clone()
                    }
                } else {
                    Clip {
                        transform: clip.transform.with_keyframe(
                            time,
                            clip.transform_at(time),
                            None,
                        ),
                        opacity: clip
                            .opacity
                            .with_keyframe(time, clip.opacity_at(time), None),
                        ..clip.clone()
                    }
                }
            }
            KeyframeTarget::Mask => {
                let Some(keyed) = clip.mask_keyframed() else {
                    return rejected(Reason::OutOfRange);
                };
                let toggled = if keyed.keyframe_at(time).is_some() {
                    keyed.without_keyframe(time)
                } else {
                    keyed.with_keyframe(time, clip.mask_at(time).expect("a mask"), None)
                };
                clip.clone().with_mask(toggled)
            }
        };
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Moves the keyframes at `from_us` to `to_us` (clip time, kept within the clip).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveKeyframe {
    pub clip_id: String,
    pub from_us: i64,
    pub to_us: i64,
}

impl MoveKeyframe {
    pub fn new(clip_id: impl Into<String>, from_us: i64, to_us: i64) -> Self {
        Self {
            clip_id: clip_id.into(),
            from_us,
            to_us,
        }
    }
}

impl EditCommand for MoveKeyframe {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let to = self.to_us.clamp(0, clip.duration_us);
        let mask = clip
            .mask_keyframed()
            .map(|k| k.moved_keyframe(self.from_us, to));
        let moved = Clip {
            transform: clip.transform.moved_keyframe(self.from_us, to),
            opacity: clip.opacity.moved_keyframe(self.from_us, to),
            ..clip.clone()
        };
        let updated = match mask {
            None => moved,
            Some(mask) => moved.with_mask(mask),
        };
        Ok(project.clone().replace_clip(&updated))
    }
}

/// How the move from the keyframes at `at_us` (clip time) to the next ones goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetKeyframeEasing {
    pub clip_id: String,
    pub at_us: i64,
    pub easing: Easing,
}

impl SetKeyframeEasing {
    pub fn new(clip_id: impl Into<String>, at_us: i64, easing: Easing) -> Self {
        Self {
            clip_id: clip_id.into(),
            at_us,
            easing,
        }
    }

    fn eased<T: Clone + PartialEq>(&self, keyed: &Keyframed<T>) -> Keyframed<T> {
        match keyed.keyframe_at(self.at_us) {
            Some(k) => keyed.with_keyframe(k.time_us, k.value.clone(), Some(self.easing)),
            None => keyed.clone(),
        }
    }
}

impl EditCommand for SetKeyframeEasing {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let mask = clip.mask_keyframed().map(|k| self.eased(&k));
        let eased = Clip {
            transform: self.eased(&clip.transform),
            opacity: self.eased(&clip.opacity),
            ..clip.clone()
        };
        let updated = match mask {
            None => eased,
            Some(mask) => eased.with_mask(mask),
        };
        Ok(project.clone().replace_clip(&updated))
    }
}

impl Clip {
    fn with_mask(self, keyed: Keyframed<Mask>) -> Clip {
        Clip {
            mask: Some(keyed.value),
            mask_keyframes: keyed.keyframes,
            ..self
        }
    }

    /// Every keyframe `by_us` later in clip time: a trim or split keeps them on the timeline.
    pub(crate) fn with_keyframes_shifted(mut self, by_us: i64) -> Clip {
        self.transform = self.transform.shifted(by_us);
        self.opacity = self.opacity.shifted(by_us);
        for k in &mut self.mask_keyframes {
            k.time_us += by_us;
        }
        self
    }

    /// Every keyframe where this clip plays its picture now, after a new speed or Reverse (#312).
    /// `before` is the clip as it was. Keyframes in the clip stay in it; those a split or trim
    /// left outside stay outside.
    pub(crate) fn with_keyframes_retimed(self, before: &Clip) -> Clip {
        // The speed it has already: rounding alone would move keyframes, as an undo step.
        if self.speed == before.speed && self.duration_us == before.duration_us {
            return self;
        }
        let turned = self.speed.reverse != before.speed.reverse;
        let time = |at_us: i64| {
            let played = before
                .media_time_at(at_us)
                .and_then(|media_us| self.timeline_at(media_us));
            let Some(played) = played else {
                return at_us;
            };
            let moved = played - self.start_us;
            // Rounding can put a keyframe at the clip's end just past it, where it has no marker.
            if (0..=before.duration_us).contains(&at_us) {
                moved.clamp(0, self.duration_us)
            } else {
                moved
            }
        };
        self.clone().with_keyframe_times(time, turned)
    }

    /// Every keyframe at the time `time` gives for its own, in clip time; `turned` round, in the
    /// opposite order.
    pub(crate) fn with_keyframe_times(mut self, time: impl Fn(i64) -> i64, turned: bool) -> Clip {
        self.transform.keyframes = keyframes_retimed(&self.transform.keyframes, &time, turned);
        self.opacity.keyframes = keyframes_retimed(&self.opacity.keyframes, &time, turned);
        self.mask_keyframes = keyframes_retimed(&self.mask_keyframes, &time, turned);
        self
    }
}

/// `keyframes` at the times `time` gives them; `turned` round, in the opposite order.
fn keyframes_retimed<T: Clone>(
    keyframes: &[Keyframe<T>],
    time: impl Fn(i64) -> i64,
    turned: bool,
) -> Vec<Keyframe<T>> {
    let mut moved: Vec<Keyframe<T>> = keyframes
        .iter()
        .map(|k| Keyframe {
            time_us: time(k.time_us),
            ..k.clone()
        })
        .collect();
    if turned {
        // Each easing goes to the keyframe that is now the earlier one of its two. The last one
        // shapes nothing and stays last, so Reverse twice changes nothing.
        let last = moved.last().map(|k| k.easing);
        let easings: Vec<Easing> = moved
            .iter()
            .rev()
            .skip(1)
            .map(|k| k.easing)
            .chain(last)
            .collect();
        moved.reverse();
        for (keyframe, easing) in moved.iter_mut().zip(easings) {
            keyframe.easing = easing;
        }
    }
    moved
}
