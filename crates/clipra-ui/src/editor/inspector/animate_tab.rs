//! The Animate tab (mobile `AnimateControls`; spec sections 5 and 10): how the clip comes in,
//! goes out and, for clips that aren't text, moves in a loop. In and out last 0.6 s, or half a
//! shorter clip (`Animations::length_us`).

use std::rc::Rc;

use clipra_model::animations::Animations;
use clipra_model::{Animation, Clip, ClipType, SetAnimation};
use slint::{ModelRc, VecModel};

use super::EditorVm;
use crate::app::Ui;
use crate::tr::tr;
use crate::{AnimateTabView, ChoiceView};

/// The name of animation `id` (mobile `animationName`); `None` is None.
pub(super) fn animation_name(id: Option<&str>) -> String {
    match id {
        Some("fade") => tr("Fade"),
        Some("zoom_in") => tr("Zoom in"),
        Some("slide_up") => tr("Slide up"),
        Some("spin") => tr("Spin"),
        Some("zoom_out") => tr("Zoom out"),
        Some("slide_down") => tr("Slide down"),
        Some("ken_burns") => tr("Ken Burns"),
        Some("shake") => tr("Shake"),
        Some("pulse") => tr("Pulse"),
        Some("typewriter") => tr("Typewriter"),
        Some("fade_up") => tr("Fade up"),
        Some("pop") => tr("Pop"),
        Some("slide") => tr("Slide"),
        Some("bounce") => tr("Bounce"),
        Some("wave") => tr("Wave"),
        Some("glitch") => tr("Glitch in"),
        _ => tr("None"),
    }
}

/// Text comes in and goes out letter by letter, and has no loop.
fn is_text(clip: &Clip) -> bool {
    matches!(clip.r#type, ClipType::Text | ClipType::TextCard)
}

/// The choices of a row (0 In, 1 Out, 2 Loop), None first; text has no Loop row.
pub(super) fn choices(clip: &Clip, row: i32) -> Vec<Option<&'static str>> {
    let ids: &[&'static str] = match (row, is_text(clip)) {
        (0, true) => &Animations::TEXT_IN,
        (0, false) => &Animations::CLIP_IN,
        (1, true) => &Animations::TEXT_OUT,
        (1, false) => &Animations::CLIP_OUT,
        (2, false) => &Animations::CLIP_LOOP,
        _ => return Vec::new(),
    };
    std::iter::once(None)
        .chain(ids.iter().map(|&id| Some(id)))
        .collect()
}

/// The clip's animation with choice `index` of `row` picked (mobile `onPick`).
pub(super) fn picked(clip: &Clip, row: i32, index: usize) -> Option<Animation> {
    let id = choices(clip, row).get(index)?.map(str::to_string);
    let mut animation = clip.animation.clone().unwrap_or_default();
    match row {
        0 => animation.enter = id,
        1 => animation.exit = id,
        2 => animation.r#loop = id,
        _ => return None,
    }
    Some(animation)
}

impl EditorVm {
    pub(super) fn animate_view(&self, clip: &Clip) -> AnimateTabView {
        let animation = clip.animation.clone().unwrap_or_default();
        let row = |row: i32, selected: &Option<String>| {
            ModelRc::new(VecModel::from(
                choices(clip, row)
                    .into_iter()
                    .map(|id| ChoiceView {
                        label: animation_name(id).into(),
                        selected: selected.as_deref() == id,
                    })
                    .collect::<Vec<_>>(),
            ))
        };
        AnimateTabView {
            enter: row(0, &animation.enter),
            exit: row(1, &animation.exit),
            r#loop: row(2, &animation.r#loop),
            text: is_text(clip),
            length: crate::labels::seconds(Animations::length_us(clip.duration_us)).into(),
        }
    }

    pub(super) fn animation_picked(&mut self, ui: &Rc<Ui>, row: i32, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let Some(animation) = usize::try_from(index)
            .ok()
            .and_then(|i| picked(&clip, row, i))
        else {
            return;
        };
        if Some(&animation) != clip.animation.as_ref() {
            self.edit(ui, SetAnimation::new(clip.id.clone(), Some(animation)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::TextSpec;

    fn sunset() -> Clip {
        let mut clip = Clip::new("sunset", ClipType::Video, 0, 9_200_000);
        clip.animation = Some(Animation {
            enter: Some("zoom_in".into()),
            exit: None,
            r#loop: Some("ken_burns".into()),
        });
        clip
    }

    /// Mobile `AnimateScreenTest.aClipComesInGoesOutAndLoops`.
    #[test]
    fn a_clip_comes_in_goes_out_and_loops() {
        let clip = sunset();
        let fade_out = picked(&clip, 1, 1).unwrap();
        assert_eq!(
            fade_out,
            Animation {
                enter: Some("zoom_in".into()),
                exit: Some("fade".into()),
                r#loop: Some("ken_burns".into()),
            }
        );
        let clip = Clip {
            animation: Some(fade_out),
            ..clip
        };
        assert_eq!(
            picked(&clip, 0, 0).unwrap(),
            Animation {
                enter: None,
                exit: Some("fade".into()),
                r#loop: Some("ken_burns".into()),
            }
        );
        assert_eq!(
            choices(&clip, 0),
            [
                None,
                Some("fade"),
                Some("zoom_in"),
                Some("slide_up"),
                Some("spin")
            ]
        );
        assert_eq!(picked(&clip, 0, 9), None);
    }

    /// Mobile `AnimateScreenTest.textHasItsOwnAnimationsAndNoLoop`.
    #[test]
    fn text_has_its_own_animations_and_no_loop() {
        let mut card = Clip::new("title", ClipType::TextCard, 0, 3_000_000);
        card.text = Some(TextSpec::new("Day two"));
        assert_eq!(choices(&card, 0)[1], Some("typewriter"));
        assert_eq!(choices(&card, 0).len(), 8);
        assert_eq!(
            choices(&card, 1),
            [None, Some("fade"), Some("pop"), Some("slide")]
        );
        assert!(choices(&card, 2).is_empty());
        assert_eq!(animation_name(Some("glitch")), "Glitch in");
        assert_eq!(animation_name(None), "None");
    }
}
