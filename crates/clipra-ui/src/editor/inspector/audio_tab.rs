//! The Audio tab (mobile tablet `AudioTab`, with the Audio boards' controls; spec section 11):
//! volume in dB and mute, fades, normalize (measured on the machine, then set), noise reduction
//! with its strength, AI voice cleanup with its engine and strength, ducking with its depth, beat
//! markers, and detach to a free layer. Cleanups, speech and beats are made in the background
//! (`editor::sound`); the tab says how far a cleanup is while it runs (mobile `AudioViewModel`).

use std::rc::Rc;

use clipra_engine::jobs::Priority;
use clipra_engine::{sound_analysis, sound_prep};
use clipra_ml::ModelCatalog;
use clipra_model::{
    ApplyVoiceCleanupToAll, AudioSettings, Clip, ClipType, Ducking, ExtractAudio, LoudnessTargets,
    NoiseReduction, Project, SetAudio, VoiceCleanup, VoiceEngine,
};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{EditorVm, format};
use crate::app::{Ui, post};
use crate::editor::with_editor;
use crate::tr::{tr, trf};
use crate::{AudioTabView, EditorMessage, InspectorSlider, InspectorState, SegmentItem};

/// The volume Mute goes back to when nothing else is remembered: as recorded.
const UNMUTED: f32 = 1.0;
/// How far a stored loudness may drift from a new measurement before it is replaced, in LU
/// (mobile `STALE_LU`).
const STALE_LU: f32 = 0.2;

/// A sound clip not recorded in Clipra: music or an effect, which ducks under speech (mobile
/// `isMusic`).
pub(super) fn is_music(project: &Project, clip: &Clip) -> bool {
    clip.r#type == ClipType::Audio
        && !clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))
            .is_some_and(|a| a.recorded)
}

/// `audio` with the slider's value; the ducking depth is music's own (`music`) or the one a voice
/// lowers the others by, in whole decibels from 3 to 24 (mobile `setDuckingDepth`).
pub(super) fn with_slider(
    audio: &AudioSettings,
    slider: InspectorSlider,
    value: f32,
    music: bool,
) -> AudioSettings {
    let mut audio = audio.clone();
    match slider {
        InspectorSlider::Volume => audio.volume = value.clamp(0.0, 2.0),
        InspectorSlider::CleanupStrength => {
            if let Some(cleanup) = audio.voice_cleanup.as_mut() {
                cleanup.strength = value.clamp(0.0, 1.0);
            }
        }
        InspectorSlider::NoiseStrength => {
            if let Some(noise) = audio.noise_reduction.as_mut() {
                *noise = value.clamp(0.0, 1.0);
            }
        }
        InspectorSlider::DuckDepth => {
            let whole = value.round().clamp(Ducking::MIN_DB, Ducking::MAX_DB);
            let depth = if music {
                &mut audio.duck_under_speech
            } else {
                &mut audio.ducking
            };
            if let Some(depth) = depth.as_mut() {
                *depth = whole;
            }
        }
        _ => {}
    }
    audio
}

/// `audio` with ducking on at the default 12 dB, or off: music ducks under all speech, a voice
/// ducks the other clips (mobile `setDucking`).
pub(super) fn with_ducking(audio: &AudioSettings, on: bool, music: bool) -> AudioSettings {
    let depth = on.then_some(Ducking::DEFAULT_DB);
    let mut audio = audio.clone();
    if music {
        audio.duck_under_speech = depth;
        audio.ducking = None;
    } else {
        audio.ducking = depth;
    }
    audio
}

