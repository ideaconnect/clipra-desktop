//! The Audio tab (mobile tablet `AudioTab`, with the Audio board's voice cleanup; spec section
//! 11): volume in dB and mute, fades, normalize (measured on the machine, then set), AI voice
//! cleanup with its engine and strength, and detach to a free layer.

use std::rc::Rc;

use clipra_engine::jobs::Priority;
use clipra_engine::resolver::DesktopResolver;
use clipra_engine::sound_analysis;
use clipra_model::{
    ApplyVoiceCleanupToAll, AudioSettings, Clip, ClipType, ExtractAudio, LoudnessTargets, SetAudio,
    VoiceCleanup, VoiceEngine,
};
use slint::ComponentHandle;

use super::{EditorVm, format};
use crate::app::{Ui, post};
use crate::editor::with_editor;
use crate::{AudioTabView, EditorMessage, InspectorSlider, InspectorState};

/// The volume Mute goes back to when nothing else is remembered: as recorded.
const UNMUTED: f32 = 1.0;

/// `audio` with the slider's value.
pub(super) fn with_slider(
    audio: &AudioSettings,
    slider: InspectorSlider,
    value: f32,
) -> AudioSettings {
    let mut audio = audio.clone();
    match slider {
        InspectorSlider::Volume => audio.volume = value.clamp(0.0, 2.0),
        InspectorSlider::CleanupStrength => {
            if let Some(cleanup) = audio.voice_cleanup.as_mut() {
                cleanup.strength = value.clamp(0.0, 1.0);
            }
        }
        _ => {}
    }
    audio
}

/// `audio` with a fade typed in seconds, kept within the clip (mobile).
pub(super) fn with_fade(
    audio: &AudioSettings,
    out: bool,
    text: &str,
    duration_us: i64,
) -> Option<AudioSettings> {
    let seconds = format::parse_number(text)?;
    let us = ((seconds as f64 * 1e6) as i64).clamp(0, duration_us);
    let mut audio = audio.clone();
    if out {
        audio.fade_out_us = us;
    } else {
        audio.fade_in_us = us;
    }
    Some(audio)
}

impl EditorVm {
    fn shown_audio(&self, clip: &Clip) -> AudioSettings {
        match self.inspector.slider {
            Some((slider, value)) => with_slider(&clip.audio, slider, value),
            None => clip.audio.clone(),
        }
    }

    pub(super) fn audio_view(&self, clip: &Clip) -> AudioTabView {
        let audio = self.shown_audio(clip);
        let cleanup = audio.voice_cleanup;
        let strength = cleanup.map_or(VoiceCleanup::DEFAULT_STRENGTH, |c| c.strength);
        AudioTabView {
            volume: audio.volume,
            volume_text: format::decibels(audio.volume).into(),
            muted: audio.volume <= 0.001,
            fade_in: format::seconds(audio.fade_in_us).into(),
            fade_out: format::seconds(audio.fade_out_us).into(),
            normalize: audio.loudness_target.is_some(),
            measuring: self.inspector.measuring.contains(&clip.id),
            target: format!("{} LUFS", LoudnessTargets::SOCIAL).into(),
            cleanup: cleanup.is_some(),
            engine: i32::from(cleanup.is_some_and(|c| c.engine == VoiceEngine::RnNoise)),
            cleanup_strength: strength,
            cleanup_strength_text: ((strength * 100.0).round() as i32).to_string().into(),
            can_detach: clip.r#type == ClipType::Video,
        }
    }

    /// The volume or cleanup strength moved: the tab shows the value; the sound changes when
    /// it is let go.
    pub(super) fn audio_slider_moved(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip() {
            ui.window
                .global::<InspectorState>()
                .set_audio(self.audio_view(&clip));
        }
    }

    pub(super) fn commit_audio_slider(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let audio = with_slider(&clip.audio, slider, value);
        self.set_audio_of(ui, &clip, audio);
    }

    fn set_audio_of(&mut self, ui: &Rc<Ui>, clip: &Clip, audio: AudioSettings) {
        if audio != clip.audio {
            self.edit(ui, SetAudio::new(clip.id.clone(), audio));
        }
    }

    /// Mute sets the volume to nothing; pressed again, back to the volume before it.
    pub(super) fn mute_toggled(&mut self, ui: &Rc<Ui>) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let volume = if clip.audio.volume > 0.001 {
            self.inspector
                .unmuted
                .insert(clip.id.clone(), clip.audio.volume);
            0.0
        } else {
            self.inspector.unmuted.remove(&clip.id).unwrap_or(UNMUTED)
        };
        let audio = AudioSettings {
            volume,
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    pub(super) fn fade_edited(&mut self, ui: &Rc<Ui>, out: bool, text: &str) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        match with_fade(&clip.audio, out, text, clip.duration_us) {
            Some(audio) => self.set_audio_of(ui, &clip, audio),
            None => self.refresh_inspector(ui),
        }
    }

