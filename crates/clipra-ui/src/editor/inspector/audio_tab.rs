//! The Audio tab (mobile tablet `AudioTab`, with the Audio boards' controls; spec section 11):
//! before and after with the waveform and the loudness readout (`audio_compare`), volume in dB
//! and mute, fades, normalize to one of three loudness targets (measured on the
//! machine, then set), noise reduction with its strength, AI voice cleanup with its engine and
//! strength, ducking with its depth, beat markers, and detach to a free layer. Cleanups, speech and beats are made in the background
//! (`editor::sound`); the tab says how far a cleanup is while it runs (mobile `AudioViewModel`).

use std::collections::HashMap;
use std::rc::Rc;

use clipra_engine::jobs::Priority;
use clipra_engine::{sound_analysis, sound_prep};
use clipra_ml::ModelCatalog;
use clipra_model::{
    ApplyVoiceCleanupToAll, AudioSettings, Clip, ClipType, Ducking, EditCommand, ExtractAudio,
    LoudnessTargets, NoiseReduction, Project, SetAudio, VoiceCleanup, VoiceEngine,
};
use slint::ComponentHandle;

use super::audio_compare::{Measurement, Stretch};
use super::{EditorVm, command, format};
use crate::app::{Ui, post};
use crate::editor::with_editor;
use crate::lists::keep;
use crate::tr::{tr, trf};
use crate::{AudioTabView, EditorMessage, InspectorSlider, InspectorState, SegmentItem};

/// The volume Mute goes back to when nothing else is remembered: as recorded.
const UNMUTED: f32 = 1.0;
/// How far a stored loudness may drift from a new measurement before it is replaced, in LU
/// (mobile `STALE_LU`).
const STALE_LU: f32 = 0.2;
/// The loudness targets the tab offers, in its order (mobile `TARGETS`).
const TARGETS: [i32; 3] = [
    LoudnessTargets::SOCIAL,
    LoudnessTargets::PODCAST,
    LoudnessTargets::BROADCAST,
];

/// What a loudness target is for, as the tab says under it (mobile `audio_target_*`).
fn target_use(lufs: i32) -> String {
    match lufs {
        LoudnessTargets::SOCIAL => tr("Social, YouTube"),
        LoudnessTargets::PODCAST => tr("Podcast, voice"),
        LoudnessTargets::BROADCAST => tr("Broadcast R128"),
        _ => String::new(),
    }
}

/// "-16 LUFS" (mobile `audio_target_lufs`).
fn lufs_text(lufs: i32) -> String {
    format!("{lufs} LUFS")
}

/// The target Normalize takes the clip to: its own, or while it is off the one it had when
/// Normalize was turned off (`last`), else Social (mobile `lastTarget`).
fn target_of(audio: &AudioSettings, last: Option<i32>) -> i32 {
    audio
        .loudness_target
        .or(last)
        .unwrap_or(LoudnessTargets::SOCIAL)
}

/// The targets as the tab offers them, "-14 LUFS" over "Social, YouTube", and the place of
/// `target` among them (-1: one the tab does not offer, set by another app).
fn target_choices(target: i32) -> (Vec<SegmentItem>, i32) {
    let items = TARGETS
        .iter()
        .map(|&lufs| SegmentItem {
            label: lufs_text(lufs).into(),
            detail: target_use(lufs).into(),
        })
        .collect();
    let index = TARGETS
        .iter()
        .position(|&lufs| lufs == target)
        .map_or(-1, |i| i as i32);
    (items, index)
}

/// `audio` going to `lufs`. The measurement stays: it is of the clip's sound, not of the target,
/// so another target needs no new one.
fn with_target(audio: &AudioSettings, lufs: i32) -> AudioSettings {
    AudioSettings {
        loudness_target: Some(lufs),
        ..audio.clone()
    }
}

/// `audio` with a new measurement of what the clip plays (`lufs` and the true `peak`), going to
/// `target`.
fn with_measurement(audio: &AudioSettings, lufs: f32, peak: f32, target: i32) -> AudioSettings {
    AudioSettings {
        measured_lufs: Some(lufs),
        true_peak_db: Some(peak),
        loudness_target: Some(target),
        ..audio.clone()
    }
}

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

