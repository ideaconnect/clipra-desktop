//! Person cutout and chroma key (#50, #51). Ported from the mobile `edit/SetCutout.kt`.

use crate::clip::{ChromaKey, Clip, Cutout};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::kotlin::coerce_in;
use crate::project::Project;

/// Cuts the people out of a video or photo clip (#50), or keys a colour out (#51); `None` takes
/// the cutout away.
#[derive(Clone, Debug, PartialEq)]
pub struct SetCutout {
    pub clip_id: String,
    pub cutout: Option<Cutout>,
}

impl SetCutout {
    pub fn new(clip_id: impl Into<String>, cutout: Option<Cutout>) -> Self {
        Self {
            clip_id: clip_id.into(),
            cutout,
        }
    }
}

impl EditCommand for SetCutout {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        // A cutout needs a picture of its own; an adjustment clip has none.
        if !clip.takes_filters() || clip.source.is_none() {
            return rejected(Reason::OutOfRange);
        }
        let cutout = self.cutout.as_ref().map(|cutout| Cutout {
            edge_refine: coerce_in(cutout.edge_refine, 0.0, 1.0),
            hair_detail: coerce_in(cutout.hair_detail, 0.0, 1.0),
            key: cutout.key.map(|key| ChromaKey {
                similarity: coerce_in(key.similarity, 0.0, 1.0),
                smoothness: coerce_in(key.smoothness, 0.0, 1.0),
                spill: coerce_in(key.spill, 0.0, 1.0),
                ..key
            }),
            ..cutout.clone()
        });
        Ok(project.clone().replace_clip(&Clip {
            cutout,
            ..clip.clone()
        }))
    }
}
