//! The Captions place of the editor (spec sections 12 and 13; mobile `feature:captions`): Auto
//! captions with whisper.cpp on the GPU, the transcript with caption editing and the captions'
//! look, offline translation with Marian, and Edit by text. The view models live here as
//! `impl EditorVm` blocks; `CaptionsState` (ui/captions/captions.slint) is what they fill.

use std::rc::Rc;
use std::time::{Duration, Instant};

use clipra_model::CutChoices;
use slint::ComponentHandle;

use crate::app::{Ui, with_ui};
use crate::editor::{EditorVm, with_editor};
use crate::{CaptionsState, EditorState, EditorTool};

mod edit;
mod edit_by_text;
mod languages;
mod models;
mod setup;
mod srt_files;
mod translate;

/// How often a model asked for is looked for.
const MODEL_CHECK: Duration = Duration::from_secs(1);

/// What the captions screens keep between refreshes; the project holds the rest.
pub struct CaptionsVm {
    setup: setup::Setup,
    editing: edit::Editing,
    sheet: Option<translate::Sheet>,
    choices: CutChoices,
    /// The token Edit by text last marked as spoken.
    spoken: Option<String>,
    /// The tool last seen, to fill the panels when Captions opens.
    tool: Option<EditorTool>,
    /// The playhead the panels last followed.
    followed_us: i64,
    models_checked: Instant,
}

impl CaptionsVm {
    pub fn new(ui: &Rc<Ui>) -> Self {
        let state = ui.window.global::<CaptionsState>();
        state.set_setup_open(false);
        state.set_edit_by_text(false);
        state.set_translate_open(false);
        state.set_ask_import(false);
        state.set_searching(false);
        state.set_tab(crate::CaptionsTab::Style);
        let saved = ui.ctx.settings.borrow().caption_model.clone();
        Self {
            setup: setup::Setup::new(saved.as_deref()),
            editing: edit::Editing::default(),
            sheet: None,
            choices: CutChoices::default(),
            spoken: None,
            tool: None,
            followed_us: -1,
            models_checked: Instant::now(),
        }
    }

