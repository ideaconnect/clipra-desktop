//! The Transitions library and a cut's transition (#26, spec section 7;
//! TabletEffects--transitions board; mobile `TransitionsScreen` and `TransitionsViewModel`): the
//! 24 transitions by category as the cut's two clips halfway through each; a click puts one on
//! the cut, keeping its duration and easing; the inspector changes those, applies the
//! transition to every cut or removes it.
//!
//! The cut is one clicked on the timeline, or one at either end of the selected clip nearest
//! the playhead, or the one nearest the playhead (mobile editor's Transitions tool).

use std::rc::Rc;

use clipra_engine::import::uri_path;
use clipra_engine::tiles::{still, transition_tiles};
use clipra_model::{
    ApplyTransitionToAll, Clip, Cut, Easing, MediaKind, Project, SetTransition, Transitions,
};
use slint::{ComponentHandle, Image};

use super::{asset_of, clip_name, tenths};
use crate::app::Ui;
use crate::editor::{EditorVm, update_rows, with_editor};
use crate::labels;
use crate::tr::{tr, trc, trf};
use crate::{CutView, EditorTool, LibraryState, TileView};

/// Transition tiles: 50 px high and three across the library, drawn at twice that.
const TILE: (u32, u32) = (172, 100);
/// Linear, Ease in-out and Ease out, as the easing segments show them.
const EASINGS: [Easing; 3] = [Easing::Linear, Easing::EaseInOut, Easing::EaseOut];

/// A cut, held apart from the project it is in: its layer and time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CutAt {
    pub layer_id: String,
    pub time_us: i64,
}

impl CutAt {
    fn of(cut: &Cut<'_>) -> Self {
        Self {
            layer_id: cut.layer_id.to_string(),
            time_us: cut.time_us(),
        }
    }

    /// The cut in `project`, if it is still one.
    fn find<'p>(&self, project: &'p Project) -> Option<Cut<'p>> {
        project
            .cuts()
            .into_iter()
            .find(|c| c.layer_id == self.layer_id && c.time_us() == self.time_us)
    }
}

#[derive(Default)]
pub(super) struct TransitionsPanel {
    /// A cut clicked on the timeline, kept while the selection stays what it was then.
    pinned: Option<(CutAt, Option<String>)>,
    /// The cut shown, so the panel follows the playhead.
    shown: Option<CutAt>,
}

/// The cut the panel works on: `pinned` while it is a cut, else the cut at either end of
/// `selected` nearest the playhead, else the one nearest the playhead.
pub(crate) fn cut_for(
    project: &Project,
    selected: Option<&str>,
    playhead_us: i64,
    pinned: Option<&CutAt>,
) -> Option<CutAt> {
    if let Some(pin) = pinned
        && pin.find(project).is_some()
    {
        return Some(pin.clone());
    }
    let cuts = project.cuts();
    let near = |c: &&Cut<'_>| (c.time_us() - playhead_us).abs();
    selected
        .and_then(|id| {
            cuts.iter()
                .filter(|c| c.from.id == id || c.to.id == id)
                .min_by_key(near)
        })
        .or_else(|| cuts.iter().min_by_key(near))
        .map(CutAt::of)
}

/// The transitions a category shows, after None.
pub(crate) fn transitions_of(category: i32) -> Vec<Option<&'static str>> {
    let list: &[&'static str] = match category {
        1 => &Transitions::BASIC,
        2 => &Transitions::MOTION,
        3 => &Transitions::STYLIZED,
        _ => &Transitions::ALL,
    };
    std::iter::once(None)
        .chain(list.iter().copied().map(Some))
        .collect()
}

