//! The Audio library and the voiceover (#41, #70, spec section 11; mobile `AudioLibrary`,
//! `VoiceoverPanel` and the editor's voiceover): the project's sounds, top layer first (a click
//! selects one), Import (music from disk, added at the playhead), and Record voiceover, which
//! takes the library column: the input device, Record, then the time, a level meter, Stop and
//! Discard. What was recorded lands on the first free layer at the playhead, with AI voice
//! cleanup on.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use clipra_engine::import::inspect;
use clipra_engine::jobs::Priority;
use clipra_engine::voiceover::{Recording, SILENCE_DB};
use clipra_model::{
    AddSound, Clip, ClipType, EditCommand, EditRejected, MediaAsset, MediaRef, Project,
    VoiceCleanup, VoiceEngine, random_id,
};
use clipra_platform::{FileKind, pick_files};
use slint::{ComponentHandle, SharedString};

use crate::app::{Ui, post};
use crate::editor::{EditorVm, import_files, update_rows, with_editor};
use crate::labels;
use crate::tr::{tr, trf};
use crate::{ClipKind, EditorMessage, LibraryState, SoundView, VoiceoverStage};

/// About two seconds of levels on the meter (mobile `METER_LEVELS`).
const METER_LEVELS: usize = 40;
/// A voiceover is never shorter than a clip can be (mobile `MIN_VOICEOVER_US`).
const MIN_VOICEOVER_US: i64 = 100_000;

/// A sound in the Audio library.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sound {
    pub clip_id: String,
    pub name: String,
    pub details: String,
    pub kind: ClipKind,
    pub cleaned: bool,
}

/// The project's sounds, top layer first and in time order on each: voiceovers, music and the
/// sound of videos (a silent video isn't one).
pub(crate) fn sounds(project: &Project) -> Vec<Sound> {
    project
        .layers
        .iter()
        .rev()
        .flat_map(|layer| {
            let mut clips: Vec<&Clip> = layer.clips.iter().map(Arc::as_ref).collect();
            clips.sort_by_key(|c| c.start_us);
            clips
        })
        .filter_map(|clip| {
            let asset = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))?;
            let video = clip.r#type == ClipType::Video && asset.has_audio;
            if clip.r#type != ClipType::Audio && !video {
                return None;
            }
            let voice = clip.r#type == ClipType::Audio && asset.recorded;
            let kind = if voice {
                ClipKind::Voice
            } else if video {
                ClipKind::Video
            } else {
                ClipKind::Audio
            };
            let what = match kind {
                ClipKind::Voice => tr("Voice"),
                ClipKind::Audio => tr("Music"),
                _ => tr("Clip audio"),
            };
            let mut details = vec![what, labels::duration(clip.duration_us)];
            if voice {
                details.push(tr("recorded"));
            }
            Some(Sound {
                clip_id: clip.id.clone(),
                name: if video {
                    trf("{} audio", &[&asset.display_name])
                } else {
                    asset.display_name.clone()
                },
                details: details.join(" · "),
                kind,
                cleaned: clip.audio.voice_cleanup.is_some(),
            })
        })
        .collect()
}

/// The voiceover panel, while it is open (mobile `VoiceoverState`).
#[derive(Default)]
pub(crate) struct Voiceover {
    open: bool,
    recording: Option<Recording>,
    saving: bool,
    /// Where the recording started on the timeline.
    start_us: i64,
    /// The meter's last levels in dBFS, oldest first.
    levels: Vec<f32>,
}

impl Voiceover {
    pub(crate) fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    fn stage(&self) -> VoiceoverStage {
        match () {
            _ if self.saving => VoiceoverStage::Saving,
            _ if self.recording.is_some() => VoiceoverStage::Recording,
            _ if self.open => VoiceoverStage::Ready,
            _ => VoiceoverStage::Closed,
        }
    }
}

pub(super) struct AudioPanel {
    /// The clips the sound rows show, in order.
    clips: Vec<String>,
    pub(super) voiceover: Voiceover,
    /// The input devices, the default first, and the one picked (0: the default).
    devices: Vec<String>,
    device: usize,
    /// Where AI voice cleanup's DeepFilterNet model would be installed.
    deep_filter: PathBuf,
}

impl AudioPanel {
    pub(super) fn new(ui: &Rc<Ui>) -> Self {
        Self {
            clips: Vec::new(),
            voiceover: Voiceover::default(),
            devices: Vec::new(),
            device: 0,
            // The model store's folder of DeepFilterNet 3 (clipra-ml `ModelStore`).
            deep_filter: ui
                .ctx
                .dirs
                .models()
                .join("deepfilternet3")
                .join(".installed"),
        }
    }

