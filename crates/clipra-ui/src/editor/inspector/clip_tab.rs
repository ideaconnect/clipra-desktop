//! The Clip tab (mobile tablet `ClipTab`, and the Layers board's keyframe row, Reset and cell
//! picker): transform, keyframes, the mosaic cell, opacity, blend, crop, flip, fit, and the clip's
//! effects.

use std::rc::Rc;

use clipra_model::{
    BlendMode, Clip, Easing, EditCommand, Fit, KeyframeTarget, Keyframes, Layout, MoveKeyframe,
    Project, SetBlend, SetCell, SetKeyframeEasing, SetTransform, ToggleKeyframe, Transform,
};
use slint::ComponentHandle;

use super::{EditorVm, blend_name, command, effect_name, format, normalize_degrees};
use crate::app::Ui;
use crate::lists::keep;
use crate::{ClipInspectorView, InspectorSlider, InspectorState, KeyframeMarkView, TransformField};

/// The clip's keyframe times within it, in order (the markers).
fn keyframes(clip: &Clip) -> Vec<i64> {
    clip.keyframe_times()
        .into_iter()
        .filter(|t| (0..=clip.duration_us).contains(t))
        .collect()
}

/// The keyframe to jump to from `time` (clip time): the nearest one before it, or after it
/// with `forward`, a keyframe at `time` itself left out.
pub(super) fn keyframe_from(times: &[i64], time: i64, forward: bool) -> Option<i64> {
    if forward {
        times
            .iter()
            .copied()
            .find(|&k| k > time + Keyframes::SNAP_US)
    } else {
        times
            .iter()
            .rev()
            .copied()
            .find(|&k| k < time - Keyframes::SNAP_US)
    }
}

/// The transform fields as the inspector shows them: pixels of the frame, percent, degrees.
fn transform_fields(t: &Transform, frame: clipra_model::Size) -> [String; 4] {
    [
        ((t.x * frame.width as f32).round() as i32).to_string(),
        ((t.y * frame.height as f32).round() as i32).to_string(),
        ((t.scale * 100.0).round() as i32).to_string(),
        (t.rotation.round() as i32).to_string(),
    ]
}

/// `t` with a typed transform field (mobile `ClipTab`'s number fields), or `None` when the text
/// isn't a number.
pub(super) fn with_field(
    t: Transform,
    field: TransformField,
    text: &str,
    frame: clipra_model::Size,
) -> Option<Transform> {
    let value = format::parse_number(text)?;
    let mut t = t;
    match field {
        TransformField::X => t.x = value / frame.width as f32,
        TransformField::Y => t.y = value / frame.height as f32,
        TransformField::Scale => t.scale = (value / 100.0).clamp(0.01, 20.0),
        TransformField::Rotation => t.rotation = normalize_degrees(value),
    }
    Some(t)
}

/// The cell picker of `layout` (mobile `CellPicker`): its cells, 0 in a Single project,
/// which has no picker, and the choice marked for a clip in `cell`: -1 the whole frame, else the
/// cell it shows in. A cell the layout doesn't have folds back into it, as `Cells::rect` draws it.
pub(super) fn cell_choice(layout: Layout, cell: Option<i32>) -> (i32, i32) {
    let cells = layout.cells();
    if cells <= 1 {
        return (0, -1);
    }
    (cells, cell.map_or(-1, |c| c.rem_euclid(cells)))
}

/// What a pick in the cell picker does (mobile `setCell`): `index` -1 puts `clip` over the whole
/// frame, 0 and on in that cell. `None` when the choice is marked already, so the clip keeps the
/// cell it had, or `layout` has no such cell.
pub(super) fn cell_command(layout: Layout, clip: &Clip, index: i32) -> Option<SetCell> {
    let (cells, marked) = cell_choice(layout, clip.cell);
    if index == marked || !(-1..cells).contains(&index) {
        return None;
    }
    Some(SetCell::new(clip.id.clone(), (index >= 0).then_some(index)))
}

/// Fit or Fill swapped, the clip back in the middle at its full size (mobile).
pub(super) fn fit_swapped(t: Transform) -> Transform {
    let fit = if t.fit == Fit::Fit {
        Fit::Fill
    } else {
        Fit::Fit
    };
    with_fit(t, fit)
}

