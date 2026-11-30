//! Auto captions (mobile #44, `CaptionsSetupViewModel`, `TranscriptionWorker`): what to listen
//! to, the spoken language, the Whisper model, the options, and the transcription, on its own
//! thread with progress and cancel. The transcripts and the captions made from them go into the
//! project as one undo step.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clipra_engine::transcribe::{TranscribeError, TranscribeRequest, transcribe};
use clipra_ml::{AiModel, ModelCatalog, ModelStore, decimal_size};
use clipra_model::{
    AllOf, CaptionOptions, Clip, ClipType, CreateCaptions, EditCommand, Project, SetTranscripts,
};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::languages::{self, AUTO, LANGUAGES};
use super::models::request_download;
use crate::app::{Ui, post};
use crate::editor::{EditorVm, with_editor};
use crate::tr::{tr, tr_n, trf};
use crate::{CaptionsListenTo, CaptionsOption, CaptionsState, EditorMessage, WhisperModelState};

/// Which clips Auto captions listens to (CaptionsSetup board).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ListenTo {
    #[default]
    MainClips,
    Voiceover,
    AllTracks,
}

/// Where a transcription stands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Transcription {
    #[default]
    Idle,
    Running(f32),
    Failed,
}

/// How often progress goes to the screen.
const PROGRESS_EVERY: Duration = Duration::from_millis(300);

/// The Auto captions choices and where the transcription stands.
pub(crate) struct Setup {
    pub listen_to: ListenTo,
    /// An ISO 639-1 code, or [`AUTO`].
    pub language: String,
    pub translate: bool,
    pub model_id: String,
    /// The options picked here; the project's until something is picked.
    pub options: Option<CaptionOptions>,
    pub transcription: Transcription,
    /// Generate was pressed before the model was on this machine.
    pub waiting_for_model: bool,
    /// The .srt picked to import held no captions.
    pub import_failed: bool,
    /// Stops the transcription under way.
    pub stop: Option<Arc<AtomicBool>>,
    /// Auto captions from Home: the dialog opens once the picked media is in the project.
    pub after_import: Option<usize>,
}

impl Setup {
    pub fn new(saved_model: Option<&str>) -> Self {
        let catalog = ModelCatalog::get();
        let model_id = saved_model
            .and_then(|id| catalog.whisper().into_iter().find(|m| m.id == id))
            .unwrap_or(&catalog.whisper_base)
            .id
            .clone();
        Self {
            listen_to: ListenTo::MainClips,
            language: AUTO.to_owned(),
            translate: false,
            model_id,
            options: None,
            transcription: Transcription::Idle,
            waiting_for_model: false,
            import_failed: false,
            stop: None,
            after_import: None,
        }
    }

    pub fn model(&self) -> &'static AiModel {
        let catalog = ModelCatalog::get();
        catalog
            .whisper()
            .into_iter()
            .find(|m| m.id == self.model_id)
            .unwrap_or(&catalog.whisper_base)
    }

    /// Whether Whisper or the wait for its model is under way.
    pub fn running(&self) -> bool {
        matches!(self.transcription, Transcription::Running(_)) || self.waiting_for_model
    }

    pub fn options(&self, project: &Project) -> CaptionOptions {
        self.options.unwrap_or(project.caption_options)
    }
}

/// The clips `listen_to` picks in `project`: the video clips with sound on the lowest layer that
/// has any (Main clips), sound clips (Voiceover), or every clip with sound (All tracks). Muted
/// layers are left out.
pub(crate) fn sources(project: &Project, listen_to: ListenTo) -> Vec<&Clip> {
    let has_sound = |clip: &Clip| {
        clip.source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))
            .is_some_and(|a| a.has_audio)
    };
    let video = |clip: &&Clip| clip.r#type == ClipType::Video && has_sound(clip);
    let sound = |clip: &&Clip| clip.r#type == ClipType::Audio && has_sound(clip);
    let layers = project.layers.iter().filter(|l| !l.muted);
    match listen_to {
        ListenTo::MainClips => layers
            .into_iter()
            .find(|l| l.clips.iter().any(|c| video(&c)))
            .map(|l| l.clips.iter().filter(video).collect())
            .unwrap_or_default(),
        ListenTo::Voiceover => layers.flat_map(|l| &l.clips).filter(sound).collect(),
        ListenTo::AllTracks => layers
            .flat_map(|l| &l.clips)
            .filter(|c| video(c) || sound(c))
            .collect(),
    }
}

