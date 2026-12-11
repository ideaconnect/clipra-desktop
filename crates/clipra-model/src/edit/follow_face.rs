//! Follow face (#52). Ported from the mobile `edit/FollowFace.kt`, and `FollowFaceIfItFits` from
//! the mobile `FollowFaces.kt` (#221).

use std::sync::atomic::{AtomicBool, Ordering};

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

/// Follow face's answer (#221, mobile `FollowFaces.FollowFaceIfItFits`): [`FollowFace`] with the
/// path found for `started` (the clip as it was when the search began), applied to the clip as it
/// is now only while the path still fits it ([`Self::path_fits`]). Otherwise the project stays as
/// it is and [`Self::changed`] says why. The check and the edit are one command, so they see the
/// same project. The mask keeps its look from `at_us` of the clip (clip time), applied from the
/// clip's start as it is now, so a moved clip keeps the look of its own moment.
#[derive(Debug)]
pub struct FollowFaceIfItFits {
    pub started: Clip,
    pub path: Vec<(i64, FaceBox)>,
    pub at_us: i64,
    pub add_if_missing: Option<String>,
    changed: AtomicBool,
}

impl FollowFaceIfItFits {
    pub fn new(started: Clip, path: Vec<(i64, FaceBox)>, at_us: i64) -> Self {
        Self {
            started,
            path,
            at_us,
            add_if_missing: None,
            changed: AtomicBool::new(false),
        }
    }

    /// The command adding effect `r#type` when the clip has none of it yet.
    pub fn adding(self, r#type: impl Into<String>) -> Self {
        Self {
            add_if_missing: Some(r#type.into()),
            ..self
        }
    }

    /// The clip the path is for.
    pub fn clip_id(&self) -> &str {
        &self.started.id
    }

    /// Whether the last apply found the clip changed since the search began, and so left the
    /// project as it was.
    pub fn changed(&self) -> bool {
        self.changed.load(Ordering::Relaxed)
    }

    /// Whether a path found for `started` fits the clip as it is `now` (mobile `pathFits`):
    /// (a) the same media, (b) the same stabilization (the boxes are moved by it), and (c) at
    /// each sample time the same media time as before, for as long as the clip now lasts. A moved
    /// clip or one cut shorter at its end keeps its path (the keyframes past its end wait there
    /// should it grow again); one cut at its start, sped up, slowed down, reversed or made longer
    /// at its end shows other frames at those times, and doesn't.
    pub fn path_fits(started: &Clip, now: &Clip) -> bool {
        if now.source.as_ref().map(|s| &s.media_id) != started.source.as_ref().map(|s| &s.media_id)
        {
            return false;
        }
        if now.stabilize != started.stabilize {
            return false;
        }
        Self::media_times(started).starts_with(&Self::media_times(now))
    }

    /// The media time at each of Follow face's samples along `clip`.
    fn media_times(clip: &Clip) -> Vec<Option<i64>> {
        (0..clip.duration_us.max(0))
            .step_by(FaceTracking::SAMPLE_US as usize)
            .map(|t| clip.media_time_at(t))
            .collect()
    }
}

impl EditCommand for FollowFaceIfItFits {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (_, now) = project.clip_with_layer(&self.started.id)?;
        let fits = Self::path_fits(&self.started, now);
        self.changed.store(!fits, Ordering::Relaxed);
        if !fits {
            return Ok(project.clone());
        }
        FollowFace {
            clip_id: now.id.clone(),
            path: Some(self.path.clone()),
            at_us: now.start_us + self.at_us,
            add_if_missing: self.add_if_missing.clone(),
        }
        .apply(project)
    }
}
