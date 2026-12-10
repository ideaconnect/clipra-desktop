//! Layer commands (#12). Layers are numbered from the bottom: L1 is `layers[0]`, and higher
//! layers cover lower ones. Layers only have hide (picture), mute (sound) and lock (no edits);
//! every other setting belongs to clips.
//!
//! Ported from the mobile `edit/LayerCommands.kt`.

use crate::clip::Clip;
use crate::edit::edit_command::{EditCommand, EditRejected, LayerTarget, NewId, Reason, rejected};
use crate::edit::links::id_set;
use crate::project::{Layer, Project};

/// Adds an empty layer above the top one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddLayer {
    pub layer_id: String,
}

impl AddLayer {
    pub fn new(layer_id: impl Into<String>) -> Self {
        Self {
            layer_id: layer_id.into(),
        }
    }
}

impl EditCommand for AddLayer {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        edited.layers.push(Layer::new(self.layer_id.clone()));
        Ok(edited)
    }
}

/// Moves a layer to `to_index` (0 = L1, the bottom); the others keep their order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveLayer {
    pub layer_id: String,
    pub to_index: i32,
}

impl MoveLayer {
    pub fn new(layer_id: impl Into<String>, to_index: i32) -> Self {
        Self {
            layer_id: layer_id.into(),
            to_index,
        }
    }
}

impl EditCommand for MoveLayer {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let from = project.layer_index_of(&self.layer_id);
        if from < 0 {
            return rejected(Reason::LayerNotFound);
        }
        if self.to_index < 0 || self.to_index as usize >= project.layers.len() {
            return rejected(Reason::OutOfRange);
        }
        let mut edited = project.clone();
        let layer = edited.layers.remove(from as usize);
        edited.layers.insert(self.to_index as usize, layer);
        Ok(edited)
    }
}

/// Removes an empty layer; a layer with clips must be emptied first. The last layer stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteLayer {
    pub layer_id: String,
}

impl DeleteLayer {
    pub fn new(layer_id: impl Into<String>) -> Self {
        Self {
            layer_id: layer_id.into(),
        }
    }
}

impl EditCommand for DeleteLayer {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let layer = project.layer(&self.layer_id)?.require_unlocked()?;
        if !layer.clips.is_empty() || project.layers.len() == 1 {
            return rejected(Reason::OutOfRange);
        }
        let mut edited = project.clone();
        if let Some(i) = edited.layers.iter().position(|l| l == layer) {
            edited.layers.remove(i);
        }
        Ok(edited)
    }
}

/// Hides or shows a layer's picture; its sound still plays. Works on locked layers too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetLayerHidden {
    pub layer_id: String,
    pub hidden: bool,
}

impl SetLayerHidden {
    pub fn new(layer_id: impl Into<String>, hidden: bool) -> Self {
        Self {
            layer_id: layer_id.into(),
            hidden,
        }
    }
}

impl EditCommand for SetLayerHidden {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        project.layer(&self.layer_id)?;
        Ok(project.clone().update_layer(&self.layer_id, |l| Layer {
            hidden: self.hidden,
            ..l
        }))
    }
}

/// Mutes or unmutes a layer's sound; its picture still shows. Works on locked layers too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetLayerMuted {
    pub layer_id: String,
    pub muted: bool,
}

impl SetLayerMuted {
    pub fn new(layer_id: impl Into<String>, muted: bool) -> Self {
        Self {
            layer_id: layer_id.into(),
            muted,
        }
    }
}

impl EditCommand for SetLayerMuted {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        project.layer(&self.layer_id)?;
        Ok(project.clone().update_layer(&self.layer_id, |l| Layer {
            muted: self.muted,
            ..l
        }))
    }
}

/// Locks a layer against edits, or unlocks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetLayerLocked {
    pub layer_id: String,
    pub locked: bool,
}

impl SetLayerLocked {
    pub fn new(layer_id: impl Into<String>, locked: bool) -> Self {
        Self {
            layer_id: layer_id.into(),
            locked,
        }
    }
}

impl EditCommand for SetLayerLocked {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        project.layer(&self.layer_id)?;
        Ok(project.clone().update_layer(&self.layer_id, |l| Layer {
            locked: self.locked,
            ..l
        }))
    }
}

/// Puts a new clip on a layer, or on a new layer above the top one.
#[derive(Clone, Debug, PartialEq)]
pub struct AddClip {
    pub clip: Clip,
    pub target: LayerTarget,
}

impl AddClip {
    pub fn new(clip: Clip, target: LayerTarget) -> Self {
        Self { clip, target }
    }
}

impl EditCommand for AddClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (with_layer, layer_id) = project.clone().resolve_target(&self.target)?;
        with_layer.with_clip_on(&layer_id, &self.clip)
    }
}

/// Adds a sound at its time on the first unlocked layer above the main one that is free for its
/// whole length, or on a new layer on top: an imported sound, or a voiceover recorded at the
/// playhead (#41).
#[derive(Clone, Debug)]
pub struct AddSound {
    pub clip: Clip,
    pub new_layer_id: NewId,
}

impl AddSound {
    pub fn new(clip: Clip) -> Self {
        Self {
            clip,
            new_layer_id: NewId::random(),
        }
    }

    /// The command with its new layer's id from `new_layer_id`.
    pub fn ids(self, new_layer_id: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            new_layer_id: NewId::from_fn(new_layer_id),
            ..self
        }
    }
}

impl EditCommand for AddSound {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let free = project
            .layers
            .iter()
            .skip(1)
            .find(|layer| !layer.locked && !layer.clips.iter().any(|c| c.overlaps(&self.clip)));
        let target = match free {
            Some(l) => LayerTarget::Existing(l.id.clone()),
            None => LayerTarget::NewOnTop(self.new_layer_id.next()),
        };
        AddClip::new(self.clip.clone(), target).apply(project)
    }
}

/// Moves a clip in time and, optionally, to another layer: a higher layer makes it cover what's
/// below. Dropping it above the top layer ([`LayerTarget::NewOnTop`]) creates a layer.
/// Everything linked to it, as far as the links reach, moves by the same time (#208).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveClip {
    pub clip_id: String,
    pub start_us: i64,
    pub target: Option<LayerTarget>,
}

impl MoveClip {
    pub fn new(clip_id: impl Into<String>, start_us: i64) -> Self {
        Self {
            clip_id: clip_id.into(),
            start_us,
            target: None,
        }
    }

    /// The move, to `target`.
    pub fn to(self, target: LayerTarget) -> Self {
        Self {
            target: Some(target),
            ..self
        }
    }
}

impl EditCommand for MoveClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        if self.start_us < 0 {
            return rejected(Reason::OutOfRange);
        }
        let (from, clip) = project.clip_with_layer(&self.clip_id)?;
        from.require_unlocked()?;
        let target = self
            .target
            .clone()
            .unwrap_or_else(|| LayerTarget::Existing(from.id.clone()));
        let (with_layer, to_layer_id) = project.clone().resolve_target(&target)?;
        let moved = Clip {
            start_us: self.start_us,
            ..clip.clone()
        };
        let removed = with_layer.update_layer(&from.id, |mut layer| {
            layer.clips.retain(|c| c.id != self.clip_id);
            layer
        });
        // The linked chain (a caption, detached sound, and anything linked to them) keeps its
        // layers and follows in time.
        removed.with_clip_on(&to_layer_id, &moved)?.shift_clips(
            &id_set(&project.linked_chain(&self.clip_id)),
            self.start_us - clip.start_us,
        )
    }
}
