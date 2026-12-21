//! The Color tab (mobile tablet `ColorTab` and the Color board's Auto, HSL, LUT import and
//! before and after split; spec section 9): the six main sliders (-100 to +100) shown live,
//! Auto, Reset, HSL for one of the eight hue ranges at a time, the LUT with imported `.cube`
//! files and its strength, paste to the other clips, and the before and after split on the
//! preview (#15), which is a live edit only and never reaches the project or the export.

use std::rc::Rc;

use clipra_engine::cache;
use clipra_engine::jobs::Priority;
use clipra_engine::render::live_edits::LiveColor;
use clipra_engine::render::project_render::MediaResolver;
use clipra_engine::resolver::{DesktopResolver, import_lut};
use clipra_model::color_math::{AutoColor, ColorMath, ColorStats};
use clipra_model::cube_lut::{CubeLut, Luts};
use clipra_model::{Clip, ColorGrade, HueRange, PasteColor, Project, SetColor};
use clipra_platform::{FileKind, pick_files};
use slint::{ComponentHandle, VecModel};

use super::{EditorVm, command, format, imported_luts, overlay, shown_tab, tabs_for};
use crate::app::{Ui, post};
use crate::editor::with_editor;
use crate::lists::keep;
use crate::tr::{tr, tr_n, trf};
use crate::{
    ChoiceView, ColorTabView, CutoutState, EditorMessage, EditorState, EditorTool, HueRangeView,
    InspectorSlider, InspectorState, InspectorTab, LibraryInspector, LibraryState, MaskState,
    StabilizeState,
};

/// Auto looks at the frame this small (mobile `AUTO_SIDE`).
const AUTO_SIDE: u32 = 256;

/// The HSL swatches show each range's centre hue this saturated and light (mobile).
const SWATCH_SATURATION: f32 = 0.75;
const SWATCH_LIGHTNESS: f32 = 0.55;

/// The hue range HSL changes when the editor opens (mobile `initialRange`).
pub(super) const FIRST_HUE_RANGE: HueRange = HueRange::Oranges;

fn hue_name(range: HueRange) -> String {
    match range {
        HueRange::Reds => tr("Reds"),
        HueRange::Oranges => tr("Oranges"),
        HueRange::Yellows => tr("Yellows"),
        HueRange::Greens => tr("Greens"),
        HueRange::Aquas => tr("Aquas"),
        HueRange::Blues => tr("Blues"),
        HueRange::Purples => tr("Purples"),
        HueRange::Magentas => tr("Magentas"),
    }
}

/// The swatch of `range`: its centre hue.
fn swatch(range: HueRange) -> slint::Color {
    let [r, g, b] = ColorMath::hsl_to_rgb(range.degrees(), SWATCH_SATURATION, SWATCH_LIGHTNESS)
        .map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    slint::Color::from_rgb_u8(r, g, b)
}

fn lut_label(name: &str) -> String {
    match name {
        "teal_orange" => tr("Teal and orange"),
        "warm_film" => tr("Warm film"),
        "cool_night" => tr("Cool night"),
        "silver_mono" => tr("Silver mono"),
        _ => tr("Faded"),
    }
}

/// `grade` with the slider's value: grades in whole steps, the HSL sliders in `range`'s shift,
/// the LUT's strength 0 to 1. A range shifted back to nothing leaves the grade.
pub(super) fn with_slider(
    grade: &ColorGrade,
    range: HueRange,
    slider: InspectorSlider,
    value: f32,
) -> ColorGrade {
    let step = value.clamp(-100.0, 100.0).round();
    let mut grade = grade.clone();
    let mut shift = grade.hsl.get(&range).copied().unwrap_or_default();
    match slider {
        InspectorSlider::Exposure => grade.exposure = step,
        InspectorSlider::Contrast => grade.contrast = step,
        InspectorSlider::Saturation => grade.saturation = step,
        InspectorSlider::Temperature => grade.temperature = step,
        InspectorSlider::Tint => grade.tint = step,
        InspectorSlider::Vignette => grade.vignette = step,
        InspectorSlider::HslHue => shift.hue = step,
        InspectorSlider::HslSaturation => shift.saturation = step,
        InspectorSlider::HslLuminance => shift.luminance = step,
        InspectorSlider::LutStrength => grade.lut_strength = value.clamp(0.0, 1.0),
        _ => return grade,
    }
    if matches!(
        slider,
        InspectorSlider::HslHue | InspectorSlider::HslSaturation | InspectorSlider::HslLuminance
    ) {
        if shift.is_neutral() {
            grade.hsl.remove(&range);
        } else {
            grade.hsl.insert(range, shift);
        }
    }
    grade
}