    /// Normalize (mobile `setNormalize`): on, the clip's loudness is measured on a job thread
    /// and the clip goes to -14 LUFS; off leaves the level alone.
    pub(super) fn normalize_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        if !on {
            let audio = AudioSettings {
                loudness_target: None,
                ..clip.audio.clone()
            };
            self.set_audio_of(ui, &clip, audio);
            return;
        }
        let project = self.project();
        let (Some(source), Some(path)) = (
            clip.source.clone(),
            clip.source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
                .and_then(DesktopResolver::original),
        ) else {
            self.say(ui, EditorMessage::NeedsSound);
            return;
        };
        if !self.inspector.measuring.insert(clip.id.clone()) {
            return;
        }
        self.refresh_inspector(ui);
        let clip_id = clip.id.clone();
        ui.ctx
            .jobs
            .add(format!("loudness {clip_id}"), Priority::Now, move || {
                let measured =
                    sound_analysis::loudness(&path, source.in_point_us, source.out_point_us)
                        .map_err(|e| log::warn!("can't measure {}: {e}", path.display()))
                        .ok()
                        .flatten();
                post(move |_| {
                    with_editor(|e, ui| {
                        e.inspector.measuring.remove(&clip_id);
                        let now = e.project().find_clip(&clip_id).map(|(_, c)| c.clone());
                        match (measured, now) {
                            (Some((lufs, peak)), Some(clip)) => {
                                let audio = AudioSettings {
                                    measured_lufs: Some(lufs),
                                    true_peak_db: Some(peak),
                                    loudness_target: Some(LoudnessTargets::SOCIAL),
                                    ..clip.audio.clone()
                                };
                                e.set_audio_of(ui, &clip, audio);
                            }
                            (None, Some(_)) => e.say(ui, EditorMessage::NeedsSound),
                            _ => {}
                        }
                        e.refresh_inspector(ui);
                    })
                });
            });
    }

    /// AI voice cleanup on (DeepFilterNet 3 at 70%, the Audio board's defaults) or off.
    pub(super) fn cleanup_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let audio = AudioSettings {
            voice_cleanup: on.then(VoiceCleanup::default),
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// 0: DeepFilterNet 3, 1: RNNoise; the strength stays.
    pub(super) fn engine_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let Some(cleanup) = clip.audio.voice_cleanup else {
            return;
        };
        let engine = if index == 1 {
            VoiceEngine::RnNoise
        } else {
            VoiceEngine::DeepFilterNet
        };
        let audio = AudioSettings {
            voice_cleanup: Some(VoiceCleanup { engine, ..cleanup }),
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// "Apply to all clips with speech": every video with sound gets this clip's cleanup.
    pub(super) fn cleanup_to_all(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip() {
            self.edit(ui, ApplyVoiceCleanupToAll::new(clip.audio.voice_cleanup));
        }
    }

    pub(super) fn detach_audio(&mut self, ui: &Rc<Ui>) {
        if let Some(id) = self.selected() {
            self.edit(ui, ExtractAudio::new(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliders_set_the_volume_and_the_cleanup_strength() {
        let audio = AudioSettings::default();
        assert_eq!(
            with_slider(&audio, InspectorSlider::Volume, 2.5).volume,
            2.0
        );
        // Without cleanup there is no strength to set.
        assert_eq!(
            with_slider(&audio, InspectorSlider::CleanupStrength, 0.3),
            audio
        );
        let cleaned = AudioSettings {
            voice_cleanup: Some(VoiceCleanup::default()),
            ..audio
        };
        let set = with_slider(&cleaned, InspectorSlider::CleanupStrength, 0.3);
        assert_eq!(set.voice_cleanup.unwrap().strength, 0.3);
    }

    #[test]
    fn fades_are_typed_in_seconds_within_the_clip() {
        let audio = AudioSettings::default();
        let faded = with_fade(&audio, false, "0,5", 9_200_000).unwrap();
        assert_eq!(faded.fade_in_us, 500_000);
        assert_eq!(faded.fade_out_us, 0);
        assert_eq!(
            with_fade(&audio, true, "12 s", 9_200_000)
                .unwrap()
                .fade_out_us,
            9_200_000
        );
        assert_eq!(
            with_fade(&audio, true, "-1", 9_200_000)
                .unwrap()
                .fade_out_us,
            0
        );
        assert_eq!(with_fade(&audio, true, "slow", 9_200_000), None);
    }
}
