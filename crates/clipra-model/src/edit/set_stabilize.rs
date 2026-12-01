//! Video stabilization (#54). Ported from the mobile `edit/SetStabilize.kt`.

use crate::clip::{Clip, ClipType, Stabilization};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::project::Project;

/// Steadies a video clip (#54) at a strength from 0 to 100; `None` turns stabilization off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetStabilize {
    pub clip_id: String,
    pub stabilization: Option<Stabilization>,
}

impl SetStabilize {
    pub fn new(clip_id: impl Into<String>, stabilization: Option<Stabilization>) -> Self {
        Self {
            clip_id: clip_id.into(),
            stabilization,
        }
    }
}

impl EditCommand for SetStabilize {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if clip.r#type != ClipType::Video {
            return rejected(Reason::OutOfRange);
        }
        Ok(project.clone().replace_clip(&Clip {
            stabilize: self.stabilization.map(|s| Stabilization {
                strength: s.strength.clamp(0, 100),
            }),
            ..clip.clone()
        }))
    }
}
