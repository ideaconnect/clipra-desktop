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

/// How Follow face stands for one clip: what the effect stack and the Mask panel show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FollowStatus {
    /// How far the tracking of the clip is, 0 to 1, while it runs.
    pub(crate) progress: Option<f32>,
    /// The last Follow face on the clip found no face.
    pub(crate) no_face: bool,
    /// The last Follow face on the clip could not run.
    pub(crate) failed: bool,
}

/// What a look at the running Follow face found.
#[derive(Debug, PartialEq)]
enum Answer {
    /// Nothing to do: nothing is tracked, or its job is still at work.
    Pending,
    /// The tracking ended without a path: no face, a failure, or the job stopped.
    Ended,
    /// A face was found: the edit that makes the mask follow it.
    Follow(FollowFace),
}

impl FollowState {
    /// How Follow face stands for `clip_id`; `progress` asks the face tracker how far its job
    /// is, and only while the clip is tracked. A queued job is at 0; none while the clip is
    /// tracked means the job is done and its answer waits for the next look, so it shows as
    /// complete.
    fn status(&self, clip_id: &str, progress: impl FnOnce() -> Option<f32>) -> FollowStatus {
        let mine = |id: &Option<String>| id.as_deref() == Some(clip_id);
        let tracking = self.tracking.as_ref().is_some_and(|t| t.clip_id == clip_id);
        FollowStatus {
            progress: tracking.then(|| progress().unwrap_or(1.0)),
            no_face: mine(&self.no_face),
            failed: mine(&self.failed),
        }
    }

    /// Off for `clip_id`: forgets its tracking and what its last one found; another clip's
    /// tracking and note stay (mobile cancels only its own clip's job). Whether a job of
    /// `clip_id` is to be cancelled.
    fn stop(&mut self, clip_id: &str) -> bool {
        let mine = |id: &Option<String>| id.as_deref() == Some(clip_id);
        if mine(&self.no_face) {
            self.no_face = None;
        }
        if mine(&self.failed) {
            self.failed = None;
        }
        let tracked = self.tracking.as_ref().is_some_and(|t| t.clip_id == clip_id);
        if tracked {
            self.tracking = None;
        }
        tracked
    }

    /// The editor is gone: forgets every tracking and note. The clip whose job is to be
    /// cancelled, if one was tracked.
    fn stop_all(&mut self) -> Option<String> {
        self.no_face = None;
        self.failed = None;
        self.tracking.take().map(|t| t.clip_id)
    }

    /// The answer of the tracking under way, when `take` has it for the tracked clip. The
    /// tracking then ends; no face or a failure is kept for the note. Without a tracking
    /// (it was turned off) nothing is asked for, so a job that finished meanwhile changes
    /// nothing.
    fn answer(&mut self, take: impl FnOnce(&str) -> Option<FaceOutcome>) -> Answer {
        let Some(tracking) = self.tracking.take() else {
            return Answer::Pending;
        };
        let Some(outcome) = take(&tracking.clip_id) else {
            self.tracking = Some(tracking);
            return Answer::Pending;
        };
        let Tracking {
            clip_id,
            effect,
            at_us,
        } = tracking;
        match outcome {
            FaceOutcome::Found(samples) => match FaceTracking::track(&samples) {
                Some(path) => {
                    Answer::Follow(FollowFace::new(clip_id, Some(path), at_us).adding(effect))
                }
                None => {
                    self.no_face = Some(clip_id);
                    Answer::Ended
                }
            },
            FaceOutcome::Stopped => Answer::Ended,
            FaceOutcome::Failed(why) => {
                log::warn!("Follow face: {why}");
                self.failed = Some(clip_id);
                Answer::Ended
            }
        }
    }
}

