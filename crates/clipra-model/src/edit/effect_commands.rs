//! Effect commands (#25, #29). The Filters board picks the first filter of the stack; the effect
//! stack adds, orders, turns off and removes the rest.
//!
//! Ported from the mobile `edit/EffectCommands.kt`.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::clip::{Clip, ClipType, Effect, Mask};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::filters::Filters;
use crate::kotlin::coerce_in;
use crate::project::Project;

/// Gives a clip the filter `type` at `strength` (0 to 1), or removes its filter when `type` is
/// `None` ("None"). Picking the filter it already has keeps that filter's parameters.
///
/// Applying it with a `type` that is not a filter panics, as the mobile `require` throws.
#[derive(Clone, Debug, PartialEq)]
pub struct SetFilter {
    pub clip_id: String,
    pub r#type: Option<String>,
    pub strength: f32,
}

impl SetFilter {
    pub fn new(clip_id: impl Into<String>, r#type: Option<&str>, strength: f32) -> Self {
        Self {
            clip_id: clip_id.into(),
            r#type: r#type.map(str::to_string),
            strength,
        }
    }
}

impl EditCommand for SetFilter {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        Ok(project
            .clone()
            .replace_clip(&clip.with_filter(self.r#type.as_deref(), self.strength)))
    }
}

/// Gives every video and photo clip the filter `type` at `strength` ("Apply to all"). Clips on
/// locked layers keep theirs.
#[derive(Clone, Debug, PartialEq)]
pub struct ApplyFilterToAll {
    pub r#type: Option<String>,
    pub strength: f32,
}

impl ApplyFilterToAll {
    pub fn new(r#type: Option<&str>, strength: f32) -> Self {
        Self {
            r#type: r#type.map(str::to_string),
            strength,
        }
    }
}

impl EditCommand for ApplyFilterToAll {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        for layer in edited.layers.iter_mut().filter(|l| !l.locked) {
            for clip in &mut layer.clips {
                if clip.takes_filters() {
                    *clip = Arc::new(clip.with_filter(self.r#type.as_deref(), self.strength));
                }
            }
        }
        Ok(edited)
    }
}

impl Clip {
    /// Clips that take a grade, filters, effects and masks: videos and photos, and adjustment
    /// clips (#23), which apply them to the layers below.
    pub fn takes_filters(&self) -> bool {
        matches!(
            self.r#type,
            ClipType::Video | ClipType::Photo | ClipType::Adjustment
        )
    }

    /// The clip with `type` as its first filter, in that filter's place in the stack (#29);
    /// `None` takes the first filter away. A `type` further down the stack moves up, keeping its
    /// settings.
    pub(crate) fn with_filter(&self, r#type: Option<&str>, strength: f32) -> Clip {
        let mut stack = self.effects.clone();
        let Some(r#type) = r#type else {
            if let Some(first) = stack.iter().position(|e| Filters::is_filter(&e.r#type)) {
                stack.remove(first);
            }
            return Clip {
                effects: stack,
                ..self.clone()
            };
        };
        assert!(Filters::is_filter(r#type), "Unknown filter {type}");
        let existing = stack.iter().find(|e| e.r#type == r#type);
        let first = stack.iter().position(|e| Filters::is_filter(&e.r#type));
        let filter = Effect {
            params: existing.map_or_else(BTreeMap::new, |e| e.params.clone()),
            ..Effect::new(r#type, coerce_in(strength, 0.0, 1.0))
        };
        if first.is_some_and(|first| stack[first].r#type != r#type) {
            stack.retain(|e| e.r#type != r#type);
        }
        match stack.iter().position(|e| Filters::is_filter(&e.r#type)) {
            None => stack.insert(0, filter),
            Some(at) => stack[at] = filter,
        }
        Clip {
            effects: stack,
            ..self.clone()
        }
    }
}

/// Sets a clip's mask (#27). A mask limits an effect, so when the clip has none of type
/// `add_if_missing` yet, that filter is added in the same step, at full strength so it hides what
/// the mask covers (#239). An effect the clip already has keeps its strength.
#[derive(Clone, Debug, PartialEq)]
pub struct SetMask {
    pub clip_id: String,
    pub mask: Option<Mask>,
    pub add_if_missing: Option<String>,
    /// On a mask with keyframes, the timeline time whose keyframe this sets (#21).
    pub at_us: Option<i64>,
}

impl SetMask {
    pub fn new(clip_id: impl Into<String>, mask: Option<Mask>) -> Self {
        Self {
            clip_id: clip_id.into(),
            mask,
            add_if_missing: None,
            at_us: None,
        }
    }

    /// The command adding effect `r#type` when the clip has none of it yet.
    pub fn adding(self, r#type: impl Into<String>) -> Self {
        Self {
            add_if_missing: Some(r#type.into()),
            ..self
        }
    }

    /// The command setting the keyframe at `at_us` (timeline time) of an animated mask.
    pub fn at(self, at_us: i64) -> Self {
        Self {
            at_us: Some(at_us),
            ..self
        }
    }
}

impl EditCommand for SetMask {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let needed = self
            .add_if_missing
            .as_deref()
            .filter(|t| !clip.effects.iter().any(|e| e.r#type == *t));
        let with_effect = match needed {
            Some(needed) => clip.with_filter(Some(needed), Filters::MASK_STRENGTH),
            None => clip.clone(),
        };
        let keyed = clip.mask_keyframed();
        // Removing the mask removes its keyframes; an animated mask keeps animating.
        let updated = match (&self.mask, self.at_us, keyed) {
            (None, _, _) => Clip {
                mask: None,
                mask_keyframes: Vec::new(),
                ..with_effect
            },
            (Some(mask), Some(at_us), Some(keyed)) if !keyed.keyframes.is_empty() => {
                let set = keyed.set(at_us - clip.start_us, mask.clone());
                Clip {
                    mask: Some(set.value),
                    mask_keyframes: set.keyframes,
                    ..with_effect
                }
            }
            (Some(mask), _, _) => Clip {
                mask: Some(mask.clone()),
                ..with_effect
            },
        };
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Sets parameter `key` of the clip's effect `type`, such as Mosaic's block size.
#[derive(Clone, Debug, PartialEq)]
pub struct SetEffectParam {
    pub clip_id: String,
    pub r#type: String,
    pub key: String,
    pub value: f32,
}

impl SetEffectParam {
    pub fn new(
        clip_id: impl Into<String>,
        r#type: impl Into<String>,
        key: impl Into<String>,
        value: f32,
    ) -> Self {
        Self {
            clip_id: clip_id.into(),
            r#type: r#type.into(),
            key: key.into(),
            value,
        }
    }
}

impl EditCommand for SetEffectParam {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if !clip.effects.iter().any(|e| e.r#type == self.r#type) {
            return rejected(Reason::OutOfRange);
        }
        let mut updated = clip.clone();
        for effect in updated
            .effects
            .iter_mut()
            .filter(|e| e.r#type == self.r#type)
        {
            effect.params.insert(self.key.clone(), self.value);
        }
        Ok(project.clone().replace_clip(&updated))
    }
}

/// The clip's stack, checked: a picture clip on an unlocked layer.
fn stack_of<'a>(project: &'a Project, clip_id: &str) -> Result<&'a Clip, EditRejected> {
    let (layer, clip) = project.clip_with_layer(clip_id)?;
    layer.require_unlocked()?;
    if !clip.takes_filters() {
        return rejected(Reason::OutOfRange);
    }
    Ok(clip)
}

/// The effect at `index`, as a `usize`, or [`Reason::OutOfRange`].
fn require_effect(clip: &Clip, index: i32) -> Result<usize, EditRejected> {
    if index < 0 || index as usize >= clip.effects.len() {
        return rejected(Reason::OutOfRange);
    }
    Ok(index as usize)
}

/// Adds effect `type` at the top of the clip's stack (#29), at the default strength, so it
/// applies last. A type the stack already has is refused: each effect is there once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddEffect {
    pub clip_id: String,
    pub r#type: String,
}

impl AddEffect {
    pub fn new(clip_id: impl Into<String>, r#type: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
            r#type: r#type.into(),
        }
    }
}

impl EditCommand for AddEffect {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clip = stack_of(project, &self.clip_id)?;
        if !Filters::is_filter(&self.r#type) || clip.effects.iter().any(|e| e.r#type == self.r#type)
        {
            return rejected(Reason::OutOfRange);
        }
        let mut updated = clip.clone();
        updated
            .effects
            .push(Effect::new(self.r#type.clone(), Filters::DEFAULT_STRENGTH));
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Moves the effect at `from` to `to` in the clip's stack (#29), changing the order they apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveEffect {
    pub clip_id: String,
    pub from: i32,
    pub to: i32,
}

impl MoveEffect {
    pub fn new(clip_id: impl Into<String>, from: i32, to: i32) -> Self {
        Self {
            clip_id: clip_id.into(),
            from,
            to,
        }
    }
}

impl EditCommand for MoveEffect {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clip = stack_of(project, &self.clip_id)?;
        let from = require_effect(clip, self.from)?;
        let to = require_effect(clip, self.to)?;
        let mut updated = clip.clone();
        let effect = updated.effects.remove(from);
        updated.effects.insert(to, effect);
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Turns the effect at `index` on or off (#29); off, it stays in the stack and draws nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetEffectEnabled {
    pub clip_id: String,
    pub index: i32,
    pub enabled: bool,
}

impl SetEffectEnabled {
    pub fn new(clip_id: impl Into<String>, index: i32, enabled: bool) -> Self {
        Self {
            clip_id: clip_id.into(),
            index,
            enabled,
        }
    }
}

impl EditCommand for SetEffectEnabled {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clip = stack_of(project, &self.clip_id)?;
        let index = require_effect(clip, self.index)?;
        let mut updated = clip.clone();
        updated.effects[index].enabled = self.enabled;
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Sets the strength (0 to 1) of the effect at `index` (#29).
#[derive(Clone, Debug, PartialEq)]
pub struct SetEffectStrength {
    pub clip_id: String,
    pub index: i32,
    pub strength: f32,
}

impl SetEffectStrength {
    pub fn new(clip_id: impl Into<String>, index: i32, strength: f32) -> Self {
        Self {
            clip_id: clip_id.into(),
            index,
            strength,
        }
    }
}

impl EditCommand for SetEffectStrength {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clip = stack_of(project, &self.clip_id)?;
        let index = require_effect(clip, self.index)?;
        let mut updated = clip.clone();
        updated.effects[index].strength = coerce_in(self.strength, 0.0, 1.0);
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Removes the effect at `index` from the clip's stack (#29).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveEffect {
    pub clip_id: String,
    pub index: i32,
}

impl RemoveEffect {
    pub fn new(clip_id: impl Into<String>, index: i32) -> Self {
        Self {
            clip_id: clip_id.into(),
            index,
        }
    }
}

impl EditCommand for RemoveEffect {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clip = stack_of(project, &self.clip_id)?;
        let index = require_effect(clip, self.index)?;
        let mut updated = clip.clone();
        updated.effects.remove(index);
        Ok(project.clone().replace_clip(&updated))
    }
}

/// Paste effects (#29): gives the clip a copy of another clip's stack, in its order, replacing
/// its own. Effects Clipra doesn't know are left out.
#[derive(Clone, Debug, PartialEq)]
pub struct PasteEffects {
    pub clip_id: String,
    pub effects: Vec<Effect>,
}

impl PasteEffects {
    pub fn new(clip_id: impl Into<String>, effects: Vec<Effect>) -> Self {
        Self {
            clip_id: clip_id.into(),
            effects,
        }
    }
}

impl EditCommand for PasteEffects {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clip = stack_of(project, &self.clip_id)?;
        let mut known: Vec<Effect> = Vec::new();
        for effect in self
            .effects
            .iter()
            .filter(|e| Filters::is_filter(&e.r#type))
        {
            if !known.iter().any(|k| k.r#type == effect.r#type) {
                known.push(effect.clone());
            }
        }
        Ok(project.clone().replace_clip(&Clip {
            effects: known,
            ..clip.clone()
        }))
    }
}