/// What Mute remembers of a clip, for Unmute to go back to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BeforeMute {
    /// The volume Mute last took from it, [`UNMUTED`] when it took none.
    volume: f32,
    /// It was silent already when Mute was last pressed: Unmute leaves it so.
    silent: bool,
}

/// Whether one of `volumes` can be heard. Then the button reads Mute, else Unmute.
fn heard(volumes: impl IntoIterator<Item = f32>) -> bool {
    volumes.into_iter().any(|volume| volume > 0.001)
}

/// The volumes a press of the Mute button gives `clips`, in their order. While one of them can be
/// heard, it mutes them all, and `before` keeps what each had. Pressed again, each goes back to
/// that: a clip that was silent before stays silent. When that would change nothing (every one
/// was silent before), each goes to the volume Mute last took from it instead, so a press always
/// does something. A clip Mute never took goes to [`UNMUTED`].
fn mute_pressed(clips: &[Clip], before: &mut HashMap<String, BeforeMute>) -> Vec<f32> {
    if heard(clips.iter().map(|c| c.audio.volume)) {
        return clips
            .iter()
            .map(|clip| {
                let volume = clip.audio.volume;
                let kept = before.entry(clip.id.clone()).or_insert(BeforeMute {
                    volume: UNMUTED,
                    silent: true,
                });
                kept.silent = !heard([volume]);
                if kept.silent {
                    return volume;
                }
                kept.volume = volume;
                0.0
            })
            .collect();
    }
    let kept: Vec<BeforeMute> = clips
        .iter()
        .map(|clip| {
            before.get(&clip.id).copied().unwrap_or(BeforeMute {
                volume: UNMUTED,
                silent: false,
            })
        })
        .collect();
    let all_silent = kept.iter().all(|k| k.silent);
    clips
        .iter()
        .zip(kept)
        .map(|(clip, kept)| {
            if kept.silent && !all_silent {
                clip.audio.volume
            } else {
                kept.volume
            }
        })
        .collect()
}

