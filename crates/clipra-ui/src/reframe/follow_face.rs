//! The mask of the selected clip in the effect stack and Follow face (#27, #52; TabletEffects
//! board; mobile `MasksViewModel` and `MasksScreen`): the shape, feather and Invert in the card of
//! the effect the mask limits, and below the cards Follow face, which finds the face along the
//! clip on a background job (with its progress, and that no face was found) and makes the mask
//! follow it as keyframes in one undo step, and the mask's keyframe at the playhead.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use clipra_engine::face_tracks::{FaceOutcome, FaceQuery};
use clipra_ml::onnx::OnnxRuntime;
use clipra_model::{
    Clip, FaceBox, FaceTracking, FollowFace, KeyframeTarget, Mask, MaskShape, SetMask,
    ToggleKeyframe,
};
use slint::ComponentHandle;

use crate::app::Ui;
use crate::editor::{EditorVm, with_editor};
use crate::labels;
use crate::tr::{tr, trf};
use crate::{EditorTool, StackMaskState};

/// How often a running Follow face is looked at.
const TICK: Duration = Duration::from_millis(100);
/// A mask on a clip without effects starts by hiding a region in Mosaic (mobile
/// `DEFAULT_EFFECT`).
pub(crate) const DEFAULT_EFFECT: &str = "mosaic";
/// A new mask's feather (mobile `DEFAULT_FEATHER`).
const DEFAULT_FEATHER: f32 = 0.04;

/// Follow face at work on a clip.
struct Tracking {
    clip_id: String,
    /// The effect the mask limits, added when the clip has none of it.
    effect: String,
    /// The playhead when it started (timeline time): the mask there is the one kept.
    at_us: i64,
}

#[derive(Default)]
struct FollowState {
    tracking: Option<Tracking>,
    /// The clip whose last Follow face found no face, or failed (with why).
    no_face: Option<String>,
    failed: Option<String>,
    timer: Option<slint::Timer>,
}

thread_local! {
    static STATE: RefCell<FollowState> = RefCell::default();
}

