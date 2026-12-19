//! The mask of the selected clip in the effect stack and Follow face (#27, #52; TabletEffects
//! board; mobile `MasksViewModel` and `MasksScreen`): the shape, feather and Invert in the card of
//! the effect the mask limits, and below the cards Follow face, which finds the face along the
//! clip on a background job (with its progress, and that no face was found) and makes the mask
//! follow it as keyframes in one undo step, and the mask's keyframe at the playhead.
//!
//! Each clip has its own Follow face (#42): turned on for a clip while another is tracked, it
//! starts its own tracking, with its own progress, no face and failure. The face tracker runs
//! one job per clip, and one at a time per media file, so a clip of a media already at work
//! waits at 0%; it waits in the job queue, holding no worker, as do clips beyond the face jobs'
//! share of the pool (all its workers but one), and turned off it leaves the queue (#89). On
//! mobile the Masks screen belongs to one clip and its tracking ends with it; on the desktop the
//! tracking outlives the panel and the selection. So the clip can be edited while it is tracked:
//! the path lands only while it still fits the clip as it is then (#221, mobile `pathFits`), else
//! the clip says it changed; a clip deleted meanwhile is forgotten.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use clipra_engine::face_tracks::{FaceOutcome, FaceQuery};
use clipra_ml::onnx::OnnxRuntime;
use clipra_model::{
    Clip, FaceBox, FaceTracking, FollowFace, FollowFaceIfItFits, KeyframeTarget, Mask, MaskShape,
    Reason, SetMask, ToggleKeyframe,
};
use slint::ComponentHandle;

use crate::app::Ui;
use crate::editor::{EditorVm, with_editor};
use crate::labels;
use crate::tr::{tr, trf};
use crate::{EditorTool, StackMaskState};

/// How often a running Follow face is looked at.
const TICK: Duration = Duration::from_millis(100);
/// A new mask's feather (mobile `DEFAULT_FEATHER`).
const DEFAULT_FEATHER: f32 = 0.04;

/// Follow face at work on a clip.
struct Tracking {
    /// The effect the mask limits, added when the clip has none of it.
    effect: String,
    /// The clip as it was when it started: the path found fits it.
    started: Clip,
    /// Where the playhead was in the clip when it started (clip time): the mask there is the
    /// one kept, wherever the clip moves meanwhile.
    at_us: i64,
}

/// Follow face on every clip, each on its own (#42).
#[derive(Default)]
struct FollowState {
    /// The clips being tracked, by id.
    tracking: BTreeMap<String, Tracking>,
    /// The clips whose last Follow face found no face, or failed.
    no_face: BTreeSet<String>,
    failed: BTreeSet<String>,
    /// The clips that changed while they were tracked, so the path found did not fit them.
    changed: BTreeSet<String>,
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
    /// The clip changed while its last Follow face ran, so the path found was not applied.
    pub(crate) changed: bool,
}

impl FollowState {
    /// How Follow face stands for `clip_id`; `progress` asks the face tracker how far its job
    /// is, and only while the clip is tracked. A queued job is at 0; none while the clip is
    /// tracked means the job is done and its answer waits for the next look, so it shows as
    /// complete.
    fn status(&self, clip_id: &str, progress: impl FnOnce() -> Option<f32>) -> FollowStatus {
        FollowStatus {
            progress: self
                .tracking
                .contains_key(clip_id)
                .then(|| progress().unwrap_or(1.0)),
            no_face: self.no_face.contains(clip_id),
            failed: self.failed.contains(clip_id),
            changed: self.changed.contains(clip_id),
        }
    }

    /// Whether `clip_id` is being tracked.
    fn tracks(&self, clip_id: &str) -> bool {
        self.tracking.contains_key(clip_id)
    }

    /// On for `clip`, from `at_us` of it (clip time): its tracking starts, whatever other clips
    /// are tracked (#42), and what its last one found is forgotten. `false` when the clip is
    /// tracked already: its job runs on and no other is to be asked for.
    fn start(&mut self, clip: &Clip, effect: String, at_us: i64) -> bool {
        if self.tracks(&clip.id) {
            return false;
        }
        let started = clip.clone();
        self.tracking.insert(
            clip.id.clone(),
            Tracking {
                effect,
                started,
                at_us,
            },
        );
        self.forget(&clip.id);
        true
    }