/// The HSL part of the tab for `grade` with `picked` chosen (mobile `HslTab`): the eight ranges,
/// written into `hues`, the hint and the picked range's shift.
pub(super) fn with_hsl(
    view: ColorTabView,
    hues: &Rc<VecModel<HueRangeView>>,
    grade: &ColorGrade,
    picked: HueRange,
) -> ColorTabView {
    let rows: Vec<HueRangeView> = HueRange::ALL
        .iter()
        .map(|&range| HueRangeView {
            name: hue_name(range).into(),
            swatch: swatch(range),
            selected: range == picked,
        })
        .collect();
    let shift = grade.hsl.get(&picked).copied().unwrap_or_default();
    let text = |v: f32| format::signed(v.round() as i32).into();
    ColorTabView {
        hues: keep(hues, rows),
        hsl_hint: trf(
            "Adjusting {} only, for example skin tones or sky",
            &[&hue_name(picked).to_lowercase()],
        )
        .into(),
        hsl_hue: shift.hue,
        hsl_hue_text: text(shift.hue),
        hsl_saturation: shift.saturation,
        hsl_saturation_text: text(shift.saturation),
        hsl_luminance: shift.luminance,
        hsl_luminance_text: text(shift.luminance),
        ..view
    }
}

/// Auto's grade over `current` (mobile `autoColor`): exposure, contrast, saturation and the
/// casts from the frame; the LUT and the rest stay.
pub(super) fn with_auto(current: &ColorGrade, stats: &ColorStats) -> ColorGrade {
    let auto = AutoColor::grade(stats);
    ColorGrade {
        exposure: auto.exposure,
        contrast: auto.contrast,
        saturation: auto.saturation,
        temperature: auto.temperature,
        tint: auto.tint,
        ..current.clone()
    }
}

/// The [`SetColor`] giving `clip` `grade`, or none when it has it already (a clip without a
/// grade has the neutral one).
fn grade_command(clip: &Clip, grade: ColorGrade) -> Option<Box<dyn clipra_model::EditCommand>> {
    (grade != clip.color.clone().unwrap_or_default())
        .then(|| command(SetColor::new(clip.id.clone(), Some(grade))))
        .flatten()
}

/// The LUT ids the tab offers after None: the built-in looks, then the imported files.
fn lut_ids(imported: &[(String, String)]) -> Vec<String> {
    Luts::BUILT_IN_NAMES
        .iter()
        .map(|n| Luts::built_in_id(n))
        .chain(imported.iter().map(|(id, _)| id.clone()))
        .collect()
}

/// What decides whether the before and after split stays on ([`split_stays`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SplitScene<'a> {
    /// The selected clip, if any: its id, whether it has handles on the preview, and the tab the
    /// inspector shows of it.
    pub clip: Option<(&'a str, bool, InspectorTab)>,
    /// What takes the inspector's place (`ui/editor.slint`, where the row of panes shows the
    /// Inspector): Stabilize, the Captions tool, the Mask or Cutout panel, a library's
    /// inspector (text, effect stack, transition).
    pub stabilizing: bool,
    pub captions: bool,
    pub mask: bool,
    pub cutout: bool,
    pub library_inspector: bool,
}