    /// Stops the transcription and translation under way; the editor is closing.
    pub fn stop(&mut self) {
        for stop in [
            self.setup.stop.take(),
            self.sheet.as_mut().and_then(|s| s.stop.take()),
        ]
        .into_iter()
        .flatten()
        {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl EditorVm {
    /// Fills the captions panels and dialogs that are on screen.
    pub(crate) fn refresh_captions(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<CaptionsState>();
        let captions = ui.window.global::<EditorState>().get_tool() == EditorTool::Captions;
        self.check_after_import(ui);
        if captions || state.get_setup_open() {
            self.refresh_setup(ui);
        }
        if captions {
            self.refresh_transcript(ui);
        }
        self.refresh_edit_by_text(ui);
        self.refresh_translate(ui);
    }

    /// Follows the playhead and the tool, and goes on once a model asked for is installed;
    /// called with the preview's timer.
    pub(crate) fn tick_captions(&mut self, ui: &Rc<Ui>) {
        let tool = ui.window.global::<EditorState>().get_tool();
        let state = ui.window.global::<CaptionsState>();
        if self.captions.tool != Some(tool) {
            self.captions.tool = Some(tool);
            if tool != EditorTool::Captions && state.get_edit_by_text() {
                state.set_edit_by_text(false);
            }
            self.refresh_captions(ui);
        }
        let playhead = self.playhead();
        if tool == EditorTool::Captions && playhead != self.captions.followed_us {
            self.captions.followed_us = playhead;
            if state.get_edit_by_text() {
                self.follow_words(ui);
            } else {
                self.follow_captions(ui);
            }
        }
        self.tick_editing(ui);
        if self.captions.models_checked.elapsed() >= MODEL_CHECK {
            self.captions.models_checked = Instant::now();
            self.check_model(ui);
            self.check_translation_models(ui);
        }
    }
}

/// Auto captions on Home (spec section 2): the editor opens on Captions with the file dialog;
/// once the media picked is in the project, Auto captions opens over the editor when it brings
/// sound, and the editor says to add a clip with sound first when it doesn't.
pub(crate) fn start_from_home(ui: &Rc<Ui>) {
    ui.window
        .global::<EditorState>()
        .set_tool(EditorTool::Captions);
    let title = crate::tr::tr("Import media");
    slint::spawn_local(async move {
        let files = clipra_platform::pick_files(
            clipra_platform::FileKind::Media,
            &title,
            crate::labels::file_type,
            true,
        )
        .await;
        if files.is_empty() {
            return;
        }
        with_ui(|ui| {
            if let Some(e) = ui.editor.borrow_mut().as_mut() {
                e.captions.setup.after_import = Some(files.len());
            }
            crate::editor::import_files(ui, files);
        });
    })
    .ok();
}

/// Connects the captions callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<CaptionsState>();

    // The transcript.
    state.on_caption_clicked(|row| with_editor(|e, ui| e.caption_clicked(ui, row)));
    state.on_word_clicked(|row, index| with_editor(|e, ui| e.word_clicked(ui, row, index)));
    state.on_first_to_check(|| with_editor(|e, ui| e.first_to_check(ui)));
    state.on_show_language(|index| with_editor(|e, ui| e.show_language(ui, index)));
    state.on_save_srt(|| with_editor(|e, ui| e.save_srt(ui)));
    state.on_import_srt(|| with_editor(|e, ui| e.import_srt(ui)));
    state.on_confirm_import(|| with_editor(|e, ui| e.confirm_import(ui)));
    state.on_cancel_import(|| with_editor(|e, ui| e.cancel_import(ui)));
    state.on_auto_captions(|| with_editor(|e, ui| e.open_auto_captions(ui)));
    state.on_save_word(|text| with_editor(|e, ui| e.save_word(ui, &text)));
    state.on_split_word(|| with_editor(|e, ui| e.split_at_word(ui)));
    state.on_merge_word(|| with_editor(|e, ui| e.merge_at_word(ui)));
    state.on_close_word(|| with_editor(|e, ui| e.close_word(ui)));
    state.on_toggle_search(|| with_editor(|e, ui| e.toggle_search(ui)));
    state.on_find_changed(|text| with_editor(|e, ui| e.find_changed(ui, &text)));
    state.on_replace_all(|text| with_editor(|e, ui| e.replace_all(ui, &text)));
    state.on_split_caption(|| with_editor(|e, ui| e.split_caption_here(ui)));
    state.on_merge_caption(|| with_editor(|e, ui| e.merge_caption_here(ui)));

    // The look.
    state.on_tab_changed(|_| with_editor(|e, ui| e.refresh_captions(ui)));
    state.on_style_changed(|style| with_editor(|e, ui| e.set_caption_style(ui, style)));
    state.on_position_changed(|position| with_editor(|e, ui| e.set_caption_position(ui, position)));
    state.on_scale_changed(|scale| with_editor(|e, ui| e.scale_moved(ui, scale)));
    state.on_max_two_lines_changed(|on| with_editor(|e, ui| e.set_max_two_lines(ui, on)));

    // Auto captions.
    state.on_listen_to_changed(|listen| with_editor(|e, ui| e.set_listen_to(ui, listen)));
    state.on_language_picked(|index| with_editor(|e, ui| e.pick_language(ui, index)));
    state.on_translate_to_english_changed(|on| {
        with_editor(|e, ui| e.set_translate_to_english(ui, on))
    });
    state.on_model_picked(|index| with_editor(|e, ui| e.pick_model(ui, index)));
    state.on_model_get(|index| with_editor(|e, ui| e.get_model(ui, index)));
    state.on_option_changed(|option, on| with_editor(|e, ui| e.set_option(ui, option, on)));
    state.on_generate(|| with_editor(|e, ui| e.generate(ui)));
    state.on_cancel(|| with_editor(|e, ui| e.cancel_transcription(ui)));
    state.on_close_setup(|| {
        with_editor(|e, ui| {
            ui.window.global::<CaptionsState>().set_setup_open(false);
            e.captions.setup.import_failed = false;
            e.captions.setup.import_locked = false;
            e.refresh_captions(ui);
            ui.window.invoke_focus_shortcuts();
        })
    });
    state.on_import_srt_instead(|| with_editor(|e, ui| e.pick_srt(ui)));

    // Translate offline.
    state.on_open_translate(|| with_editor(|e, ui| e.open_translate(ui)));
    state.on_pick_source(|index| with_editor(|e, ui| e.pick_source(ui, index)));
    state.on_translate_to(|index| with_editor(|e, ui| e.translate_to(ui, index)));
    state.on_close_translate(|| {
        with_editor(|e, ui| {
            e.close_translate(ui);
            ui.window.invoke_focus_shortcuts();
        })
    });

    // Edit by text.
    state.on_open_edit_by_text(|| with_editor(|e, ui| e.open_edit_by_text(ui)));
    state.on_close_edit_by_text(|| with_editor(|e, ui| e.close_edit_by_text(ui)));
    state.on_fillers_changed(|on| with_editor(|e, ui| e.set_cut_fillers(ui, on)));
    state.on_pauses_changed(|on| with_editor(|e, ui| e.set_cut_pauses(ui, on)));
    state.on_threshold_changed(|seconds| with_editor(|e, ui| e.set_threshold(ui, seconds)));
    state.on_token_clicked(|source, index| with_editor(|e, ui| e.token_clicked(ui, source, index)));
    state.on_restore_all(|| with_editor(|e, ui| e.restore_all(ui)));
    state.on_make_cuts(|| with_editor(|e, ui| e.make_cuts(ui)));
}
