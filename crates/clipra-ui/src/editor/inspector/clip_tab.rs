//! The Clip tab (mobile tablet `ClipTab`, and the Layers board's keyframe row and Reset):
//! transform, keyframes, opacity, blend, crop, flip, fit, and the clip's effects.

use std::rc::Rc;

use clipra_model::{
    BlendMode, Clip, Easing, Fit, KeyframeTarget, Keyframes, Layout, MoveKeyframe, Project,
    SetBlend, SetCell, SetKeyframeEasing, ToggleKeyframe, Transform,
};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{EditorVm, blend_name, effect_name, format, normalize_degrees, strings};
use crate::app::Ui;
use crate::tr::{tr, trf};
use crate::{
    CellChoiceView, ClipInspectorView, InspectorSlider, InspectorState, KeyframeMarkView,
    TransformField,
};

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

/// Fit or Fill swapped, the clip back in the middle at its full size (mobile).
pub(super) fn fit_swapped(t: Transform) -> Transform {
    Transform {
        fit: if t.fit == Fit::Fit {
            Fit::Fill
        } else {
            Fit::Fit
        },
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        ..t
    }
}

/// The mosaic cell picker's choices (#17, mobile `CellPicker`): Whole frame, then one per cell
/// of `layout`, the clip's own `cell` marked. Empty in a Single layout, where the row is hidden.
fn cell_choices(layout: Layout, cell: Option<i32>) -> Vec<CellChoiceView> {
    if layout == Layout::Single {
        return Vec::new();
    }
    let whole_frame = tr("Whole frame");
    let mut choices = vec![CellChoiceView {
        label: whole_frame.clone().into(),
        accessible_name: whole_frame.into(),
        selected: cell.is_none(),
    }];
    choices.extend((0..layout.cells()).map(|i| CellChoiceView {
        label: (i + 1).to_string().into(),
        accessible_name: trf("Cell {}", &[&(i + 1)]).into(),
        selected: cell == Some(i),
    }));
    choices
}