/// `t` on `fit`, back in the middle at its full size: Fit to frame on each selected clip
/// (#261), which all go the way the clip shown goes.
fn with_fit(t: Transform, fit: Fit) -> Transform {
    Transform {
        fit,
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        ..t
    }
}

/// The [`SetTransform`] giving `clip` what `change` makes of its transform at `playhead` (in
/// its keyframe there when it is animated), or none when it is unchanged or `change` makes
/// nothing of it.
fn transform_command(
    playhead: i64,
    clip: &Clip,
    change: impl FnOnce(Transform) -> Option<Transform>,
) -> Option<Box<dyn EditCommand>> {
    let now = clip.transform_at((playhead - clip.start_us).clamp(0, clip.duration_us));
    let changed = change(now).filter(|t| *t != now)?;
    let at = playhead.clamp(clip.start_us, clip.end_us());
    command(SetTransform::new(clip.id.clone(), changed).at(at))
}

/// The [`SetBlend`] giving `clip` `blend` and `opacity` (`None`: its own at `playhead`), in its
/// keyframe at `playhead` when it is animated (mobile `setBlend`); none when it has them
/// already.
fn blend_command(
    playhead: i64,
    clip: &Clip,
    blend: Option<BlendMode>,
    opacity: Option<f32>,
) -> Option<Box<dyn EditCommand>> {
    let own = clip.opacity_at((playhead - clip.start_us).clamp(0, clip.duration_us));
    let blend = blend.unwrap_or(clip.blend);
    let opacity = opacity.unwrap_or(own);
    if blend == clip.blend && opacity == own {
        return None;
    }
    let at = playhead.clamp(clip.start_us, clip.end_us());
    command(SetBlend::new(clip.id.clone(), blend, opacity).at(at))
}

impl EditorVm {
    /// Clip time at the playhead, kept within the clip.
    fn clip_time(&self, clip: &Clip) -> i64 {
        (self.playhead() - clip.start_us).clamp(0, clip.duration_us)
    }

