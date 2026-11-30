//! Adjustment clips (#23). Ported from the mobile `edit/AddAdjustment.kt`.

use crate::clip::{Clip, ClipType};
use crate::edit::edit_command::{EditCommand, EditRejected, LayerTarget, Reason, rejected};
use crate::edit::layer_commands::AddClip;
use crate::project::Project;

/// Adds an adjustment clip (#23): on the top layer when it is unlocked and free for the clip's
/// time, otherwise on a new layer on top, so it grades every layer below it.
#[derive(Clone, Debug, PartialEq)]
pub struct AddAdjustment {
    pub clip: Clip,
    pub new_layer_id: String,
}

impl AddAdjustment {
    pub fn new(clip: Clip, new_layer_id: impl Into<String>) -> Self {
        Self {
            clip,
            new_layer_id: new_layer_id.into(),
        }
    }
}

impl EditCommand for AddAdjustment {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        if self.clip.r#type != ClipType::Adjustment {
            return rejected(Reason::OutOfRange);
        }
        let target = match project.layers.last() {
            Some(top) if !top.locked && !top.clips.iter().any(|c| c.overlaps(&self.clip)) => {
                LayerTarget::Existing(top.id.clone())
            }
            _ => LayerTarget::NewOnTop(self.new_layer_id.clone()),
        };
        AddClip::new(self.clip.clone(), target).apply(project)
    }
}