/// The clips in `project` that captions were made from.
fn captioned(project: &Project) -> Vec<&Clip> {
    let ids: HashSet<String> = project
        .original_captions()
        .iter()
        .flat_map(|c| project.linked_partners(&c.id))
        .collect();
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| ids.contains(&c.id) && matches!(c.r#type, ClipType::Video | ClipType::Audio))
        .collect()
}

/// The clips that will be transcribed; `again` hears the clips with captions too, whatever
/// `listen_to` says (mobile #181, the tablet's Transcribe tab).
pub(crate) fn heard(project: &Project, listen_to: ListenTo, again: bool) -> Vec<&Clip> {
    let mut clips = sources(project, listen_to);
    if again {
        for clip in captioned(project) {
            if !clips.iter().any(|c| c.id == clip.id) {
                clips.push(clip);
            }
        }
    }
    clips
}

/// The captions there are from `clips`, which generating replaces (mobile #181).
pub(crate) fn replacing(project: &Project, clips: &[&Clip]) -> usize {
    let ids: HashSet<&str> = clips.iter().map(|c| c.id.as_str()).collect();
    project
        .original_captions()
        .iter()
        .filter(|caption| {
            project
                .linked_partners(&caption.id)
                .iter()
                .any(|id| ids.contains(id.as_str()))
        })
        .count()
}

/// The spike (mobile docs/spikes/whisper.md): Polish needs Small or larger.
pub(crate) fn polish_hint(language: &str, model: &AiModel) -> bool {
    let catalog = ModelCatalog::get();
    language == "pl" && (model.id == catalog.whisper_tiny.id || model.id == catalog.whisper_base.id)
}

impl EditorVm {
    fn model_store(ui: &Rc<Ui>) -> ModelStore {
        ModelStore::new(ui.ctx.dirs.models())
    }

    /// Whether the clips with captions are heard again: in the Transcribe tab, not the dialog.
    fn hears_again(ui: &Rc<Ui>) -> bool {
        !ui.window.global::<CaptionsState>().get_setup_open()
    }

    /// Fills Auto captions: the dialog and the Transcribe tab.
    pub(super) fn refresh_setup(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<CaptionsState>();
        let setup = &self.captions.setup;
        let store = Self::model_store(ui);
        let model = setup.model();
        let installed = store.is_installed(model);
        let catalog = ModelCatalog::get();
        let notes = [
            (
                &catalog.whisper_tiny.id,
                tr("Fastest, rough on accents and noise"),
            ),
            (
                &catalog.whisper_base.id,
                tr("Good balance for most computers"),
            ),
            (
                &catalog.whisper_small.id,
                tr("More accurate, a few times slower"),
            ),
            (
                &catalog.whisper_large_turbo.id,
                tr("Quantized. Most accurate, needs a fast GPU"),
            ),
        ];
        let models: Vec<crate::WhisperModelView> = catalog
            .whisper()
            .into_iter()
            .map(|m| {
                let installed = store.is_installed(m);
                let bytes = if installed {
                    store.bytes_on_disk(m)
                } else {
                    m.download_bytes()
                };
                crate::WhisperModelView {
                    name: m.name.clone().into(),
                    size: decimal_size(bytes).into(),
                    note: notes
                        .iter()
                        .find(|(id, _)| **id == m.id)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_default()
                        .into(),
                    recommended: m.is_default,
                    state: if installed {
                        WhisperModelState::Installed
                    } else {
                        WhisperModelState::Missing
                    },
                    percent: 0,
                }
            })
            .collect();
        let index = catalog
            .whisper()
            .iter()
            .position(|m| m.id == model.id)
            .unwrap_or(1);
        state.set_models(ModelRc::new(VecModel::from(models)));
        state.set_model(index as i32);
        state.set_listen_to(match setup.listen_to {
            ListenTo::MainClips => CaptionsListenTo::MainClips,
            ListenTo::Voiceover => CaptionsListenTo::Voiceover,
            ListenTo::AllTracks => CaptionsListenTo::AllTracks,
        });
        state.set_language(languages::name(&setup.language).into());
        state.set_translate_to_english(setup.translate);
        state.set_polish_hint(polish_hint(&setup.language, model));
        let options = setup.options(&project);
        state.set_highlight_words(options.highlight_words);
        state.set_remove_fillers(options.remove_fillers);
        state.set_new_layer(options.new_layer);

        let again = Self::hears_again(ui);
        let clips = heard(&project, setup.listen_to, again);
        let running = setup.running();
        let idle = if !again {
            tr("Generate captions")
        } else if project.original_captions().is_empty() {
            trf("Generate with {}", &[&model.name])
        } else {
            trf("Regenerate with {}", &[&model.name])
        };
        let generate = match setup.transcription {
            Transcription::Running(p) => trf("Transcribing… {}%", &[&((p * 100.0) as i32)]),
            _ if setup.waiting_for_model => tr("Waiting for the model…"),
            _ if !installed => trf(
                "Download {} and generate",
                &[&decimal_size(model.download_bytes())],
            ),
            _ => idle,
        };
        state.set_generate_text(generate.into());
        state.set_running(running);
        state.set_generate_enabled(!running && !clips.is_empty());
        let failed = setup.transcription == Transcription::Failed && !running;
        let replaced = replacing(&project, &clips);
        let (note, warning) = if setup.import_failed {
            (tr("Couldn't read captions from that file"), true)
        } else if clips.is_empty() {
            (tr("No clips with sound to listen to"), false)
        } else if failed {
            (tr("Transcription failed. Try again."), true)
        } else if replaced > 0 && !running {
            (
                tr_n(
                    "Replaces the caption made from these clips, edits included",
                    "Replaces the {n} captions made from these clips, edits included",
                    replaced as i64,
                ),
                false,
            )
        } else {
            (String::new(), false)
        };
        state.set_note(note.into());
        state.set_note_warning(warning);
    }

    pub(super) fn set_listen_to(&mut self, ui: &Rc<Ui>, listen_to: CaptionsListenTo) {
        self.captions.setup.listen_to = match listen_to {
            CaptionsListenTo::MainClips => ListenTo::MainClips,
            CaptionsListenTo::Voiceover => ListenTo::Voiceover,
            CaptionsListenTo::AllTracks => ListenTo::AllTracks,
        };
        self.refresh_setup(ui);
    }

    pub(super) fn pick_language(&mut self, ui: &Rc<Ui>, index: i32) {
        if let Some(code) = usize::try_from(index).ok().and_then(|i| LANGUAGES.get(i)) {
            self.captions.setup.language = (*code).to_owned();
        }
        self.refresh_setup(ui);
    }

    pub(super) fn set_translate_to_english(&mut self, ui: &Rc<Ui>, on: bool) {
        self.captions.setup.translate = on;
        self.refresh_setup(ui);
    }

    pub(super) fn set_option(&mut self, ui: &Rc<Ui>, option: CaptionsOption, on: bool) {
        let mut options = self.captions.setup.options(&self.project());
        match option {
            CaptionsOption::HighlightWords => options.highlight_words = on,
            CaptionsOption::RemoveFillers => options.remove_fillers = on,
            CaptionsOption::NewLayer => options.new_layer = on,
        }
        self.captions.setup.options = Some(options);
        self.refresh_setup(ui);
    }

    /// Picks the Whisper model, kept for the next time.
    pub(super) fn pick_model(&mut self, ui: &Rc<Ui>, index: i32) {
        let catalog = ModelCatalog::get();
        let Some(model) = usize::try_from(index)
            .ok()
            .and_then(|i| catalog.whisper().get(i).copied())
        else {
            return;
        };
        self.captions.setup.model_id = model.id.clone();
        self.captions.setup.waiting_for_model = false;
        let mut settings = ui.ctx.settings.borrow_mut();
        settings.caption_model = Some(model.id.clone());
        if let Err(e) = settings.save(&ui.ctx.dirs.settings_file()) {
            log::warn!("can't save the settings: {e}");
        }
        drop(settings);
        self.refresh_setup(ui);
    }

    /// Asks for the model at `index` to be downloaded, without generating.
    pub(super) fn get_model(&mut self, ui: &Rc<Ui>, index: i32) {
        let catalog = ModelCatalog::get();
        if let Some(model) = usize::try_from(index)
            .ok()
            .and_then(|i| catalog.whisper().get(i).copied())
        {
            request_download(ui, model);
        }
    }

    /// Generates captions; a model that is not on this machine is asked for first, and
    /// generating starts once it is installed.
    pub(super) fn generate(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let setup = &self.captions.setup;
        if setup.running() {
            return;
        }
        let clips = heard(&project, setup.listen_to, Self::hears_again(ui));
        if clips.is_empty() {
            return;
        }
        let model = setup.model();
        if !Self::model_store(ui).is_installed(model) {
            self.captions.setup.waiting_for_model = true;
            request_download(ui, model);
            self.refresh_setup(ui);
            return;
        }
        self.start_transcription(ui);
    }

    /// Starts transcribing on its own thread; the result comes back as one undo step.
    fn start_transcription(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let again = Self::hears_again(ui);
        let setup = &mut self.captions.setup;
        let clip_ids: Vec<String> = heard(&project, setup.listen_to, again)
            .iter()
            .map(|c| c.id.clone())
            .collect();
        let model = setup.model();
        let Some(model_path) = model
            .download
            .as_ref()
            .and_then(|f| Self::model_store(ui).file(model, f.installed_name()))
        else {
            setup.transcription = Transcription::Failed;
            self.refresh_setup(ui);
            return;
        };
        let request = TranscribeRequest {
            clip_ids: clip_ids.clone(),
            model_id: model.id.clone(),
            model_path,
            language: setup.language.clone(),
            translate: setup.translate,
            use_gpu: ui.ctx.settings.borrow().use_gpu,
        };
        let options = setup.options(&project);
        let stop = Arc::new(AtomicBool::new(false));
        setup.stop = Some(stop.clone());
        setup.waiting_for_model = false;
        setup.import_failed = false;
        setup.transcription = Transcription::Running(0.0);
        self.refresh_setup(ui);
        let spawned = std::thread::Builder::new()
            .name("transcribe".into())
            .spawn(move || {
                let mut last = Instant::now();
                let result = transcribe(
                    &project,
                    &request,
                    &mut |p| {
                        if last.elapsed() >= PROGRESS_EVERY {
                            last = Instant::now();
                            post(move |_| {
                                with_editor(|e, ui| {
                                    if matches!(
                                        e.captions.setup.transcription,
                                        Transcription::Running(_)
                                    ) {
                                        e.captions.setup.transcription = Transcription::Running(p);
                                        e.refresh_setup(ui);
                                    }
                                })
                            });
                        }
                    },
                    &stop,
                );
                post(move |_| with_editor(|e, ui| e.transcribed(ui, result, clip_ids, options)));
            });
        if let Err(e) = spawned {
            log::warn!("can't start transcribing: {e}");
            self.captions.setup.transcription = Transcription::Failed;
            self.refresh_setup(ui);
        }
    }

    /// The transcription ended: its transcripts and captions go into the project.
    fn transcribed(
        &mut self,
        ui: &Rc<Ui>,
        result: Result<Vec<clipra_model::Transcript>, TranscribeError>,
        clip_ids: Vec<String>,
        options: CaptionOptions,
    ) {
        self.captions.setup.stop = None;
        match result {
            Ok(transcripts) => {
                self.captions.setup.transcription = Transcription::Idle;
                let words: usize = transcripts.iter().map(|t| t.words.len()).sum();
                log::info!("transcribed {words} words");
                let commands: Vec<Box<dyn EditCommand>> = vec![
                    Box::new(SetTranscripts::new(transcripts, options)),
                    Box::new(CreateCaptions::new(clip_ids)),
                ];
                if self.edit(ui, AllOf::new(commands)) {
                    let state = ui.window.global::<CaptionsState>();
                    state.set_setup_open(false);
                    state.set_tab(crate::CaptionsTab::Style);
                    ui.window
                        .global::<crate::EditorState>()
                        .set_tool(crate::EditorTool::Captions);
                }
            }
            Err(TranscribeError::Cancelled) => {
                self.captions.setup.transcription = Transcription::Idle;
            }
            Err(e) => {
                log::warn!("transcription failed: {e}");
                self.captions.setup.transcription = Transcription::Failed;
            }
        }
        self.refresh(ui);
    }

    /// Stops the transcription under way, or the wait for its model.
    pub(super) fn cancel_transcription(&mut self, ui: &Rc<Ui>) {
        let setup = &mut self.captions.setup;
        setup.waiting_for_model = false;
        if let Some(stop) = setup.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        setup.transcription = Transcription::Idle;
        self.refresh_setup(ui);
    }

    /// Generates once the model asked for is installed.
    pub(super) fn check_model(&mut self, ui: &Rc<Ui>) {
        let setup = &self.captions.setup;
        if setup.waiting_for_model && Self::model_store(ui).is_installed(setup.model()) {
            self.captions.setup.waiting_for_model = false;
            self.start_transcription(ui);
        }
    }

    /// Opens Auto captions over the editor, or says to add a clip with sound first.
    pub(crate) fn open_auto_captions(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<CaptionsState>();
        if sources(&project, ListenTo::AllTracks).is_empty() {
            self.say(ui, EditorMessage::NeedsSound);
            return;
        }
        state.set_setup_open(true);
        self.captions.setup.import_failed = false;
        self.refresh_setup(ui);
    }

    /// After Auto captions on Home: once the media picked is in the project, Auto captions
    /// opens when it brings sound; otherwise the editor says to add a clip with sound first.
    pub(super) fn check_after_import(&mut self, ui: &Rc<Ui>) {
        let Some(files) = self.captions.setup.after_import else {
            return;
        };
        let project = self.project();
        let sound = project.media.iter().any(|m| m.has_audio);
        if sound {
            self.captions.setup.after_import = None;
            self.open_auto_captions(ui);
        } else if project.media.len() >= files {
            self.captions.setup.after_import = None;
            self.say(ui, EditorMessage::NeedsSound);
        }
    }
}

#[cfg(test)]
mod tests {
    use clipra_model::{
        CaptionSpec, Clip, ClipType, Layer, LinkGroup, MediaAsset, MediaKind, MediaRef, Project,
        Word,
    };

    use super::*;

    fn clip(id: &str, media: &str, r#type: ClipType) -> Clip {
        let mut clip = Clip::new(id, r#type, 0, 5_000_000);
        clip.source = Some(MediaRef::new(media, 0, 5_000_000));
        clip
    }

    fn asset(id: &str, kind: MediaKind, has_audio: bool) -> MediaAsset {
        let mut asset = MediaAsset::new(id, format!("file:///{id}"), kind);
        asset.has_audio = has_audio;
        asset
    }

    /// The mobile `CaptionsSetupScreenTest` project.
    fn project() -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        project.media = vec![
            asset("talk", MediaKind::Video, true),
            asset("view", MediaKind::Video, false),
            asset("voice", MediaKind::Audio, true),
        ];
        project.layers = vec![
            Layer {
                clips: vec![
                    clip("a", "talk", ClipType::Video),
                    clip("b", "view", ClipType::Video),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![clip("c", "talk", ClipType::Video)],
                ..Layer::new("L2")
            },
            Layer {
                clips: vec![clip("d", "voice", ClipType::Audio)],
                ..Layer::new("L3")
            },
        ];
        project
    }

    fn ids(clips: &[&Clip]) -> Vec<String> {
        clips.iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn sources_follow_listen_to() {
        let project = project();
        assert_eq!(vec!["a"], ids(&sources(&project, ListenTo::MainClips)));
        assert_eq!(vec!["d"], ids(&sources(&project, ListenTo::Voiceover)));
        assert_eq!(
            vec!["a", "c", "d"],
            ids(&sources(&project, ListenTo::AllTracks))
        );
        let mut muted = project.clone();
        muted.layers[0].muted = true;
        assert_eq!(vec!["c"], ids(&sources(&muted, ListenTo::MainClips)));
    }

    /// With captions made before from the clips listened to, generating replaces them.
    #[test]
    fn generating_again_replaces_the_captions() {
        let mut captioned = project();
        let caption = Clip {
            caption: Some(CaptionSpec::new(vec![Word::new("Hello", 0, 500_000)])),
            ..Clip::new("cap", ClipType::Caption, 0, 2_000_000)
        };
        captioned.layers.push(Layer {
            clips: vec![caption],
            ..Layer::new("L4")
        });
        captioned.links = vec![LinkGroup {
            id: "g".into(),
            clip_ids: vec!["a".into(), "cap".into()],
        }];
        let main = sources(&captioned, ListenTo::MainClips);
        assert_eq!(1, replacing(&captioned, &main));
        // Listening to the voiceover leaves that caption be.
        let voice = sources(&captioned, ListenTo::Voiceover);
        assert_eq!(0, replacing(&captioned, &voice));
        // The Transcribe tab hears the captioned clip again too.
        assert_eq!(
            vec!["d", "a"],
            ids(&heard(&captioned, ListenTo::Voiceover, true))
        );
    }

    #[test]
    fn polish_suggests_a_larger_model() {
        let catalog = ModelCatalog::get();
        assert!(polish_hint("pl", &catalog.whisper_base));
        assert!(polish_hint("pl", &catalog.whisper_tiny));
        assert!(!polish_hint("pl", &catalog.whisper_small));
        assert!(!polish_hint("en", &catalog.whisper_base));
    }

    #[test]
    fn the_saved_model_is_used_and_base_by_default() {
        assert_eq!(
            "whisper-small",
            Setup::new(Some("whisper-small")).model().id
        );
        assert_eq!("whisper-base", Setup::new(None).model().id);
        assert_eq!("whisper-base", Setup::new(Some("gone")).model().id);
    }
}