    /// The engine a new voiceover is cleaned with: DeepFilterNet when it is downloaded, else
    /// RNNoise, which is built in (mobile `voiceoverClip`).
    fn engine(&self) -> VoiceEngine {
        if self.deep_filter.exists() {
            VoiceEngine::DeepFilterNet
        } else {
            VoiceEngine::RnNoise
        }
    }
}

/// The voiceover's name in the project: "voiceover.m4a", then "voiceover 2.m4a" and on (mobile
/// `voiceoverName`).
pub(crate) fn voiceover_name(project: &Project) -> String {
    let number = project.media.iter().filter(|m| m.recorded).count() + 1;
    if number == 1 {
        tr("voiceover.m4a")
    } else {
        trf("voiceover {}.m4a", &[&number])
    }
}

/// The clip of a voiceover recorded at `start_us`, with AI voice cleanup on (mobile
/// `voiceoverClip`).
pub(crate) fn voiceover_clip(asset: &MediaAsset, start_us: i64, engine: VoiceEngine) -> Clip {
    let length = asset.duration_us.max(MIN_VOICEOVER_US);
    let mut clip = Clip::new(random_id(), ClipType::Audio, start_us, length);
    clip.source = Some(MediaRef::new(asset.id.clone(), 0, length));
    clip.audio.voice_cleanup = Some(VoiceCleanup {
        engine,
        ..VoiceCleanup::default()
    });
    clip
}

/// Adds the recording's asset and puts its clip on the first free layer at its time.
struct PlaceVoiceover {
    asset: MediaAsset,
    clip: Clip,
}

impl EditCommand for PlaceVoiceover {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        AddSound::new(self.clip.clone()).apply(&project.with_asset(self.asset.clone()))
    }
}

impl EditorVm {
    pub(super) fn refresh_sounds(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let selected = self.selected();
        let sounds = sounds(&project);
        let rows: Vec<SoundView> = sounds
            .iter()
            .map(|s| SoundView {
                name: s.name.clone().into(),
                details: s.details.clone().into(),
                kind: s.kind,
                selected: selected.as_deref() == Some(s.clip_id.as_str()),
                cleaned: s.cleaned,
            })
            .collect();
        self.library.audio.clips = sounds.into_iter().map(|s| s.clip_id).collect();
        update_rows(&self.library.models.sounds, rows);
        self.show_voiceover(ui);
    }

    fn show_voiceover(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<LibraryState>();
        state.set_voiceover(self.library.audio.voiceover.stage());
        let devices: Vec<SharedString> = self
            .library
            .audio
            .devices
            .iter()
            .map(|d| d.as_str().into())
            .collect();
        update_rows(&self.library.models.input_devices, devices);
        state.set_input_device(self.library.audio.device as i32);
    }