/// A transition's name; `None` is None (mobile `transitionName`).
pub(crate) fn transition_name(r#type: Option<&str>) -> String {
    match r#type {
        Some("dissolve") => tr("Dissolve"),
        Some("fade-black") => tr("Fade black"),
        Some("fade-white") => tr("Fade white"),
        Some("wipe-left") => tr("Wipe left"),
        Some("wipe-down") => tr("Wipe down"),
        Some("clock") => tr("Clock"),
        Some("iris") => tr("Iris"),
        Some("split") => trc("Transition", "Split"),
        Some("slide-left") => tr("Slide left"),
        Some("slide-up") => tr("Slide up"),
        Some("push") => tr("Push"),
        Some("zoom-in") => tr("Zoom in"),
        Some("zoom-out") => tr("Zoom out"),
        Some("whip-pan") => tr("Whip pan"),
        Some("spin") => tr("Spin"),
        Some("shake") => trc("Transition", "Shake"),
        Some("cube") => tr("Cube"),
        Some("glitch") => tr("Glitch"),
        Some("flash") => tr("Flash"),
        Some("blur") => tr("Blur"),
        Some("pixelate") => tr("Pixelate"),
        Some("light-leak") => tr("Light leak"),
        Some("film-burn") => tr("Film burn"),
        Some("ink") => tr("Ink"),
        _ => tr("None"),
    }
}

/// A duration from the slider, in tenths of a second, within the cut (mobile
/// `TransitionsScreen`'s duration slider).
pub(crate) fn duration_us(seconds: f32, longest_us: i64) -> i64 {
    let tenths = ((seconds * 10.0).round() as i64).clamp(1, (longest_us / 100_000).max(1));
    tenths * 100_000
}

/// Where the duration slider of `cut` ends: the most it sends, so the longest the commands
/// keep in whole tenths, and 0.1 s beside a clip too short for that.
pub(crate) fn slider_end_us(project: &Project, cut: &Cut<'_>) -> i64 {
    let longest = Transitions::MAX_DURATION_US.min(project.max_transition_us(cut, &project.cuts()));
    duration_us(2.0, longest)
}

/// The cuts of the layers that aren't locked, which Apply to all changes.
fn unlocked_cuts(project: &Project) -> usize {
    project
        .cuts()
        .iter()
        .filter(|c| project.layer(c.layer_id).is_ok_and(|l| !l.locked))
        .count()
}

impl EditorVm {
    /// The cut the panel works on now (a pin goes once the selection moves on).
    pub(super) fn target_cut(&mut self) -> Option<CutAt> {
        let selected = self.selected();
        let panel = &mut self.library.transitions;
        if panel.pinned.as_ref().is_some_and(|(_, at)| *at != selected) {
            panel.pinned = None;
        }
        let pinned = panel.pinned.as_ref().map(|(cut, _)| cut.clone());
        cut_for(
            &self.project(),
            selected.as_deref(),
            self.playhead(),
            pinned.as_ref(),
        )
    }

    /// Transition `index` of the project was clicked on the timeline: the panel works on its
    /// cut.
    pub(super) fn pin_transition(&mut self, index: i32) {
        let project = self.project();
        let Some(transition) = usize::try_from(index)
            .ok()
            .and_then(|i| project.transitions.get(i))
        else {
            return;
        };
        let cut = CutAt {
            layer_id: transition.layer_id.clone(),
            time_us: transition.cut_time_us,
        };
        self.library.transitions.pinned = Some((cut, self.selected()));
    }

    /// The panel follows the cut at the playhead.
    pub(super) fn transitions_tick(&mut self, ui: &Rc<Ui>) {
        let tool = ui.window.global::<crate::EditorState>().get_tool();
        if tool != EditorTool::Transitions {
            return;
        }
        if self.target_cut() != self.library.transitions.shown {
            self.refresh_library(ui);
        }
    }

    /// The tiles of `cut`: its outgoing clip's last picture going to the incoming clip's first,
    /// halfway through None and each transition, in [`Transitions::ALL`]'s order.
    fn transition_tiles(&mut self, ui: &Rc<Ui>, cut: &Cut<'_>) -> Option<Vec<Image>> {
        let project = self.project();
        let frame_us = 1_000_000 / project.format.frame_rate.fps().max(1) as i64;
        let picture = |clip: &Clip, offset_us: i64| {
            let asset = asset_of(&project, clip)?.clone();
            let path = uri_path(&asset.uri).filter(|p| p.is_file())?;
            let at = match asset.kind {
                MediaKind::Photo => 0,
                _ => clip.media_time_at(offset_us.max(0))?,
            };
            Some((asset.id, path, at))
        };
        let from = picture(cut.from, cut.from.duration_us - frame_us)?;
        let to = picture(cut.to, 0)?;
        let key = format!("transitions {}@{} {}@{}", from.0, from.2, to.0, to.2);
        let (gpu, importer, cache) = (
            ui.ctx.gpu.clone(),
            ui.ctx.importer.clone(),
            ui.ctx.cache.clone(),
        );
        self.library.tiles(ui, &key, move || {
            let still = |(id, path, at): &(String, std::path::PathBuf, i64)| {
                still(&cache, id, path, *at, TILE.0, TILE.1)
                    .map_err(|e| log::warn!("no transition tiles for {}: {e}", path.display()))
                    .ok()
            };
            let (from, to) = (still(&from)?, still(&to)?);
            Some(transition_tiles(
                &gpu, &importer, &from, &to, TILE.0, TILE.1,
            ))
        })
    }