    /// Forgets what the last Follow face on `clip_id` found.
    fn forget(&mut self, clip_id: &str) {
        self.no_face.remove(clip_id);
        self.failed.remove(clip_id);
        self.changed.remove(clip_id);
    }

    /// Off for `clip_id`: forgets its tracking and what its last one found; another clip's
    /// tracking and note stay (mobile cancels only its own clip's job). Whether a job of
    /// `clip_id` is to be cancelled.
    fn stop(&mut self, clip_id: &str) -> bool {
        self.forget(clip_id);
        self.tracking.remove(clip_id).is_some()
    }

    /// The editor is gone: forgets every tracking and note. The clips whose jobs are to be
    /// cancelled.
    fn stop_all(&mut self) -> Vec<String> {
        self.no_face.clear();
        self.failed.clear();
        self.changed.clear();
        std::mem::take(&mut self.tracking).into_keys().collect()
    }

    /// The answers `take` has for the clips being tracked: the edits that make their masks
    /// follow the faces found, while the paths fit the clips. A clip with an answer is no longer
    /// tracked; no face or a failure is kept for its note, and what became of an edit is told
    /// by [`Self::landed`]. A clip that is not tracked (it was turned off) is never asked for,
    /// so a job that finished meanwhile changes nothing.
    fn answers(
        &mut self,
        mut take: impl FnMut(&str) -> Option<FaceOutcome>,
    ) -> Vec<FollowFaceIfItFits> {
        let done: Vec<(String, FaceOutcome)> = self
            .tracking
            .keys()
            .filter_map(|id| take(id).map(|outcome| (id.clone(), outcome)))
            .collect();
        let mut edits = Vec::new();
        for (clip_id, outcome) in done {
            let Some(Tracking {
                effect,
                started,
                at_us,
            }) = self.tracking.remove(&clip_id)
            else {
                continue;
            };
            match outcome {
                FaceOutcome::Found(samples) => match FaceTracking::track(&samples) {
                    Some(path) => {
                        edits.push(FollowFaceIfItFits::new(started, path, at_us).adding(effect));
                    }
                    None => {
                        self.no_face.insert(clip_id);
                    }
                },
                FaceOutcome::Stopped => {}
                FaceOutcome::Failed(why) => {
                    log::warn!("Follow face: {why}");
                    self.failed.insert(clip_id);
                }
            }
        }
        edits
    }