    fn sound_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        if let Some(id) = usize::try_from(index)
            .ok()
            .and_then(|i| self.library.audio.clips.get(i))
            .cloned()
        {
            self.select(ui, id);
        }
    }

    /// Music from disk, added at the playhead on the first free layer (mobile `onPickAudio`).
    fn import_sound(&mut self) {
        let title = tr("Import sound");
        slint::spawn_local(async move {
            let files = pick_files(FileKind::Sound, &title, labels::file_type, true).await;
            crate::app::with_ui(|ui| import_files(ui, files));
        })
        .ok();
    }

    /// Opens the voiceover panel with the input devices.
    fn open_voiceover(&mut self, ui: &Rc<Ui>) {
        let audio = &mut self.library.audio;
        let picked = audio.devices.get(audio.device).cloned();
        audio.devices = Recording::devices();
        audio.device = picked
            .and_then(|p| audio.devices.iter().position(|d| *d == p))
            .unwrap_or(0);
        audio.voiceover.open = true;
        self.show_voiceover(ui);
    }

    /// Records from the playhead; the project plays along without sound.
    fn start_voiceover(&mut self, ui: &Rc<Ui>) {
        if self.library.audio.voiceover.recording.is_some() || self.library.audio.voiceover.saving {
            return;
        }
        if self.library.audio.devices.is_empty() {
            self.library.audio.devices = Recording::devices();
        }
        if self.library.audio.devices.is_empty() {
            self.say(ui, EditorMessage::NeedsMicrophone);
            return;
        }
        let audio = &self.library.audio;
        let device = (audio.device > 0)
            .then(|| audio.devices.get(audio.device).cloned())
            .flatten();
        let file = ui
            .ctx
            .dirs
            .recordings()
            .join(format!("voiceover-{}.m4a", random_id()));
        match Recording::start(file, device) {
            Ok(recording) => {
                let start = self.playhead();
                let voiceover = &mut self.library.audio.voiceover;
                voiceover.recording = Some(recording);
                voiceover.start_us = start;
                voiceover.levels.clear();
                self.play_silently(true);
                self.voiceover_tick(ui);
            }
            Err(e) => {
                log::warn!("no voiceover: {e}");
                self.say(ui, EditorMessage::MicrophoneUnavailable);
            }
        }
        self.show_voiceover(ui);
    }

    /// The time and the meter while recording.
    pub(super) fn voiceover_tick(&mut self, ui: &Rc<Ui>) {
        let voiceover = &mut self.library.audio.voiceover;
        let Some(recording) = &voiceover.recording else {
            return;
        };
        voiceover.levels.push(recording.peak_db());
        if voiceover.levels.len() > METER_LEVELS {
            let extra = voiceover.levels.len() - METER_LEVELS;
            voiceover.levels.drain(..extra);
        }
        let state = ui.window.global::<LibraryState>();
        state.set_recording_time(labels::timecode(recording.elapsed_us()).into());
        state.set_level(
            voiceover
                .levels
                .last()
                .copied()
                .unwrap_or(SILENCE_DB)
                .round() as i32,
        );
        update_rows(&self.library.models.levels, voiceover.levels.clone());
    }

    /// Stops and places the voiceover where recording started, on the first free layer above
    /// the main one, with AI voice cleanup on (mobile `stopRecording`). `now`: placed before
    /// this returns (the editor is closing).
    pub(super) fn stop_voiceover(&mut self, ui: &Rc<Ui>, now: bool) {
        let Some(recording) = self.library.audio.voiceover.recording.take() else {
            return;
        };
        self.play_silently(false);
        let start = self.library.audio.voiceover.start_us;
        let Some(file) = recording.stop() else {
            self.show_voiceover(ui);
            return;
        };
        let name = voiceover_name(&self.project());
        if now {
            let asset = inspect(&file).map_err(|e| e.to_string());
            self.place_voiceover(ui, asset, file, name, start);
            return;
        }
        self.library.audio.voiceover.saving = true;
        self.show_voiceover(ui);
        ui.ctx.jobs.add(
            format!("voiceover {}", file.display()),
            Priority::Now,
            move || {
                let asset = inspect(&file).map_err(|e| e.to_string());
                post(move |_| {
                    with_editor(|e, ui| e.place_voiceover(ui, asset, file, name, start));
                });
            },
        );
    }

    fn place_voiceover(
        &mut self,
        ui: &Rc<Ui>,
        asset: Result<MediaAsset, String>,
        file: PathBuf,
        name: String,
        start_us: i64,
    ) {
        let voiceover = &mut self.library.audio.voiceover;
        voiceover.saving = false;
        voiceover.open = false;
        match asset {
            Ok(mut asset) => {
                asset.display_name = name;
                asset.recorded = true;
                let clip = voiceover_clip(&asset, start_us, self.library.audio.engine());
                let id = clip.id.clone();
                if self.edit(ui, PlaceVoiceover { asset, clip }) {
                    self.select(ui, id);
                }
            }
            Err(e) => {
                log::warn!("can't read the voiceover {}: {e}", file.display());
                std::fs::remove_file(&file).ok();
                self.say(ui, EditorMessage::ImportFailed);
            }
        }
        self.show_voiceover(ui);
    }

    /// Throws the recording away and closes the panel.
    fn discard_voiceover(&mut self, ui: &Rc<Ui>) {
        let voiceover = &mut self.library.audio.voiceover;
        if let Some(recording) = voiceover.recording.take() {
            recording.cancel();
            self.play_silently(false);
        }
        self.library.audio.voiceover.open = false;
        self.show_voiceover(ui);
    }

    fn close_voiceover(&mut self, ui: &Rc<Ui>) {
        let voiceover = &mut self.library.audio.voiceover;
        if voiceover.recording.is_none() && !voiceover.saving {
            voiceover.open = false;
        }
        self.show_voiceover(ui);
    }
}