    pub(super) fn refresh_transitions(&mut self, ui: &Rc<Ui>, cut: Option<&CutAt>) {
        let state = ui.window.global::<LibraryState>();
        self.library.transitions.shown = cut.cloned();
        let project = self.project();
        let Some(cut) = cut.and_then(|c| c.find(&project)) else {
            state.set_has_cut(false);
            update_rows(&self.library.models.transitions, Vec::new());
            return;
        };
        state.set_has_cut(true);
        let transition = project.transition_on(&cut);
        let selected = transition.map(|t| t.r#type.as_str());
        let tiles = self.transition_tiles(ui, &cut).unwrap_or_default();
        let rows: Vec<TileView> = transitions_of(state.get_transition_category())
            .into_iter()
            .map(|t| {
                let index = t.map_or(0, |t| {
                    Transitions::ALL
                        .iter()
                        .position(|a| *a == t)
                        .map_or(0, |i| i + 1)
                });
                TileView {
                    name: transition_name(t).into(),
                    tile: tiles.get(index).cloned().unwrap_or_default(),
                    selected: t == selected,
                }
            })
            .collect();
        update_rows(&self.library.models.transitions, rows);

        let longest = slider_end_us(&project, &cut);
        let duration = transition.map_or(Transitions::DEFAULT_DURATION_US, |t| t.duration_us);
        state.set_cut(CutView {
            route: trf(
                "{} → {} · {}",
                &[
                    &clip_name(&project, cut.from),
                    &clip_name(&project, cut.to),
                    &labels::timecode(cut.time_us()),
                ],
            )
            .into(),
            name: transition_name(selected).into(),
            has_transition: transition.is_some(),
            duration: duration as f32 / 1e6,
            duration_label: trf("{} s", &[&tenths(duration as f64 / 1e6)]).into(),
            longest: longest as f32 / 1e6,
            easing: transition
                .and_then(|t| EASINGS.iter().position(|e| *e == t.easing))
                .unwrap_or(1) as i32,
            cuts: unlocked_cuts(&project) as i32,
        });
    }

    // Edits.

    /// Puts transition `type` on the cut (`None` removes it) with `duration_us` and `easing`,
    /// by default the ones it has (mobile `TransitionsViewModel.pick` and `change`).
    fn set_transition(
        &mut self,
        ui: &Rc<Ui>,
        change: impl FnOnce(Option<&str>, i64, Easing) -> (Option<String>, i64, Easing),
    ) {
        let Some(at) = self.target_cut() else { return };
        let project = self.project();
        let Some(cut) = at.find(&project) else { return };
        let current = project.transition_on(&cut);
        let (r#type, duration_us, easing) = change(
            current.map(|t| t.r#type.as_str()),
            current.map_or(Transitions::DEFAULT_DURATION_US, |t| t.duration_us),
            current.map_or(Easing::EaseInOut, |t| t.easing),
        );
        let command = SetTransition {
            duration_us,
            easing,
            ..SetTransition::new(at.layer_id, at.time_us, r#type.as_deref())
        };
        self.edit(ui, command);
    }

    fn transition_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let category = ui.window.global::<LibraryState>().get_transition_category();
        let Some(r#type) = usize::try_from(index)
            .ok()
            .and_then(|i| transitions_of(category).get(i).copied())
        else {
            return;
        };
        self.set_transition(ui, |_, duration, easing| {
            (r#type.map(str::to_string), duration, easing)
        });
    }

    fn transition_duration(&mut self, ui: &Rc<Ui>, seconds: f32) {
        let Some(at) = self.target_cut() else { return };
        let project = self.project();
        let Some(longest) = at.find(&project).map(|c| slider_end_us(&project, &c)) else {
            return;
        };
        self.set_transition(ui, |r#type, _, easing| {
            (
                r#type.map(str::to_string),
                duration_us(seconds, longest),
                easing,
            )
        });
    }

    fn transition_easing(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(easing) = usize::try_from(index)
            .ok()
            .and_then(|i| EASINGS.get(i))
            .copied()
        else {
            return;
        };
        self.set_transition(ui, |r#type, duration, _| {
            (r#type.map(str::to_string), duration, easing)
        });
    }

    /// Puts this cut's transition on every cut (none removes them all, as on mobile).
    fn apply_transition_to_all(&mut self, ui: &Rc<Ui>) {
        let Some(at) = self.target_cut() else { return };
        let project = self.project();
        let current = at.find(&project).and_then(|c| project.transition_on(&c));
        let command = ApplyTransitionToAll {
            duration_us: current.map_or(Transitions::DEFAULT_DURATION_US, |t| t.duration_us),
            easing: current.map_or(Easing::EaseInOut, |t| t.easing),
            ..ApplyTransitionToAll::new(current.map(|t| t.r#type.as_str()))
        };
        self.edit(ui, command);
    }

    fn remove_transition(&mut self, ui: &Rc<Ui>) {
        self.set_transition(ui, |_, duration, easing| (None, duration, easing));
    }
}

pub(super) fn bind(s: &LibraryState<'_>) {
    s.on_transition_category_changed(|_| with_editor(|e, ui| e.refresh_library(ui)));
    s.on_transition_picked(|i| with_editor(|e, ui| e.transition_picked(ui, i)));
    s.on_transition_duration(|seconds| with_editor(|e, ui| e.transition_duration(ui, seconds)));
    s.on_transition_easing(|i| with_editor(|e, ui| e.transition_easing(ui, i)));
    s.on_apply_transition_to_all(|| with_editor(|e, ui| e.apply_transition_to_all(ui)));
    s.on_remove_transition(|| with_editor(|e, ui| e.remove_transition(ui)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{ClipType, EditCommand, Layer, Transition};
    use std::sync::Arc;

    fn clip(id: &str, start_s: f64, end_s: f64) -> Clip {
        let start = (start_s * 1e6) as i64;
        Clip::new(id, ClipType::Video, start, (end_s * 1e6) as i64 - start)
    }

    /// The board's L3: sunset to tram at 9.2 s, tram to the card at 11 s, the card to sintra at
    /// 14 s; L1 music has no cuts.
    fn project() -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        let mut l3 = Layer::new("L3");
        l3.clips = vec![
            Arc::new(clip("sunset", 0.0, 9.2)),
            Arc::new(clip("tram", 9.2, 11.0)),
            Arc::new(Clip::new(
                "day-two",
                ClipType::TextCard,
                11_000_000,
                3_000_000,
            )),
            Arc::new(clip("sintra", 14.0, 21.5)),
        ];
        let mut l1 = Layer::new("L1");
        l1.clips = vec![Arc::new(Clip::new(
            "guitar",
            ClipType::Audio,
            0,
            42_000_000,
        ))];
        project.layers = vec![l1, Layer::new("L2"), l3];
        project
    }

    fn at(time_s: f64) -> Option<CutAt> {
        Some(CutAt {
            layer_id: "L3".into(),
            time_us: (time_s * 1e6) as i64,
        })
    }

    #[test]
    fn the_cut_nearest_the_playhead() {
        let p = project();
        assert_eq!(cut_for(&p, None, 7_400_000, None), at(9.2));
        assert_eq!(cut_for(&p, None, 13_000_000, None), at(14.0));
        // The selected clip's own cuts come first, the one nearest the playhead.
        assert_eq!(cut_for(&p, Some("sunset"), 13_000_000, None), at(9.2));
        assert_eq!(cut_for(&p, Some("tram"), 13_000_000, None), at(11.0));
        // A clip without cuts falls back to the playhead.
        assert_eq!(cut_for(&p, Some("guitar"), 0, None), at(9.2));
    }

    #[test]
    fn a_clicked_cut_stays_while_it_is_one() {
        let p = project();
        assert_eq!(cut_for(&p, None, 0, at(14.0).as_ref()), at(14.0));
        let gone = CutAt {
            layer_id: "L3".into(),
            time_us: 5_000_000,
        };
        assert_eq!(cut_for(&p, None, 0, Some(&gone)), at(9.2));
        assert_eq!(cut_for(&Project::new("e", "Empty"), None, 0, None), None);
    }

    /// Mobile `TransitionsScreenTest`: None first, then all 24, or a category.
    #[test]
    fn categories() {
        assert_eq!(transitions_of(0).len(), 25);
        assert_eq!(transitions_of(1).len(), 9);
        assert_eq!(transitions_of(2).len(), 10);
        assert_eq!(transitions_of(3).len(), 8);
        assert_eq!(transitions_of(2)[6], Some("whip-pan"));
        assert_eq!(transition_name(Some("whip-pan")), "Whip pan");
        for t in Transitions::ALL {
            assert_ne!(transition_name(Some(t)), "None", "{t} has a name");
        }
    }

    /// The slider snaps to tenths, between 0.1 s and what the clips hold.
    #[test]
    fn durations() {
        assert_eq!(duration_us(0.62, 2_000_000), 600_000);
        assert_eq!(duration_us(0.0, 2_000_000), 100_000);
        assert_eq!(duration_us(2.0, 1_200_000), 1_200_000);
        assert_eq!(unlocked_cuts(&project()), 3);
    }

    /// sunset (4 s) | tram (`tram_us`) | bridge, with a transition on the cut into the tram and
    /// one of `other_us` on the cut out of it (mobile `TransitionsScreenTest.around`).
    fn around(tram_us: i64, other_us: Option<i64>) -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        let mut l1 = Layer::new("L1");
        l1.clips = vec![
            Arc::new(Clip::new("sunset", ClipType::Video, 0, 4_000_000)),
            Arc::new(Clip::new("tram", ClipType::Video, 4_000_000, tram_us)),
            Arc::new(Clip::new(
                "bridge",
                ClipType::Video,
                4_000_000 + tram_us,
                4_000_000,
            )),
        ];
        project.layers = vec![l1];
        project.transitions = vec![Transition::new("t", "L1", 4_000_000, "whip-pan")];
        if let Some(duration_us) = other_us {
            project.transitions.push(Transition {
                duration_us,
                ..Transition::new("u", "L1", 4_000_000 + tram_us, "dissolve")
            });
        }
        project
    }

    /// What the slider of the cut after sunset sends when it is moved to `seconds`.
    fn slide(project: &Project, seconds: f32) -> i64 {
        let cut = project.cut_after("sunset").unwrap();
        duration_us(seconds, slider_end_us(project, &cut))
    }

    /// Mobile `TransitionsScreenTest`.
    #[test]
    fn the_slider_beside_a_clip_under_a_tenth_of_a_second_reports_a_tenth() {
        // The command then fits the 0.1 s to what there is.
        assert_eq!(slide(&around(40_000, None), 1.0), 100_000);
        assert_eq!(slide(&around(90_000, Some(600_000)), 2.0), 100_000);
    }

    /// Mobile `TransitionsScreenTest`.
    #[test]
    fn the_slider_ends_at_what_the_other_transition_leaves() {
        for (project, end) in [
            (around(400_000, Some(400_000)), 400_000),
            (around(1_000_000, Some(200_000)), 1_800_000),
            (around(400_000, None), 800_000),
        ] {
            assert_eq!(slide(&project, 2.0), end);
            // The command, asked for more, keeps the same length.
            let cut = project.cut_after("sunset").unwrap();
            let set = SetTransition {
                duration_us: 2_000_000,
                ..SetTransition::new("L1", cut.time_us(), Some("whip-pan"))
            }
            .apply(&project)
            .unwrap();
            assert_eq!(set.transition_on(&cut).map(|t| t.duration_us), Some(end));
        }
        // In whole tenths, as sent and labelled: a 0.43 s clip alone holds 0.86 s.
        let project = around(430_000, None);
        let cut = project.cut_after("sunset").unwrap();
        assert_eq!(slider_end_us(&project, &cut), 800_000);
    }
}