/// A [`SetAudio`] giving `clip` `audio`; none when it has it already.
fn audio_command(clip: &Clip, audio: AudioSettings) -> Option<Box<dyn EditCommand>> {
    (audio != clip.audio)
        .then(|| command(SetAudio::new(clip.id.clone(), audio)))
        .flatten()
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

impl EditorVm {
    fn shown_audio(&self, clip: &Clip, music: bool) -> AudioSettings {
        match self.inspector.slider {
            Some((slider, value)) => with_slider(&clip.audio, slider, value, music),
            None => clip.audio.clone(),
        }
    }

    pub(super) fn audio_view(&self, ui: &Rc<Ui>, clip: &Clip) -> AudioTabView {
        let project = self.project();
        let music = is_music(&project, clip);
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id));
        let audio = self.shown_audio(clip, music);
        let (before, after) = self.compare_view(ui, clip, &audio);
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
        let target = target_of(&audio, self.inspector.targets.get(&clip.id).copied());
        let (targets, target_index) = target_choices(target);
        AudioTabView {
            before,
            after,
            volume: audio.volume,
            volume_text: format::decibels(audio.volume).into(),
            muted: !heard(
                std::iter::once(audio.volume).chain(
                    self.inspector_targets()
                        .iter()
                        .skip(1)
                        .map(|c| c.audio.volume),
                ),
            ),
            fade_in: format::seconds(audio.fade_in_us).into(),
            fade_out: format::seconds(audio.fade_out_us).into(),
            normalize: audio.loudness_target.is_some(),
            measuring: self.inspector.measuring.contains(&clip.id),
            target: lufs_text(target).into(),
            targets: keep(&self.inspector.lists.targets, targets),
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
            detach_shown: clip.r#type == ClipType::Video,
            can_detach: self
                .inspector_targets()
                .iter()
                .any(|c| project.can_detach_audio(c)),
        }
    }

    /// The volume or cleanup strength moved: the tab shows the value; the sound changes when
    /// it is let go.
    pub(super) fn audio_slider_moved(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip() {
            ui.window
                .global::<InspectorState>()
                .set_audio(self.audio_view(ui, &clip));
        }
    }

    /// A slider let go or typed in: every clip a change goes to takes the value (#261), a clip
    /// without the setting (cleanup strength with no cleanup) none.
    pub(super) fn commit_audio_slider(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        self.edit_each(ui, |project, clip| {
            let music = is_music(project, clip);
            audio_command(clip, with_slider(&clip.audio, slider, value, music))
        });
    }

    fn set_audio_of(&mut self, ui: &Rc<Ui>, clip: &Clip, audio: AudioSettings) {
        if audio != clip.audio {
            self.edit(ui, SetAudio::new(clip.id.clone(), audio));
        }
    }

    /// The Mute button, on every clip a change goes to (#261), as one undo step. While any of
    /// them can be heard, not only the one shown, it mutes them all; pressed again, each clip
    /// comes back to its own volume, and one that was silent before stays silent
    /// (`mute_pressed`).
    pub(super) fn mute_toggled(&mut self, ui: &Rc<Ui>) {
        let clips = self.inspector_targets();
        let volumes = mute_pressed(&clips, &mut self.inspector.unmuted);
        let commands = clips
            .iter()
            .zip(volumes)
            .filter_map(|(clip, volume)| {
                let audio = AudioSettings {
                    volume,
                    ..clip.audio.clone()
                };
                audio_command(clip, audio)
            })
            .collect();
        self.edit_all(ui, commands);
    }

    /// A fade typed in seconds: each clip takes it, within its own length; a typo puts the
    /// fade back.
    pub(super) fn fade_edited(&mut self, ui: &Rc<Ui>, out: bool, text: &str) {
        if format::parse_number(text).is_none() {
            self.refresh_inspector(ui);
            return;
        }
        self.edit_each(ui, |_, clip| {
            audio_command(clip, with_fade(&clip.audio, out, text, clip.duration_us)?)
        });
    }

    /// Normalize (mobile `setNormalize`): on, the clips are measured and go to the target each
    /// had when Normalize was last turned off, else -14 LUFS (`normalize_each`); off leaves
    /// their levels alone and remembers their targets.
    pub(super) fn normalize_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let clips = self.inspector_targets();
        if on {
            self.normalize_each(ui, clips, None);
            return;
        }
        let mut commands = Vec::new();
        for clip in clips {
            if let Some(target) = clip.audio.loudness_target {
                self.inspector.targets.insert(clip.id.clone(), target);
            }
            let audio = AudioSettings {
                loudness_target: None,
                ..clip.audio.clone()
            };
            commands.extend(audio_command(&clip, audio));
        }
        self.edit_all(ui, commands);
    }

    /// Measures the loudness of `clips` on a job thread, each on what it plays (its cleaned
    /// voice once that is ready), and normalizes them in one step: to `picked`, else each to
    /// the target the tab shows for it (`target_of`), so measuring never resets a target. With
    /// `picked`, a clip already measured and normalized goes to it with the measurement it has.
    /// A clip being measured already is left out (one job per clip at a time).
    fn normalize_each(&mut self, ui: &Rc<Ui>, clips: Vec<Clip>, picked: Option<i32>) {
        let project = self.project();
        let mut measure = Vec::new();
        let mut ready = Vec::new();
        let mut silent = false;
        for clip in &clips {
            if picked.is_some()
                && clip.audio.loudness_target.is_some()
                && clip.audio.measured_lufs.is_some()
            {
                ready.push(clip.id.clone());
                continue;
            }
            match sound_prep::what_plays(&project, clip, &ui.ctx.cache) {
                Some((path, from_us, to_us)) => {
                    if self.inspector.measuring.insert(clip.id.clone()) {
                        let stretch = Stretch {
                            path,
                            from_us,
                            to_us,
                        };
                        measure.push((clip.id.clone(), stretch));
                    }
                }
                None => silent = true,
            }
        }
        if silent {
            self.say(ui, EditorMessage::NeedsSound);
        }
        if measure.is_empty() {
            self.normalized(ui, Vec::new(), &ready, picked);
            return;
        }
        self.refresh_inspector(ui);
        let key = self.inspector.audio_compare.job_key(&measure[0].0);
        ui.ctx.jobs.add(key, Priority::Now, move || {
            let measured: Vec<_> = measure
                .into_iter()
                .map(|(clip_id, stretch)| {
                    let measured =
                        sound_analysis::loudness(&stretch.path, stretch.from_us, stretch.to_us)
                            .map_err(|e| {
                                log::warn!("can't measure {}: {e}", stretch.path.display())
                            })
                            .ok()
                            .flatten()
                            .map(|(lufs, true_peak_db)| Measurement { lufs, true_peak_db });
                    (clip_id, stretch, measured)
                })
                .collect();
            post(move |_| with_editor(|e, ui| e.normalized(ui, measured, &ready, picked)));
        });
    }

    /// `normalize_each`'s measurements are in (`measured`: each clip with what it measured, or
    /// `None` for a clip without sound to measure): the measured clips go to their targets, and
    /// the `ready` ones to `picked`, in one undo step. The compare card shows the measurements
    /// too, rather than measuring them again.
    fn normalized(
        &mut self,
        ui: &Rc<Ui>,
        measured: Vec<(String, Stretch, Option<Measurement>)>,
        ready: &[String],
        picked: Option<i32>,
    ) {
        let project = self.project();
        let mut commands = Vec::new();
        let mut silent = false;
        for (clip_id, _, measurement) in &measured {
            self.inspector.measuring.remove(clip_id);
            let Some((_, clip)) = project.find_clip(clip_id) else {
                continue;
            };
            let Some(m) = measurement else {
                silent = true;
                continue;
            };
            let last = self.inspector.targets.get(clip_id).copied();
            let target = picked.unwrap_or_else(|| target_of(&clip.audio, last));
            let audio = with_measurement(&clip.audio, m.lufs, m.true_peak_db, target);
            commands.extend(audio_command(clip, audio));
        }
        if let Some(lufs) = picked {
            for clip_id in ready {
                if let Some((_, clip)) = project.find_clip(clip_id) {
                    commands.extend(audio_command(clip, with_target(&clip.audio, lufs)));
                }
            }
        }
        self.edit_all(ui, commands);
        if silent {
            self.say(ui, EditorMessage::NeedsSound);
        }
        for (clip_id, stretch, measurement) in measured {
            self.keep_measured(ui, &clip_id, vec![(stretch, measurement)]);
        }
        self.refresh_inspector(ui);
    }

    /// A loudness target picked (0: Social, 1: Podcast, 2: Broadcast; mobile `onTarget`): a
    /// measured, normalized clip goes to it in one step with the measurement it has. One without
    /// a measurement (its target set by another app, or Normalize off) is measured first, and
    /// every clip goes to it in the same step.
    pub(super) fn target_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(&lufs) = usize::try_from(index).ok().and_then(|i| TARGETS.get(i)) else {
            return;
        };
        let clips = self.inspector_targets();
        self.normalize_each(ui, clips, Some(lufs));
    }

    /// AI voice cleanup on at 70% (DeepFilterNet 3 when it is downloaded, else RNNoise; mobile
    /// `setVoiceOn`) or off. A clip that has it on already keeps its engine and strength. The
    /// cleanup runs in the background; the clip plays as recorded until it is ready.
    pub(super) fn cleanup_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        let engine = if ui.ctx.voices.is_available(VoiceEngine::DeepFilterNet) {
            VoiceEngine::DeepFilterNet
        } else {
            VoiceEngine::RnNoise
        };
        self.edit_each(ui, |_, clip| {
            let cleanup = clip.audio.voice_cleanup.or(Some(VoiceCleanup {
                engine,
                ..VoiceCleanup::default()
            }));
            let audio = AudioSettings {
                voice_cleanup: cleanup.filter(|_| on),
                ..clip.audio.clone()
            };
            audio_command(clip, audio)
        });
    }

    /// 0: DeepFilterNet 3, 1: RNNoise, for each clip with cleanup on; the strengths stay.
    /// DeepFilterNet 3 is downloaded first and picked once it is in (mobile `chooseEngine`).
    pub(super) fn engine_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let cleaned: Vec<String> = self
            .inspector_targets()
            .into_iter()
            .filter(|c| c.audio.voice_cleanup.is_some())
            .map(|c| c.id)
            .collect();
        if cleaned.is_empty() {
            return;
        }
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
                self.sound.pending_engine = cleaned;
            } else {
                self.say(ui, EditorMessage::NotAvailable);
            }
            self.refresh_inspector(ui);
            return;
        }
        self.sound.pending_engine.clear();
        self.set_engine_of(ui, &cleaned, engine);
    }

    /// `engine` for the cleanup of each of `clip_ids` that has one, in one undo step.
    fn set_engine_of(&mut self, ui: &Rc<Ui>, clip_ids: &[String], engine: VoiceEngine) {
        let project = self.project();
        let commands = clip_ids
            .iter()
            .filter_map(|id| project.find_clip(id))
            .filter_map(|(_, clip)| {
                let cleanup = clip.audio.voice_cleanup?;
                let audio = AudioSettings {
                    voice_cleanup: Some(VoiceCleanup { engine, ..cleanup }),
                    ..clip.audio.clone()
                };
                audio_command(clip, audio)
            })
            .collect();
        self.edit_all(ui, commands);
    }

    /// Picks DeepFilterNet 3 for the clips that asked for it once its download is in.
    pub(in crate::editor) fn check_pending_engine(&mut self, ui: &Rc<Ui>) {
        if self.sound.pending_engine.is_empty()
            || !ui.ctx.voices.is_available(VoiceEngine::DeepFilterNet)
        {
            return;
        }
        let ids = std::mem::take(&mut self.sound.pending_engine);
        self.set_engine_of(ui, &ids, VoiceEngine::DeepFilterNet);
    }

    /// Noise reduction (#38) on at the design's 40%, or off (mobile `setNoiseOn`). A clip that
    /// has it on already keeps its strength.
    pub(super) fn noise_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        self.edit_each(ui, |_, clip| {
            let noise = clip
                .audio
                .noise_reduction
                .or(Some(NoiseReduction::DEFAULT_STRENGTH));
            let audio = AudioSettings {
                noise_reduction: noise.filter(|_| on),
                ..clip.audio.clone()
            };
            audio_command(clip, audio)
        });
    }

    /// Ducking (#40) on at 12 dB, or off: a voice ducks the other clips, and music ducks under
    /// all speech; the speech is found in the background (mobile `setDucking`). A clip that
    /// ducks already keeps its depth.
    pub(super) fn ducking_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        self.edit_each(ui, |project, clip| {
            let music = is_music(project, clip);
            let ducks = if music {
                clip.audio.duck_under_speech.is_some()
            } else {
                clip.audio.ducking.is_some()
            };
            if on && ducks {
                return None;
            }
            audio_command(clip, with_ducking(&clip.audio, on, music))
        });
    }

    /// Beat markers (#40) on or off; on, the clips' beats are found in the background (mobile
    /// `setBeats`).
    pub(super) fn beats_toggled(&mut self, ui: &Rc<Ui>, on: bool) {
        self.edit_each(ui, |_, clip| {
            let audio = AudioSettings {
                beats: on,
                ..clip.audio.clone()
            };
            audio_command(clip, audio)
        });
    }

    /// A cleaned voice or a new analysis is ready: a normalized selected clip is measured again
    /// on what it plays, and keeps the new measurement when the stored one is stale (mobile
    /// `AudioViewModel.measure`), so the preview stays on target. The compare card's measurement
    /// of what it plays now serves when there is one, and one under way does it once it is in,
    /// so the same file is not measured twice (`restamp`).
    pub(in crate::editor) fn remeasure_selected(&mut self, ui: &Rc<Ui>) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        if clip.audio.loudness_target.is_none() {
            return;
        }
        self.inspector.stale_check.insert(clip.id.clone());
        if self.restamp(ui, &clip.id) {
            self.refresh_inspector(ui);
        }
    }

    /// The stale rule of `remeasure_selected` for clip `clip_id`, when it asked for it: with a
    /// measurement of what the clip plays now, a stored one more than `STALE_LU` away is
    /// replaced, to the clip's own target. Without one, that is measured, and this runs again
    /// when it is in; whether a job was started.
    pub(super) fn restamp(&mut self, ui: &Rc<Ui>, clip_id: &str) -> bool {
        if !self.inspector.stale_check.contains(clip_id) {
            return false;
        }
        let project = self.project();
        let clip = project
            .find_clip(clip_id)
            .map(|(_, c)| c.clone())
            .filter(|c| c.audio.loudness_target.is_some());
        let played = clip
            .as_ref()
            .and_then(|c| sound_prep::what_plays(&project, c, &ui.ctx.cache))
            .map(|(path, from_us, to_us)| Stretch {
                path,
                from_us,
                to_us,
            });
        let (Some(clip), Some(played)) = (clip, played) else {
            self.inspector.stale_check.remove(clip_id);
            return false;
        };
        let Some(measured) = self.inspector.audio_compare.measured.of(clip_id, &played) else {
            return self.measure(ui, clip_id, vec![played]);
        };
        self.inspector.stale_check.remove(clip_id);
        if let Some(m) = measured
            && clip
                .audio
                .measured_lufs
                .is_none_or(|stored| (stored - m.lufs).abs() > STALE_LU)
        {
            let target = target_of(&clip.audio, None);
            let audio = with_measurement(&clip.audio, m.lufs, m.true_peak_db, target);
            self.set_audio_of(ui, &clip, audio);
        }
        false
    }

    /// "Apply to all clips with speech": every video with sound gets this clip's cleanup.
    pub(super) fn cleanup_to_all(&mut self, ui: &Rc<Ui>) {
        if let Some((_, clip)) = self.selected_clip() {
            self.edit(ui, ApplyVoiceCleanupToAll::new(clip.audio.voice_cleanup));
        }
    }

    /// Detach audio: each video's sound goes to a free layer, in one undo step.
    pub(super) fn detach_audio(&mut self, ui: &Rc<Ui>) {
        self.edit_each(ui, detach_command);
    }
}

