//! The Animate tab (mobile `AnimateControls`; spec sections 5 and 10): how the clip comes in,
//! goes out and, for clips that aren't text, moves in a loop. In and out last 0.6 s, or half a
//! shorter clip (`Animations::length_us`); desktop: or the length typed for them
//! (`Animations::enter_length_us`).

use std::rc::Rc;

use clipra_model::animations::Animations;
use clipra_model::{Animation, Clip, ClipType, EditCommand, Project, SetAnimation};

use super::{EditorVm, command, format, targets_of};
use crate::app::Ui;
use crate::lists::keep;
use crate::tr::tr;
use crate::{AnimateTabView, ChoiceView, InspectorTab};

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

/// The clip's animation with animation `id` (`None`: None) picked in `row`, when the row offers
/// it for the clip: a pick on one selected clip goes to the others by its name (#261), as text
/// and other clips offer different ones.
fn with_choice(clip: &Clip, row: i32, id: Option<&str>) -> Option<Animation> {
    let index = choices(clip, row).iter().position(|c| *c == id)?;
    picked(clip, row, index)
}

/// The [`SetAnimation`] giving `clip` `animation`, or none when it has it already.
fn animation_command(clip: &Clip, animation: Animation) -> Option<Box<dyn EditCommand>> {
    (Some(&animation) != clip.animation.as_ref())
        .then(|| command(SetAnimation::new(clip.id.clone(), Some(animation))))
        .flatten()
}

/// Choice `index` of `row` picked on `shown`: for it and each other selected clip with the
/// Animate tab that offers it, by its name. The Text inspector's In and Out are picked here too
/// (#314), whatever tab was picked last: a caption has the Clip tab and takes no animation.
fn choice_commands(
    project: &Project,
    shown: Clip,
    selection: &[String],
    row: i32,
    index: usize,
) -> Vec<Box<dyn EditCommand>> {
    let Some(&id) = choices(&shown, row).get(index) else {
        return Vec::new();
    };
    targets_of(project, shown, selection, InspectorTab::Animate)
        .iter()
        .filter_map(|clip| animation_command(clip, with_choice(clip, row, id)?))
        .collect()
}

/// The seconds typed for In (`out` false) or Out: for `shown` and each other selected clip with
/// the Animate tab that comes in (goes out).
fn length_commands(
    project: &Project,
    shown: Clip,
    selection: &[String],
    out: bool,
    text: &str,
) -> Vec<Box<dyn EditCommand>> {
    targets_of(project, shown, selection, InspectorTab::Animate)
        .iter()
        .filter_map(|clip| animation_command(clip, with_length(clip, out, text)?))
        .collect()
}

/// How long In and Out last on `clip`, in seconds ("0.6"), each empty when it has no animation
/// (the Animate tab's and the Text inspector's lengths).
pub(crate) fn lengths(clip: &Clip) -> (String, String) {
    let Some(animation) = &clip.animation else {
        return Default::default();
    };
    let length = |set: bool, us: i64| {
        if set {
            format::seconds(us)
        } else {
            String::new()
        }
    };
    (
        length(
            animation.enter.is_some(),
            Animations::enter_length_us(animation, clip.duration_us),
        ),
        length(
            animation.exit.is_some(),
            Animations::exit_length_us(animation, clip.duration_us),
        ),
    )
}

/// The clip's animation with In (`out` false) or Out lasting the seconds typed, kept to what
/// the clip has room for; `None` when the text isn't a number or nothing comes in (goes out).
fn with_length(clip: &Clip, out: bool, text: &str) -> Option<Animation> {
    let animation = clip.animation.as_ref()?;
    let animates = if out {
        animation.exit.is_some()
    } else {
        animation.enter.is_some()
    };
    if !animates {
        return None;
    }
    let seconds = format::parse_number(text)?;
    let us = (f64::from(seconds) * 1e6).round() as i64;
    Some(Animations::with_length(
        animation,
        out,
        us,
        clip.duration_us,
    ))
}

