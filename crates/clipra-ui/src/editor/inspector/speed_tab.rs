//! The Speed tab (mobile `SpeedControls`; spec section 5): a constant speed, a ramp (Custom
//! with its own three speeds) and reverse. The clip's length follows, and later clips move with
//! it; pitch is kept.

use std::rc::Rc;

use clipra_model::{Clip, SetSpeeds, Speed, SpeedCurve};
use slint::{ComponentHandle, SharedString};

use super::{EditorVm, format};
use crate::app::Ui;
use crate::lists::keep;
use crate::tr::tr;
use crate::{ChoiceView, InspectorSlider, InspectorState, SegmentItem, SpeedTabView};

/// The ramps offered, presets first, then Custom.
fn ramps() -> Vec<&'static str> {
    SpeedCurve::RAMPS
        .iter()
        .map(|(name, _)| *name)
        .chain([SpeedCurve::CUSTOM])
        .collect()
}

fn ramp_label(ramp: &str) -> String {
    match ramp {
        "montage" => tr("Montage"),
        "hero" => tr("Hero"),
        "bullet" => tr("Bullet"),
        "flash_in" => tr("Flash in"),
        "flash_out" => tr("Flash out"),
        _ => tr("Custom"),
    }
}

/// A constant speed, reverse kept (mobile).
pub(super) fn constant(speed: &Speed, index: usize) -> Option<Speed> {
    Some(Speed {
        rate: *SpeedCurve::CONSTANTS.get(index)?,
        reverse: speed.reverse,
        ..Speed::default()
    })
}

/// A ramp over the whole clip, reverse kept (mobile).
pub(super) fn ramp(speed: &Speed, index: usize) -> Option<Speed> {
    Some(Speed {
        ramp: Some(ramps().get(index)?.to_string()),
        reverse: speed.reverse,
        ..Speed::default()
    })
}

/// A Custom ramp's speeds (start, middle, end).
fn custom(speed: &Speed) -> Vec<f32> {
    speed
        .custom
        .clone()
        .filter(|c| c.len() == 3)
        .unwrap_or_else(|| SpeedCurve::CUSTOM_DEFAULT.to_vec())
}

/// `speed` with one of the Custom ramp's speeds changed.
pub(super) fn with_custom(speed: &Speed, slider: InspectorSlider, value: f32) -> Speed {
    let index = match slider {
        InspectorSlider::RampStart => 0,
        InspectorSlider::RampMiddle => 1,
        InspectorSlider::RampEnd => 2,
        _ => return speed.clone(),
    };
    let mut points = custom(speed);
    points[index] = value.clamp(SpeedCurve::MIN_SPEED, SpeedCurve::MAX_SPEED);
    Speed {
        custom: Some(points),
        ..speed.clone()
    }
}

/// The ids of `clips` with the speed that `speed` makes of each, for [`SetSpeeds`]. A clip it
/// makes none for, or that has that constant speed already, is left out. One that has that ramp
/// already goes along: its detached sound plays a part of the picture's ramp, and picked without
/// the picture it would get a ramp of its own (#282).
fn new_speeds(clips: &[Clip], speed: impl Fn(&Clip) -> Option<Speed>) -> Vec<(String, Speed)> {
    clips
        .iter()
        .filter_map(|clip| {
            let new = speed(clip)?;
            (new.ramp.is_some() || new != clip.speed).then(|| (clip.id.clone(), new))
        })
        .collect()
}

impl EditorVm {
    fn shown_speed(&self, clip: &Clip) -> Speed {
        match self.inspector.slider {
            Some((slider, value)) => with_custom(&clip.speed, slider, value),
            None => clip.speed.clone(),
        }
    }