    pub(super) fn clip_view(
        &self,
        project: &Project,
        lane: usize,
        clip: &Clip,
    ) -> ClipInspectorView {
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id));
        let frame = project.format.output_size();
        let offset = self.playhead() - clip.start_us;
        let time = self.clip_time(clip);
        let transform = match &self.inspector.gesture {
            Some(g) if g.clip_id == clip.id => g.result,
            _ => clip.transform_at(time),
        };
        let [x, y, scale, rotation] = transform_fields(&transform, frame);
        let opacity = self.slider_value(InspectorSlider::Opacity, clip.opacity_at(time));
        let times = keyframes(clip);
        let can_key = (0..=clip.duration_us).contains(&offset);
        let at_playhead = |k: i64| can_key && (k - offset).abs() <= Keyframes::SNAP_US;
        let here = clip
            .transform
            .keyframe_at(time)
            .map(|k| k.easing)
            .or(clip.opacity.keyframe_at(time).map(|k| k.easing));
        let (cells, cell) = cell_choice(project.format.layout, clip.cell);
        ClipInspectorView {
            name: super::super::label_of(clip, asset).into(),
            kind: super::super::kind_of(clip, asset),
            layer: lane as i32,
            length: crate::labels::seconds(clip.duration_us).into(),
            x: x.into(),
            y: y.into(),
            scale: scale.into(),
            rotation: rotation.into(),
            opacity,
            opacity_text: format::percent(opacity).into(),
            blend: blend_name(clip.blend).into(),
            blend_index: BlendMode::ALL
                .iter()
                .position(|&b| b == clip.blend)
                .unwrap_or(0) as i32,
            effects: keep(
                &self.inspector.lists.effects,
                clip.effects
                    .iter()
                    .filter(|e| e.enabled)
                    .map(|e| effect_name(&e.r#type).into())
                    .collect(),
            ),
            takes_effects: clip.takes_filters(),
            keyed: times
                .iter()
                .any(|&k| (k - time).abs() <= Keyframes::SNAP_US),
            easing: i32::from(here == Some(Easing::Linear)),
            can_key,
            keyframes: keep(
                &self.inspector.lists.keyframes,
                times
                    .iter()
                    .map(|&k| KeyframeMarkView {
                        at: k as f32 / clip.duration_us.max(1) as f32,
                        current: at_playhead(k),
                    })
                    .collect(),
            ),
            playhead: offset as f32 / clip.duration_us.max(1) as f32,
            has_previous_keyframe: keyframe_from(&times, offset, false).is_some(),
            has_next_keyframe: keyframe_from(&times, offset, true).is_some(),
            flipped: transform.flip_horizontal,
            fitted: transform.fit == Fit::Fit,
            cropping: self.inspector.cropping,
            cells,
            cell,
        }
    }

    /// The transform fields while the handles are dragged, without a full refresh.
    pub(super) fn refresh_transform_fields(&self, ui: &Rc<Ui>, transform: &Transform) {
        let state = ui.window.global::<InspectorState>();
        let frame = self.project().format.output_size();
        let [x, y, scale, rotation] = transform_fields(transform, frame);
        let mut view = state.get_clip();
        view.x = x.into();
        view.y = y.into();
        view.scale = scale.into();
        view.rotation = rotation.into();
        state.set_clip(view);
    }

    /// The selected clip's transform at the playhead.
    fn transform_now(&self) -> Option<(String, Transform)> {
        let (_, clip) = self.selected_clip()?;
        Some((clip.id.clone(), clip.transform_at(self.clip_time(&clip))))
    }

    /// A transform field typed: each clip a change goes to takes that field (#261), the others
    /// staying its own; a typo, or the value it has, puts the field back.
    pub(super) fn transform_edited(&mut self, ui: &Rc<Ui>, field: TransformField, text: &str) {
        let frame = self.project().format.output_size();
        let playhead = self.playhead();
        let changed = self.edit_each(ui, |_, clip| {
            transform_command(playhead, clip, |t| with_field(t, field, text, frame))
        });
        if !changed {
            self.refresh_inspector(ui);
        }
    }

    /// Flip: the clip shown flips, and every other clip a change goes to ends up flipped the
    /// same way.
    pub(super) fn flip(&mut self, ui: &Rc<Ui>) {
        let Some((_, t)) = self.transform_now() else {
            return;
        };
        let flip_horizontal = !t.flip_horizontal;
        let playhead = self.playhead();
        self.edit_each(ui, |_, clip| {
            transform_command(playhead, clip, |t| {
                Some(Transform {
                    flip_horizontal,
                    ..t
                })
            })
        });
    }

    /// Fit or Fill swapped on the clip shown, and the same on every other clip a change goes
    /// to.
    pub(super) fn fit_to_frame(&mut self, ui: &Rc<Ui>) {
        let Some((_, t)) = self.transform_now() else {
            return;
        };
        let fit = fit_swapped(t).fit;
        let playhead = self.playhead();
        self.edit_each(ui, |_, clip| {
            transform_command(playhead, clip, |t| Some(with_fit(t, fit)))
        });
    }

    /// Reset (mobile Layers board): the transform as a new clip has it.
    pub(super) fn reset_transform(&mut self, ui: &Rc<Ui>) {
        let playhead = self.playhead();
        self.edit_each(ui, |_, clip| {
            transform_command(playhead, clip, |_| Some(Transform::default()))
        });
    }

    /// Crop: the preview's corners crop the picture until it is pressed again.
    pub(super) fn crop_toggled(&mut self, ui: &Rc<Ui>) {
        if self.selected().is_none() {
            return;
        }
        self.inspector.cropping = !self.inspector.cropping;
        if self.inspector.cropping
            && let Some((_, clip)) = self.selected_clip()
        {
            // The handles need the clip on screen and still.
            self.player.pause();
            if !clip.contains(self.playhead()) {
                self.seek(clip.start_us);
            }
        }
        self.refresh_inspector(ui);
    }

    /// The clip menu's Crop (#7): cropping starts, or goes on.
    pub(in crate::editor) fn start_cropping(&mut self, ui: &Rc<Ui>) {
        if !self.inspector.cropping {
            self.crop_toggled(ui);
        }
    }

    /// A mosaic cell picked: -1 the whole frame. One undo step; a clip on a locked layer
    /// stays where it is, and the editor says why.
    pub(super) fn cell_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let layout = self.project().format.layout;
        if let Some(command) = cell_command(layout, &clip, index) {
            self.edit(ui, command);
        }
    }

    // Opacity and blend (#20).

    pub(super) fn opacity_moved(&mut self, ui: &Rc<Ui>, opacity: f32) {
        let ids: Vec<String> = self.inspector_targets().into_iter().map(|c| c.id).collect();
        if ids.is_empty() {
            return;
        }
        self.set_live(|live| {
            for id in &ids {
                live.set_opacity(id, opacity);
            }
        });
        let state = ui.window.global::<InspectorState>();
        let mut view = state.get_clip();
        view.opacity = opacity;
        view.opacity_text = format::percent(opacity).into();
        state.set_clip(view);
    }

    /// Opacity let go or typed: every clip a change goes to takes it, each keeping its blend.
    pub(super) fn commit_opacity(&mut self, ui: &Rc<Ui>, opacity: f32) {
        let opacity = opacity.clamp(0.0, 1.0);
        let playhead = self.playhead();
        self.edit_each(ui, |_, clip| {
            blend_command(playhead, clip, None, Some(opacity))
        });
    }

    /// A blend mode picked: every clip a change goes to takes it, each keeping its opacity.
    pub(super) fn blend_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(&blend) = usize::try_from(index)
            .ok()
            .and_then(|i| BlendMode::ALL.get(i))
        else {
            return;
        };
        let playhead = self.playhead();
        self.edit_each(ui, |_, clip| {
            blend_command(playhead, clip, Some(blend), None)
        });
    }

    // Keyframes (#21).

    /// Adds a keyframe of the transform and opacity at the playhead, or deletes the one there.
    pub(super) fn toggle_keyframe(&mut self, ui: &Rc<Ui>) {
        let Some(id) = self.selected() else { return };
        self.player.pause();
        let at = self.playhead();
        self.edit(ui, ToggleKeyframe::new(id, at, KeyframeTarget::Transform));
    }

    pub(super) fn jump_to_keyframe(&mut self, ui: &Rc<Ui>, forward: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let offset = self.playhead() - clip.start_us;
        if let Some(k) = keyframe_from(&keyframes(&clip), offset, forward) {
            self.player.pause();
            self.seek(clip.start_us + k);
            self.refresh_inspector(ui);
        }
    }

    pub(super) fn keyframe_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        if let Some(k) = usize::try_from(index)
            .ok()
            .and_then(|i| keyframes(&clip).get(i).copied())
        {
            self.player.pause();
            self.seek(clip.start_us + k);
            self.refresh_inspector(ui);
        }
    }

    /// A marker dragged to `at` (0..1 of the clip).
    pub(super) fn keyframe_moved(&mut self, ui: &Rc<Ui>, index: i32, at: f32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let Some(from) = usize::try_from(index)
            .ok()
            .and_then(|i| keyframes(&clip).get(i).copied())
        else {
            return;
        };
        let to = (at.clamp(0.0, 1.0) as f64 * clip.duration_us as f64).round() as i64;
        if to != from {
            self.edit(ui, MoveKeyframe::new(clip.id.clone(), from, to));
        } else {
            self.refresh_inspector(ui);
        }
    }

    /// How the move from the keyframe at the playhead goes on: 0 ease in-out, 1 linear.
    pub(super) fn easing_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let easing = if index == 1 {
            Easing::Linear
        } else {
            Easing::EaseInOut
        };
        let time = self.clip_time(&clip);
        self.edit(ui, SetKeyframeEasing::new(clip.id.clone(), time, easing));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{EditCommand, Keyframe, Size};
    use std::sync::Arc;

    const HD: Size = Size {
        width: 1920,
        height: 1080,
    };

    #[test]
    fn typed_fields_set_the_transform() {
        let t = Transform::default();
        let x = with_field(t, TransformField::X, "192", HD).unwrap();
        assert!((x.x - 0.1).abs() < 1e-6);
        let y = with_field(t, TransformField::Y, "-54 px", HD).unwrap();
        assert!((y.y + 0.05).abs() < 1e-6);
        assert_eq!(
            with_field(t, TransformField::Scale, "50", HD)
                .unwrap()
                .scale,
            0.5
        );
        assert_eq!(
            with_field(t, TransformField::Scale, "0", HD).unwrap().scale,
            0.01
        );
        assert_eq!(
            with_field(t, TransformField::Scale, "5000", HD)
                .unwrap()
                .scale,
            20.0
        );
        assert_eq!(
            with_field(t, TransformField::Rotation, "270°", HD)
                .unwrap()
                .rotation,
            -90.0
        );
        assert_eq!(with_field(t, TransformField::X, "left", HD), None);
        assert_eq!(
            transform_fields(&x, HD),
            ["192".to_string(), "0".into(), "100".into(), "0".into()]
        );
    }

    #[test]
    fn fit_and_fill_swap_and_recentre() {
        let moved = Transform {
            x: 0.2,
            scale: 0.4,
            rotation: 10.0,
            ..Transform::default()
        };
        let fitted = fit_swapped(moved);
        assert_eq!(fitted.fit, Fit::Fit);
        assert_eq!((fitted.x, fitted.y, fitted.scale), (0.0, 0.0, 1.0));
        assert_eq!(fitted.rotation, 10.0);
        assert_eq!(fit_swapped(fitted).fit, Fit::Fill);
    }

    /// A mosaic in `layout` with a photo in its third cell, on L1.
    fn mosaic(layout: Layout) -> Project {
        let mut project = Project::new("p", "Mosaic");
        project.format.layout = layout;
        let mut photo = Clip::new("c", clipra_model::ClipType::Photo, 0, 2_000_000);
        photo.cell = Some(2);
        let mut layer = clipra_model::Layer::new("L1");
        layer.clips.push(Arc::new(photo));
        project.layers = vec![layer];
        project
    }

    #[test]
    fn the_cell_picker_shows_in_a_mosaic_with_the_clips_cell_marked() {
        // A Single project has no picker, whatever cell a clip kept from another layout.
        assert_eq!(cell_choice(Layout::Single, None), (0, -1));
        assert_eq!(cell_choice(Layout::Single, Some(2)), (0, -1));
        // Whole frame, then one choice per cell.
        assert_eq!(cell_choice(Layout::Split2, None), (2, -1));
        assert_eq!(cell_choice(Layout::Split3, Some(0)), (3, 0));
        assert_eq!(cell_choice(Layout::Grid2x2, Some(2)), (4, 2));
        assert_eq!(cell_choice(Layout::Grid3x3, Some(8)), (9, 8));
        // A cell kept from a 3×3 layout is marked where it shows, as `Cells::rect` folds it;
        // a negative one too (Kotlin's `mod`), not as the whole frame.
        assert_eq!(cell_choice(Layout::Split2, Some(5)), (2, 1));
        assert_eq!(cell_choice(Layout::Grid2x2, Some(-1)), (4, 3));
    }

    #[test]
    fn a_picked_cell_is_one_undo_step() {
        let project = mosaic(Layout::Grid2x2);
        let clip = project.find_clip("c").unwrap().1.clone();
        let mut history = clipra_model::EditHistory::new(project.clone());
        // Cell 4 is index 3.
        let command = cell_command(Layout::Grid2x2, &clip, 3).unwrap();
        assert_eq!(command, SetCell::new("c", Some(3)));
        let moved = history.apply(command).unwrap();
        assert_eq!(moved.find_clip("c").unwrap().1.cell, Some(3));
        assert_eq!(*history.undo(), project);
        assert!(!history.can_undo());
        // Whole frame takes it out of the cells.
        let command = cell_command(Layout::Grid2x2, &clip, -1).unwrap();
        assert_eq!(command, SetCell::new("c", None));
        let whole = command.apply(&project).unwrap();
        assert_eq!(whole.find_clip("c").unwrap().1.cell, None);
    }

    #[test]
    fn a_pick_that_changes_nothing_is_no_edit() {
        let project = mosaic(Layout::Grid2x2);
        let clip = project.find_clip("c").unwrap().1.clone();
        // The marked choice, and choices the layout doesn't have.
        assert_eq!(cell_command(Layout::Grid2x2, &clip, 2), None);
        assert_eq!(cell_command(Layout::Grid2x2, &clip, 4), None);
        assert_eq!(cell_command(Layout::Grid2x2, &clip, -2), None);
        assert_eq!(cell_command(Layout::Single, &clip, 0), None);
        // A clip whose cell folds into the marked one keeps its own number.
        let folded = Clip {
            cell: Some(6),
            ..clip.clone()
        };
        assert_eq!(cell_command(Layout::Split2, &folded, 0), None);
        assert_eq!(
            cell_command(Layout::Split2, &folded, 1),
            Some(SetCell::new("c", Some(1)))
        );
        let whole = Clip { cell: None, ..clip };
        assert_eq!(cell_command(Layout::Grid2x2, &whole, -1), None);
    }

    #[test]
    fn a_clip_on_a_locked_layer_keeps_its_cell() {
        let project = mosaic(Layout::Grid2x2);
        let locked = clipra_model::SetLayerLocked::new(project.layers[0].id.clone(), true)
            .apply(&project)
            .unwrap();
        let clip = locked.find_clip("c").unwrap().1.clone();
        let refused = cell_command(Layout::Grid2x2, &clip, 0)
            .unwrap()
            .apply(&locked)
            .unwrap_err();
        // What the editor says (`message_of`): the layer is locked.
        assert_eq!(refused.reason, clipra_model::Reason::LayerLocked);
    }

    #[test]
    fn jumps_go_to_the_nearest_keyframe_past_the_playhead() {
        let times = [0, 1_000_000, 2_000_000];
        assert_eq!(keyframe_from(&times, 1_000_000, true), Some(2_000_000));
        assert_eq!(keyframe_from(&times, 1_000_000, false), Some(0));
        // On a keyframe, within a frame of it, it is the one left.
        assert_eq!(keyframe_from(&times, 1_010_000, false), Some(0));
        assert_eq!(keyframe_from(&times, 1_500_000, false), Some(1_000_000));
        assert_eq!(keyframe_from(&times, 2_000_000, true), None);
        assert_eq!(keyframe_from(&times, 0, false), None);
        assert_eq!(keyframe_from(&[], 0, true), None);
    }

    #[test]
    fn markers_stay_on_the_clip() {
        let mut clip = Clip::new("c", clipra_model::ClipType::Video, 0, 2_000_000);
        clip.transform.keyframes = vec![
            Keyframe::new(-500_000, Transform::default()),
            Keyframe::new(500_000, Transform::default()),
        ];
        clip.opacity.keyframes = vec![
            Keyframe::new(500_000, 1.0),
            Keyframe::new(1_500_000, 0.5),
            Keyframe::new(2_500_000, 0.0),
        ];
        assert_eq!(keyframes(&clip), [500_000, 1_500_000]);
    }

    #[test]
    fn the_keyframe_button_keys_transform_and_opacity_at_the_playhead() {
        // What the button issues (mobile `toggleKeyframe`), on a clip at 1 s.
        let mut project = Project::new("p", "P");
        let mut layer = clipra_model::Layer::new("L1");
        layer.clips.push(Arc::new(Clip::new(
            "c",
            clipra_model::ClipType::Photo,
            1_000_000,
            2_000_000,
        )));
        project.layers.push(layer);
        let keyed = ToggleKeyframe::new("c", 1_500_000, KeyframeTarget::Transform)
            .apply(&project)
            .unwrap();
        let clip = keyed.find_clip("c").unwrap().1;
        assert_eq!(clip.keyframe_times(), [500_000]);
        assert!(clip.opacity.keyframe_at(500_000).is_some());
        // Pressed again there, it goes.
        let unkeyed = ToggleKeyframe::new("c", 1_500_000, KeyframeTarget::Transform)
            .apply(&keyed)
            .unwrap();
        assert!(
            unkeyed
                .find_clip("c")
                .unwrap()
                .1
                .keyframe_times()
                .is_empty()
        );
    }
}