/// Whether the before and after split of `clip_id` stays on: that clip, one with handles, is
/// selected and its Color tab is on screen. Another tab, another clip, no clip (a removed one
/// is no longer selected) or a panel in the inspector's place ends it, and turned on again it
/// starts at the middle. Edits, undo and playing keep it.
pub(super) fn split_stays(clip_id: &str, scene: &SplitScene) -> bool {
    scene.clip == Some((clip_id, true, InspectorTab::Color))
        && !(scene.stabilizing
            || scene.captions
            || scene.mask
            || scene.cutout
            || scene.library_inspector)
}

impl EditorVm {
    /// The grade the tab shows: the one a slider is changing, else the clip's.
    fn shown_grade(&self, clip: &Clip) -> ColorGrade {
        let grade = clip.color.clone().unwrap_or_default();
        match self.inspector.slider {
            Some((slider, value)) => with_slider(&grade, self.inspector.hue_range, slider, value),
            None => grade,
        }
    }

    pub(super) fn color_view(&self, project: &Project, clip: &Clip) -> ColorTabView {
        let grade = self.shown_grade(clip);
        let mut luts = vec![ChoiceView {
            label: tr("None").into(),
            selected: grade.lut.is_none(),
        }];
        luts.extend(
            Luts::BUILT_IN_NAMES
                .iter()
                .map(|n| (Luts::built_in_id(n), lut_label(n)))
                .chain(self.inspector.luts.iter().cloned())
                .map(|(id, label)| ChoiceView {
                    label: label.into(),
                    selected: grade.lut.as_deref() == Some(id.as_str()),
                }),
        );
        let others = PasteColor::targets(project, &clip.id);
        let value = |v: f32| (v, format::signed(v.round() as i32).into());
        let (exposure, exposure_text) = value(grade.exposure);
        let (contrast, contrast_text) = value(grade.contrast);
        let (saturation, saturation_text) = value(grade.saturation);
        let (temperature, temperature_text) = value(grade.temperature);
        let (tint, tint_text) = value(grade.tint);
        let (vignette, vignette_text) = value(grade.vignette);
        let view = ColorTabView {
            exposure,
            exposure_text,
            contrast,
            contrast_text,
            saturation,
            saturation_text,
            temperature,
            temperature_text,
            tint,
            tint_text,
            vignette,
            vignette_text,
            luts: keep(&self.inspector.lists.luts, luts),
            has_lut: grade.lut.is_some(),
            lut_strength: grade.lut_strength,
            lut_strength_text: format::percent(grade.lut_strength).into(),
            paste: if others > 0 && clip.color.is_some() {
                tr_n(
                    "Paste grade to {n} clip",
                    "Paste grade to {n} clips",
                    others as i64,
                )
                .into()
            } else {
                Default::default()
            },
            busy: self.inspector.auto_busy,
            can_split: overlay::has_handles(clip),
            split: self.split_of(&clip.id).is_some(),
            ..Default::default()
        };
        with_hsl(
            view,
            &self.inspector.lists.hues,
            &grade,
            self.inspector.hue_range,
        )
    }

    // The before and after split.

    /// Where the split of `clip_id` is, while it is on.
    pub(super) fn split_of(&self, clip_id: &str) -> Option<f32> {
        self.inspector
            .split
            .as_ref()
            .filter(|(id, _)| id == clip_id)
            .map(|(_, at)| *at)
    }

