//! Mosaic commands (#17). Ported from the mobile `edit/MosaicCommands.kt`.

use std::sync::Arc;

use crate::clip::{Clip, ClipType};
use crate::edit::edit_command::{EditCommand, EditRejected, LayerTarget, Reason, rejected};
use crate::edit::layer_commands::AddClip;
use crate::format::{Format, Layout};
use crate::project::Project;

/// Puts a clip into a mosaic cell (#17), or back over the whole frame with `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetCell {
    pub clip_id: String,
    pub cell: Option<i32>,
}

impl SetCell {
    pub fn new(clip_id: impl Into<String>, cell: Option<i32>) -> Self {
        Self {
            clip_id: clip_id.into(),
            cell,
        }
    }
}

impl EditCommand for SetCell {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if let Some(cell) = self.cell
            && !(0..project.format.layout.cells()).contains(&cell)
        {
            return rejected(Reason::OutOfRange);
        }
        Ok(project.clone().replace_clip(&Clip {
            cell: self.cell,
            ..clip.clone()
        }))
    }
}

/// Changes the project's mosaic layout (#17). Clips keep their cell numbers: a cell the new
/// layout doesn't have folds back into it (see `Cells::rect`), and changing back puts every clip
/// where it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetLayout {
    pub layout: Layout,
}

impl SetLayout {
    pub fn new(layout: Layout) -> Self {
        Self { layout }
    }
}

impl EditCommand for SetLayout {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        edited.format = Format {
            layout: self.layout,
            ..project.format
        };
        Ok(edited)
    }
}

/// Adds an imported picture to a mosaic project (#17): into the first empty cell, from the
/// start, on the lowest unlocked layer with room (`new_layer_id` when none has). Once every cell
/// has a clip, it follows the last clip of the first cell. A Single project appends it to the
/// main layer, as always.
#[derive(Clone, Debug, PartialEq)]
pub struct AddToMosaic {
    pub clip: Clip,
    pub new_layer_id: String,
}

impl AddToMosaic {
    pub fn new(clip: Clip, new_layer_id: impl Into<String>) -> Self {
        Self {
            clip,
            new_layer_id: new_layer_id.into(),
        }
    }
}

fn is_picture(r#type: ClipType) -> bool {
    r#type == ClipType::Video || r#type == ClipType::Photo
}

impl EditCommand for AddToMosaic {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let cells = project.format.layout.cells();
        let main = project.layers.first().expect("a project has a layer");
        if cells <= 1 {
            let start = main.clips.iter().map(|c| c.end_us()).max().unwrap_or(0);
            return AddClip::new(
                Clip {
                    start_us: start,
                    ..self.clip.clone()
                },
                LayerTarget::Existing(main.id.clone()),
            )
            .apply(project);
        }
        let pictures: Vec<&Clip> = project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| is_picture(c.r#type))
            .collect();
        let free = (0..cells).find(|cell| !pictures.iter().any(|c| c.cell == Some(*cell)));
        let Some(free) = free else {
            // The first of the latest, as Kotlin's `maxBy`.
            let first = pictures
                .iter()
                .filter(|c| c.cell == Some(0))
                .rev()
                .max_by_key(|c| c.end_us())
                .expect("a clip in the first cell");
            let layer = project
                .layers
                .iter()
                .find(|l| l.clips.iter().any(|c| c.id == first.id))
                .expect("the clip's layer");
            let placed = Clip {
                start_us: first.end_us(),
                cell: Some(0),
                ..self.clip.clone()
            };
            return AddClip::new(placed, LayerTarget::Existing(layer.id.clone())).apply(project);
        };
        let placed = Clip {
            start_us: 0,
            cell: Some(free),
            ..self.clip.clone()
        };
        let layer = project
            .layers
            .iter()
            .find(|l| !l.locked && !l.clips.iter().any(|c| c.overlaps(&placed)));
        let target = match layer {
            Some(l) => LayerTarget::Existing(l.id.clone()),
            None => LayerTarget::NewOnTop(self.new_layer_id.clone()),
        };
        AddClip::new(placed, target).apply(project)
    }
}
