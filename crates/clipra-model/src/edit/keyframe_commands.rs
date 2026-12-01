//! The keyframe commands (#21). Ported from the mobile `edit/KeyframeCommands.kt`.

use crate::clip::{Clip, Keyframed, Mask};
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
}
