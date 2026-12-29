//! The Mask panel (#27, spec section 8; mobile `MasksViewModel`, `MasksScreen` and
//! `MaskOverlay`): a mask limits one of the clip's effects to a rectangle or an oval, or to
//! everything outside it. The panel takes the inspector's place while it is open, and the mask's
//! outline and handles replace the clip's on the preview: drag inside to move it, a side handle
//! to stretch it, the knob to turn it. The mask shown and edited is the one at the playhead, its
//! keyframes applied (#21).
//!
//! Each change is one undo step; a drag or a slider shows on the preview through the player's
//! live edits while it goes and becomes one edit when it ends.

mod space;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use clipra_ml::onnx::OnnxRuntime;
use clipra_model::{
    Cells, Clip, Filters, KeyframeTarget, Mask, MaskShape, Point, Project, SetEffectParam,
    SetEffectStrength, SetMask, Size, ToggleKeyframe,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::Ui;
use crate::editor::{EditorVm, later, with_editor};
use crate::library::{clip_name, filter_name};
use crate::reframe::{FollowStatus, follow_note, follow_status};
use crate::tr::{tr, trf};
use crate::{
    EditorMessage, EditorState, MaskCursor, MaskOverlayView, MaskPanelView, MaskSlider, MaskState,
    OverlayPoint,
};

use space::{FrameBox, Gesture, Grab, MaskSpace, Viewport};

/// A new mask's feather (mobile `DEFAULT_FEATHER`).
const DEFAULT_FEATHER: f32 = 0.04;
/// A mask on a clip without effects starts by hiding a region in Mosaic (mobile
/// `MasksUiState.DEFAULT_EFFECT`).
pub(crate) const DEFAULT_EFFECT: &str = "mosaic";
/// How often the panel looks at the playhead, to show the mask where it is.
const TICK: Duration = Duration::from_millis(50);

/// The Mask panel's state while a project is open.
pub(crate) struct MasksVm {
    /// The clip whose mask the panel shows; `None` while it is closed.
    clip: Option<String>,
    /// The effect the panel was opened for, from the effect stack: a new mask limits it.
    preferred: Option<String>,
    /// Where the overlay and the frame are, once Slint laid them out.
    viewport: Option<Viewport>,
    /// A drag of the mask under way.
    gesture: Option<Gesture>,
    /// The mask a drag or a slider is making, drawn instead of the clip's own until it lands.
    live: Option<Mask>,
    /// The strength or the block size being slid, and its value.
    slider: Option<(MaskSlider, f32)>,
    /// The playhead, whether it played and how Follow face stood, when the panel was last
    /// filled.
    filled_at: Option<(i64, bool, FollowStatus)>,
    _tick: slint::Timer,
}

impl MasksVm {
    pub(crate) fn new(ui: &Rc<Ui>) -> Self {
        let tick = slint::Timer::default();
        tick.start(slint::TimerMode::Repeated, TICK, || {
            with_editor(|e, ui| e.masks_tick(ui));
        });
        let state = ui.window.global::<MaskState>();
        state.set_open(false);
        state.set_overlay(MaskOverlayView::default());
        Self {
            clip: None,
            preferred: None,
            viewport: None,
            gesture: None,
            live: None,
            slider: None,
            filled_at: None,
            _tick: tick,
        }
    }
}

/// The clip a tool opens on (mobile `EditorNavigation`): the selected clip when it `fits`, else
/// the one on top at the playhead, else the first that fits.
pub(crate) fn tool_clip(
    project: &Project,
    selected: Option<&str>,
    playhead_us: i64,
    fits: impl Fn(&Clip) -> bool,
) -> Option<Clip> {
    let clips = || {
        project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
    };
    selected
        .and_then(|id| clips().find(|c| c.id == id))
        .filter(|c| fits(c))
        .or_else(|| {
            project
                .layers
                .iter()
                .rev()
                .flat_map(|l| l.clips.iter().map(Arc::as_ref))
                .find(|c| fits(c) && c.contains(playhead_us))
        })
        .or_else(|| clips().find(|c| fits(c)))
        .cloned()
}

/// The effect the mask limits: the one it names, else the one the panel was opened for, else
/// the clip's filter, else Mosaic (mobile `MasksUiState.effectType`).
pub(crate) fn effect_type(clip: &Clip, preferred: Option<&str>) -> String {
    clip.mask
        .as_ref()
        .and_then(|m| m.effect.clone())
        .or_else(|| preferred.map(str::to_string))
        .or_else(|| clip.filter().map(|f| f.r#type.clone()))
        .unwrap_or_else(|| DEFAULT_EFFECT.to_string())
}

/// The effect the panel shows, which its sliders and Follow face act on (#38): the one the
/// shown mask (`mask`, at the playhead) names, else [`effect_type`].
pub(crate) fn shown_effect(clip: &Clip, mask: Option<&Mask>, preferred: Option<&str>) -> String {
    mask.and_then(|m| m.effect.clone())
        .unwrap_or_else(|| effect_type(clip, preferred))
}

/// "Mosaic effect".
pub(crate) fn effect_label(r#type: &str) -> String {
    trf("{} effect", &[&filter_name(Some(r#type))])
}

/// What Applies to offers: the clip's filters, or Mosaic when it has none.
pub(crate) fn applies_to(clip: &Clip) -> Vec<String> {
    let filters: Vec<String> = clip
        .effects
        .iter()
        .map(|e| e.r#type.clone())
        .filter(|t| Filters::is_filter(t))
        .collect();
    if filters.is_empty() {
        vec![DEFAULT_EFFECT.to_string()]
    } else {
        filters
    }
}

/// "Inside oval · feather 43", or "Tracking face · feather 12" (#52), or how far the tracking
/// is (mobile `chipText`).
pub(crate) fn chip_text(mask: &Mask, short_side: i32, tracking: Option<f32>) -> String {
    if let Some(done) = tracking {
        return trf("Tracking face {}%", &[&((done * 100.0).round() as i32)]);
    }
    let place = if mask.follow_face {
        tr("Tracking face")
    } else {
        match (mask.shape, mask.invert) {
            (MaskShape::Oval, true) => tr("Outside oval"),
            (MaskShape::Oval, false) => tr("Inside oval"),
            (_, true) => tr("Outside rectangle"),
            (_, false) => tr("Inside rectangle"),
        }
    };
    let feather = (mask.feather * short_side as f32).round() as i32;
    trf("{} · feather {}", &[&place, &feather])
}

/// Follow face's part of the panel (#52, #37), as the effect stack shows it: it shows for a
/// clip with a picture from media (where faces are looked for), or to turn off a mask that
/// follows a face; without ONNX Runtime (`available`) the card takes no click and its note says
/// why. The other fields are left at their defaults.
pub(crate) fn follow_view(
    available: bool,
    clip: &Clip,
    mask: Option<&Mask>,
    follow: FollowStatus,
) -> MaskPanelView {
    let following = mask.is_some_and(|m| m.follow_face) || follow.progress.is_some();
    let (note, warning) = follow_note(available, follow);
    MaskPanelView {
        show_follow: clip.source.is_some() || following,
        follow_available: available,
        following,
        follow_note: note.into(),
        warning,
        ..MaskPanelView::default()
    }
}

/// The output's shorter side in pixels: masks measure their feather and radius in it.
fn short_side(project: &Project) -> i32 {
    let size = project.format.output_size();
    size.width.min(size.height)
}

/// The picture's size for the mask's space: its media's, or nothing (the frame then).
fn source_of(project: &Project, clip: &Clip) -> Size {
    clip.source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id))
        .map(|a| a.display_size())
        .unwrap_or(Size::new(0, 0))
}

fn point(p: Point) -> OverlayPoint {
    OverlayPoint { x: p.x, y: p.y }
}

impl EditorVm {
    /// The clip the panel shows, if it is open and the clip is still there.
    fn masks_clip(&self) -> Option<Clip> {
        let id = self.masks.clip.as_ref()?;
        self.project().find_clip(id).map(|(_, c)| c.clone())
    }

    /// The time on the clip at the playhead.
    fn masks_time(&self, clip: &Clip) -> i64 {
        self.playhead() - clip.start_us
    }

    /// The mask the panel shows: the one being changed, else the clip's at the playhead.
    fn shown_mask(&self, clip: &Clip) -> Option<Mask> {
        self.masks
            .live
            .clone()
            .or_else(|| clip.mask_at(self.masks_time(clip)))
    }

    /// The effect the panel shows for `clip` ([`shown_effect`]).
    fn masks_effect(&self, clip: &Clip) -> String {
        shown_effect(
            clip,
            self.shown_mask(clip).as_ref(),
            self.masks.preferred.as_deref(),
        )
    }

    /// Opens the Mask panel (Mask in the clip's menu, the Clip tab, an effect of the stack) on
    /// the selected clip, or the one at the playhead; `effect` is the stack's effect it was
    /// opened for, or -1.
    pub(crate) fn open_masks(&mut self, ui: &Rc<Ui>, effect: i32) {
        let project = self.project();
        let selected = self.selected();
        let Some(clip) = tool_clip(&project, selected.as_deref(), self.playhead(), |c| {
            c.takes_filters()
        }) else {
            self.say(ui, EditorMessage::NeedsPicture);
            return;
        };
        self.close_cutout(ui);
        self.pause();
        if !clip.contains(self.playhead()) {
            self.seek(clip.start_us);
        }
        self.masks.preferred = usize::try_from(effect)
            .ok()
            .and_then(|i| clip.effects.get(i))
            .map(|e| e.r#type.clone());
        self.masks.clip = Some(clip.id.clone());
        self.masks.gesture = None;
        self.masks.live = None;
        self.masks.slider = None;
        self.masks.filled_at = None;
        ui.window.global::<MaskState>().set_open(true);
        self.select(ui, clip.id);
    }

    /// Closes the Mask panel: Done, another clip, another panel.
    pub(crate) fn close_masks(&mut self, ui: &Rc<Ui>) {
        if self.masks.clip.take().is_none() {
            return;
        }
        self.masks.gesture = None;
        self.masks.slider = None;
        if self.masks.live.take().is_some() {
            self.clear_live();
        }
        let state = ui.window.global::<MaskState>();
        state.set_open(false);
        state.set_overlay(MaskOverlayView::default());
        state.set_cursor(MaskCursor::None);
    }

    /// Fills the panel and the outline from the project, at the playhead; another clip
    /// selected, or the clip gone, closes the panel. Called with every refresh of the editor.
    pub(crate) fn refresh_masks(&mut self, ui: &Rc<Ui>) {
        let Some(id) = self.masks.clip.clone() else {
            return;
        };
        let clip = self.masks_clip().filter(|c| c.takes_filters());
        let Some(clip) = clip.filter(|_| self.selected().as_deref() == Some(id.as_str())) else {
            self.close_masks(ui);
            return;
        };
        let playing = ui.window.global::<EditorState>().get_playing();
        let follow = follow_status(ui, &clip.id);
        self.masks.filled_at = Some((self.playhead(), playing, follow));
        let project = self.project();
        let state = ui.window.global::<MaskState>();
        let mask = self.shown_mask(&clip);
        state.set_panel(self.mask_panel(&project, &clip, mask.as_ref(), follow));
        let effects: Vec<SharedString> = applies_to(&clip)
            .iter()
            .map(|t| effect_label(t).into())
            .collect();
        state.set_effects(ModelRc::new(VecModel::from(effects)));
        self.refresh_mask_overlay(ui, &project, &clip, mask.as_ref(), follow, playing);
    }

    fn mask_panel(
        &self,
        project: &Project,
        clip: &Clip,
        mask: Option<&Mask>,
        follow: FollowStatus,
    ) -> MaskPanelView {
        let shape = mask.map_or(MaskShape::None, |m| m.shape);
        let r#type = shown_effect(clip, mask, self.masks.preferred.as_deref());
        let limited = clip.effects.iter().find(|e| e.r#type == r#type);
        let mosaic = clip.effects.iter().find(|e| e.r#type == "mosaic");
        let slid = |slider: MaskSlider| match self.masks.slider {
            Some((s, v)) if s == slider => Some(v),
            _ => None,
        };
        let time = self.masks_time(clip);
        let keyed = clip
            .mask_keyframed()
            .is_some_and(|k| k.keyframe_at(time).is_some());
        let at = crate::labels::timecode(self.playhead());
        MaskPanelView {
            subtitle: trf(
                "{} · {}",
                &[&effect_label(&r#type), &clip_name(project, clip)],
            )
            .into(),
            shape: match shape {
                MaskShape::None => 0,
                MaskShape::Rectangle => 1,
                MaskShape::Oval => 2,
            },
            effect: effect_label(&r#type).into(),
            invert: mask.is_some_and(|m| m.invert),
            has_strength: limited.is_some(),
            strength: slid(MaskSlider::Strength)
                .or(limited.map(|e| e.strength))
                .unwrap_or(Filters::MASK_STRENGTH),
            has_block_size: r#type == "mosaic" && mosaic.is_some(),
            block_size: slid(MaskSlider::BlockSize)
                .or_else(|| mosaic.and_then(|e| e.params.get(Filters::MOSAIC_SIZE).copied()))
                .unwrap_or(Filters::DEFAULT_MOSAIC_SIZE),
            feather: mask.map_or(0.0, |m| m.feather),
            radius: mask.map_or(0.0, |m| m.corner_radius),
            short_side: short_side(project) as f32,
            keyed,
            can_key: (0..=clip.duration_us).contains(&time),
            keyframe_label: if keyed {
                trf("Delete mask keyframe at {}", &[&at])
            } else {
                trf("Add mask keyframe at {}", &[&at])
            }
            .into(),
            ..follow_view(OnnxRuntime::is_available(), clip, mask, follow)
        }
    }

    /// The outline, handles, knob and chip on the preview; hidden while the project plays.
    fn refresh_mask_overlay(
        &mut self,
        ui: &Rc<Ui>,
        project: &Project,
        clip: &Clip,
        mask: Option<&Mask>,
        follow: FollowStatus,
        playing: bool,
    ) {
        let state = ui.window.global::<MaskState>();
        let (Some(view), Some(mask)) = (self.masks.viewport, mask) else {
            state.set_overlay(MaskOverlayView::default());
            return;
        };
        if playing || mask.shape == MaskShape::None {
            state.set_overlay(MaskOverlayView::default());
            return;
        }
        let (space, frame_box) = self.mask_space(project, clip, mask, &view);
        let outline: Vec<Point> = space
            .outline(0.0)
            .into_iter()
            .map(|p| frame_box.view(p))
            .collect();
        let feather = if mask.feather > 0.0 {
            let grown: Vec<Point> = space
                .outline(space.feather_px)
                .into_iter()
                .map(|p| frame_box.view(p))
                .collect();
            space::dashed_path(&grown)
        } else {
            String::new()
        };
        let (top, knob) = space::knob(&space, &frame_box);
        let bottom = outline.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        let centre = frame_box.view(space.frame_point(0.0, 0.0));
        let handles: Vec<OverlayPoint> = space
            .handles()
            .iter()
            .map(|&h| point(frame_box.view(h)))
            .collect();
        state.set_overlay(MaskOverlayView {
            visible: true,
            outline: space::closed_path(&outline).into(),
            feather: feather.into(),
            stem: format!("M {:.1} {:.1} L {:.1} {:.1}", top.x, top.y, knob.x, knob.y).into(),
            handles: ModelRc::new(VecModel::from(handles)),
            knob: point(knob),
            chip: chip_text(mask, short_side(project), follow.progress).into(),
            chip_x: centre.x,
            chip_y: bottom + space::CHIP_GAP,
        });
    }

    /// `mask` on `clip` as the preview places it, at the playhead.
    fn mask_space(
        &self,
        project: &Project,
        clip: &Clip,
        mask: &Mask,
        view: &Viewport,
    ) -> (MaskSpace, FrameBox) {
        let frame = project.format.output_size();
        let cell = Cells::rect(&project.format, clip.cell);
        let transform = clip.transform_at(self.masks_time(clip));
        let space = MaskSpace::new(
            mask,
            transform,
            Cells::size(frame, cell),
            source_of(project, clip),
        );
        (space, FrameBox::of(view, frame, cell))
    }

    /// Follows the playhead: while paused, the panel and the outline show the mask where it is;
    /// while playing, the outline hides. Follow face's progress and answer show as they come.
    fn masks_tick(&mut self, ui: &Rc<Ui>) {
        let Some(id) = self.masks.clip.clone() else {
            return;
        };
        if self.masks.gesture.is_some() || self.masks.slider.is_some() {
            return;
        }
        let playing = ui.window.global::<EditorState>().get_playing();
        let follow = follow_status(ui, &id);
        if self.masks.filled_at != Some((self.playhead(), playing, follow)) {
            self.refresh_masks(ui);
        }
    }

    // Edits.

    /// Commits `mask` at the playhead: a drag, a slider, Invert, Applies to (mobile `setMask`).
    fn commit_mask(&mut self, ui: &Rc<Ui>, mask: Mask) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        let mut command = SetMask::new(clip.id, Some(mask.clone())).at(self.playhead());
        if let Some(effect) = mask.effect {
            command = command.adding(effect);
        }
        self.edit(ui, command);
        self.refresh_masks(ui);
    }

    /// Picks the shape; None takes the mask away. The first shape adds the effect if needed
    /// (mobile `shape`).
    fn mask_shape_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        let shape = match index {
            1 => MaskShape::Rectangle,
            2 => MaskShape::Oval,
            _ => MaskShape::None,
        };
        if shape == MaskShape::None {
            self.edit(ui, SetMask::new(clip.id, None));
            self.refresh_masks(ui);
            return;
        }
        let r#type = effect_type(&clip, self.masks.preferred.as_deref());
        let mask = Mask {
            shape,
            effect: Some(r#type.clone()),
            ..self.shown_mask(&clip).unwrap_or(Mask {
                feather: DEFAULT_FEATHER,
                ..Mask::default()
            })
        };
        self.edit(
            ui,
            SetMask::new(clip.id, Some(mask))
                .adding(r#type)
                .at(self.playhead()),
        );
        self.refresh_masks(ui);
    }

    fn mask_effect_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        let Some(r#type) = usize::try_from(index)
            .ok()
            .and_then(|i| applies_to(&clip).get(i).cloned())
        else {
            return;
        };
        if let Some(mask) = self.shown_mask(&clip) {
            self.commit_mask(
                ui,
                Mask {
                    effect: Some(r#type),
                    ..mask
                },
            );
        }
    }

    fn mask_invert_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some(mask) = self.masks_clip().and_then(|c| self.shown_mask(&c)) else {
            return;
        };
        self.commit_mask(ui, Mask { invert: on, ..mask });
    }

    /// A slider moving: the feather and the radius change the mask, the strength and the block
    /// size the clip's effects, all shown live.
    fn mask_slider_moved(&mut self, ui: &Rc<Ui>, slider: MaskSlider, value: f32) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        let id = clip.id.clone();
        match slider {
            MaskSlider::Feather | MaskSlider::Radius => {
                let Some(mask) = self.shown_mask(&clip) else {
                    return;
                };
                let mask = if slider == MaskSlider::Feather {
                    Mask {
                        feather: value,
                        ..mask
                    }
                } else {
                    Mask {
                        corner_radius: value,
                        ..mask
                    }
                };
                self.masks.live = Some(mask.clone());
                self.set_live(|l| l.set_mask(&id, mask));
            }
            MaskSlider::Strength | MaskSlider::BlockSize => {
                self.masks.slider = Some((slider, value));
                let r#type = self.masks_effect(&clip);
                let effects = live_effects(&clip, &r#type, slider, value);
                self.set_live(|l| l.set_effects(&id, Some(effects)));
            }
        }
        self.refresh_masks(ui);
    }

    fn mask_slider_released(&mut self, ui: &Rc<Ui>, slider: MaskSlider, value: f32) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        let live = self.masks.live.take();
        self.masks.slider = None;
        self.clear_live();
        match slider {
            MaskSlider::Feather | MaskSlider::Radius => {
                let Some(mask) = live.or_else(|| clip.mask_at(self.masks_time(&clip))) else {
                    return;
                };
                let mask = if slider == MaskSlider::Feather {
                    Mask {
                        feather: value.clamp(0.0, 0.15),
                        ..mask
                    }
                } else {
                    Mask {
                        corner_radius: value.clamp(0.0, 0.25),
                        ..mask
                    }
                };
                self.commit_mask(ui, mask);
            }
            MaskSlider::Strength => {
                let r#type = self.masks_effect(&clip);
                if let Some(index) = clip.effects.iter().position(|e| e.r#type == r#type) {
                    self.edit(
                        ui,
                        SetEffectStrength::new(clip.id, index as i32, value.clamp(0.0, 1.0)),
                    );
                }
                self.refresh_masks(ui);
            }
            MaskSlider::BlockSize => {
                if clip.effects.iter().any(|e| e.r#type == "mosaic") {
                    self.edit(
                        ui,
                        SetEffectParam::new(
                            clip.id,
                            "mosaic",
                            Filters::MOSAIC_SIZE,
                            value.clamp(0.02, 0.2),
                        ),
                    );
                }
                self.refresh_masks(ui);
            }
        }
    }

    /// Adds a mask keyframe at the playhead, or deletes the one there (#21).
    fn mask_keyframe(&mut self, ui: &Rc<Ui>) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        self.edit(
            ui,
            ToggleKeyframe::new(clip.id, self.playhead(), KeyframeTarget::Mask),
        );
        self.refresh_masks(ui);
    }

    /// Follow face (#52) on or off, whatever the tool; off cancels the tracking and stops
    /// following, leaving the mask where it is (mobile `followFace`). Both go through Follow
    /// face's own state, which the effect stack shows too.
    fn mask_follow_face(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some(clip) = self.masks_clip() else {
            return;
        };
        if on {
            self.start_following(ui, &clip);
        } else {
            self.stop_follow_face(ui, clip);
        }
        self.refresh_masks(ui);
    }

    /// Starts finding the face along `clip` for Follow face (#52): the face tracker of
    /// `src/reframe/follow_face.rs` runs in the background and its path becomes one
    /// [`FollowFace`](clipra_model::FollowFace) edit. A mask it makes limits the effect the
    /// panel shows (#38).
    fn start_following(&mut self, ui: &Rc<Ui>, clip: &Clip) {
        if self.selected().as_deref() != Some(clip.id.as_str()) {
            self.select(ui, clip.id.clone());
        }
        let effect = self.masks_effect(clip);
        self.start_follow_face(ui, clip.clone(), effect);
    }

    // The outline on the preview.

    fn mask_overlay_resized(&mut self, ui: &Rc<Ui>, view: Viewport) {
        if self.masks.viewport != Some(view) {
            self.masks.viewport = Some(view);
            self.refresh_masks(ui);
        }
    }

    fn mask_grab(&self, at: Point) -> Option<(Grab, MaskSpace, FrameBox)> {
        let clip = self.masks_clip()?;
        let mask = self.shown_mask(&clip)?;
        let view = self.masks.viewport?;
        let (space, frame_box) = self.mask_space(&self.project(), &clip, &mask, &view);
        let grab = space::grab_at(&space, &frame_box, at)?;
        Some((grab, space, frame_box))
    }

    fn mask_pressed(&mut self, ui: &Rc<Ui>, at: Point) {
        if ui.window.global::<EditorState>().get_playing() {
            return;
        }
        self.masks.gesture = self
            .mask_grab(at)
            .map(|(grab, space, frame_box)| Gesture::start(space, &frame_box, grab, at));
    }

    fn mask_moved(&mut self, ui: &Rc<Ui>, at: Point) {
        let Some(gesture) = &self.masks.gesture else {
            return;
        };
        let (Some(clip), Some(view)) = (self.masks_clip(), self.masks.viewport) else {
            return;
        };
        let frame_box = FrameBox::of(
            &view,
            self.project().format.output_size(),
            Cells::rect(&self.project().format, clip.cell),
        );
        let mask = gesture.drag(&frame_box, at);
        if mask == gesture.space.mask && self.masks.live.is_none() {
            return;
        }
        self.masks.live = Some(mask.clone());
        let id = clip.id.clone();
        self.set_live(|l| l.set_mask(&id, mask));
        // The panel's chip and the outline follow; the gesture blocks the tick's refresh.
        let project = self.project();
        let shown = self.masks.live.clone();
        let follow = follow_status(ui, &clip.id);
        self.refresh_mask_overlay(ui, &project, &clip, shown.as_ref(), follow, false);
    }

    fn mask_released(&mut self, ui: &Rc<Ui>) {
        if self.masks.gesture.take().is_none() {
            return;
        }
        let Some(mask) = self.masks.live.take() else {
            return;
        };
        self.clear_live();
        self.commit_mask(ui, mask);
    }

    /// The pointer over the mask: what a press there would grab.
    fn mask_hovered(&mut self, ui: &Rc<Ui>, at: Point) {
        let cursor = match self.mask_grab(at) {
            Some((Grab::Move, _, _)) => MaskCursor::Move,
            Some((Grab::Turn, _, _)) => MaskCursor::Rotate,
            Some((Grab::Side(side), space, frame_box)) => {
                if space::stretches_across(&space, &frame_box, side) {
                    MaskCursor::ResizeEw
                } else {
                    MaskCursor::ResizeNs
                }
            }
            None => MaskCursor::None,
        };
        ui.window.global::<MaskState>().set_cursor(cursor);
    }
}

/// The clip's effects with the strength of `type` or Mosaic's block size at `value`, as a
/// slider shows them while it moves.
fn live_effects(
    clip: &Clip,
    r#type: &str,
    slider: MaskSlider,
    value: f32,
) -> Vec<clipra_model::Effect> {
    clip.effects
        .iter()
        .cloned()
        .map(|mut e| {
            if slider == MaskSlider::Strength && e.r#type == r#type {
                e.strength = value;
            }
            if slider == MaskSlider::BlockSize && e.r#type == "mosaic" {
                e.params.insert(Filters::MOSAIC_SIZE.to_string(), value);
            }
            e
        })
        .collect()
}

/// Connects the panel's and the outline's callbacks.
pub(crate) fn bind(ui: &Rc<Ui>) {
    let s = ui.window.global::<MaskState>();
    s.on_open_requested(|effect| with_editor(|e, ui| e.open_masks(ui, effect)));
    s.on_done(|| {
        with_editor(|e, ui| {
            e.close_masks(ui);
            e.refresh(ui);
        })
    });
    s.on_shape_picked(|i| with_editor(|e, ui| e.mask_shape_picked(ui, i)));
    s.on_effect_picked(|i| with_editor(|e, ui| e.mask_effect_picked(ui, i)));
    s.on_invert_toggled(|on| with_editor(|e, ui| e.mask_invert_toggled(ui, on)));
    s.on_slider_moved(|slider, v| with_editor(|e, ui| e.mask_slider_moved(ui, slider, v)));
    s.on_slider_released(|slider, v| with_editor(|e, ui| e.mask_slider_released(ui, slider, v)));
    s.on_follow_face(|on| with_editor(|e, ui| e.mask_follow_face(ui, on)));
    s.on_keyframe(|| with_editor(|e, ui| e.mask_keyframe(ui)));
    s.on_overlay_resized(
        |width, height, frame_x, frame_y, frame_width, frame_height| {
            let view = Viewport {
                width,
                height,
                frame_x,
                frame_y,
                frame_width,
                frame_height,
            };
            with_editor(|e, ui| e.mask_overlay_resized(ui, view));
        },
    );
    // All three `later`, as the clip's handles.
    s.on_overlay_pressed(|x, y| later(move |e, ui| e.mask_pressed(ui, Point::new(x, y))));
    s.on_overlay_moved(|x, y| later(move |e, ui| e.mask_moved(ui, Point::new(x, y))));
    s.on_overlay_released(|_, _| later(|e, ui| e.mask_released(ui)));
    s.on_overlay_hovered(|x, y| with_editor(|e, ui| e.mask_hovered(ui, Point::new(x, y))));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{ClipType, Effect, Layer, MediaAsset, MediaKind, MediaRef, shared};

    /// The Masks board's oval over the face (mobile `MasksScreenTest`).
    fn oval() -> Mask {
        Mask {
            shape: MaskShape::Oval,
            x: 0.5,
            y: 0.57,
            width: 0.37,
            height: 0.27,
            feather: 0.04,
            effect: Some("mosaic".into()),
            ..Mask::default()
        }
    }

    fn sunset(mask: Option<Mask>, effects: Vec<Effect>) -> Clip {
        let mut clip = Clip::new("sunset", ClipType::Video, 0, 9_200_000);
        clip.source = Some(MediaRef::new("sunset", 0, 9_200_000));
        clip.effects = effects;
        clip.mask = mask;
        clip
    }

    fn project(clips: Vec<Clip>) -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        let mut asset = MediaAsset::new("sunset", "content://1", MediaKind::Video);
        asset.display_name = "sunset.mp4".into();
        asset.width = 1080;
        asset.height = 1920;
        project.media = vec![asset];
        let mut layer = Layer::new("L1");
        layer.clips = shared(clips);
        project.layers = vec![layer];
        project
    }

    #[test]
    fn the_oval_over_the_face() {
        // A 9:16 FHD export: 1080 across, so the feather of 0.04 is 43 px.
        let clip = sunset(Some(oval()), vec![Effect::new("mosaic", 1.0)]);
        assert_eq!("Inside oval · feather 43", chip_text(&oval(), 1080, None));
        assert_eq!("mosaic", effect_type(&clip, None));
        assert_eq!("Mosaic effect", effect_label("mosaic"));
        let project = project(vec![clip.clone()]);
        assert_eq!(
            "Mosaic effect · sunset.mp4",
            trf(
                "{} · {}",
                &[&effect_label("mosaic"), &clip_name(&project, &clip)]
            )
        );
    }

    #[test]
    fn the_rectangle_inverted() {
        let mask = Mask {
            shape: MaskShape::Rectangle,
            invert: true,
            corner_radius: 0.05,
            ..oval()
        };
        assert_eq!(
            "Outside rectangle · feather 43",
            chip_text(&mask, 1080, None)
        );
        let outside = Mask {
            invert: true,
            ..oval()
        };
        assert_eq!("Outside oval · feather 43", chip_text(&outside, 1080, None));
    }

    /// Follow face (#52): the chip and the note say how it stands.
    #[test]
    fn following_the_face() {
        let following = Mask {
            shape: MaskShape::Oval,
            feather: 0.01,
            follow_face: true,
            ..Mask::default()
        };
        assert_eq!(
            "Tracking face · feather 11",
            chip_text(&following, 1080, None)
        );
        assert_eq!(
            (
                "Tracked on this computer, frame by frame".to_string(),
                false
            ),
            follow_note(true, FollowStatus::default())
        );
        let tracking = FollowStatus {
            progress: Some(0.4),
            ..FollowStatus::default()
        };
        assert_eq!("Tracking face 40%", chip_text(&following, 1080, Some(0.4)));
        assert_eq!(
            ("Tracking face 40%".to_string(), false),
            follow_note(true, tracking)
        );
        let no_face = FollowStatus {
            no_face: true,
            ..FollowStatus::default()
        };
        assert_eq!(
            ("No face found in this clip".to_string(), true),
            follow_note(true, no_face)
        );
        let failed = FollowStatus {
            failed: true,
            ..FollowStatus::default()
        };
        assert_eq!(
            ("Couldn't track the face in this clip".to_string(), true),
            follow_note(true, failed)
        );
        let changed = FollowStatus {
            changed: true,
            ..FollowStatus::default()
        };
        assert_eq!(
            ("The clip changed during tracking".to_string(), true),
            follow_note(true, changed)
        );
    }

    /// #37: without ONNX Runtime the panel's Follow face is the effect stack's: shown, but it
    /// takes no click, and its note says why in the danger colour.
    #[test]
    fn follow_face_without_onnx_runtime() {
        let clip = sunset(Some(oval()), vec![Effect::new("mosaic", 1.0)]);
        let view = follow_view(false, &clip, Some(&oval()), FollowStatus::default());
        assert!(view.show_follow);
        assert!(!view.follow_available);
        assert!(!view.following);
        assert_eq!(view.follow_note, "Not available: ONNX Runtime is missing");
        assert!(view.warning);

        let view = follow_view(true, &clip, Some(&oval()), FollowStatus::default());
        assert!(view.show_follow);
        assert!(view.follow_available);
        assert_eq!(view.follow_note, "Tracked on this computer, frame by frame");
        assert!(!view.warning);
    }

    /// Follow face looks for faces in the clip's media: an adjustment clip has none, so it
    /// shows only to turn off a mask that follows a face, as in the effect stack. Following
    /// is the mask's, or a tracking under way.
    #[test]
    fn follow_face_shows_where_it_can_follow() {
        let mut adjustment = Clip::new("fx", ClipType::Adjustment, 0, 3_000_000);
        assert!(
            !follow_view(true, &adjustment, Some(&oval()), FollowStatus::default()).show_follow
        );
        let followed = Mask {
            follow_face: true,
            ..oval()
        };
        adjustment.mask = Some(followed.clone());
        let view = follow_view(true, &adjustment, Some(&followed), FollowStatus::default());
        assert!(view.show_follow);
        assert!(view.following);

        let tracking = FollowStatus {
            progress: Some(0.4),
            ..FollowStatus::default()
        };
        let clip = sunset(Some(oval()), vec![]);
        let view = follow_view(true, &clip, Some(&oval()), tracking);
        assert!(view.following);
        assert_eq!(view.follow_note, "Tracking face 40%");
    }

    /// The effect the mask limits: the one it names, else the one the panel was opened for,
    /// else the clip's filter, else Mosaic.
    #[test]
    fn the_limited_effect() {
        let blur = Mask {
            effect: Some("blur".into()),
            ..oval()
        };
        let clip = sunset(Some(blur), vec![Effect::new("blur", 0.6)]);
        assert_eq!("blur", effect_type(&clip, Some("vivid")));
        let unnamed = Mask {
            effect: None,
            ..oval()
        };
        let clip = sunset(
            Some(unnamed),
            vec![Effect::new("cinematic", 0.8), Effect::new("blur", 0.6)],
        );
        assert_eq!("blur", effect_type(&clip, Some("blur")));
        assert_eq!("cinematic", effect_type(&clip, None));
        let bare = sunset(None, vec![]);
        assert_eq!("mosaic", effect_type(&bare, None));
        assert_eq!(vec!["mosaic".to_string()], applies_to(&bare));
        assert_eq!(
            vec!["cinematic".to_string(), "blur".to_string()],
            applies_to(&clip)
        );
    }

    /// Mobile `EditorNavigation`: the selected clip when it fits, else the one on top at the
    /// playhead, else the first that fits.
    #[test]
    fn tools_open_on_the_clip_that_fits() {
        let mut low = sunset(None, vec![]);
        low.id = "low".into();
        let mut high = sunset(None, vec![]);
        high.id = "high".into();
        high.start_us = 1_000_000;
        let mut text = Clip::new("words", ClipType::Text, 0, 5_000_000);
        text.text = Some(clipra_model::TextSpec::new("Hi"));
        let mut project = project(vec![low]);
        let mut top = Layer::new("L2");
        top.clips = vec![Arc::new(high), Arc::new(text)];
        project.layers.push(top);
        let fits = |c: &Clip| c.takes_filters();
        let at =
            |selected: Option<&str>, t: i64| tool_clip(&project, selected, t, fits).map(|c| c.id);
        assert_eq!(Some("low".to_string()), at(Some("low"), 2_000_000));
        assert_eq!(Some("high".to_string()), at(Some("words"), 2_000_000));
        assert_eq!(Some("low".to_string()), at(None, 500_000));
        assert_eq!(Some("low".to_string()), at(None, 60_000_000));
    }

    #[test]
    fn sliders_show_on_the_effects_while_they_move() {
        let clip = sunset(
            Some(oval()),
            vec![Effect::new("cinematic", 0.8), Effect::new("mosaic", 1.0)],
        );
        let strength = live_effects(&clip, "mosaic", MaskSlider::Strength, 0.4);
        assert_eq!(0.8, strength[0].strength);
        assert_eq!(0.4, strength[1].strength);
        let block = live_effects(&clip, "mosaic", MaskSlider::BlockSize, 0.12);
        assert_eq!(Some(&0.12), block[1].params.get(Filters::MOSAIC_SIZE));
        assert!(block[0].params.is_empty());
    }
}