    /// What became of an answer the editor applied, `refused` why it could not (mobile
    /// `FollowFaces.apply`): a clip deleted meanwhile is forgotten, with no note; another
    /// refusal (a locked layer) is a failure; a clip that changed while it was tracked says so.
    fn landed(&mut self, edit: &FollowFaceIfItFits, refused: Option<Reason>) {
        let clip_id = edit.clip_id().to_owned();
        match refused {
            Some(Reason::ClipNotFound) => {}
            Some(_) => {
                self.failed.insert(clip_id);
            }
            None if edit.changed() => {
                self.changed.insert(clip_id);
            }
            None => {}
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
/// is, that no face was found, it failed or the clip changed meanwhile, or what it does. With
/// `true` it warns, in the danger colour.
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
        None if follow.changed => (tr("The clip changed during tracking"), true),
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
            .unwrap_or_else(|| clip.mask_effect());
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
        let effect = clip.mask_effect();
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
    /// makes limits [`Clip::mask_effect`]: the mask's effect, else the clip's filter, else Mosaic.
    pub(crate) fn follow_face(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some(clip) = self.mask_clip(ui) else {
            return;
        };
        if on {
            let effect = clip.mask_effect();
            self.start_follow_face(ui, clip, effect);
        } else {
            self.stop_follow_face(ui, clip);
        }
    }

    /// Follow face (#52) off on `clip`, from the effect stack or the Mask panel: cancels the
    /// tracking and stops following, leaving the mask where it is (mobile `followFace`).
    pub(crate) fn stop_follow_face(&mut self, ui: &Rc<Ui>, clip: Clip) {
        if STATE.with(|s| s.borrow_mut().stop(&clip.id)) {
            ui_faces(ui).cancel(&ui.ctx.jobs, &clip.id);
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
        // Already tracked: its job runs on. Another clip tracked starts this one's too (#42).
        if STATE.with(|s| s.borrow().tracks(&clip.id)) {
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
        let started = STATE.with(|s| {
            s.borrow_mut()
                .start(&clip, effect, playhead - clip.start_us)
        });
        if started {
            ui_faces(ui).request(&ui.ctx.jobs, &clip.id, query);
        }
        self.refresh_mask(ui);
    }

    /// Looks at every running Follow face: its progress, and its answer once it is there. A
    /// refused answer says why in a toast, unless its clip is gone.
    fn follow_tick(&mut self, ui: &Rc<Ui>) {
        if STATE.with(|s| s.borrow().tracking.is_empty()) {
            return;
        }
        let faces = ui_faces(ui);
        let edits = STATE.with(|s| s.borrow_mut().answers(|clip_id| faces.take(clip_id)));
        for edit in edits {
            let refused = self.try_edit(ui, &edit).err();
            if let Some(refused) = &refused
                && refused.reason != Reason::ClipNotFound
            {
                self.refused(ui, refused);
            }
            STATE.with(|s| s.borrow_mut().landed(&edit, refused.map(|r| r.reason)));
        }
        self.refresh_mask(ui);
    }
}

/// The app's face tracker (shared with Auto-reframe).
fn ui_faces(ui: &Rc<Ui>) -> std::sync::Arc<clipra_engine::face_tracks::FaceTracks> {
    super::faces(ui)
}

/// The editor is gone: every running Follow face stops.
fn stop_without_editor(ui: &Rc<Ui>) {
    for clip_id in STATE.with(|s| s.borrow_mut().stop_all()) {
        ui_faces(ui).cancel(&ui.ctx.jobs, &clip_id);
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
    use clipra_model::{
        ClipType, DeleteClip, Edge, EditCommand, Effect, FaceSample, Keyframe, Layer, MediaAsset,
        MediaKind, MediaRef, MoveClip, Project, ReplaceMedia, SetLayerLocked, SetSpeed,
        SetStabilize, Speed, SplitClip, Stabilization, TrimClip,
    };
    use std::sync::Arc;

    fn clip(effects: &[&str]) -> Clip {
        let mut clip = Clip::new("c", ClipType::Video, 0, 3_000_000);
        clip.effects = effects.iter().map(|t| Effect::new(*t, 0.8)).collect();
        clip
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
            changed: false,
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
        // #221: the clip changed while it was tracked.
        let changed = FollowStatus {
            changed: true,
            ..FollowStatus::default()
        };
        assert_eq!(
            ("The clip changed during tracking".to_string(), true),
            follow_note(true, changed)
        );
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

    /// A 3 s clip at 0 s on the timeline.
    fn clip_with_id(clip_id: &str) -> Clip {
        Clip::new(clip_id, ClipType::Video, 0, 3_000_000)
    }

    /// Follow face at work on `clip_id`, started with the playhead at 1 s.
    fn tracked(clip_id: &str) -> FollowState {
        let mut state = FollowState::default();
        assert!(state.start(&clip_with_id(clip_id), "mosaic".into(), 1_000_000));
        state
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
        assert!(state.answers(|_| None).is_empty());
        assert_eq!(Some(0.4), state.status("c", || Some(0.4)).progress);
        assert!(state.answers(|_| Some(found(false))).is_empty());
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
        assert!(state.answers(|_| Some(failed.clone())).is_empty());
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
        let edits = state.answers(|_| {
            asked = true;
            Some(found(true))
        });
        assert!(edits.is_empty());
        assert!(!asked);
        assert!(!state.stop("c"));

        let mut state = tracked("c");
        let edits = state.answers(|id| {
            assert_eq!("c", id);
            Some(found(true))
        });
        let [edit] = edits.as_slice() else {
            panic!("a face found is followed");
        };
        assert_eq!("c", edit.clip_id());
        assert_eq!(1_000_000, edit.at_us);
        assert_eq!(Some("mosaic".to_string()), edit.add_if_missing);
        assert_eq!(5, edit.path.len());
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
        layer.clips = vec![Arc::new(clip.clone())];
        project.layers = vec![layer];

        let panel = crate::masks::shown_effect(&clip, None, Some("blur"));
        assert_eq!("blur", panel);
        assert_eq!("Blur effect", crate::masks::effect_label(&panel));
        let stack = clip.mask_effect();
        assert_eq!("cinematic", stack);

        for effect in [panel, stack] {
            let mut state = FollowState::default();
            assert!(state.start(&clip, effect.clone(), 1_000_000));
            let edits = state.answers(|_| Some(found(true)));
            let [edit] = edits.as_slice() else {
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
        let edits = state.answers(|id| {
            assert_eq!("a", id);
            Some(found(true))
        });
        let [edit] = edits.as_slice() else {
            panic!("a face found for \"a\" is still followed");
        };
        assert_eq!("a", edit.clip_id());

        // A note stays with its clip: off for another clip keeps it, off for its own clears it.
        let mut state = tracked("a");
        assert!(state.answers(|_| Some(found(false))).is_empty());
        assert!(!state.stop("c"));
        assert!(state.status("a", || None).no_face);
        assert!(!state.stop("a"));
        assert!(!state.status("a", || None).no_face);

        let mut state = tracked("a");
        assert!(state.stop("a"));
        assert_eq!(FollowStatus::default(), state.status("a", || Some(0.4)));

        let mut state = tracked("a");
        assert!(state.start(&clip_with_id("c"), "blur".into(), 2_000_000));
        state.failed.insert("b".into());
        state.changed.insert("d".into());
        assert_eq!(vec!["a".to_string(), "c".to_string()], state.stop_all());
        assert_eq!(FollowStatus::default(), state.status("d", || None));
        assert_eq!(FollowStatus::default(), state.status("b", || None));
        assert!(state.stop_all().is_empty());
    }

    /// #42: on for a second clip while another is tracked starts its own tracking, and each
    /// keeps its own progress, answer, no face and failure; on again for a clip already tracked
    /// leaves its job running.
    #[test]
    fn a_second_clip_starts_its_own_tracking() {
        let mut state = tracked("a");
        assert!(state.start(&clip_with_id("c"), "blur".into(), 2_000_000));
        // Already at work: nothing new is asked of the face tracker, and its start stays.
        assert!(!state.start(&clip_with_id("a"), "cinematic".into(), 0));

        // Each clip shows its own job's progress; "c" shares "a"'s media and waits at 0.
        let progress = |id: &str| if id == "a" { Some(0.6) } else { Some(0.0) };
        assert_eq!(Some(0.6), state.status("a", || progress("a")).progress);
        assert_eq!(
            ("Tracking face 0%".to_string(), false),
            follow_note(true, state.status("c", || progress("c")))
        );

        // "a" finds a face while "c" is still at work: only "a" is followed, from where it
        // started.
        let edits = state.answers(|id| (id == "a").then(|| found(true)));
        let [edit] = edits.as_slice() else {
            panic!("the face found for \"a\" is followed");
        };
        assert_eq!(("a", 1_000_000), (edit.clip_id(), edit.at_us));
        assert_eq!(Some("mosaic".to_string()), edit.add_if_missing);
        assert_eq!(FollowStatus::default(), state.status("a", || None));
        assert_eq!(Some(0.3), state.status("c", || Some(0.3)).progress);

        // Then "c" finds none: its note says so, and "a"'s does not.
        assert!(state.answers(|_| Some(found(false))).is_empty());
        assert!(state.status("c", || None).no_face);
        assert!(!state.status("a", || None).no_face);

        // Answers for two clips at once: one followed, one failed, each on its own.
        let mut state = tracked("a");
        assert!(state.start(&clip_with_id("c"), "blur".into(), 2_000_000));
        let edits = state.answers(|id| {
            Some(if id == "c" {
                found(true)
            } else {
                FaceOutcome::Failed("no model".into())
            })
        });
        let [edit] = edits.as_slice() else {
            panic!("the face found for \"c\" is followed");
        };
        assert_eq!(("c", 2_000_000), (edit.clip_id(), edit.at_us));
        assert_eq!(Some("blur".to_string()), edit.add_if_missing);
        assert!(state.status("a", || None).failed);
        assert!(!state.status("c", || None).failed);

        // On again for the clip that failed starts afresh and forgets the failure.
        assert!(state.start(&clip_with_id("a"), "mosaic".into(), 0));
        assert_eq!(
            FollowStatus {
                progress: Some(0.0),
                ..FollowStatus::default()
            },
            state.status("a", || Some(0.0))
        );
    }

    // #221: the path lands only while it still fits the clip as it is then (mobile
    // `FollowFacesTest`, the clip rule).

    /// Media `id`: 10 s of video.
    fn video(id: &str) -> MediaAsset {
        MediaAsset {
            duration_us: 10_000_000,
            width: 1920,
            height: 1080,
            ..MediaAsset::new(id, format!("{id}.mp4"), MediaKind::Video)
        }
    }

    /// The probe's clip: 3 s at 1 s on the timeline, playing 2 to 5 s of "talk".
    fn take() -> Clip {
        Clip {
            source: Some(MediaRef::new("talk", 2_000_000, 5_000_000)),
            effects: vec![Effect::new("mosaic", 1.0)],
            mask: Some(oval(0.04)),
            ..Clip::new("take", ClipType::Video, 1_000_000, 3_000_000)
        }
    }

    /// An oval mask over Mosaic, with `feather`.
    fn oval(feather: f32) -> Mask {
        Mask {
            shape: MaskShape::Oval,
            feather,
            effect: Some("mosaic".into()),
            ..Mask::default()
        }
    }

    /// A face moving right along `clip`, at every sample.
    fn face_along(clip: &Clip) -> FaceOutcome {
        FaceOutcome::Found(
            (0..clip.duration_us)
                .step_by(FaceTracking::SAMPLE_US as usize)
                .map(|t| {
                    let x = 0.3 + t as f32 / 30_000_000.0;
                    FaceSample::new(t, Some(FaceBox::new(x, 0.4, 0.1, 0.12)))
                })
                .collect(),
        )
    }

    /// Follow face on `clip` (on L1, with media "talk" and "walk") from 1 s of it, with
    /// `meanwhile` edited before the face tracker answers with the face along the clip as it
    /// was. The answer then lands as `follow_tick` lands it: the project after, and Follow face's
    /// state.
    fn searched_while(clip: Clip, meanwhile: impl EditCommand) -> (Project, FollowState) {
        let mut project = Project::new("lisbon", "lisbon");
        project.media = vec![video("talk"), video("walk")];
        let mut layer = Layer::new("L1");
        layer.clips = vec![Arc::new(clip.clone())];
        project.layers = vec![layer];

        let mut state = FollowState::default();
        assert!(state.start(&clip, "mosaic".into(), 1_000_000));
        let mut project = meanwhile.apply(&project).expect("the edit meanwhile");
        let edits = state.answers(|_| Some(face_along(&clip)));
        let [edit] = edits.as_slice() else {
            panic!("the face found is to be followed");
        };
        let refused = match edit.apply(&project) {
            Ok(edited) => {
                project = edited;
                None
            }
            Err(refused) => Some(refused.reason),
        };
        state.landed(edit, refused);
        (project, state)
    }

    /// The probe's clip in `project`.
    fn the_take(project: &Project) -> &Clip {
        project.find_clip("take").expect("the clip stays").1
    }

    /// The path landed: the mask follows the face, with no note.
    fn assert_applied(meanwhile: impl EditCommand) -> Project {
        let (project, state) = searched_while(take(), meanwhile);
        let clip = the_take(&project);
        assert!(clip.mask.as_ref().is_some_and(|m| m.follow_face));
        assert!(!clip.mask_keyframes.is_empty());
        assert_eq!(FollowStatus::default(), state.status("take", || None));
        project
    }

    /// The path was not applied to `clip`, as `meanwhile` left it: the clip says it changed.
    fn assert_changed_on(clip: Clip, meanwhile: impl EditCommand) -> Project {
        let (project, state) = searched_while(clip, meanwhile);
        let status = state.status("take", || None);
        assert_eq!(
            FollowStatus {
                changed: true,
                ..FollowStatus::default()
            },
            status
        );
        assert_eq!(
            ("The clip changed during tracking".to_string(), true),
            follow_note(true, status)
        );
        let clip = the_take(&project);
        assert!(!clip.mask.as_ref().is_some_and(|m| m.follow_face));
        assert!(clip.mask_keyframes.is_empty());
        project
    }

    fn assert_changed(meanwhile: impl EditCommand) {
        assert_changed_on(take(), meanwhile);
    }

    #[test]
    fn a_moved_clip_keeps_its_path() {
        let project = assert_applied(MoveClip::new("take", 4_000_000));
        assert_eq!(4_000_000, the_take(&project).start_us);
    }

    /// A moved clip's mask keeps its look from the clip's moment where Follow face began.
    #[test]
    fn a_moved_clip_keeps_the_look_of_its_moment() {
        let keyed = Clip {
            mask_keyframes: vec![
                Keyframe::new(0, oval(0.01)),
                Keyframe::new(3_000_000, oval(0.3)),
            ],
            ..take()
        };
        let look = keyed.mask_at(1_000_000).expect("a mask").feather;
        let (project, state) = searched_while(keyed, MoveClip::new("take", 4_000_000));
        let clip = the_take(&project);
        assert!(clip.mask.as_ref().is_some_and(|m| m.follow_face));
        let kept = clip
            .mask_keyframes
            .first()
            .expect("keyframes")
            .value
            .feather;
        assert!((look - kept).abs() < 1e-6, "{look} kept as {kept}");
        assert_eq!(FollowStatus::default(), state.status("take", || None));
    }

    #[test]
    fn a_clip_cut_at_its_start_changed() {
        assert_changed(TrimClip::new("take", Edge::Start, 2_000_000));
    }

    #[test]
    fn a_clip_cut_at_its_end_keeps_its_path() {
        let project = assert_applied(TrimClip::new("take", Edge::End, 3_000_000));
        assert_eq!(2_000_000, the_take(&project).duration_us);
    }

    /// Longer at its end, the clip plays frames the path was never found in (c).
    #[test]
    fn a_clip_longer_at_its_end_changed() {
        assert_changed(TrimClip::new("take", Edge::End, 5_000_000));
    }

    #[test]
    fn the_left_part_of_a_split_clip_keeps_its_path() {
        let project = assert_applied(SplitClip::new("take", 2_500_000).ids(|| "right".into()));
        let (_, right) = project.find_clip("right").expect("the right part");
        assert!(!right.mask.as_ref().is_some_and(|m| m.follow_face));
        assert!(right.mask_keyframes.is_empty());
    }

    #[test]
    fn a_sped_up_clip_changed() {
        let speed = Speed {
            rate: 2.0,
            ..Speed::default()
        };
        assert_changed(SetSpeed::new("take", speed));
    }

    #[test]
    fn a_slowed_down_clip_changed() {
        let speed = Speed {
            rate: 0.5,
            ..Speed::default()
        };
        assert_changed(SetSpeed::new("take", speed));
    }

    #[test]
    fn a_reversed_clip_changed() {
        let speed = Speed {
            reverse: true,
            ..Speed::default()
        };
        assert_changed(SetSpeed::new("take", speed));
    }

    /// The boxes are moved by the stabilization, so a path found before it doesn't fit (b).
    #[test]
    fn a_steadied_clip_changed() {
        assert_changed(SetStabilize::new("take", Some(Stabilization::default())));
    }

    /// Other media at the same media times is other frames (a).
    #[test]
    fn a_clip_on_other_media_changed() {
        // Played from 0 s, so the replaced media plays the same media times (c holds).
        let from_zero = Clip {
            source: Some(MediaRef::new("talk", 0, 3_000_000)),
            ..take()
        };
        let project = assert_changed_on(from_zero, ReplaceMedia::new("take", "walk"));
        assert_eq!(
            Some(MediaRef::new("walk", 0, 3_000_000)),
            the_take(&project).source
        );
    }

    /// A clip deleted meanwhile is forgotten: no note, and nothing to say in a toast.
    #[test]
    fn a_deleted_clip_is_forgotten() {
        let (project, state) = searched_while(take(), DeleteClip::new("take"));
        assert!(project.find_clip("take").is_none());
        assert!(!state.tracks("take"));
        assert_eq!(FollowStatus::default(), state.status("take", || None));
    }

    #[test]
    fn a_locked_layer_fails() {
        let (project, state) = searched_while(take(), SetLayerLocked::new("L1", true));
        assert_eq!(
            FollowStatus {
                failed: true,
                ..FollowStatus::default()
            },
            state.status("take", || None)
        );
        assert!(
            !the_take(&project)
                .mask
                .as_ref()
                .is_some_and(|m| m.follow_face)
        );
    }

    /// Off, or on again, forgets that the clip changed, as it forgets the other notes.
    #[test]
    fn off_or_on_again_forgets_that_the_clip_changed() {
        let cut = || TrimClip::new("take", Edge::Start, 2_000_000);
        let (_, mut state) = searched_while(take(), cut());
        assert!(state.status("take", || None).changed);
        assert!(!state.stop("take"));
        assert_eq!(FollowStatus::default(), state.status("take", || None));

        let (project, mut state) = searched_while(take(), cut());
        assert!(state.start(the_take(&project), "mosaic".into(), 0));
        assert!(!state.status("take", || Some(0.0)).changed);
    }
}