    pub(super) fn speed_view(&self, clip: &Clip) -> SpeedTabView {
        let speed = self.shown_speed(clip);
        let points = custom(&speed);
        let label = |v: f32| SharedString::from(format::speed(v as f64));
        SpeedTabView {
            constants: keep(
                &self.inspector.lists.constants,
                SpeedCurve::CONSTANTS
                    .iter()
                    .map(|&c| SegmentItem {
                        label: format::speed(c).into(),
                        detail: SharedString::new(),
                    })
                    .collect(),
            ),
            constant: match speed.ramp {
                None => SpeedCurve::CONSTANTS
                    .iter()
                    .position(|&c| c == speed.rate)
                    .map_or(-1, |i| i as i32),
                Some(_) => -1,
            },
            ramps: keep(
                &self.inspector.lists.ramps,
                ramps()
                    .into_iter()
                    .map(|r| ChoiceView {
                        label: ramp_label(r).into(),
                        selected: speed.ramp.as_deref() == Some(r),
                    })
                    .collect(),
            ),
            custom: speed.ramp.as_deref() == Some(SpeedCurve::CUSTOM),
            ramp_start: points[0],
            ramp_start_text: label(points[0]),
            ramp_middle: points[1],
            ramp_middle_text: label(points[1]),
            ramp_end: points[2],
            ramp_end_text: label(points[2]),
            reverse: speed.reverse,
        }
    }

    /// Every clip a change goes to (#261) gets the speed `speed` makes of its own, in one undo
    /// step; a clip it makes none for keeps its own. They change together ([`SetSpeeds`]), so what
    /// comes after them moves once (#277). When nothing changes the tab shows the clip's speed
    /// again.
    fn set_speed_each(&mut self, ui: &Rc<Ui>, speed: impl Fn(&Clip) -> Option<Speed>) {
        let speeds = new_speeds(&self.inspector_targets(), speed);
        let changed = !speeds.is_empty() && self.edit(ui, SetSpeeds::new(speeds));
        if !changed {
            self.refresh_inspector(ui);
        }
    }