/// The effect `clip`'s mask limits: the one it names, else the clip's filter, else Mosaic
/// (mobile `MasksUiState.effectType`).
pub(crate) fn effect_type(clip: &Clip) -> String {
    clip.mask
        .as_ref()
        .and_then(|m| m.effect.clone())
        .or_else(|| clip.filter().map(|f| f.r#type.clone()))
        .unwrap_or_else(|| DEFAULT_EFFECT.to_string())
}

/// The shape's place in None, Rectangle, Oval.
fn shape_index(mask: Option<&Mask>) -> i32 {
    match mask.map(|m| m.shape) {
        Some(MaskShape::Rectangle) => 1,
        Some(MaskShape::Oval) => 2,
        _ => 0,
    }
}

/// The face under `mask` (a shape on the picture), for Follow face to pick (mobile `near`).
fn near(mask: Option<&Mask>) -> Option<FaceBox> {
    mask.filter(|m| m.shape != MaskShape::None)
        .map(|m| FaceBox::new(m.x, m.y, m.width, m.height))
}

/// Follow face's line under its title: how far the tracking is, that no face was found or it
/// failed, or what it does.
fn note(available: bool, progress: Option<f32>, no_face: bool, failed: bool) -> (String, bool) {
    if !available {
        return (tr("Not available: ONNX Runtime is missing"), true);
    }
    match progress {
        Some(p) => (
            trf("Tracking face {}%", &[&((p * 100.0).round() as i32)]),
            false,
        ),
        None if failed => (tr("Couldn't track the face in this clip"), true),
        None if no_face => (tr("No face found in this clip"), true),
        None => (tr("Tracked on this computer, frame by frame"), false),
    }
}

impl EditorVm {
    /// The selected clip when the effect stack shows it: one that takes filters.
    fn mask_clip(&self, ui: &Rc<Ui>) -> Option<Clip> {
        if ui.window.global::<crate::EditorState>().get_tool() != EditorTool::Effects {
            return None;
        }
        let id = self.selected()?;
        self.project()
            .find_clip(&id)
            .map(|(_, c)| c.clone())
            .filter(|c| c.takes_filters())
    }

    /// Fills `StackMaskState` from the selected clip: its mask at the playhead and Follow face.
    pub(crate) fn refresh_mask(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<StackMaskState>();
        let Some(clip) = self.mask_clip(ui) else {
            state.set_card(-1);
            state.set_can_follow(false);
            return;
        };
        let playhead = self.playhead();
        let at = (playhead - clip.start_us).clamp(0, clip.duration_us);
        let mask = clip.mask_at(at);
        let effect = mask
            .as_ref()
            .and_then(|m| m.effect.clone())
            .unwrap_or_else(|| effect_type(&clip));
        let card = clip
            .effects
            .iter()
            .position(|e| e.r#type == effect)
            .map_or(-1, |i| i as i32);
        state.set_card(card);
        state.set_shape(shape_index(mask.as_ref()));
        state.set_feather(mask.as_ref().map_or(DEFAULT_FEATHER, |m| m.feather));
        state.set_invert(mask.as_ref().is_some_and(|m| m.invert));
        let size = self.project().format.output_size();
        state.set_short_side(size.width.min(size.height));

        let available = OnnxRuntime::is_available();
        let (progress, no_face, failed) = STATE.with(|s| {
            let s = s.borrow();
            let mine = |id: &Option<String>| id.as_deref() == Some(clip.id.as_str());
            let tracking = s.tracking.as_ref().is_some_and(|t| t.clip_id == clip.id);
            let progress = tracking.then(|| ui_faces(ui).progress(&clip.id).unwrap_or(0.0));
            (progress, mine(&s.no_face), mine(&s.failed))
        });
        state.set_can_follow(clip.source.is_some());
        state.set_available(available);
        state
            .set_following(progress.is_some() || clip.mask.as_ref().is_some_and(|m| m.follow_face));
        let (text, warning) = note(available, progress, no_face, failed);
        state.set_note(text.into());
        state.set_warning(warning);
        let keyed = clip
            .mask_keyframed()
            .is_some_and(|k| k.keyframe_at(playhead - clip.start_us).is_some());
        state.set_keyed(keyed);
        state.set_can_key(mask.is_some() && clip.contains(playhead));
        let time = labels::timecode(playhead);
        state.set_keyframe_label(
            if keyed {
                trf("Delete mask keyframe at {}", &[&time])
            } else {
                trf("Add mask keyframe at {}", &[&time])
            }
            .into(),
        );
    }

    /// Picks the shape; None takes the mask away. The first shape adds the effect if needed
    /// (mobile `shape`).
    fn mask_shape(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(clip) = self.mask_clip(ui) else {
            return;
        };
        let shape = match index {
            1 => MaskShape::Rectangle,
            2 => MaskShape::Oval,
            _ => {
                self.edit(ui, SetMask::new(clip.id, None));
                return;
            }
        };
        let playhead = self.playhead();
        let effect = effect_type(&clip);
        let current = clip.mask_at(playhead - clip.start_us).unwrap_or(Mask {
            feather: DEFAULT_FEATHER,
            ..Mask::default()
        });
        let mask = Mask {
            shape,
            effect: Some(effect.clone()),
            ..current
        };
        self.edit(
            ui,
            SetMask::new(clip.id, Some(mask))
                .adding(effect)
                .at(playhead),
        );
    }

    /// Commits a change to the mask at the playhead (mobile `setMask`).
    fn change_mask(&mut self, ui: &Rc<Ui>, change: impl FnOnce(&mut Mask)) {
        let Some(clip) = self.mask_clip(ui) else {
            return;
        };
        let playhead = self.playhead();
        let Some(mut mask) = clip.mask_at(playhead - clip.start_us) else {
            return;
        };
        change(&mut mask);
        let mut command = SetMask::new(clip.id, Some(mask.clone())).at(playhead);
        if let Some(effect) = mask.effect {
            command = command.adding(effect);
        }
        self.edit(ui, command);
    }

    /// Adds a mask keyframe at the playhead, or deletes the one there (#21).
    fn stack_mask_keyframe(&mut self, ui: &Rc<Ui>) {
        let Some(clip) = self.mask_clip(ui) else {
            return;
        };
        let playhead = self.playhead();
        self.edit(
            ui,
            ToggleKeyframe::new(clip.id, playhead, KeyframeTarget::Mask),
        );
    }

    /// Follow face (#52): finds the face along the clip in the background (with progress) and
    /// makes the mask follow it as keyframes, in one step; off stops following, leaving the
    /// mask where it is (mobile `followFace`).
    pub(crate) fn follow_face(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some(clip) = self.mask_clip(ui) else {
            return;
        };
        let playhead = self.playhead();
        if !on {
            let was = STATE.with(|s| {
                let mut s = s.borrow_mut();
                let was = s.tracking.take();
                s.no_face = None;
                s.failed = None;
                was
            });
            if let Some(was) = was {
                ui_faces(ui).cancel(&was.clip_id);
            }
            if clip.mask.as_ref().is_some_and(|m| m.follow_face) {
                self.edit(ui, FollowFace::new(clip.id, None, playhead));
            }
            self.refresh_mask(ui);
            return;
        }
        if STATE.with(|s| s.borrow().tracking.is_some()) {
            return;
        }
        let project = self.project();
        let Some(asset) = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))
            .cloned()
        else {
            return;
        };
        if !OnnxRuntime::is_available() {
            self.refresh_mask(ui);
            return;
        }
        // The face under the mask, as it is at the playhead.
        let at = (playhead - clip.start_us).clamp(0, clip.duration_us);
        let query = FaceQuery {
            at_us: at,
            near: near(clip.mask_at(at).as_ref()),
            ..FaceQuery::new(asset, clip.clone())
        };
        ui_faces(ui).request(&ui.ctx.jobs, &clip.id, query);
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.tracking = Some(Tracking {
                clip_id: clip.id.clone(),
                effect: effect_type(&clip),
                at_us: playhead,
            });
            s.no_face = None;
            s.failed = None;
        });
        self.refresh_mask(ui);
    }

    /// Looks at a running Follow face: its progress, and its answer once it is there.
    fn follow_tick(&mut self, ui: &Rc<Ui>) {
        let Some((clip_id, effect, at_us)) = STATE.with(|s| {
            s.borrow()
                .tracking
                .as_ref()
                .map(|t| (t.clip_id.clone(), t.effect.clone(), t.at_us))
        }) else {
            return;
        };
        let faces = ui_faces(ui);
        let Some(outcome) = faces.take(&clip_id) else {
            self.refresh_mask(ui);
            return;
        };
        STATE.with(|s| s.borrow_mut().tracking = None);
        match outcome {
            FaceOutcome::Found(samples) => match FaceTracking::track(&samples) {
                Some(path) => {
                    self.edit(
                        ui,
                        FollowFace::new(clip_id, Some(path), at_us).adding(effect),
                    );
                }
                None => STATE.with(|s| s.borrow_mut().no_face = Some(clip_id)),
            },
            FaceOutcome::Stopped => {}
            FaceOutcome::Failed(why) => {
                log::warn!("Follow face: {why}");
                STATE.with(|s| s.borrow_mut().failed = Some(clip_id));
            }
        }
        self.refresh_mask(ui);
    }
}