/// How Follow face stands for `clip_id`: the one place the effect stack and the Mask panel
/// read it from.
pub(crate) fn follow_status(ui: &Rc<Ui>, clip_id: &str) -> FollowStatus {
    STATE.with(|s| {
        s.borrow()
            .status(clip_id, || ui_faces(ui).progress(clip_id))
    })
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

/// Follow face's line under its title, in the effect stack and the Mask panel alike (mobile
/// `FollowFace`): that it can't run without ONNX Runtime (`available`), how far the tracking
/// is, that no face was found or it failed, or what it does. With `true` it warns, in the
/// danger colour.
pub(crate) fn follow_note(available: bool, follow: FollowStatus) -> (String, bool) {
    if !available {
        return (tr("Not available: ONNX Runtime is missing"), true);
    }
    match follow.progress {
        Some(done) => (
            trf("Tracking face {}%", &[&((done * 100.0).round() as i32)]),
            false,
        ),
        None if follow.failed => (tr("Couldn't track the face in this clip"), true),
        None if follow.no_face => (tr("No face found in this clip"), true),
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
        let follow = follow_status(ui, &clip.id);
        state.set_can_follow(clip.source.is_some());
        state.set_available(available);
        state.set_following(
            follow.progress.is_some() || clip.mask.as_ref().is_some_and(|m| m.follow_face),
        );
        let (text, warning) = follow_note(available, follow);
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

    /// Follow face (#52) in the effect stack: on or off for the selected clip there. A mask it
    /// makes limits [`effect_type`]: the mask's effect, else the clip's filter, else Mosaic.
    pub(crate) fn follow_face(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some(clip) = self.mask_clip(ui) else {
            return;
        };
        if on {
            let effect = effect_type(&clip);
            self.start_follow_face(ui, clip, effect);
        } else {
            self.stop_follow_face(ui, clip);
        }
    }

    /// Follow face (#52) off on `clip`, from the effect stack or the Mask panel: cancels the
    /// tracking and stops following, leaving the mask where it is (mobile `followFace`).
    pub(crate) fn stop_follow_face(&mut self, ui: &Rc<Ui>, clip: Clip) {
        if STATE.with(|s| s.borrow_mut().stop(&clip.id)) {
            ui_faces(ui).cancel(&clip.id);
        }
        if clip.mask.as_ref().is_some_and(|m| m.follow_face) {
            let playhead = self.playhead();
            self.edit(ui, FollowFace::new(clip.id, None, playhead));
        }
        self.refresh_mask(ui);
    }

    /// Follow face (#52) on `clip`, from the effect stack or the Mask panel, whatever the tool:
    /// finds the face along the clip in the background (with progress) and makes the mask follow
    /// it as keyframes, in one step (mobile `followFace`). The caller picks `effect`: on a clip
    /// without a mask the new one limits it, added if the clip has none of it (#38).
    pub(crate) fn start_follow_face(&mut self, ui: &Rc<Ui>, clip: Clip, effect: String) {
        let playhead = self.playhead();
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
                effect,
                at_us: playhead,
            });
            s.no_face = None;
            s.failed = None;
        });
        self.refresh_mask(ui);
    }

    /// Looks at a running Follow face: its progress, and its answer once it is there.
    fn follow_tick(&mut self, ui: &Rc<Ui>) {
        if STATE.with(|s| s.borrow().tracking.is_none()) {
            return;
        }
        let faces = ui_faces(ui);
        let answer = STATE.with(|s| s.borrow_mut().answer(|clip_id| faces.take(clip_id)));
        if let Answer::Follow(edit) = answer {
            self.edit(ui, edit);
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
    if let Some(clip_id) = STATE.with(|s| s.borrow_mut().stop_all()) {
        ui_faces(ui).cancel(&clip_id);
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
    use clipra_model::{ClipType, Effect, FaceSample};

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
        let status = |progress, no_face, failed| FollowStatus {
            progress,
            no_face,
            failed,
        };
        assert_eq!(
            ("Tracking face 42%".to_string(), false),
            follow_note(true, status(Some(0.42), true, false))
        );
        assert_eq!(
            ("No face found in this clip".to_string(), true),
            follow_note(true, status(None, true, false))
        );
        assert_eq!(
            (
                "Tracked on this computer, frame by frame".to_string(),
                false
            ),
            follow_note(true, status(None, false, false))
        );
        assert!(follow_note(true, status(None, false, true)).1);
        // #37: without ONNX Runtime it says so, whatever the last tracking found.
        for follow in [
            status(None, false, false),
            status(Some(0.42), false, false),
            status(None, true, true),
        ] {
            assert_eq!(
                ("Not available: ONNX Runtime is missing".to_string(), true),
                follow_note(false, follow)
            );
        }
    }

    /// Follow face at work on `clip_id`, started with the playhead at 1 s.
    fn tracked(clip_id: &str) -> FollowState {
        FollowState {
            tracking: Some(Tracking {
                clip_id: clip_id.into(),
                effect: "mosaic".into(),
                at_us: 1_000_000,
            }),
            ..FollowState::default()
        }
    }

    /// The face tracker's answer: a face in every sample, or in none.
    fn found(face: bool) -> FaceOutcome {
        let r#box = face.then_some(FaceBox::new(0.5, 0.4, 0.2, 0.3));
        FaceOutcome::Found(
            (0..5)
                .map(|i| FaceSample::new(i * 100_000, r#box))
                .collect(),
        )
    }

    /// The Mask panel's chip and note (#24) for clip "c", from Follow face's state (`progress`
    /// is what the face tracker says of the job).
    fn mask_panel(state: &FollowState, progress: Option<f32>) -> (String, String, bool) {
        let oval = Mask {
            shape: MaskShape::Oval,
            feather: 0.04,
            ..Mask::default()
        };
        let follow = state.status("c", || progress);
        let (note, warning) = follow_note(true, follow);
        (
            crate::masks::chip_text(&oval, 1080, follow.progress),
            note,
            warning,
        )
    }

    /// #24: the Mask panel shows Follow face as it stands, from the state the effect stack
    /// reads too: the progress while it tracks, then no face, and nothing after off.
    #[test]
    fn the_mask_panel_shows_how_follow_face_stands() {
        let mut state = tracked("c");
        assert_eq!(
            (
                "Tracking face 40%".to_string(),
                "Tracking face 40%".to_string(),
                false
            ),
            mask_panel(&state, Some(0.4))
        );
        // Queued: the face tracker says 0.
        assert_eq!("Tracking face 0%", mask_panel(&state, Some(0.0)).0);
        // Done, its answer waiting for the next look: complete, not back to 0.
        assert_eq!("Tracking face 100%", mask_panel(&state, None).0);
        // Another clip at work leaves this one's panel as it is.
        assert_eq!(None, tracked("d").status("c", || Some(0.4)).progress);

        // Still at work, then no face along the clip.
        assert_eq!(Answer::Pending, state.answer(|_| None));
        assert_eq!(Some(0.4), state.status("c", || Some(0.4)).progress);
        assert_eq!(Answer::Ended, state.answer(|_| Some(found(false))));
        assert_eq!(
            (
                "Inside oval · feather 43".to_string(),
                "No face found in this clip".to_string(),
                true
            ),
            mask_panel(&state, None)
        );

        // Off: nothing to cancel any more, and the note is back to what Follow face does.
        assert!(!state.stop("c"));
        assert_eq!(
            (
                "Inside oval · feather 43".to_string(),
                "Tracked on this computer, frame by frame".to_string(),
                false
            ),
            mask_panel(&state, None)
        );

        // A tracking that could not run says so.
        let mut state = tracked("c");
        let failed = FaceOutcome::Failed("no model".into());
        assert_eq!(Answer::Ended, state.answer(|_| Some(failed)));
        assert_eq!(
            "Couldn't track the face in this clip",
            mask_panel(&state, None).1
        );
        assert!(mask_panel(&state, None).2);
    }

    /// #24: off while the tracking runs cancels its job, and an answer that job had already
    /// (it finished between the click and the cancel) is never asked for, so Follow face stays
    /// off. Without the off, the same answer makes the mask follow the face.
    #[test]
    fn an_answer_after_off_leaves_follow_face_off() {
        let mut state = tracked("c");
        assert!(state.stop("c"));
        assert_eq!(FollowStatus::default(), state.status("c", || Some(1.0)));
        let mut asked = false;
        let answer = state.answer(|_| {
            asked = true;
            Some(found(true))
        });
        assert_eq!(Answer::Pending, answer);
        assert!(!asked);
        assert!(!state.stop("c"));

        let mut state = tracked("c");
        let Answer::Follow(edit) = state.answer(|id| {
            assert_eq!("c", id);
            Some(found(true))
        }) else {
            panic!("a face found is followed");
        };
        assert_eq!("c", edit.clip_id);
        assert_eq!(1_000_000, edit.at_us);
        assert_eq!(Some("mosaic".to_string()), edit.add_if_missing);
        assert_eq!(5, edit.path.map_or(0, |p| p.len()));
        assert_eq!(FollowStatus::default(), state.status("c", || None));
    }

    /// #38: on a clip with Cinematic and Blur and no mask, the Mask panel opened for Blur shows
    /// Blur and hands it to Follow face, so the mask the face makes limits Blur; the effect
    /// stack keeps its choice, the clip's first filter. Neither adds an effect the clip has.
    #[test]
    fn follow_face_limits_the_effect_its_caller_shows() {
        use clipra_model::{EditCommand, Layer, MediaRef, Project};

        let mut clip = clip(&["cinematic", "blur"]);
        clip.source = Some(MediaRef::new("m", 0, 3_000_000));
        let mut project = Project::new("p", "Project");
        let mut layer = Layer::new("L1");
        layer.clips = vec![clip.clone()];
        project.layers = vec![layer];

        let panel = crate::masks::shown_effect(&clip, None, Some("blur"));
        assert_eq!("blur", panel);
        assert_eq!("Blur effect", crate::masks::effect_label(&panel));
        let stack = effect_type(&clip);
        assert_eq!("cinematic", stack);

        for effect in [panel, stack] {
            let mut state = FollowState {
                tracking: Some(Tracking {
                    clip_id: "c".into(),
                    effect: effect.clone(),
                    at_us: 1_000_000,
                }),
                ..FollowState::default()
            };
            let Answer::Follow(edit) = state.answer(|_| Some(found(true))) else {
                panic!("a face found is followed");
            };
            let followed = edit.apply(&project).expect("the face is followed");
            let (_, clip) = followed.find_clip("c").expect("the clip stays");
            let mask = clip.mask.as_ref().expect("a mask follows the face");
            assert_eq!(Some(effect), mask.effect);
            assert!(mask.follow_face);
            let types: Vec<&str> = clip.effects.iter().map(|e| e.r#type.as_str()).collect();
            assert_eq!(vec!["cinematic", "blur"], types);
        }
    }

    /// #24: off for one clip leaves another clip's tracking alone (mobile cancels only its own
    /// clip's job): its progress still shows and the face it finds is still followed. Off for
    /// the tracked clip then cancels it. The editor going away stops whatever runs.
    #[test]
    fn off_for_another_clip_leaves_the_tracking_alone() {
        let mut state = tracked("a");
        assert!(!state.stop("c"));
        assert_eq!(Some(0.4), state.status("a", || Some(0.4)).progress);
        let Answer::Follow(edit) = state.answer(|id| {
            assert_eq!("a", id);
            Some(found(true))
        }) else {
            panic!("a face found for \"a\" is still followed");
        };
        assert_eq!("a", edit.clip_id);

        // A note stays with its clip: off for another clip keeps it, off for its own clears it.
        let mut state = tracked("a");
        assert_eq!(Answer::Ended, state.answer(|_| Some(found(false))));
        assert!(!state.stop("c"));
        assert!(state.status("a", || None).no_face);
        assert!(!state.stop("a"));
        assert!(!state.status("a", || None).no_face);

        let mut state = tracked("a");
        assert!(state.stop("a"));
        assert_eq!(FollowStatus::default(), state.status("a", || Some(0.4)));

        let mut state = tracked("a");
        state.failed = Some("b".into());
        assert_eq!(Some("a".to_string()), state.stop_all());
        assert_eq!(FollowStatus::default(), state.status("b", || None));
        assert_eq!(None, state.stop_all());
    }
}