pub(super) fn bind(s: &LibraryState<'_>) {
    s.on_import_sound(|| with_editor(|e, _| e.import_sound()));
    s.on_sound_clicked(|i| with_editor(|e, ui| e.sound_clicked(ui, i)));
    s.on_record_voiceover(|| with_editor(|e, ui| e.open_voiceover(ui)));
    s.on_input_device_changed(|i| {
        with_editor(|e, _| e.library.audio.device = usize::try_from(i).unwrap_or(0));
    });
    s.on_voiceover_record(|| with_editor(|e, ui| e.start_voiceover(ui)));
    s.on_voiceover_stop(|| with_editor(|e, ui| e.stop_voiceover(ui, false)));
    s.on_voiceover_discard(|| with_editor(|e, ui| e.discard_voiceover(ui)));
    s.on_voiceover_close(|| with_editor(|e, ui| e.close_voiceover(ui)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AudioSettings, Layer, MediaKind, shared};

    fn asset(id: &str, name: &str, kind: MediaKind, recorded: bool) -> MediaAsset {
        let mut asset = MediaAsset::new(id, format!("file:///{id}"), kind);
        asset.display_name = name.into();
        asset.duration_us = 42_000_000;
        asset.has_audio = true;
        asset.recorded = recorded;
        asset
    }

    fn clip(id: &str, r#type: ClipType, start: i64, length: i64) -> Clip {
        let mut clip = Clip::new(id, r#type, start, length);
        clip.source = Some(MediaRef::new(id, 0, length));
        clip
    }

    /// Mobile `AudioLibraryTest`: the cleaned-up voiceover, the guitar, and the sound of
    /// sunset.mp4 and sintra.mp4; a silent video isn't listed.
    fn project() -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        let mut stamp = asset("stamp", "stamp.mp4", MediaKind::Video, false);
        stamp.has_audio = false;
        project.media = vec![
            asset("voice", "voiceover.m4a", MediaKind::Audio, true),
            asset("guitar", "lisbon-guitar.mp3", MediaKind::Audio, false),
            asset("sunset", "sunset.mp4", MediaKind::Video, false),
            asset("sintra", "sintra.mp4", MediaKind::Video, false),
            stamp,
        ];
        let layer = |id: &str, clips: Vec<Clip>| {
            let mut layer = Layer::new(id);
            layer.clips = shared(clips);
            layer
        };
        let mut voice = clip("voice", ClipType::Audio, 14_000_000, 9_000_000);
        voice.audio = AudioSettings {
            voice_cleanup: Some(VoiceCleanup::default()),
            ..AudioSettings::default()
        };
        project.layers = vec![
            layer("L1", vec![clip("guitar", ClipType::Audio, 0, 42_000_000)]),
            layer("L2", vec![voice]),
            layer(
                "L3",
                vec![
                    clip("sintra", ClipType::Video, 16_000_000, 7_000_000),
                    clip("sunset", ClipType::Video, 0, 9_000_000),
                ],
            ),
            layer("L4", vec![clip("stamp", ClipType::Video, 0, 3_000_000)]),
        ];
        project
    }

    #[test]
    fn tablet_audio_library() {
        let sounds = sounds(&project());
        let ids: Vec<&str> = sounds.iter().map(|s| s.clip_id.as_str()).collect();
        assert_eq!(ids, ["sunset", "sintra", "voice", "guitar"]);
        assert_eq!(sounds[2].details, "Voice · 0:09 · recorded");
        assert_eq!(sounds[2].kind, ClipKind::Voice);
        assert!(sounds[2].cleaned);
        assert_eq!(sounds[0].name, "sunset.mp4 audio");
        assert_eq!(sounds[0].details, "Clip audio · 0:09");
        assert_eq!(sounds[3].details, "Music · 0:42");
        assert!(!sounds[3].cleaned);
    }

    /// "voiceover.m4a", then "voiceover 2.m4a"; the clip starts where recording did, at least
    /// 0.1 s long, cleaned up.
    #[test]
    fn voiceovers() {
        assert_eq!(voiceover_name(&Project::new("p", "P")), "voiceover.m4a");
        assert_eq!(voiceover_name(&project()), "voiceover 2.m4a");
        let mut short = asset("v2", "voiceover 2.m4a", MediaKind::Audio, true);
        short.duration_us = 40_000;
        let clip = voiceover_clip(&short, 7_000_000, VoiceEngine::RnNoise);
        assert_eq!(clip.start_us, 7_000_000);
        assert_eq!(clip.duration_us, MIN_VOICEOVER_US);
        assert_eq!(clip.source.as_ref().unwrap().out_point_us, MIN_VOICEOVER_US);
        assert_eq!(
            clip.audio.voice_cleanup.map(|c| c.engine),
            Some(VoiceEngine::RnNoise)
        );
    }

    /// The recording lands on the first free layer at the playhead: L2 has the voiceover at
    /// 14 s, so one recorded at 2 s goes there, and one at 15 s on a free layer above.
    #[test]
    fn a_voiceover_lands_on_the_first_free_layer() {
        let project = project();
        let mut take = asset("take", "voiceover 2.m4a", MediaKind::Audio, true);
        take.duration_us = 3_000_000;
        let clip = voiceover_clip(&take, 2_000_000, VoiceEngine::RnNoise);
        let placed = PlaceVoiceover {
            asset: take.clone(),
            clip: clip.clone(),
        }
        .apply(&project)
        .unwrap();
        let (layer, _) = placed.find_clip(&clip.id).unwrap();
        assert!(placed.asset("take").is_some_and(|a| a.recorded));
        assert_eq!(layer.id, "L2");
        let later = voiceover_clip(&take, 15_000_000, VoiceEngine::RnNoise);
        let placed = PlaceVoiceover {
            asset: take,
            clip: later.clone(),
        }
        .apply(&project)
        .unwrap();
        let (layer, _) = placed.find_clip(&later.id).unwrap();
        assert_ne!(layer.id, "L2");
    }
}