/// The app's face tracker (shared with Auto-reframe).
fn ui_faces(ui: &Rc<Ui>) -> std::sync::Arc<clipra_engine::face_tracks::FaceTracks> {
    super::faces(ui)
}

/// The editor is gone: a running Follow face stops.
fn stop_without_editor(ui: &Rc<Ui>) {
    let was = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.no_face = None;
        s.failed = None;
        s.tracking.take()
    });
    if let Some(was) = was {
        ui_faces(ui).cancel(&was.clip_id);
    }
}

/// Connects the mask controls and Follow face, and looks at running tracking as it goes.
pub(crate) fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<StackMaskState>();
    state.on_shape_picked(|i| with_editor(|e, ui| e.mask_shape(ui, i)));
    state.on_feather_changed(|v| {
        with_editor(|e, ui| e.change_mask(ui, |m| m.feather = v.clamp(0.0, 0.15)))
    });
    state.on_invert_toggled(|on| with_editor(|e, ui| e.change_mask(ui, |m| m.invert = on)));
    state.on_follow_face(|on| with_editor(|e, ui| e.follow_face(ui, on)));
    state.on_keyframe(|| with_editor(|e, ui| e.stack_mask_keyframe(ui)));
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, TICK, || {
        crate::app::with_ui(|ui| {
            if ui.editor.borrow().is_none() {
                stop_without_editor(ui);
                return;
            }
            with_editor(|e, ui| {
                e.follow_tick(ui);
                // The keyframe button follows the playhead.
                if e.mask_clip(ui).is_some() {
                    e.refresh_mask(ui);
                }
            });
        });
    });
    STATE.with(|s| s.borrow_mut().timer = Some(timer));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{ClipType, Effect};

    fn clip(effects: &[&str]) -> Clip {
        let mut clip = Clip::new("c", ClipType::Video, 0, 3_000_000);
        clip.effects = effects.iter().map(|t| Effect::new(*t, 0.8)).collect();
        clip
    }

    /// Mobile `MasksUiState.effectType`: the mask's own effect, else the clip's filter, else
    /// Mosaic.
    #[test]
    fn the_mask_limits_its_effect_the_filter_or_mosaic() {
        assert_eq!("mosaic", effect_type(&clip(&[])));
        assert_eq!("cinematic", effect_type(&clip(&["cinematic", "blur"])));
        let mut masked = clip(&["cinematic", "blur"]);
        masked.mask = Some(Mask {
            shape: MaskShape::Oval,
            effect: Some("blur".into()),
            ..Mask::default()
        });
        assert_eq!("blur", effect_type(&masked));
    }

    #[test]
    fn the_face_under_a_shaped_mask_is_followed() {
        assert_eq!(None, near(None));
        assert_eq!(None, near(Some(&Mask::default())));
        let oval = Mask {
            shape: MaskShape::Oval,
            x: 0.3,
            y: 0.2,
            width: 0.1,
            height: 0.15,
            ..Mask::default()
        };
        assert_eq!(Some(FaceBox::new(0.3, 0.2, 0.1, 0.15)), near(Some(&oval)));
        assert_eq!(0, shape_index(None));
        assert_eq!(2, shape_index(Some(&oval)));
    }

    /// Mobile `MasksScreen.FollowFace`'s note: progress, no face, or what it does; and the
    /// desktop's own words when it can't run.
    #[test]
    fn the_note_says_how_follow_face_stands() {
        assert_eq!(
            ("Tracking face 42%".to_string(), false),
            note(true, Some(0.42), true, false)
        );
        assert_eq!(
            ("No face found in this clip".to_string(), true),
            note(true, None, true, false)
        );
        assert_eq!(
            (
                "Tracked on this computer, frame by frame".to_string(),
                false
            ),
            note(true, None, false, false)
        );
        assert!(note(false, None, false, false).1);
        assert!(note(true, None, false, true).1);
    }
}