    /// The Before and after switch: on, the selected clip splits at the middle of its picture.
    /// Never an edit.
    pub(super) fn split_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        self.inspector.split = None;
        self.inspector.dividing = false;
        if on
            && let Some((_, clip)) = self.selected_clip()
            && overlay::has_handles(&clip)
        {
            let t = self.playhead().clamp(clip.start_us, clip.end_us());
            let start = overlay::split_start(&clip.transform_at(t - clip.start_us));
            self.inspector.split = Some((clip.id, start));
        }
        self.show_live();
        self.refresh_inspector(ui);
    }

    /// The divider goes to `at` (0..1 across the source). Never an edit.
    pub(super) fn move_split(&mut self, ui: &Rc<Ui>, at: f32) {
        let Some((_, split)) = self.inspector.split.as_mut() else {
            return;
        };
        if *split == at {
            return;
        }
        *split = at;
        self.show_live();
        self.refresh_overlay(ui);
    }

    /// Ends the split unless [`split_stays`]; whether it ended.
    pub(super) fn keep_split_in_place(&mut self, ui: &Rc<Ui>) -> bool {
        let Some((clip_id, _)) = &self.inspector.split else {
            return false;
        };
        let project = self.project();
        let selected = self.selected_clip().map(|(_, clip)| clip);
        let tool = ui.window.global::<EditorState>().get_tool();
        let scene = SplitScene {
            clip: selected.as_ref().map(|clip| {
                (
                    clip.id.as_str(),
                    overlay::has_handles(clip),
                    shown_tab(&tabs_for(&project, clip), self.inspector.chosen),
                )
            }),
            stabilizing: ui.window.global::<StabilizeState>().get_shown(),
            captions: tool == EditorTool::Captions,
            mask: ui.window.global::<MaskState>().get_open(),
            cutout: ui.window.global::<CutoutState>().get_open(),
            library_inspector: ui.window.global::<LibraryState>().get_inspector()
                != LibraryInspector::None,
        };
        if split_stays(clip_id, &scene) {
            return false;
        }
        self.inspector.split = None;
        self.inspector.dividing = false;
        self.show_live();
        true
    }

    /// A grade slider moved (`inspector.slider`): the preview shows the grade of every clip a
    /// change goes to (#261), each with the slider's value over its own, the tab the value.
    pub(super) fn grade_moved(&mut self, ui: &Rc<Ui>) {
        let targets = self.inspector_targets();
        let Some(shown) = targets.first().cloned() else {
            return;
        };
        let colors: Vec<(String, LiveColor)> = targets
            .iter()
            .map(|clip| {
                let grade = self.shown_grade(clip);
                let lut = grade.lut.as_deref().and_then(|id| self.resolver.lut(id));
                (clip.id.clone(), LiveColor { grade, lut })
            })
            .collect();
        self.set_live(|live| {
            for (id, color) in colors {
                live.set_color(&id, Some(color));
            }
        });
        ui.window
            .global::<InspectorState>()
            .set_color(self.color_view(&self.project(), &shown));
    }

    /// A grade slider let go or typed: every clip a change goes to takes the value, over its
    /// own grade.
    pub(super) fn commit_grade(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        let range = self.inspector.hue_range;
        self.edit_each(ui, |_, clip| {
            let current = clip.color.clone().unwrap_or_default();
            grade_command(clip, with_slider(&current, range, slider, value))
        });
    }

    /// Commits `grade`; a neutral one takes the grade away.
    fn set_grade(&mut self, ui: &Rc<Ui>, clip_id: &str, grade: ColorGrade) {
        self.edit(ui, SetColor::new(clip_id, Some(grade)));
    }

    /// HSL changes the range at `index` of [`HueRange::ALL`] from now on.
    pub(super) fn hue_range_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        if let Some(&range) = usize::try_from(index)
            .ok()
            .and_then(|i| HueRange::ALL.get(i))
        {
            self.inspector.hue_range = range;
            self.refresh_inspector(ui);
        }
    }

    /// Reset: every clip a change goes to loses its grade.
    pub(super) fn reset_color(&mut self, ui: &Rc<Ui>) {
        self.edit_each(ui, |_, clip| {
            clip.color
                .as_ref()
                .and_then(|_| command(SetColor::new(clip.id.clone(), None)))
        });
    }

    pub(super) fn paste_color(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip()
            && PasteColor::targets(&self.project(), &clip.id) > 0
        {
            self.edit(ui, PasteColor::new(clip.id.clone()));
        }
    }

    /// None (0), a built-in look, or an imported file, at full strength (mobile), for every
    /// clip a change goes to.
    pub(super) fn lut_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let lut = match usize::try_from(index) {
            Ok(0) => None,
            Ok(i) => match lut_ids(&self.inspector.luts).get(i - 1) {
                Some(id) => Some(id.clone()),
                None => return,
            },
            Err(_) => return,
        };
        self.edit_each(ui, |_, clip| {
            let grade = clip.color.clone().unwrap_or_default();
            let picked = match &lut {
                None => ColorGrade { lut: None, ..grade },
                Some(id) => ColorGrade {
                    lut: Some(id.clone()),
                    lut_strength: 1.0,
                    ..grade
                },
            };
            grade_command(clip, picked)
        });
    }

    /// Imports a `.cube` file into the LUT library and grades the clip with it.
    pub(super) fn import_lut(&mut self, _ui: &Rc<Ui>) {
        let Some(clip_id) = self.selected() else {
            return;
        };
        let title = tr("Import a .cube LUT");
        slint::spawn_local(async move {
            let Some(file) = pick_files(FileKind::Lut, &title, crate::labels::file_type, false)
                .await
                .into_iter()
                .next()
            else {
                return;
            };
            with_editor(|e, ui| {
                let dir = ui.ctx.dirs.luts();
                let read = std::fs::read_to_string(&file)
                    .ok()
                    .filter(|text| CubeLut::parse(text).is_ok());
                let id = read.and_then(|_| {
                    import_lut(&dir, &file)
                        .map_err(|err| log::warn!("can't import {}: {err}", file.display()))
                        .ok()
                });
                let Some(id) = id else {
                    e.say(ui, EditorMessage::ImportFailed);
                    return;
                };
                e.inspector.luts = imported_luts(&dir);
                let Some(clip) = e.project().find_clip(&clip_id).map(|(_, c)| c.clone()) else {
                    e.refresh_inspector(ui);
                    return;
                };
                let grade = ColorGrade {
                    lut: Some(id),
                    lut_strength: 1.0,
                    ..clip.color.clone().unwrap_or_default()
                };
                e.set_grade(ui, &clip_id, grade);
            });
        })
        .ok();
    }

    /// Balances the frame at the playhead (mobile `autoColor`): it is decoded on a job thread,
    /// then graded in one step.
    pub(super) fn auto_color(&mut self, ui: &Rc<Ui>) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let project = self.project();
        let Some(path) = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))
            .and_then(DesktopResolver::original)
        else {
            return;
        };
        let offset = (self.playhead() - clip.start_us).clamp(0, (clip.duration_us - 1).max(0));
        let time = clip.media_time_at(offset).unwrap_or(0);
        self.inspector.auto_busy = true;
        self.refresh_inspector(ui);
        let clip_id = clip.id.clone();
        ui.ctx
            .jobs
            .add(format!("auto color {clip_id}"), Priority::Now, move || {
                let stats = cache::still(&path, time, AUTO_SIDE)
                    .map_err(|e| log::warn!("no frame for Auto in {}: {e}", path.display()))
                    .ok()
                    .map(|image| {
                        let pixels: Vec<i32> = image
                            .pixels
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|p| {
                                (0xFF << 24)
                                    | ((p[0] as i32) << 16)
                                    | ((p[1] as i32) << 8)
                                    | p[2] as i32
                            })
                            .collect();
                        ColorStats::of(&pixels)
                    });
                post(move |_| {
                    with_editor(|e, ui| {
                        e.inspector.auto_busy = false;
                        let now = e.project().find_clip(&clip_id).map(|(_, c)| c.clone());
                        match (stats, now) {
                            (Some(stats), Some(clip)) => {
                                let grade =
                                    with_auto(&clip.color.clone().unwrap_or_default(), &stats);
                                e.set_grade(ui, &clip_id, grade);
                            }
                            (None, Some(_)) => e.say(ui, EditorMessage::NotAvailable),
                            _ => {}
                        }
                        e.refresh_inspector(ui);
                    })
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::HslShift;
    use slint::Model;

    const ORANGES: HueRange = HueRange::Oranges;

    #[test]
    fn sliders_set_whole_steps_and_the_lut_strength() {
        let grade = ColorGrade::default();
        let with = |slider, value| with_slider(&grade, ORANGES, slider, value);
        assert_eq!(with(InspectorSlider::Exposure, 10.4).exposure, 10.0);
        assert_eq!(
            with(InspectorSlider::Temperature, -130.0).temperature,
            -100.0
        );
        assert_eq!(with(InspectorSlider::Tint, 10.4).tint, 10.0);
        assert_eq!(with(InspectorSlider::Vignette, -130.0).vignette, -100.0);
        assert_eq!(with(InspectorSlider::LutStrength, 0.42).lut_strength, 0.42);
        assert_eq!(with(InspectorSlider::Volume, 1.0), grade);
    }

    /// The design's grade (mobile `ColorScreenTest`), with the blues shifted too.
    fn design() -> ColorGrade {
        ColorGrade {
            exposure: 10.0,
            hsl: [
                (
                    HueRange::Oranges,
                    HslShift {
                        hue: -8.0,
                        saturation: 12.0,
                        luminance: 5.0,
                    },
                ),
                (
                    HueRange::Blues,
                    HslShift {
                        saturation: -30.0,
                        ..HslShift::default()
                    },
                ),
            ]
            .into(),
            ..ColorGrade::default()
        }
    }

    #[test]
    fn hsl_sliders_shift_the_picked_range_in_whole_steps() {
        let grade = ColorGrade::default();
        let reds = with_slider(&grade, HueRange::Reds, InspectorSlider::HslHue, 10.4);
        assert_eq!(
            reds.hsl,
            [(
                HueRange::Reds,
                HslShift {
                    hue: 10.0,
                    ..HslShift::default()
                }
            )]
            .into()
        );
        let shift = |slider, value| with_slider(&design(), ORANGES, slider, value).hsl[&ORANGES];
        assert_eq!(shift(InspectorSlider::HslHue, 20.0).hue, 20.0);
        assert_eq!(
            shift(InspectorSlider::HslSaturation, 130.0),
            HslShift {
                hue: -8.0,
                saturation: 100.0,
                luminance: 5.0,
            }
        );
        assert_eq!(shift(InspectorSlider::HslLuminance, -4.6).luminance, -5.0);
        // The other ranges and the rest of the grade stay.
        let moved = with_slider(&design(), ORANGES, InspectorSlider::HslHue, 20.0);
        assert_eq!(moved.hsl[&HueRange::Blues], design().hsl[&HueRange::Blues]);
        assert_eq!(moved.exposure, 10.0);
    }

    #[test]
    fn a_range_shifted_back_to_nothing_leaves_the_grade() {
        let blues = |slider, value| with_slider(&design(), HueRange::Blues, slider, value);
        let back = blues(InspectorSlider::HslSaturation, 0.0);
        assert!(!back.hsl.contains_key(&HueRange::Blues));
        assert!(back.hsl.contains_key(&ORANGES));
        // Moved and brought back, the grade is the clip's: no undo step for nothing.
        let grade = ColorGrade::default();
        let there = with_slider(&grade, HueRange::Greens, InspectorSlider::HslHue, 30.0);
        let again = with_slider(&there, HueRange::Greens, InspectorSlider::HslHue, 0.2);
        assert_eq!(again, grade);
    }

    #[test]
    fn hsl_shows_the_picked_range() {
        let view = with_hsl(ColorTabView::default(), &Rc::default(), &design(), ORANGES);
        let names: Vec<String> = view.hues.iter().map(|h| h.name.to_string()).collect();
        assert_eq!(
            names,
            [
                "Reds", "Oranges", "Yellows", "Greens", "Aquas", "Blues", "Purples", "Magentas"
            ]
        );
        let picked: Vec<bool> = view.hues.iter().map(|h| h.selected).collect();
        assert_eq!(
            picked,
            [false, true, false, false, false, false, false, false]
        );
        assert_eq!(
            view.hsl_hint,
            "Adjusting oranges only, for example skin tones or sky"
        );
        assert_eq!((view.hsl_hue, view.hsl_hue_text.as_str()), (-8.0, "-8"));
        assert_eq!(
            (view.hsl_saturation, view.hsl_saturation_text.as_str()),
            (12.0, "+12")
        );
        assert_eq!(
            (view.hsl_luminance, view.hsl_luminance_text.as_str()),
            (5.0, "+5")
        );

        // A range without a shift shows zeros.
        let reds = with_hsl(
            ColorTabView::default(),
            &Rc::default(),
            &design(),
            HueRange::Reds,
        );
        assert!(reds.hues.row_data(0).unwrap().selected);
        assert_eq!(
            reds.hsl_hint,
            "Adjusting reds only, for example skin tones or sky"
        );
        assert_eq!((reds.hsl_hue, reds.hsl_hue_text.as_str()), (0.0, "0"));
        assert_eq!(reds.hsl_luminance_text, "0");
    }

    #[test]
    fn swatches_show_each_ranges_centre_hue() {
        // Mobile's swatch of the reds: hue 0, saturation 0.75, lightness 0.55.
        assert_eq!(
            swatch(HueRange::Reds),
            slint::Color::from_rgb_u8(226, 54, 54)
        );
        let blues = swatch(HueRange::Blues);
        assert!(blues.blue() > blues.red() && blues.blue() > blues.green());
        let greens = swatch(HueRange::Greens);
        assert!(greens.green() > greens.red() && greens.green() > greens.blue());
    }

    #[test]
    fn auto_keeps_the_lut() {
        let current = ColorGrade {
            lut: Some(Luts::built_in_id("warm_film")),
            vignette: 20.0,
            ..ColorGrade::default()
        };
        // A dark, flat frame: Auto brightens it and adds contrast.
        let stats = ColorStats {
            red: 0.2,
            green: 0.2,
            blue: 0.2,
            luma: 0.2,
            low: 0.1,
            high: 0.4,
            chroma: 0.1,
        };
        let auto = with_auto(&current, &stats);
        assert!(auto.exposure > 0.0);
        assert!(auto.contrast > 0.0);
        assert_eq!(auto.lut, current.lut);
        assert_eq!(auto.vignette, 20.0);
    }

    #[test]
    fn luts_are_offered_built_in_first() {
        let imported = [("imported:ab".to_string(), "Mine".to_string())];
        let ids = lut_ids(&imported);
        assert_eq!(ids.len(), 6);
        assert_eq!(ids[0], "builtin:teal_orange");
        assert_eq!(ids[5], "imported:ab");
        assert_eq!(lut_label("warm_film"), "Warm film");
    }

    /// The Color tab of clip "a", which has handles, on screen.
    fn color_of_a() -> SplitScene<'static> {
        SplitScene {
            clip: Some(("a", true, InspectorTab::Color)),
            stabilizing: false,
            captions: false,
            mask: false,
            cutout: false,
            library_inspector: false,
        }
    }

    #[test]
    fn the_split_stays_only_while_its_color_tab_is_on_screen() {
        let on = color_of_a();
        assert!(split_stays("a", &on));
        // Another tab, another clip, no clip (also a removed one), a clip without handles.
        let ended = [
            SplitScene {
                clip: Some(("a", true, InspectorTab::Clip)),
                ..on
            },
            SplitScene {
                clip: Some(("b", true, InspectorTab::Color)),
                ..on
            },
            SplitScene { clip: None, ..on },
            SplitScene {
                clip: Some(("a", false, InspectorTab::Color)),
                ..on
            },
            // What takes the inspector's place.
            SplitScene {
                stabilizing: true,
                ..on
            },
            SplitScene {
                captions: true,
                ..on
            },
            SplitScene { mask: true, ..on },
            SplitScene { cutout: true, ..on },
            SplitScene {
                library_inspector: true,
                ..on
            },
        ];
        for scene in ended {
            assert!(!split_stays("a", &scene), "{scene:?}");
        }
    }
}
