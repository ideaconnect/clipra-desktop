//! Stabilize (#54), the mobile `StabilizeScreen` as a panel over the inspector: turned on, the
//! clip's media is analysed in the background unless its camera motion is known, and the
//! strength sets how much it is steadied, at the cost of a crop (mobile `setStabilize`,
//! `cancelStabilize`, `retryStabilize`, `stabilizeAnalysis`). A stabilized clip whose camera
//! motion the cache doesn't have is analysed again when the project opens or changes (#156).

use std::rc::Rc;
use std::time::{Duration, Instant};

use clipra_model::stabilizing::Stabilizing;
use clipra_model::{Clip, ClipType, MediaAsset, SetStabilize, Stabilization};
use slint::ComponentHandle;

use super::{EditorVm, label_of, with_editor};
use crate::app::Ui;
use crate::{EditorMessage, StabilizeAnalysis, StabilizeState};

/// What the panel was last filled with. It is filled with every refresh, and Strength and Crop
/// are written only when the project changed them (#379).
#[derive(Default)]
pub(super) struct Filled {
    /// The clip, and its stabilization, that Strength shows.
    strength: Option<(String, Option<Stabilization>)>,
    /// The clip Crop was worked out for.
    crop: Option<Clip>,
}

impl Filled {
    /// The strength to show for `clip`; `None` when it was filled in already, so that writing
    /// it again doesn't take back what is being set on the slider and not reported yet.
    fn strength(&mut self, clip: &Clip) -> Option<i32> {
        let now = Some((clip.id.clone(), clip.stabilize));
        if self.strength == now {
            return None;
        }
        self.strength = now;
        Some(clip.stabilize.unwrap_or_default().strength)
    }

    /// Whether Crop has to be worked out for `clip`: it takes every frame of the clip.
    fn crop(&mut self, clip: &Clip) -> bool {
        let changed = self.crop.as_ref() != Some(clip);
        if changed {
            self.crop = Some(clip.clone());
        }
        changed
    }
}

impl EditorVm {
    /// Stabilize on the toolbar: the panel for the selected video clip.
    pub(crate) fn open_stabilize(&mut self, ui: &Rc<Ui>) {
        let Some(id) = self.selected() else { return };
        let video = self
            .project()
            .find_clip(&id)
            .is_some_and(|(_, c)| c.r#type == ClipType::Video);
        if !video {
            self.say(ui, EditorMessage::NotAvailable);
            return;
        }
        self.stabilize_clip = Some(id);
        self.stabilize_filled = Filled::default();
        self.refresh_stabilize(ui);
        ui.window.global::<StabilizeState>().set_shown(true);
    }

    /// Closes the panel: Done, or a tab of the inspector asked for in its place. An analysis
    /// going on goes on.
    pub(crate) fn close_stabilize(&mut self, ui: &Rc<Ui>) {
        self.stabilize_clip = None;
        ui.window.global::<StabilizeState>().set_shown(false);
    }

    /// The panel's clip and its media.
    fn stabilize_target(&self) -> Option<(Clip, MediaAsset)> {
        let id = self.stabilize_clip.as_ref()?;
        let project = self.project();
        let (_, clip) = project.find_clip(id)?;
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))?;
        Some((clip.clone(), asset.clone()))
    }

    /// Steadies the clip at `strength`, or stops (`None`); turned on, its media's camera motion
    /// is analysed in the background unless it is known.
    fn set_stabilize(&mut self, ui: &Rc<Ui>, strength: Option<i32>) {
        let Some((clip, asset)) = self.stabilize_target() else {
            return;
        };
        let stabilization = strength.map(|strength| Stabilization { strength });
        if self.edit(ui, SetStabilize::new(clip.id, stabilization)) && strength.is_some() {
            self.request_motion(ui, &asset);
        }
        // A refused step goes back.
        self.stabilize_filled.strength = None;
        self.refresh_stabilize(ui);
    }

    /// Asks for the camera motion of every stabilized clip whose media has none (#156, mobile
    /// `requestAll`), such as after Clear cache or for a project from the phone, and follows
    /// those analyses, so the panel shows the progress of one that runs. Called when the project
    /// opens and with every change.
    pub(crate) fn request_stabilizing(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let asked = ui.ctx.stabilizer.request_all(&ui.ctx.jobs, &project);
        self.stabilizing.extend(asked);
    }

    fn request_motion(&mut self, ui: &Rc<Ui>, asset: &MediaAsset) {
        if ui.ctx.stabilizer.request(&ui.ctx.jobs, asset) {
            self.stabilizing.insert(asset.id.clone());
        }
    }

    /// Stops the analysis and turns stabilization off.
    fn cancel_stabilize(&mut self, ui: &Rc<Ui>) {
        if let Some((_, asset)) = self.stabilize_target() {
            ui.ctx.stabilizer.cancel(&asset.id);
            self.stabilizing.remove(&asset.id);
        }
        self.set_stabilize(ui, None);
    }

    /// Analyses the clip's media again after it failed.
    fn retry_stabilize(&mut self, ui: &Rc<Ui>) {
        if let Some((_, asset)) = self.stabilize_target() {
            self.request_motion(ui, &asset);
        }
        self.refresh_stabilize(ui);
    }

    /// Fills the panel: the switch, the strength and how far the analysis is; closes it once
    /// its clip is gone. Called with every refresh of the editor.
    pub(crate) fn refresh_stabilize(&mut self, ui: &Rc<Ui>) {
        let Some((clip, asset)) = self.stabilize_target() else {
            self.close_stabilize(ui);
            return;
        };
        let state = ui.window.global::<StabilizeState>();
        state.set_clip(label_of(&clip, Some(&asset)).into());
        state.set_on(clip.stabilize.is_some());
        if let Some(strength) = self.stabilize_filled.strength(&clip) {
            state.set_strength(strength as f32);
        }
        let stabilizer = &ui.ctx.stabilizer;
        let analysis = if clip.stabilize.is_none() {
            StabilizeAnalysis::Off
        } else if let Some(motion) = stabilizer.motion(&asset.id) {
            if self.stabilize_filled.crop(&clip) {
                let strength = clip.stabilize.unwrap_or_default().strength;
                let crop =
                    Stabilizing::stabilize(&motion.played_by(&clip), strength, motion.aspect)
                        .crop();
                state.set_crop(crop);
            }
            StabilizeAnalysis::Ready
        } else if stabilizer.failed().contains(&asset.id) {
            StabilizeAnalysis::Failed
        } else {
            let progress = stabilizer.progress().get(&asset.id).copied().unwrap_or(0.0);
            state.set_progress(progress);
            StabilizeAnalysis::Working
        };
        state.set_analysis(analysis);
    }

    /// Draws the steadied clips once their analysis is done, and keeps the panel's progress up
    /// to date; called every few milliseconds.
    pub(crate) fn check_stabilizing(&mut self, ui: &Rc<Ui>) {
        if self.stabilizing.is_empty()
            || self.stabilize_checked.elapsed() < Duration::from_millis(250)
        {
            return;
        }
        self.stabilize_checked = Instant::now();
        let failed = ui.ctx.stabilizer.failed();
        let working = ui.ctx.stabilizer.progress();
        let done: Vec<String> = self
            .stabilizing
            .iter()
            .filter(|id| !working.contains_key(*id))
            .filter(|id| failed.contains(*id) || ui.ctx.stabilizer.motion(id).is_some())
            .cloned()
            .collect();
        for id in &done {
            self.stabilizing.remove(id);
        }
        if !done.is_empty() {
            self.changed(ui);
        }
        if ui.window.global::<StabilizeState>().get_shown() {
            self.refresh_stabilize(ui);
        }
    }
}