impl EditorVm {
    pub(super) fn animate_view(&self, clip: &Clip) -> AnimateTabView {
        let animation = clip.animation.clone().unwrap_or_default();
        let lists = &self.inspector.lists;
        let row = |row: i32, selected: &Option<String>| {
            choices(clip, row)
                .into_iter()
                .map(|id| ChoiceView {
                    label: animation_name(id).into(),
                    selected: selected.as_deref() == id,
                })
                .collect()
        };
        let (enter_length, exit_length) = lengths(clip);
        AnimateTabView {
            enter: keep(&lists.enter, row(0, &animation.enter)),
            exit: keep(&lists.exit, row(1, &animation.exit)),
            r#loop: keep(&lists.r#loop, row(2, &animation.r#loop)),
            text: is_text(clip),
            enter_length: enter_length.into(),
            exit_length: exit_length.into(),
        }
    }

    /// A length typed for In (row 0) or Out (1) in the Animate tab; a typo puts the length back.
    pub(super) fn animation_length_edited(&mut self, ui: &Rc<Ui>, row: i32, text: &str) {
        let commands = self.length_typed(row == 1, text);
        if !self.edit_all(ui, commands) {
            self.refresh_inspector(ui);
        }
    }

    /// An animation picked in `row` in the Animate tab.
    pub(super) fn animation_picked(&mut self, ui: &Rc<Ui>, row: i32, index: i32) {
        let commands = self.choice_picked(row, index);
        self.edit_all(ui, commands);
    }

    /// The commands for choice `index` of `row` picked on the clip shown, in the Animate tab or
    /// the Text inspector (`choice_commands`).
    pub(crate) fn choice_picked(&self, row: i32, index: i32) -> Vec<Box<dyn EditCommand>> {
        let Some((_, shown)) = self.selected_clip() else {
            return Vec::new();
        };
        let Ok(index) = usize::try_from(index) else {
            return Vec::new();
        };
        choice_commands(&self.project(), shown, &self.selection, row, index)
    }