/// Detach audio's part for `clip` of a selection: none without a sound to take, as the command
/// would refuse the whole step (#349).
fn detach_command(project: &Project, clip: &Clip) -> Option<Box<dyn EditCommand>> {
    project
        .can_detach_audio(clip)
        .then(|| command(ExtractAudio::new(clip.id.clone())))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AllOf, MediaAsset, MediaKind, MediaRef};
    use std::sync::Arc;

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
    fn the_tab_shows_the_target_the_clip_goes_to() {
        for (lufs, text, index, used_for) in [
            (LoudnessTargets::SOCIAL, "-14 LUFS", 0, "Social, YouTube"),
            (LoudnessTargets::PODCAST, "-16 LUFS", 1, "Podcast, voice"),
            (LoudnessTargets::BROADCAST, "-23 LUFS", 2, "Broadcast R128"),
        ] {
            let audio = AudioSettings {
                loudness_target: Some(lufs),
                ..AudioSettings::default()
            };
            // The clip's own target comes before the one it had before.
            let target = target_of(&audio, Some(LoudnessTargets::SOCIAL));
            assert_eq!(lufs_text(target), text);
            let (items, shown) = target_choices(target);
            assert_eq!(items.len(), 3);
            assert_eq!(shown, index);
            assert_eq!(items[index as usize].label, text);
            assert_eq!(items[index as usize].detail, used_for);
        }
        // Off, it shows the one it had when Normalize was turned off, else Social.
        let off = AudioSettings::default();
        assert_eq!(target_of(&off, Some(LoudnessTargets::BROADCAST)), -23);
        assert_eq!(target_of(&off, None), LoudnessTargets::SOCIAL);
        // A target set by another app is shown, with none of the three picked.
        assert_eq!(lufs_text(-18), "-18 LUFS");
        assert_eq!(target_choices(-18).1, -1);
    }

    #[test]
    fn another_target_keeps_the_measurement() {
        let measured = AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            measured_lufs: Some(-20.5),
            true_peak_db: Some(-3.0),
            ..AudioSettings::default()
        };
        let podcast = with_target(&measured, LoudnessTargets::PODCAST);
        assert_eq!(podcast.loudness_target, Some(-16));
        assert_eq!(podcast.measured_lufs, Some(-20.5));
        assert_eq!(podcast.true_peak_db, Some(-3.0));
        assert_eq!(podcast.normalize_db(), 4.5);
    }

    #[test]
    fn picking_a_target_is_one_undo_step() {
        let mut clip = Clip::new("c1", ClipType::Audio, 0, 4_000_000);
        clip.audio = AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            measured_lufs: Some(-20.5),
            true_peak_db: Some(-3.0),
            ..AudioSettings::default()
        };
        let mut layer = clipra_model::Layer::new("L1");
        layer.clips = vec![Arc::new(clip.clone())];
        let mut project = Project::new("p", "Talk");
        project.layers = vec![layer];
        let mut history = clipra_model::EditHistory::new(project.clone());
        let audio = with_target(&clip.audio, LoudnessTargets::BROADCAST);
        let picked = history.apply(SetAudio::new("c1", audio)).unwrap();
        let (_, now) = picked.find_clip("c1").unwrap();
        assert_eq!(now.audio.loudness_target, Some(-23));
        assert_eq!(now.audio.normalize_db(), -2.5);
        assert_eq!(*history.undo(), project);
        assert!(!history.can_undo());
    }

    #[test]
    fn a_new_measurement_keeps_the_chosen_target() {
        // Normalize turned on goes to the target it had when it was turned off, else Social.
        let off = AudioSettings::default();
        let target = target_of(&off, Some(LoudnessTargets::BROADCAST));
        let on = with_measurement(&off, -20.0, -2.0, target);
        assert_eq!(on.loudness_target, Some(-23));
        assert_eq!(on.measured_lufs, Some(-20.0));
        assert_eq!(on.true_peak_db, Some(-2.0));
        let first = with_measurement(&off, -20.0, -2.0, target_of(&off, None));
        assert_eq!(first.loudness_target, Some(LoudnessTargets::SOCIAL));
        // Measured again (its cleaned voice is ready), it keeps its own target.
        let target = target_of(&on, Some(LoudnessTargets::PODCAST));
        let again = with_measurement(&on, -18.0, -1.5, target);
        assert_eq!(again.loudness_target, Some(-23));
        assert_eq!(again.measured_lufs, Some(-18.0));
        assert_eq!(again.true_peak_db, Some(-1.5));
        // A target another app set without measuring: the pick is measured and goes to it.
        let unmeasured = AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            ..AudioSettings::default()
        };
        assert_eq!(unmeasured.normalize_db(), 0.0);
        let picked = with_measurement(&unmeasured, -20.0, -2.0, LoudnessTargets::PODCAST);
        assert_eq!(picked.loudness_target, Some(-16));
        assert_eq!(picked.normalize_db(), 4.0);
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

    /// Detach audio over a selection takes the videos that have a sound and leaves the others;
    /// a command for one of those would refuse the whole step (#349).
    #[test]
    fn detach_audio_over_a_selection_takes_the_videos_with_a_sound() {
        let asset = |id: &str, has_audio| MediaAsset {
            has_audio,
            ..MediaAsset::new(id, format!("file:///media/{id}"), MediaKind::Video)
        };
        let video = |id: &str, media: &str, start_us| Clip {
            source: Some(MediaRef::new(media, 0, 4_000_000)),
            ..Clip::new(id, ClipType::Video, start_us, 4_000_000)
        };
        let mut detached = video("detached", "sound", 0);
        detached.audio.volume = 0.0;
        let mut layer = clipra_model::Layer::new("L1");
        layer.clips = vec![
            Arc::new(detached),
            Arc::new(video("first", "sound", 4_000_000)),
            Arc::new(video("silent", "silent", 8_000_000)),
            Arc::new(video("second", "sound", 12_000_000)),
        ];
        let mut project = Project::new("p", "Talk");
        project.media = vec![asset("sound", true), asset("silent", false)];
        project.layers = vec![layer];

        let commands: Vec<_> = project.layers[0]
            .clips
            .iter()
            .filter_map(|clip| detach_command(&project, clip))
            .collect();
        assert_eq!(commands.len(), 2);
        let mut history = clipra_model::EditHistory::new(project.clone());
        let edited = history.apply(AllOf::new(commands)).unwrap();
        for (id, sounds) in [("detached", 0), ("first", 1), ("silent", 0), ("second", 1)] {
            assert_eq!(edited.linked_partners(id).len(), sounds, "{id}");
        }
        assert_eq!(*history.undo(), project);
        assert!(!history.can_undo());
    }

    /// Sound clips at `volumes`, "c0" on.
    fn clips_at(volumes: &[f32]) -> Vec<Clip> {
        volumes
            .iter()
            .enumerate()
            .map(|(i, &volume)| {
                let mut clip = Clip::new(format!("c{i}"), ClipType::Audio, 0, 4_000_000);
                clip.audio.volume = volume;
                clip
            })
            .collect()
    }

    /// A press of Mute with `clips` selected, their volumes written back; what they are then.
    fn press(clips: &mut [Clip], before: &mut HashMap<String, BeforeMute>) -> Vec<f32> {
        let volumes = mute_pressed(clips, before);
        for (clip, &volume) in clips.iter_mut().zip(&volumes) {
            clip.audio.volume = volume;
        }
        volumes
    }

    #[test]
    fn unmute_leaves_a_clip_that_was_silent_before_silent() {
        let (mut clips, mut before) = (clips_at(&[0.5, 0.0]), HashMap::new());
        assert_eq!(press(&mut clips, &mut before), [0.0, 0.0]);
        assert_eq!(press(&mut clips, &mut before), [0.5, 0.0]);
    }

    #[test]
    fn a_volume_from_an_earlier_mute_does_not_raise_a_clip_silenced_since() {
        let (mut clips, mut before) = (clips_at(&[0.5, 0.7]), HashMap::new());
        press(&mut clips[1..], &mut before);
        clips[1].audio.volume = 0.9;
        clips[1].audio.volume = 0.0;
        press(&mut clips, &mut before);
        assert_eq!(press(&mut clips, &mut before), [0.5, 0.0]);
    }

    #[test]
    fn unmute_raises_silent_clips_mute_never_took() {
        let mut before = HashMap::new();
        assert_eq!(press(&mut clips_at(&[0.0]), &mut before), [1.0]);
        let mut before = HashMap::new();
        assert_eq!(press(&mut clips_at(&[0.0, 0.0]), &mut before), [1.0, 1.0]);
    }

    #[test]
    fn unmute_gives_each_clip_its_own_volume() {
        let (mut clips, mut before) = (clips_at(&[0.5, 1.5]), HashMap::new());
        assert_eq!(press(&mut clips, &mut before), [0.0, 0.0]);
        assert_eq!(press(&mut clips, &mut before), [0.5, 1.5]);
    }

    #[test]
    fn any_clip_that_can_be_heard_decides_not_the_first() {
        // Detach audio and a rectangle: the silent video is first, its sound second.
        let (mut clips, mut before) = (clips_at(&[0.0, 0.5]), HashMap::new());
        assert_eq!(press(&mut clips, &mut before), [0.0, 0.0]);
        assert_eq!(press(&mut clips, &mut before), [0.0, 0.5]);
    }

    #[test]
    fn a_clip_muted_on_its_own_keeps_its_volume_for_its_own_unmute() {
        // A voice and music.
        let (mut clips, mut before) = (clips_at(&[1.0, 0.3]), HashMap::new());
        press(&mut clips[1..], &mut before);
        press(&mut clips, &mut before);
        assert_eq!(press(&mut clips, &mut before), [1.0, 0.0]);
        press(&mut clips[1..], &mut before);
        assert_eq!([clips[0].audio.volume, clips[1].audio.volume], [1.0, 0.3]);
    }

    #[test]
    fn a_clip_silent_before_the_last_mute_can_still_be_unmuted_alone() {
        let (mut clips, mut before) = (clips_at(&[0.5, 0.0]), HashMap::new());
        press(&mut clips, &mut before);
        press(&mut clips[1..], &mut before);
        assert_eq!([clips[0].audio.volume, clips[1].audio.volume], [0.0, 1.0]);
    }

    #[test]
    fn an_unmute_undone_or_refused_gives_the_same_again() {
        let (mut clips, mut before) = (clips_at(&[0.5, 0.0]), HashMap::new());
        press(&mut clips, &mut before);
        press(&mut clips, &mut before);
        // The undo of the Unmute.
        clips[0].audio.volume = 0.0;
        clips[1].audio.volume = 0.0;
        assert_eq!(press(&mut clips, &mut before), [0.5, 0.0]);
    }

    #[test]
    fn a_silent_clip_mute_never_took_goes_to_full_volume() {
        // To the button this is the second part of a clip split while muted, which has to
        // come back.
        let (mut clips, mut before) = (clips_at(&[0.5, 0.0]), HashMap::new());
        press(&mut clips[..1], &mut before);
        assert_eq!(press(&mut clips, &mut before), [0.5, 1.0]);
    }

    #[test]
    fn one_clip_that_can_be_heard_makes_the_button_mute() {
        assert!(heard([0.0, 0.5]));
        assert!(!heard([0.0, 0.001]));
        assert!(!heard([]));
    }
}
