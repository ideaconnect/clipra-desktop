//! Linked clips (a caption and its source, detached audio and its video) move and get cut
//! together. These helpers find a clip's partners and move clips together.
//!
//! Ported from the mobile `edit/Links.kt`.

use std::collections::HashSet;
use std::sync::Arc;

use crate::clip::{Clip, ClipType};
use crate::edit::edit_command::{EditRejected, Reason, rejected};
use crate::project::{Layer, LinkGroup, Project};

impl Project {
    /// The other clips in `clip_id`'s link groups: a set, in the order the groups list them.
    pub fn linked_partners(&self, clip_id: &str) -> Vec<String> {
        let mut partners: Vec<String> = Vec::new();
        for group in self
            .links
            .iter()
            .filter(|g| g.clip_ids.iter().any(|id| id == clip_id))
        {
            for id in &group.clip_ids {
                if id != clip_id && !partners.contains(id) {
                    partners.push(id.clone());
                }
            }
        }
        partners
    }

    /// Every clip reached from `clip_id` through [`Self::linked_partners`], chained as far as
    /// the links go, without `clip_id` itself (#208, the phone's #352): a caption linked to a
    /// detached sound, not to its video, is reached from the video through the sound. Breadth
    /// first, so the direct partners come first, in their order. Each link group is read once,
    /// so a source with hundreds of captions costs no more than its groups' length.
    pub fn linked_chain(&self, clip_id: &str) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::from([clip_id]);
        let mut chain: Vec<&str> = Vec::new();
        let mut read = vec![false; self.links.len()];
        let mut current = clip_id;
        let mut next = 0;
        loop {
            for (group, read) in self.links.iter().zip(read.iter_mut()) {
                if *read || !group.clip_ids.iter().any(|id| id == current) {
                    continue;
                }
                *read = true;
                for id in &group.clip_ids {
                    if seen.insert(id) {
                        chain.push(id);
                    }
                }
            }
            let Some(id) = chain.get(next) else { break };
            current = id;
            next += 1;
        }
        chain.into_iter().map(String::from).collect()
    }

    /// The clips that go with `clip` when it is deleted: everything linked to it, as far as the
    /// links reach ([`Self::linked_chain`], #208), or none for a caption, which goes alone
    /// (#179). Copy and Cut take the same clips along (#196).
    pub(crate) fn taken_along(&self, clip: &Clip) -> Vec<String> {
        if clip.r#type == ClipType::Caption {
            Vec::new()
        } else {
            self.linked_chain(&clip.id)
        }
    }

    /// `clip`'s detached sound, or the video a detached sound came from (#41): linked partners
    /// of the same media that play in step with it (same start, length, media span and speed). A
    /// speed change keeps them in step. Trims don't change what plays when, so a partner trimmed
    /// apart (a J or L cut) stays in sync but no longer counts as in step.
    pub(crate) fn in_step(&self, clip: &Clip) -> Vec<Clip> {
        self.linked_partners(&clip.id)
            .iter()
            .filter_map(|id| self.find_clip(id).map(|(_, c)| c))
            .filter(|it| {
                (it.r#type == ClipType::Audio || it.r#type == ClipType::Video)
                    && it.source.is_some()
                    && it.source == clip.source
                    && it.start_us == clip.start_us
                    && it.duration_us == clip.duration_us
                    && it.speed == clip.speed
            })
            .cloned()
            .collect()
    }

    /// Shifts `clip_ids` by `delta_us` on their own layers, refusing overlaps and locked layers.
    pub(crate) fn shift_clips(
        mut self,
        clip_ids: &HashSet<String>,
        delta_us: i64,
    ) -> Result<Project, EditRejected> {
        if clip_ids.is_empty() || delta_us == 0 {
            return Ok(self);
        }
        for layer in &mut self.layers {
            if !layer.clips.iter().any(|c| clip_ids.contains(&c.id)) {
                continue;
            }
            layer.require_unlocked()?;
            for clip in &mut layer.clips {
                if !clip_ids.contains(&clip.id) {
                    continue;
                }
                let start = clip.start_us + delta_us;
                if start < 0 {
                    return rejected(Reason::OutOfRange);
                }
                Arc::make_mut(clip).start_us = start;
            }
            layer.clips.sort_by_key(|c| c.start_us);
            if layer.clips.windows(2).any(|w| w[0].overlaps(&w[1])) {
                return rejected(Reason::Overlap);
            }
        }
        Ok(self)
    }

    /// Puts `moved` in their new places on their own layers, refusing overlaps, locked layers
    /// and a start before 0 (#148), the same way [`Self::shift_clips`] does.
    pub(crate) fn place_clips(mut self, moved: &[Clip]) -> Result<Project, EditRejected> {
        if moved.is_empty() {
            return Ok(self);
        }
        let ids: HashSet<&str> = moved.iter().map(|c| c.id.as_str()).collect();
        for layer in &mut self.layers {
            let mine: Vec<&Clip> = moved
                .iter()
                .filter(|m| layer.clips.iter().any(|c| c.id == m.id))
                .collect();
            if mine.is_empty() {
                continue;
            }
            layer.require_unlocked()?;
            if mine.iter().any(|c| c.start_us < 0) {
                return rejected(Reason::OutOfRange);
            }
            let mut placed = Layer {
                clips: layer
                    .clips
                    .iter()
                    .filter(|c| !ids.contains(c.id.as_str()))
                    .cloned()
                    .collect(),
                ..layer.clone()
            };
            for clip in mine {
                placed = placed.with_clip(clip.clone())?;
            }
            *layer = placed;
        }
        Ok(self)
    }

    /// Removes clips everywhere, and from link groups; groups left with one clip are dropped.
    pub(crate) fn remove_clips(
        mut self,
        clip_ids: &HashSet<String>,
    ) -> Result<Project, EditRejected> {
        for layer in &mut self.layers {
            if layer.clips.iter().any(|c| clip_ids.contains(&c.id)) {
                layer.require_unlocked()?;
            }
            layer.clips.retain(|c| !clip_ids.contains(&c.id));
        }
        for group in &mut self.links {
            if group.clip_ids.iter().any(|id| clip_ids.contains(id)) {
                Arc::make_mut(group)
                    .clip_ids
                    .retain(|id| !clip_ids.contains(id));
            }
        }
        self.links.retain(|g| g.clip_ids.len() > 1);
        self.transcripts.retain(|t| !clip_ids.contains(&t.clip_id));
        Ok(self)
    }

    /// The project with `updated` in place of the clip with its id, wherever it is.
    pub fn replace_clip(mut self, updated: &Clip) -> Project {
        for layer in &mut self.layers {
            for clip in &mut layer.clips {
                if clip.id == updated.id {
                    *clip = Arc::new(updated.clone());
                }
            }
        }
        self
    }

    pub(crate) fn add_link(mut self, group_id: String, clip_ids: Vec<String>) -> Project {
        self.links.push(Arc::new(LinkGroup {
            id: group_id,
            clip_ids,
        }));
        self
    }

    /// `clip` put on the layer `layer_id` ([`crate::project::Layer::with_clip`]).
    pub(crate) fn with_clip_on(self, layer_id: &str, clip: &Clip) -> Result<Project, EditRejected> {
        self.try_update_layer(layer_id, |layer| layer.with_clip(clip.clone()))
    }
}

/// A set of ids, as the Kotlin `Set<String>` the link helpers take.
pub(crate) fn id_set<'a>(ids: impl IntoIterator<Item = &'a String>) -> HashSet<String> {
    ids.into_iter().cloned().collect()
}