/// The cell a pick of `cell_choices` at `index` puts the clip in (`None`: Whole frame, index 0).
fn cell_for_choice(index: i32) -> Option<i32> {
    (index > 0).then(|| index - 1)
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
            effects: strings(
                clip.effects
                    .iter()
                    .filter(|e| e.enabled)
                    .map(|e| effect_name(&e.r#type)),
            ),
            takes_effects: clip.takes_filters(),
            keyed: times
                .iter()
                .any(|&k| (k - time).abs() <= Keyframes::SNAP_US),
            easing: i32::from(here == Some(Easing::Linear)),
            can_key,
            keyframes: ModelRc::new(VecModel::from(
                times
                    .iter()
                    .map(|&k| KeyframeMarkView {
                        at: k as f32 / clip.duration_us.max(1) as f32,
                        current: at_playhead(k),
                    })
                    .collect::<Vec<_>>(),
            )),
            playhead: offset as f32 / clip.duration_us.max(1) as f32,
            has_previous_keyframe: keyframe_from(&times, offset, false).is_some(),
            has_next_keyframe: keyframe_from(&times, offset, true).is_some(),
            flipped: transform.flip_horizontal,
            fitted: transform.fit == Fit::Fit,
            cropping: self.inspector.cropping,
            shows_cells: project.format.layout != Layout::Single,
            cells: ModelRc::new(VecModel::from(cell_choices(
                project.format.layout,
                clip.cell,
            ))),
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

    pub(super) fn transform_edited(&mut self, ui: &Rc<Ui>, field: TransformField, text: &str) {
        let Some((id, t)) = self.transform_now() else {
            return;
        };
        let frame = self.project().format.output_size();
        match with_field(t, field, text, frame) {
            Some(changed) if changed != t => self.set_transform_of(ui, &id, changed),
            _ => self.refresh_inspector(ui),
        }
    }

    pub(super) fn flip(&mut self, ui: &Rc<Ui>) {
        if let Some((id, t)) = self.transform_now() {
            let flipped = Transform {
                flip_horizontal: !t.flip_horizontal,
                ..t
            };
            self.set_transform_of(ui, &id, flipped);
        }
    }

    pub(super) fn fit_to_frame(&mut self, ui: &Rc<Ui>) {
        if let Some((id, t)) = self.transform_now() {
            self.set_transform_of(ui, &id, fit_swapped(t));
        }
    }

    /// Reset (mobile Layers board): the transform as a new clip has it.
    pub(super) fn reset_transform(&mut self, ui: &Rc<Ui>) {
        if let Some((id, t)) = self.transform_now()
            && t != Transform::default()
        {
            self.set_transform_of(ui, &id, Transform::default());
        }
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

    // Mosaic cell (#17).

    /// A pick of the cell row: puts the clip in that cell, or back over the whole frame, as one
    /// undo step; a locked layer says why in a toast (`EditorVm::edit`).
    pub(super) fn cell_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let cell = cell_for_choice(index);
        if cell != clip.cell {
            self.edit(ui, SetCell::new(clip.id.clone(), cell));
        }
    }

    // Opacity and blend (#20).

    pub(super) fn opacity_moved(&mut self, ui: &Rc<Ui>, opacity: f32) {
        let Some(id) = self.selected() else { return };
        self.set_live(|live| live.set_opacity(&id, opacity));
        let state = ui.window.global::<InspectorState>();
        let mut view = state.get_clip();
        view.opacity = opacity;
        view.opacity_text = format::percent(opacity).into();
        state.set_clip(view);
    }

    pub(super) fn commit_opacity(&mut self, ui: &Rc<Ui>, opacity: f32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity != clip.opacity_at(self.clip_time(&clip)) {
            self.set_blend_of(ui, &clip, clip.blend, opacity);
        }
    }

    pub(super) fn blend_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let Some(&blend) = usize::try_from(index)
            .ok()
            .and_then(|i| BlendMode::ALL.get(i))
        else {
            return;
        };
        if blend != clip.blend {
            let opacity = clip.opacity_at(self.clip_time(&clip));
            self.set_blend_of(ui, &clip, blend, opacity);
        }
    }

    /// At the playhead: an animated clip gets the opacity in its keyframe there (mobile
    /// `setBlend`).
    fn set_blend_of(&mut self, ui: &Rc<Ui>, clip: &Clip, blend: BlendMode, opacity: f32) {
        let at = self.playhead().clamp(clip.start_us, clip.end_us());
        self.edit(ui, SetBlend::new(clip.id.clone(), blend, opacity).at(at));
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
        layer.clips.push(Clip::new(
            "c",
            clipra_model::ClipType::Photo,
            1_000_000,
            2_000_000,
        ));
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

    #[test]
    fn the_cell_row_is_hidden_outside_a_mosaic() {
        assert!(cell_choices(Layout::Single, None).is_empty());
        assert!(cell_choices(Layout::Single, Some(2)).is_empty());
    }

    #[test]
    fn the_cell_choices_are_whole_frame_then_one_per_cell() {
        let choices = cell_choices(Layout::Grid2x2, Some(1));
        // Whole frame, then cells 1 to 4.
        assert_eq!(
            choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["Whole frame", "1", "2", "3", "4"]
        );
        // Named "Cell 2", not just "2", for the screen reader.
        assert_eq!(choices[2].accessible_name, "Cell 2");
        // The clip's own cell is marked, and only it.
        assert_eq!(
            choices.iter().map(|c| c.selected).collect::<Vec<_>>(),
            [false, false, true, false, false]
        );
    }

    #[test]
    fn no_cell_marks_whole_frame() {
        let choices = cell_choices(Layout::Split2, None);
        assert_eq!(
            choices.iter().map(|c| c.selected).collect::<Vec<_>>(),
            [true, false, false]
        );
    }

    #[test]
    fn a_pick_maps_to_a_cell_or_back_to_the_whole_frame() {
        assert_eq!(cell_for_choice(0), None);
        assert_eq!(cell_for_choice(1), Some(0));
        assert_eq!(cell_for_choice(4), Some(3));
    }

    #[test]
    fn a_pick_goes_through_set_cell() {
        let mut project = Project::new("p", "Mosaic");
        project.format.layout = Layout::Split2;
        let mut layer = clipra_model::Layer::new("L1");
        layer
            .clips
            .push(Clip::new("a", clipra_model::ClipType::Video, 0, 1_000_000));
        project.layers.push(layer);

        // The chip for cell 2 (index 2: Whole frame is 0, cell 1 is 1).
        let in_cell = SetCell::new("a", cell_for_choice(2))
            .apply(&project)
            .unwrap();
        assert_eq!(in_cell.find_clip("a").unwrap().1.cell, Some(1));

        // Whole frame (index 0) takes it back out.
        let whole_frame = SetCell::new("a", cell_for_choice(0))
            .apply(&in_cell)
            .unwrap();
        assert_eq!(whole_frame.find_clip("a").unwrap().1.cell, None);
    }
}