    pub(super) fn constant_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        if let Ok(index) = usize::try_from(index) {
            self.set_speed_each(ui, |clip| constant(&clip.speed, index));
        }
    }

    pub(super) fn ramp_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        if let Ok(index) = usize::try_from(index) {
            self.set_speed_each(ui, |clip| ramp(&clip.speed, index));
        }
    }

    pub(super) fn reverse_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        self.set_speed_each(ui, |clip| {
            Some(Speed {
                reverse: on,
                ..clip.speed.clone()
            })
        });
    }

    /// The clip menu's Reverse (#7): the Speed tab's switch, turned the other way.
    pub(in crate::editor) fn toggle_reverse(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip() {
            self.reverse_toggled(ui, !clip.speed.reverse);
        }
    }

    /// A Custom speed moved: the tab shows it; the clip changes when it is let go.
    pub(super) fn ramp_moved(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip() {
            ui.window
                .global::<InspectorState>()
                .set_speed(self.speed_view(&clip));
        }
    }

    /// A Custom speed let go or typed: the clip shown takes it, and so does every other clip a
    /// change goes to that is on the Custom ramp too.
    pub(super) fn commit_ramp(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        let Some(shown) = self.selected() else {
            return;
        };
        self.set_speed_each(ui, |clip| {
            let custom = clip.speed.ramp.as_deref() == Some(SpeedCurve::CUSTOM);
            (custom || clip.id == shown).then(|| with_custom(&clip.speed, slider, value))
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use clipra_model::{ClipType, EditCommand, Layer, LinkGroup, MediaRef, Project};

    use super::*;

    /// Mobile `SpeedScreenTest.constantSpeeds`: 2×, then Hero, then reverse, each from 1×.
    #[test]
    fn picks_make_the_speeds_mobile_makes() {
        let one = Speed::default();
        assert_eq!(
            constant(&one, 4),
            Some(Speed {
                rate: 2.0,
                ..Speed::default()
            })
        );
        assert_eq!(
            ramp(&one, 1),
            Some(Speed {
                ramp: Some("hero".into()),
                ..Speed::default()
            })
        );
        assert_eq!(constant(&one, 6), None);
        assert_eq!(ramp(&one, 6), None);
        // A constant from a reversed ramp keeps reverse and drops the ramp.
        let reversed = Speed {
            ramp: Some(SpeedCurve::CUSTOM.into()),
            custom: Some(vec![1.0, 0.2, 1.0]),
            reverse: true,
            ..Speed::default()
        };
        assert_eq!(
            constant(&reversed, 0),
            Some(Speed {
                rate: 0.25,
                reverse: true,
                ..Speed::default()
            })
        );
    }

    /// Several clips selected (#261): each takes the speed picked with its own Reverse, and one
    /// that has the speed already, or that it is not for, is left out.
    #[test]
    fn each_clip_gets_its_own_new_speed() {
        let clip = |id: &str, speed: Speed| Clip {
            speed,
            ..Clip::new(id, ClipType::Video, 0, 1_000_000)
        };
        let reversed = Speed {
            reverse: true,
            ..Speed::default()
        };
        let fast = Speed {
            rate: 2.0,
            ..Speed::default()
        };
        let clips = [
            clip("plain", Speed::default()),
            clip("reversed", reversed.clone()),
            clip("fast", fast.clone()),
        ];
        assert_eq!(
            new_speeds(&clips, |clip| constant(&clip.speed, 4)),
            [
                ("plain".to_string(), fast.clone()),
                (
                    "reversed".to_string(),
                    Speed {
                        rate: 2.0,
                        ..reversed.clone()
                    }
                ),
            ]
        );
        // Nothing to change: no edit.
        assert_eq!(new_speeds(&clips, |clip| Some(clip.speed.clone())), []);
        assert_eq!(
            new_speeds(&clips, |clip| (clip.id == "fast").then(|| reversed.clone())),
            [("fast".to_string(), reversed.clone())]
        );
    }

    /// The picture of 3.2 s has the 32 steps of a ramp just picked, so Hero once more is no new speed
    /// for it, but it is for its longer sound. Without the picture that would get a ramp of its own.
    #[test]
    fn a_ramp_picked_again_keeps_a_sound_in_sync() {
        let clip = |id: &str, r#type, start_us, in_point_us| {
            let length_us = 8_200_000 - start_us;
            Arc::new(Clip {
                source: Some(MediaRef::new("m", in_point_us, in_point_us + length_us)),
                ..Clip::new(id, r#type, start_us, length_us)
            })
        };
        let layer = |id: &str, clip| Layer {
            clips: vec![clip],
            ..Layer::new(id)
        };
        let project = Project {
            layers: vec![
                layer("L1", clip("picture", ClipType::Video, 5_000_000, 1_000_000)),
                layer("L2", clip("sound", ClipType::Audio, 4_500_000, 500_000)),
            ],
            links: vec![Arc::new(LinkGroup {
                id: "g".into(),
                clip_ids: vec!["picture".into(), "sound".into()],
            })],
            ..Project::new("p", "Project")
        };
        let hero = |project: &Project| {
            let clips = ["picture", "sound"].map(|id| project.find_clip(id).unwrap().1.clone());
            let speeds = new_speeds(&clips, |clip| ramp(&clip.speed, 1));
            SetSpeeds::new(speeds).apply(project).unwrap()
        };
        let once = hero(&project);
        assert_eq!(once.find_clip("picture").unwrap().1.speed.ramp_steps, 32);
        assert!(once.find_clip("sound").unwrap().1.speed.ramp_from < 0.0);
        assert_eq!(hero(&once), once);
    }

    #[test]
    fn the_ramps_are_the_presets_then_custom() {
        assert_eq!(
            ramps(),
            [
                "montage",
                "hero",
                "bullet",
                "flash_in",
                "flash_out",
                "custom"
            ]
        );
        assert_eq!(ramp_label("flash_in"), "Flash in");
        assert_eq!(ramp_label("custom"), "Custom");
    }

    #[test]
    fn custom_speeds_start_from_the_default_and_stay_in_range() {
        let custom = Speed {
            ramp: Some(SpeedCurve::CUSTOM.into()),
            ..Speed::default()
        };
        let set = with_custom(&custom, InspectorSlider::RampMiddle, 0.25);
        assert_eq!(set.custom, Some(vec![1.0, 0.25, 1.0]));
        let fast = with_custom(&set, InspectorSlider::RampEnd, 9.0);
        assert_eq!(fast.custom, Some(vec![1.0, 0.25, 4.0]));
        let slow = with_custom(&set, InspectorSlider::RampStart, 0.0);
        assert_eq!(slow.custom, Some(vec![0.1, 0.25, 1.0]));
    }
}
