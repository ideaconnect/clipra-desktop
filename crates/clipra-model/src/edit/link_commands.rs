//! The Linked tool (#184): clips linked move and get cut together; these make and break links.
//!
//! Ported from the mobile `edit/LinkCommands.kt`.

use std::sync::Arc;

use crate::edit::edit_command::{EditCommand, EditRejected, NewId, Reason, rejected};
use crate::project::{LinkGroup, Project};

/// Links clip `clip_id` with `other_id`, and so with the clips either is linked with already:
/// they move and get cut together from now on. One undo step.
#[derive(Clone, Debug)]
pub struct LinkClips {
    pub clip_id: String,
    pub other_id: String,
    pub new_id: NewId,
}

impl LinkClips {
    pub fn new(clip_id: impl Into<String>, other_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
            other_id: other_id.into(),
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
}

impl EditCommand for LinkClips {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        project.clip_with_layer(&self.clip_id)?;
        project.clip_with_layer(&self.other_id)?;
        if self.clip_id == self.other_id {
            return rejected(Reason::OutOfRange);
        }
        let groups: Vec<&Arc<LinkGroup>> = project
            .links
            .iter()
            .filter(|g| {
                g.clip_ids
                    .iter()
                    .any(|id| *id == self.clip_id || *id == self.other_id)
            })
            .collect();
        let mut ids: Vec<String> = Vec::new();
        for id in groups
            .iter()
            .flat_map(|g| g.clip_ids.iter())
            .chain([&self.clip_id, &self.other_id])
        {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let group = LinkGroup {
            id: groups
                .first()
                .map_or_else(|| self.new_id.next(), |g| g.id.clone()),
            clip_ids: ids,
        };
        let mut edited = project.clone();
        edited.links = project
            .links
            .iter()
            .filter(|l| !groups.contains(l))
            .cloned()
            .chain([Arc::new(group)])
            .collect();
        Ok(edited)
    }
}

/// Takes `clip_id` out of its links: it moves and gets cut on its own. One undo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlinkClip {
    pub clip_id: String,
}

impl UnlinkClip {
    pub fn new(clip_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
        }
    }
}

impl EditCommand for UnlinkClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        project.clip_with_layer(&self.clip_id)?;
        let mut edited = project.clone();
        for group in &mut edited.links {
            if group.clip_ids.contains(&self.clip_id) {
                Arc::make_mut(group)
                    .clip_ids
                    .retain(|id| *id != self.clip_id);
            }
        }
        edited.links.retain(|g| g.clip_ids.len() > 1);
        Ok(edited)
    }
}
