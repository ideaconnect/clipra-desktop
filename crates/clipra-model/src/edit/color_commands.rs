//! Colour commands (#28). Ported from the mobile `edit/ColorCommands.kt`.

use std::sync::Arc;

use crate::clip::{Clip, ColorGrade};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::project::Project;

/// Grades a picture clip (#28); a neutral grade, or `None`, takes it away.
#[derive(Clone, Debug, PartialEq)]
pub struct SetColor {
    pub clip_id: String,
    pub grade: Option<ColorGrade>,
}

impl SetColor {
    pub fn new(clip_id: impl Into<String>, grade: Option<ColorGrade>) -> Self {
        Self {
            clip_id: clip_id.into(),
            grade,
        }
    }
}

impl EditCommand for SetColor {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if !clip.takes_filters() {
            return rejected(Reason::OutOfRange);
        }
        Ok(project.clone().replace_clip(&Clip {
            color: self.grade.clone().filter(|g| !g.is_neutral()),
            ..clip.clone()
        }))
    }
}

/// Paste to other clips (#28): gives every picture clip on an unlocked layer the grade of
/// `from_clip_id`, in one undo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteColor {
    pub from_clip_id: String,
}

impl PasteColor {
    pub fn new(from_clip_id: impl Into<String>) -> Self {
        Self {
            from_clip_id: from_clip_id.into(),
        }
    }

    /// The clips [`PasteColor`] from `from_clip_id` would grade.
    pub fn targets(project: &Project, from_clip_id: &str) -> i32 {
        project
            .layers
            .iter()
            .filter(|l| !l.locked)
            .map(|l| {
                l.clips
                    .iter()
                    .filter(|c| c.id != from_clip_id && c.takes_filters())
                    .count() as i32
            })
            .sum()
    }
}

impl EditCommand for PasteColor {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (_, from) = project.clip_with_layer(&self.from_clip_id)?;
        let grade = &from.color;
        let mut edited = project.clone();
        for layer in edited.layers.iter_mut().filter(|l| !l.locked) {
            for clip in &mut layer.clips {
                if clip.id != self.from_clip_id && clip.takes_filters() {
                    Arc::make_mut(clip).color = grade.clone();
                }
            }
        }
        Ok(edited)
    }
}