/// "42": a share of 0 to 1 in whole percent.
fn percent(share: f32) -> i32 {
    (share * 100.0).round() as i32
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

/// The name of a loudness target, as mobile's `audio_target_*` strings (spec section 11).
fn target_name(lufs: i32) -> String {
    match lufs {
        LoudnessTargets::PODCAST => tr("Podcast, voice"),
        LoudnessTargets::BROADCAST => tr("Broadcast R128"),
        _ => tr("Social, YouTube"),
    }
}

/// The loudness target normalize uses for a clip (mobile `lastTarget`): its own target when it
/// has one, else the one last picked for it while the tab stayed open, else Social.
fn target_for(loudness_target: Option<i32>, last_target: Option<i32>) -> i32 {
    loudness_target
        .or(last_target)
        .unwrap_or(LoudnessTargets::SOCIAL)
}

/// `target`'s index among `LoudnessTargets::ALL`, for the Audio tab's segmented control.
fn target_index_of(target: i32) -> i32 {
    LoudnessTargets::ALL
        .iter()
        .position(|&t| t == target)
        .unwrap_or(0) as i32
}

impl EditorVm {
    fn shown_audio(&self, clip: &Clip, music: bool) -> AudioSettings {
        match self.inspector.slider {
            Some((slider, value)) => with_slider(&clip.audio, slider, value, music),
            None => clip.audio.clone(),
        }
    }

    pub(super) fn audio_view(&self, clip: &Clip) -> AudioTabView {
        let project = self.project();
        let music = is_music(&project, clip);
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id));
        let audio = self.shown_audio(clip, music);
        let cleanup = audio.voice_cleanup;
        let strength = cleanup.map_or(VoiceCleanup::DEFAULT_STRENGTH, |c| c.strength);
        let cleaning = cleanup
            .zip(asset)
            .and_then(|(c, a)| self.cleaning(a, c.engine))
            .map_or(String::new(), |p| {
                trf("Cleaning up the voice… {}%", &[&percent(p)])
            });
        let noise = audio.noise_reduction;
        let noise_strength = noise.unwrap_or(NoiseReduction::DEFAULT_STRENGTH);
        let gating = asset
            .filter(|_| noise.is_some())
            .and_then(|a| self.gating(a))
            .map_or(String::new(), |p| {
                trf("Reducing noise · {}%", &[&percent(p)])
            });
        let depth = if music {
            audio.duck_under_speech
        } else {
            audio.ducking
        };
        let db = depth.unwrap_or(Ducking::DEFAULT_DB).round() as i32;
        let duck_detail = if music {
            trf("Drops {} dB while anyone speaks", &[&db])
        } else {
            trf("Other clips drop {} dB while it speaks", &[&db])
        };
        let bpm = asset
            .filter(|_| audio.beats)
            .and_then(|a| self.known_beats(&a.id))
            .map(|b| b.bpm)
            .filter(|bpm| *bpm > 0.0);
        let beats_detail = match bpm {
            Some(bpm) => trf("{} BPM · cuts snap", &[&(bpm.round() as i32)]),
            None => tr("Marks the beat; cuts snap to it"),
        };
        let last_target = self.inspector.last_target.get(&clip.id).copied();
        let target_value = target_for(audio.loudness_target, last_target);
        let target_index = target_index_of(target_value);
        AudioTabView {
            volume: audio.volume,
            volume_text: format::decibels(audio.volume).into(),
            muted: audio.volume <= 0.001,
            fade_in: format::seconds(audio.fade_in_us).into(),
            fade_out: format::seconds(audio.fade_out_us).into(),
            normalize: audio.loudness_target.is_some(),
            measuring: self.inspector.measuring.contains(&clip.id),
            target: format!("{target_value} LUFS").into(),
            targets: ModelRc::new(VecModel::from(
                LoudnessTargets::ALL
                    .iter()
                    .map(|&t| SegmentItem {
                        label: format!("{t} LUFS").into(),
                        detail: target_name(t).into(),
                    })
                    .collect::<Vec<_>>(),
            )),
            target_index,
            cleanup: cleanup.is_some(),
            engine: i32::from(cleanup.is_some_and(|c| c.engine == VoiceEngine::RnNoise)),
            cleanup_strength: strength,
            cleanup_strength_text: percent(strength).to_string().into(),
            cleaning: cleaning.into(),
            noise: noise.is_some(),
            noise_strength,
            noise_strength_text: percent(noise_strength).to_string().into(),
            noise_working: gating.into(),
            music,
            ducking: depth.is_some(),
            duck_depth: db as f32,
            duck_depth_text: format!("-{db} dB").into(),
            duck_detail: duck_detail.into(),
            beats: audio.beats,
            beats_detail: beats_detail.into(),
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
        let music = is_music(&self.project(), &clip);
        let audio = with_slider(&clip.audio, slider, value, music);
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

    /// Normalize (mobile `setNormalize`): on, the clip's loudness is measured on a job thread,
    /// on what it plays (its cleaned voice once that is ready), and the clip goes to the chosen
    /// loudness target (Social, or the one last picked for it); off leaves the level alone.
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
        let Some((path, from_us, to_us)) = sound_prep::what_plays(&project, &clip, &ui.ctx.cache)
        else {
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
                let measured = sound_analysis::loudness(&path, from_us, to_us)
                    .map_err(|e| log::warn!("can't measure {}: {e}", path.display()))
                    .ok()
                    .flatten();
                post(move |_| {
                    with_editor(|e, ui| {
                        e.inspector.measuring.remove(&clip_id);
                        let now = e.project().find_clip(&clip_id).map(|(_, c)| c.clone());
                        match (measured, now) {
                            (Some((lufs, peak)), Some(clip)) => {
                                let target = target_for(
                                    None,
                                    e.inspector.last_target.get(&clip_id).copied(),
                                );
                                let audio = AudioSettings {
                                    measured_lufs: Some(lufs),
                                    true_peak_db: Some(peak),
                                    loudness_target: Some(target),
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

    /// A loudness target picked from the Audio tab's three choices (mobile `onTarget`): the
    /// clip's measurement stays, only the target it is normalized to changes.
    pub(super) fn target_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let Some(&target) = LoudnessTargets::ALL.get(index as usize) else {
            return;
        };
        self.inspector.last_target.insert(clip.id.clone(), target);
        let audio = AudioSettings {
            loudness_target: Some(target),
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// AI voice cleanup on at 70% (DeepFilterNet 3 when it is downloaded, else RNNoise; mobile
    /// `setVoiceOn`) or off. The cleanup runs in the background; the clip plays as recorded until
    /// it is ready.
    pub(super) fn cleanup_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let engine = if ui.ctx.voices.is_available(VoiceEngine::DeepFilterNet) {
            VoiceEngine::DeepFilterNet
        } else {
            VoiceEngine::RnNoise
        };
        let audio = AudioSettings {
            voice_cleanup: on.then(|| VoiceCleanup {
                engine,
                ..VoiceCleanup::default()
            }),
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// 0: DeepFilterNet 3, 1: RNNoise; the strength stays. DeepFilterNet 3 is downloaded first
    /// and picked once it is in (mobile `chooseEngine`).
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
        if !ui.ctx.voices.is_available(engine) {
            let model = &ModelCatalog::get().deep_filter_net;
            let installed = clipra_ml::ModelStore::new(ui.ctx.dirs.models()).is_installed(model);
            if engine == VoiceEngine::DeepFilterNet && !installed {
                ui.models.borrow().manager().download(model);
                self.sound.pending_engine = Some(clip.id.clone());
            } else {
                self.say(ui, EditorMessage::NotAvailable);
            }
            self.refresh_inspector(ui);
            return;
        }
        self.sound.pending_engine = None;
        let audio = AudioSettings {
            voice_cleanup: Some(VoiceCleanup { engine, ..cleanup }),
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// Picks DeepFilterNet 3 for the clip that asked for it once its download is in.
    pub(in crate::editor) fn check_pending_engine(&mut self, ui: &Rc<Ui>) {
        let Some(id) = self.sound.pending_engine.clone() else {
            return;
        };
        if !ui.ctx.voices.is_available(VoiceEngine::DeepFilterNet) {
            return;
        }
        self.sound.pending_engine = None;
        let clip = self.project().find_clip(&id).map(|(_, c)| c.clone());
        if let Some(clip) = clip
            && let Some(cleanup) = clip.audio.voice_cleanup
        {
            let audio = AudioSettings {
                voice_cleanup: Some(VoiceCleanup {
                    engine: VoiceEngine::DeepFilterNet,
                    ..cleanup
                }),
                ..clip.audio.clone()
            };
            self.set_audio_of(ui, &clip, audio);
        }
    }

    /// Noise reduction (#38) on at the design's 40%, or off (mobile `setNoiseOn`).
    pub(super) fn noise_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let audio = AudioSettings {
            noise_reduction: on.then_some(NoiseReduction::DEFAULT_STRENGTH),
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// Ducking (#40) on at 12 dB, or off: a voice ducks the other clips, and music ducks under
    /// all speech; the speech is found in the background (mobile `setDucking`).
    pub(super) fn ducking_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let music = is_music(&self.project(), &clip);
        let audio = with_ducking(&clip.audio, on, music);
        self.set_audio_of(ui, &clip, audio);
    }

    /// Beat markers (#40) on or off; on, the clip's beats are found in the background (mobile
    /// `setBeats`).
    pub(super) fn beats_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let audio = AudioSettings {
            beats: on,
            ..clip.audio.clone()
        };
        self.set_audio_of(ui, &clip, audio);
    }

    /// A cleaned voice or a new analysis is ready: a normalized selected clip is measured again
    /// on what it plays, and keeps the new measurement when the stored one is stale (mobile
    /// `AudioViewModel.measure`), so the preview stays on target.
    pub(in crate::editor) fn remeasure_selected(&mut self, ui: &Rc<Ui>) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        if clip.audio.loudness_target.is_none() {
            return;
        }
        let project = self.project();
        let Some((path, from_us, to_us)) = sound_prep::what_plays(&project, &clip, &ui.ctx.cache)
        else {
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
                let measured = sound_analysis::loudness(&path, from_us, to_us)
                    .map_err(|e| log::warn!("can't measure {}: {e}", path.display()))
                    .ok()
                    .flatten();
                post(move |_| {
                    with_editor(|e, ui| {
                        e.inspector.measuring.remove(&clip_id);
                        let now = e.project().find_clip(&clip_id).map(|(_, c)| c.clone());
                        if let (Some((lufs, peak)), Some(clip)) = (measured, now)
                            && clip.audio.loudness_target.is_some()
                            && clip
                                .audio
                                .measured_lufs
                                .is_none_or(|stored| (stored - lufs).abs() > STALE_LU)
                        {
                            let audio = AudioSettings {
                                measured_lufs: Some(lufs),
                                true_peak_db: Some(peak),
                                ..clip.audio.clone()
                            };
                            e.set_audio_of(ui, &clip, audio);
                        }
                        e.refresh_inspector(ui);
                    })
                });
            });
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
            with_slider(&audio, InspectorSlider::Volume, 2.5, false).volume,
            2.0
        );
        // Without cleanup there is no strength to set.
        assert_eq!(
            with_slider(&audio, InspectorSlider::CleanupStrength, 0.3, false),
            audio
        );
        let cleaned = AudioSettings {
            voice_cleanup: Some(VoiceCleanup::default()),
            ..audio
        };
        let set = with_slider(&cleaned, InspectorSlider::CleanupStrength, 0.3, false);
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

    #[test]
    fn each_target_has_its_mobile_name_and_lufs_text() {
        assert_eq!(target_name(LoudnessTargets::SOCIAL), "Social, YouTube");
        assert_eq!(target_name(LoudnessTargets::PODCAST), "Podcast, voice");
        assert_eq!(target_name(LoudnessTargets::BROADCAST), "Broadcast R128");
        assert_eq!(
            LoudnessTargets::ALL.map(|t| format!("{t} LUFS")),
            ["-14 LUFS", "-16 LUFS", "-23 LUFS"]
        );
    }

    #[test]
    fn the_shown_target_is_the_clips_own_one_above_the_last_picked_one() {
        // Nothing stored yet: Social, first in the list.
        assert_eq!(target_for(None, None), LoudnessTargets::SOCIAL);
        assert_eq!(target_index_of(target_for(None, None)), 0);
        // Normalize turned on starts at the one last picked for this clip.
        assert_eq!(
            target_for(None, Some(LoudnessTargets::BROADCAST)),
            LoudnessTargets::BROADCAST
        );
        assert_eq!(
            target_index_of(target_for(None, Some(LoudnessTargets::BROADCAST))),
            2
        );
        // The clip's own target wins over whatever was last picked for another clip.
        assert_eq!(
            target_for(
                Some(LoudnessTargets::PODCAST),
                Some(LoudnessTargets::BROADCAST)
            ),
            LoudnessTargets::PODCAST
        );
    }

    #[test]
    fn a_finished_measurement_keeps_a_non_default_target_instead_of_resetting_to_social() {
        // The measurement path (normalize_toggled's job) asks with no target of its own yet,
        // same as `target_for` here: a stored choice survives the first-ever measurement.
        assert_eq!(
            target_for(None, Some(LoudnessTargets::PODCAST)),
            LoudnessTargets::PODCAST
        );
        // No choice stored for this clip: it starts at Social, not left unset.
        assert_eq!(target_for(None, None), LoudnessTargets::SOCIAL);
    }
}
