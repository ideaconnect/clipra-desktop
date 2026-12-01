//! Text templates (#34). Ported from the mobile `edit/ApplyTextTemplate.kt`.

use crate::clip::{Clip, ClipType, Keyframed, TextSpec, Transform};
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::project::Project;
use crate::text_templates::TextTemplate;

/// Gives a text clip `template`'s look (#34) in one step: its font, weight, size, colours,
/// alignment and effect, and for words over a video its place. The clip keeps its own words, and
/// everything stays editable. A text card keeps a card colour; words over a video have none.
#[derive(Clone, Debug, PartialEq)]
pub struct ApplyTextTemplate {
    pub clip_id: String,
    pub template: TextTemplate,
}

impl ApplyTextTemplate {
    pub fn new(clip_id: impl Into<String>, template: TextTemplate) -> Self {
        Self {
            clip_id: clip_id.into(),
            template,
        }
    }
}

impl EditCommand for ApplyTextTemplate {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let Some(spec) = clip
            .text
            .as_ref()
            .filter(|_| clip.r#type == ClipType::Text || clip.r#type == ClipType::TextCard)
        else {
            return rejected(Reason::OutOfRange);
        };
        let card = clip.r#type == ClipType::TextCard;
        let template = &self.template.spec;
        let look = TextSpec {
            text: spec.text.clone(),
            background: if card {
                template.background.or(spec.background)
            } else {
                None
            },
            ..template.clone()
        };
        // A place only for words over a video, and only when nothing animates where they are.
        let y = self
            .template
            .y
            .filter(|_| !card && clip.transform.keyframes.is_empty());
        let transform = match y {
            Some(y) => Keyframed {
                value: Transform {
                    y,
                    ..clip.transform.value
                },
                ..clip.transform.clone()
            },
            None => clip.transform.clone(),
        };
        Ok(project.clone().replace_clip(&Clip {
            text: Some(look),
            transform,
            ..clip.clone()
        }))
    }
}