/// Connects the panel's callbacks.
pub(super) fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<StabilizeState>();
    state.on_toggled(|on| {
        with_editor(|e, ui| {
            let strength = ui.window.global::<StabilizeState>().get_strength().round() as i32;
            e.set_stabilize(ui, on.then_some(strength));
        })
    });
    state.on_strength_released(|strength| {
        with_editor(|e, ui| e.set_stabilize(ui, Some(strength.round() as i32)));
    });
    state.on_cancel(|| with_editor(|e, ui| e.cancel_stabilize(ui)));
    state.on_retry(|| with_editor(|e, ui| e.retry_stabilize(ui)));
    state.on_done(|| with_editor(|e, ui| e.close_stabilize(ui)));
}

#[cfg(test)]
mod tests {
    use clipra_model::MediaRef;

    use super::*;

    const SEC: i64 = 1_000_000;

    fn steadied() -> Clip {
        Clip {
            source: Some(MediaRef::new("m", 0, 10 * SEC)),
            stabilize: Some(Stabilization::default()),
            ..Clip::new("c", ClipType::Video, 0, 10 * SEC)
        }
    }

    #[test]
    fn strength_is_filled_again_only_when_the_project_changed_it() {
        let mut filled = Filled::default();
        let mut clip = steadied();
        assert_eq!(filled.strength(&clip), Some(50));
        assert_eq!(filled.strength(&clip), None);
        // Moved on the timeline: what is being set on the slider stays.
        clip.start_us = SEC;
        assert_eq!(filled.strength(&clip), None);
        clip.stabilize = Some(Stabilization { strength: 70 });
        assert_eq!(filled.strength(&clip), Some(70));
        // Off shows the default, which is also news after on at that same strength (Ctrl+Z).
        clip.stabilize = Some(Stabilization::default());
        assert_eq!(filled.strength(&clip), Some(50));
        clip.stabilize = None;
        assert_eq!(filled.strength(&clip), Some(50));
        let another = Clip {
            id: "d".into(),
            ..clip
        };
        assert_eq!(filled.strength(&another), Some(50));
    }

    #[test]
    fn crop_is_worked_out_again_only_when_the_clip_changed() {
        let mut filled = Filled::default();
        let mut clip = steadied();
        assert!(filled.crop(&clip));
        assert!(!filled.crop(&clip));
        clip.source = Some(MediaRef::new("m", 2 * SEC, 10 * SEC));
        clip.duration_us = 8 * SEC;
        assert!(filled.crop(&clip), "a trim");
        clip.stabilize = Some(Stabilization { strength: 70 });
        assert!(filled.crop(&clip), "another strength");
        assert!(!filled.crop(&clip));
        let another = Clip {
            id: "d".into(),
            ..clip
        };
        assert!(filled.crop(&another), "another clip");
    }
}