    /// The commands for a length typed for In (`out` false) or Out on the clip shown, in the
    /// Animate tab or the Text inspector (`length_commands`).
    pub(crate) fn length_typed(&self, out: bool, text: &str) -> Vec<Box<dyn EditCommand>> {
        let Some((_, shown)) = self.selected_clip() else {
            return Vec::new();
        };
        length_commands(&self.project(), shown, &self.selection, out, text)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use clipra_model::{AllOf, EditHistory, Layer, TextSpec};

    fn sunset() -> Clip {
        let mut clip = Clip::new("sunset", ClipType::Video, 0, 9_200_000);
        clip.animation = Some(Animation {
            enter: Some("zoom_in".into()),
            exit: None,
            r#loop: Some("ken_burns".into()),
            ..Animation::default()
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
                ..Animation::default()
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
                ..Animation::default()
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

    /// Desktop: In and Out show how long they last, and take a length typed in seconds.
    #[test]
    fn in_and_out_take_a_typed_length() {
        let mut clip = sunset();
        assert_eq!(lengths(&clip), ("0.6".to_string(), String::new()));
        let slower = with_length(&clip, false, "2,5 s").unwrap();
        assert_eq!(slower.enter_us, Some(2_500_000));
        clip.animation = Some(slower);
        assert_eq!(lengths(&clip), ("2.5".to_string(), String::new()));
        // Nothing goes out, so Out takes no length; a typo changes nothing.
        assert_eq!(with_length(&clip, true, "1"), None);
        assert_eq!(with_length(&clip, false, "slow"), None);
        // Going both ways on a 9.2 s clip, each is at most half of it.
        let both = picked(&clip, 1, 1).unwrap();
        clip.animation = Some(both);
        let long = with_length(&clip, true, "8").unwrap();
        assert_eq!(long.exit_us, Some(4_600_000));
        clip.animation = Some(long);
        assert_eq!(lengths(&clip), ("2.5".to_string(), "4.6".to_string()));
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

    /// Two titles, a photo, a caption and a sound, all selected, a title first.
    fn titles_and_others() -> (Project, Vec<String>) {
        let clips = [
            ("day-one", ClipType::Text),
            ("stamp", ClipType::Photo),
            ("cap", ClipType::Caption),
            ("guitar", ClipType::Audio),
            ("day-two", ClipType::Text),
        ];
        let mut layer = Layer::new("L1");
        for (i, (id, r#type)) in clips.into_iter().enumerate() {
            let mut clip = Clip::new(id, r#type, i as i64 * 3_000_000, 3_000_000);
            if r#type == ClipType::Text {
                clip.text = Some(TextSpec::new(id));
            }
            layer.clips.push(Arc::new(clip));
        }
        let mut project = Project::new("p", "Titles");
        project.layers = vec![layer];
        let selection = clips.map(|(id, _)| id.to_string()).to_vec();
        (project, selection)
    }

    /// The exit of clip `id`, and its typed length.
    fn exit_of(project: &Project, id: &str) -> (Option<String>, Option<i64>) {
        let animation = project.find_clip(id).unwrap().1.animation.clone();
        animation.map_or((None, None), |a| (a.exit, a.exit_us))
    }

    /// #314: an In or Out picked on a title goes by its name to every selected clip with the
    /// Animate tab that offers it, and a length to those that have the animation.
    #[test]
    fn a_pick_on_a_title_goes_to_the_selected_clips_that_offer_it() {
        let (project, selection) = titles_and_others();
        let shown = |p: &Project| p.find_clip("day-one").unwrap().1.clone();
        let mut history = EditHistory::new(project.clone());

        // Out "Fade" is the first choice after None: the photo offers it too.
        let fade = choice_commands(&project, shown(&project), &selection, 1, 1);
        history.apply(AllOf::new(fade)).unwrap();
        let faded = Project::clone(history.project());
        for id in ["day-one", "stamp", "day-two"] {
            assert_eq!(exit_of(&faded, id).0.as_deref(), Some("fade"), "{id}");
        }
        for id in ["cap", "guitar"] {
            assert_eq!(faded.find_clip(id).unwrap().1.animation, None, "{id}");
        }
        history.undo();
        assert_eq!(**history.project(), project);
        assert!(!history.can_undo());
        history.redo();

        // In "Typewriter" is a text's animation only.
        let typewriter = choice_commands(&faded, shown(&faded), &selection, 0, 1);
        history.apply(AllOf::new(typewriter)).unwrap();
        let typed = Project::clone(history.project());
        let enter = |id: &str| {
            let animation = typed.find_clip(id).unwrap().1.animation.clone();
            animation.and_then(|a| a.enter)
        };
        assert_eq!(enter("day-one").as_deref(), Some("typewriter"));
        assert_eq!(enter("day-two").as_deref(), Some("typewriter"));
        assert_eq!(enter("stamp"), None);

        // A length for Out goes to each clip that goes out, the photo too: not to the title
        // whose Out was taken away.
        let second = typed.find_clip("day-two").unwrap().1.clone();
        let none = choice_commands(&typed, second, &[], 1, 0);
        let without = AllOf::new(none).apply(&typed).unwrap();
        let longer = length_commands(&without, shown(&without), &selection, true, "1,5");
        let longer = AllOf::new(longer).apply(&without).unwrap();
        assert_eq!(exit_of(&longer, "day-one").1, Some(1_500_000));
        assert_eq!(exit_of(&longer, "stamp").1, Some(1_500_000));
        assert_eq!(exit_of(&longer, "day-two"), (None, None));
        assert_eq!(longer.find_clip("cap").unwrap().1.animation, None);
    }
}
