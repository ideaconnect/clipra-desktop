//! Text commands (#31). A text clip with a background colour is a text card, a full-frame card;
//! one without is text over the layers below.
//!
//! Ported from the mobile `edit/TextCommands.kt`.

use crate::clip::{Clip, ClipType, TextSpec};
use crate::edit::edit_command::{EditCommand, EditRejected, LayerTarget, NewId, Reason, rejected};
use crate::edit::layer_commands::AddClip;
use crate::project::{Layer, Project};

/// Adds text clip `clip` on the first unlocked layer above L1 with room at its time, or on a new
/// layer on top, so it shows over the video.
///
/// Applying it with a clip that is not text panics, as the mobile `require` throws.
#[derive(Clone, Debug)]
pub struct AddText {
    pub clip: Clip,
    pub new_layer_id: NewId,
}

impl AddText {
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

impl EditCommand for AddText {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        assert!(
            self.clip.r#type == ClipType::Text || self.clip.r#type == ClipType::TextCard,
            "Failed requirement."
        );
        // Above every picture shown with it (desktop: a mosaic's cells, a picture in picture
        // would cover it), at least above L1 as on mobile; on the first free layer from there.
        let pictures = |layer: &Layer| {
            layer.clips.iter().any(|c| {
                matches!(c.r#type, ClipType::Video | ClipType::Photo) && c.overlaps(&self.clip)
            })
        };
        let floor = project
            .layers
            .iter()
            .rposition(pictures)
            .map_or(1, |top| top + 1)
            .max(1);
        let free = project
            .layers
            .iter()
            .skip(floor)
            .find(|layer| !layer.locked && !layer.clips.iter().any(|c| c.overlaps(&self.clip)));
        let target = match free {
            Some(l) => LayerTarget::Existing(l.id.clone()),
            None => LayerTarget::NewOnTop(self.new_layer_id.next()),
        };
        AddClip::new(self.clip.clone(), target).apply(project)
    }
}

/// Changes a text clip's words and style; a background colour makes it a card.
#[derive(Clone, Debug, PartialEq)]
pub struct SetText {
    pub clip_id: String,
    pub spec: TextSpec,
}

impl SetText {
    pub fn new(clip_id: impl Into<String>, spec: TextSpec) -> Self {
        Self {
            clip_id: clip_id.into(),
            spec,
        }
    }
}

impl EditCommand for SetText {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if clip.r#type != ClipType::Text && clip.r#type != ClipType::TextCard {
            return rejected(Reason::OutOfRange);
        }
        let r#type = if self.spec.background.is_some() {
            ClipType::TextCard
        } else {
            ClipType::Text
        };
        Ok(project.clone().replace_clip(&Clip {
            r#type,
            text: Some(self.spec.clone()),
            ..clip.clone()
        }))
    }
}
