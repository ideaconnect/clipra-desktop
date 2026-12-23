//! Layer commands (#12). Layers are numbered from the bottom: L1 is `layers[0]`, and higher
//! layers cover lower ones. Layers only have hide (picture), mute (sound) and lock (no edits);
//! every other setting belongs to clips.
//!
//! Ported from the mobile `edit/LayerCommands.kt`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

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
        // layers and follows in time. It moves first, so the clip is checked against where the
        // linked clips end up, not against the places they leave (#265).
        removed
            .shift_clips(
                &id_set(&project.linked_chain(&self.clip_id)),
                self.start_us - clip.start_us,
            )?
            .with_clip_on(&to_layer_id, &moved)
    }
}

/// Moves several clips together as one undo step (#261): each `delta_us` along the timeline and
/// `layers` layers up, or down when negative. A drag of one clip of a selection moves the whole
/// selection this way, and so does the agent's `move_clips`.
///
/// 1. An id the project does not hold refuses the whole edit with [`Reason::ClipNotFound`]; an
///    id given twice counts once.
/// 2. Everything linked to the clips, as far as the links reach, follows in time and keeps its
///    layer, as with [`MoveClip`]. A linked clip that is one of `clip_ids` changes layers too.
/// 3. A clip that would go below L1 refuses the edit with [`Reason::OutOfRange`]. Past the top
///    layer, new layers are made on top, one for each layer past it, with ids from `new_id`.
/// 4. Every clip leaves its place before any of them lands, so clips moved together never land
///    on each other's old places. A clip that lands on one that stays refuses the edit with
///    [`Reason::Overlap`], a start before 0 with [`Reason::OutOfRange`], and a locked layer, left
///    or landed on, with [`Reason::LayerLocked`].
#[derive(Clone, Debug)]
pub struct MoveClips {
    pub clip_ids: Vec<String>,
    pub delta_us: i64,
    pub layers: i32,
    pub new_id: NewId,
}

impl MoveClips {
    /// `clip_ids` moved `delta_us` along on their own layers.
    pub fn new(clip_ids: Vec<String>, delta_us: i64) -> Self {
        Self {
            clip_ids,
            delta_us,
            layers: 0,
            new_id: NewId::random(),
        }
    }

    /// The move, `layers` layers up (down when negative).
    pub fn layers(self, layers: i32) -> Self {
        Self { layers, ..self }
    }

    pub fn ids(self, new_id: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            new_id: NewId::from_fn(new_id),
            ..self
        }
    }
}

impl EditCommand for MoveClips {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        // The clips given, each with the place of the layer it goes to.
        let mut moving = HashSet::new();
        let mut landing: Vec<(usize, &Clip)> = Vec::new();
        for id in &self.clip_ids {
            let (layer, clip) = project.clip_with_layer(id)?;
            if !moving.insert(id.as_str()) {
                continue;
            }
            let to = i64::from(project.layer_index_of(&layer.id)) + i64::from(self.layers);
            let Ok(to) = usize::try_from(to) else {
                return rejected(Reason::OutOfRange);
            };
            landing.push((to, clip));
        }
        // What is linked to them follows in time on its own layer. A clip already reached has
        // the same chain as the one that reached it.
        let mut reached: HashSet<String> = HashSet::new();
        for id in &self.clip_ids {
            if !reached.insert(id.clone()) {
                continue;
            }
            for partner in project.linked_chain(id) {
                if let Some((layer, clip)) = project.find_clip(&partner)
                    && !moving.contains(partner.as_str())
                {
                    moving.insert(clip.id.as_str());
                    landing.push((project.layer_index_of(&layer.id) as usize, clip));
                }
                reached.insert(partner);
            }
        }
        if self.delta_us == 0 && self.layers == 0 {
            return Ok(project.clone());
        }
        let mut edited = project.clone();
        let top = landing.iter().map(|(to, _)| *to).max().unwrap_or(0);
        while edited.layers.len() <= top {
            edited.layers.push(Layer::new(self.new_id.next()));
        }
        for layer in &mut edited.layers {
            if layer.clips.iter().any(|c| moving.contains(c.id.as_str())) {
                layer.require_unlocked()?;
                layer.clips.retain(|c| !moving.contains(c.id.as_str()));
            }
        }
        let mut by_layer: BTreeMap<usize, Vec<Arc<Clip>>> = BTreeMap::new();
        for (to, clip) in landing {
            let start_us = clip.start_us + self.delta_us;
            if start_us < 0 {
                return rejected(Reason::OutOfRange);
            }
            by_layer.entry(to).or_default().push(Arc::new(Clip {
                start_us,
                ..clip.clone()
            }));
        }
        // Clips on a layer never overlap ([`Layer::with_clip`]): once sorted, any overlap shows
        // between neighbours.
        for (to, clips) in by_layer {
            let layer = &mut edited.layers[to];
            layer.require_unlocked()?;
            layer.clips.extend(clips);
            layer.clips.sort_by_key(|c| c.start_us);
            if layer.clips.windows(2).any(|w| w[0].overlaps(&w[1])) {
                return rejected(Reason::Overlap);
            }
        }
        Ok(edited)
    }
}
