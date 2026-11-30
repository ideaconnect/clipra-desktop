//! Follow face (#52). Ported from the mobile `edit/FollowFace.kt`.

use crate::clip::{Clip, Mask};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::face_tracking::{FaceBox, FaceTracking};
use crate::filters::Filters;
use crate::project::Project;

/// Follow face (#52): the clip's mask follows the face along `path` (clip time, smoothed by
/// `FaceTracking::track`) as keyframes, which stay editable. It keeps the mask's shape and
/// settings, from the one at `at_us` (timeline time); without a mask it starts an oval over
/// `add_if_missing`, adding that effect at full strength if needed (#239). A `None` `path` stops
/// following, leaving the mask where it is at `at_us`. One undo step.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowFace {
    pub clip_id: String,
    pub path: Option<Vec<(i64, FaceBox)>>,
    pub at_us: i64,
    pub add_if_missing: Option<String>,
}

impl FollowFace {
    const DEFAULT_FEATHER: f32 = 0.04;

    pub fn new(clip_id: impl Into<String>, path: Option<Vec<(i64, FaceBox)>>, at_us: i64) -> Self {
        Self {
            clip_id: clip_id.into(),
            path,
            at_us,
            add_if_missing: None,
        }
    }

    /// The command adding effect `r#type` when the clip has none of it yet.
    pub fn adding(self, r#type: impl Into<String>) -> Self {
        Self {
            add_if_missing: Some(r#type.into()),
            ..self
        }
    }
}

impl EditCommand for FollowFace {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if !clip.takes_filters() || clip.source.is_none() {
            return rejected(Reason::OutOfRange);
        }
        let current = clip.mask_at(self.at_us - clip.start_us);
        let Some(path) = &self.path else {
            let Some(current) = current else {
                return Ok(project.clone());
            };
            let still = Mask {
                follow_face: false,
                ..current
            };
            return Ok(project.clone().replace_clip(&Clip {
                mask: Some(still),
                mask_keyframes: Vec::new(),
                ..clip.clone()
            }));
        };
        if path.is_empty() {
            return rejected(Reason::OutOfRange);
        }
        let needed = self
            .add_if_missing
            .as_deref()
            .filter(|t| !clip.effects.iter().any(|e| e.r#type == *t));
        let with_effect = match needed {
            Some(needed) => clip.with_filter(Some(needed), Filters::MASK_STRENGTH),
            None => clip.clone(),
        };
        let base = current.unwrap_or_else(|| Mask {
            feather: Self::DEFAULT_FEATHER,
            effect: self.add_if_missing.clone(),
            ..Mask::default()
        });
        let keyframes = FaceTracking::keyframes(path, &base);
        Ok(project.clone().replace_clip(&Clip {
            mask: Some(keyframes[0].value.clone()),
            mask_keyframes: keyframes,
            ..with_effect
        }))
    }
}
