//! The Color tab (mobile tablet `ColorTab` and the Color board's Auto and LUT import; spec
//! section 9): the six main sliders (-100 to +100) shown live, Auto, Reset, the LUT with
//! imported `.cube` files and its strength, and paste to the other clips.

use std::rc::Rc;

use clipra_engine::cache;
use clipra_engine::jobs::Priority;
use clipra_engine::render::live_edits::LiveColor;
use clipra_engine::render::project_render::MediaResolver;
use clipra_engine::resolver::{DesktopResolver, import_lut};
use clipra_model::color_math::{AutoColor, ColorStats};
use clipra_model::cube_lut::{CubeLut, Luts};
use clipra_model::{Clip, ColorGrade, PasteColor, Project, SetColor};
use clipra_platform::{FileKind, pick_files};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{EditorVm, format, imported_luts};
use crate::app::{Ui, post};
use crate::editor::with_editor;
use crate::tr::{tr, tr_n};
use crate::{ChoiceView, ColorTabView, EditorMessage, InspectorSlider, InspectorState};

/// Auto looks at the frame this small (mobile `AUTO_SIDE`).
const AUTO_SIDE: u32 = 256;

fn lut_label(name: &str) -> String {
    match name {
        "teal_orange" => tr("Teal and orange"),
        "warm_film" => tr("Warm film"),
        "cool_night" => tr("Cool night"),
        "silver_mono" => tr("Silver mono"),
        _ => tr("Faded"),
    }
}

/// `grade` with the slider's value: grades in whole steps, the LUT's strength 0 to 1.
pub(super) fn with_slider(grade: &ColorGrade, slider: InspectorSlider, value: f32) -> ColorGrade {
    let step = value.clamp(-100.0, 100.0).round();
    let mut grade = grade.clone();
    match slider {
        InspectorSlider::Exposure => grade.exposure = step,
        InspectorSlider::Contrast => grade.contrast = step,
        InspectorSlider::Saturation => grade.saturation = step,
        InspectorSlider::Temperature => grade.temperature = step,
        InspectorSlider::Tint => grade.tint = step,
        InspectorSlider::Vignette => grade.vignette = step,
        InspectorSlider::LutStrength => grade.lut_strength = value.clamp(0.0, 1.0),
        _ => {}
    }
    grade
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

/// The LUT ids the tab offers after None: the built-in looks, then the imported files.
fn lut_ids(imported: &[(String, String)]) -> Vec<String> {
    Luts::BUILT_IN_NAMES
        .iter()
        .map(|n| Luts::built_in_id(n))
        .chain(imported.iter().map(|(id, _)| id.clone()))
        .collect()
}

impl EditorVm {
    /// The grade the tab shows: the one a slider is changing, else the clip's.
    fn shown_grade(&self, clip: &Clip) -> ColorGrade {
        let grade = clip.color.clone().unwrap_or_default();
        match self.inspector.slider {
            Some((slider, value)) => with_slider(&grade, slider, value),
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
        ColorTabView {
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
            luts: ModelRc::new(VecModel::from(luts)),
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
        }
    }

    /// A grade slider moved (`inspector.slider`): the preview shows the grade, the tab its
    /// value.
    pub(super) fn grade_moved(&mut self, ui: &Rc<Ui>) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let grade = self.shown_grade(&clip);
        let lut = grade.lut.as_deref().and_then(|id| self.resolver.lut(id));
        let id = clip.id.clone();
        self.set_live(|live| live.set_color(&id, Some(LiveColor { grade, lut })));
        ui.window
            .global::<InspectorState>()
            .set_color(self.color_view(&self.project(), &clip));
    }

    pub(super) fn commit_grade(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let current = clip.color.clone().unwrap_or_default();
        let grade = with_slider(&current, slider, value);
        if grade != current {
            self.set_grade(ui, &clip.id, grade);
        }
    }

    /// Commits `grade`; a neutral one takes the grade away.
    fn set_grade(&mut self, ui: &Rc<Ui>, clip_id: &str, grade: ColorGrade) {
        self.edit(ui, SetColor::new(clip_id, Some(grade)));
    }

    pub(super) fn reset_color(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip()
            && clip.color.is_some()
        {
            self.edit(ui, SetColor::new(clip.id.clone(), None));
        }
    }

    pub(super) fn paste_color(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip()
            && PasteColor::targets(&self.project(), &clip.id) > 0
        {
            self.edit(ui, PasteColor::new(clip.id.clone()));
        }
    }

    /// None (0), a built-in look, or an imported file, at full strength (mobile).
    pub(super) fn lut_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let grade = clip.color.clone().unwrap_or_default();
        let picked = match usize::try_from(index) {
            Ok(0) => ColorGrade { lut: None, ..grade },
            Ok(i) => match lut_ids(&self.inspector.luts).get(i - 1) {
                Some(id) => ColorGrade {
                    lut: Some(id.clone()),
                    lut_strength: 1.0,
                    ..grade
                },
                None => return,
            },
            Err(_) => return,
        };
        if Some(&picked) != clip.color.as_ref() {
            self.set_grade(ui, &clip.id, picked);
        }
    }

    /// Imports a `.cube` file into the LUT library and grades the clip with it.
    pub(super) fn import_lut(&mut self, _ui: &Rc<Ui>) {
        let Some(clip_id) = self.selected() else {
            return;
        };
        let title = tr("Import a .cube LUT");
        slint::spawn_local(async move {
            let Some(file) = pick_files(FileKind::Lut, &title, false)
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

    #[test]
    fn sliders_set_whole_steps_and_the_lut_strength() {
        let grade = ColorGrade::default();
        assert_eq!(
            with_slider(&grade, InspectorSlider::Exposure, 10.4).exposure,
            10.0
        );
        assert_eq!(
            with_slider(&grade, InspectorSlider::Temperature, -130.0).temperature,
            -100.0
        );
        assert_eq!(with_slider(&grade, InspectorSlider::Tint, 10.4).tint, 10.0);
        assert_eq!(
            with_slider(&grade, InspectorSlider::Vignette, -130.0).vignette,
            -100.0
        );
        assert_eq!(
            with_slider(&grade, InspectorSlider::LutStrength, 0.42).lut_strength,
            0.42
        );
        assert_eq!(with_slider(&grade, InspectorSlider::Volume, 1.0), grade);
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
}
