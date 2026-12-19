//! The captions (mobile #45, #46, `CaptionsEditViewModel`, `CaptionsTranscriptPanel`,
//! `CaptionsInspectorPanel`): the transcript with the words to check, editing a word, split and
//! merge, search and replace, the look every caption shares, and .srt in and out.

use std::rc::Rc;
use std::time::{Duration, Instant};

use clipra_model::captions::CaptionStyles;
use clipra_model::{
    CaptionPosition, CaptionStyle, CaptionText, Clip, EditCaptionWord, ImportCaptions,
    MergeCaptions, Project, ReplaceInCaptions, SetCaptionLook, ShowCaptionLanguage, SplitCaption,
};
use clipra_platform::{FileKind, pick_files, pick_save_path};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::languages;
use super::srt_files;
use crate::app::{Ui, with_ui};
use crate::editor::{EditorVm, with_editor};
use crate::tr::{tr, tr_n, trf};
use crate::{
    CaptionLanguageView, CaptionRowView, CaptionWordView, CaptionsPositionKind, CaptionsState,
    CaptionsStyleKind, EditorMessage,
};

/// Below this, a word is underlined to check (mobile docs/spikes/whisper.md).
pub(crate) const LOW_CONFIDENCE: f32 = 0.5;

/// How long a note stays.
const MESSAGE_TIME: Duration = Duration::from_secs(4);

/// The size is made once the slider rests this long, as one undo step.
const SCALE_SETTLE: Duration = Duration::from_millis(350);

/// A word picked to edit: its caption and where it is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WordPick {
    pub clip_id: String,
    pub index: usize,
}

/// What the captions screens keep between refreshes.
#[derive(Default)]
pub(crate) struct Editing {
    pub pick: Option<WordPick>,
    /// The search text while search is open.
    pub find: Option<String>,
    /// The size on the slider, and when it last moved.
    pub pending_scale: Option<(f32, Instant)>,
    /// A short note, and since when it shows.
    pub message: Option<(String, Instant)>,
    /// The captions in the transcript, by row.
    pub rows: Vec<String>,
    /// The row under the playhead last shown.
    pub active: Option<usize>,
}

/// The language shown: "" for the captions as heard, or a translation's.
pub(crate) fn shown_language(project: &Project) -> String {
    project.shown_caption_language().unwrap_or_default()
}

/// The caption clips in the language shown, in time order.
pub(crate) fn captions(project: &Project) -> Vec<&Clip> {
    project
        .captions_in(&shown_language(project))
        .into_iter()
        .filter(|c| c.caption.is_some())
        .collect()
}

/// Words Whisper was unsure of, to check.
pub(crate) fn words_to_check(captions: &[&Clip]) -> usize {
    captions
        .iter()
        .filter_map(|c| c.caption.as_ref())
        .map(|c| {
            c.words
                .iter()
                .filter(|w| w.confidence < LOW_CONFIDENCE)
                .count()
        })
        .sum()
}

/// The first word to check, in time order.
pub(crate) fn first_to_check(captions: &[&Clip]) -> Option<WordPick> {
    captions.iter().find_map(|clip| {
        let index = clip
            .caption
            .as_ref()?
            .words
            .iter()
            .position(|w| w.confidence < LOW_CONFIDENCE)?;
        Some(WordPick {
            clip_id: clip.id.clone(),
            index,
        })
    })
}

/// How many captions an .srt import replaces (mobile #233): the captions as heard (or a
/// translation's, when there are none); the translations go with them.
pub(crate) fn import_replaces(project: &Project) -> usize {
    let originals = project.original_captions().len();
    if originals > 0 {
        return originals;
    }
    project
        .translated_caption_languages()
        .iter()
        .map(|l| project.captions_in(l).len())
        .max()
        .unwrap_or(0)
}

/// 00:08.30 (minutes, seconds, hundredths), or 00:08.3 with `tenths`.
pub(crate) fn clock(us: i64, tenths: bool) -> String {
    let minutes = us / 60_000_000;
    let seconds = us / 1_000_000 % 60;
    if tenths {
        format!("{minutes:02}:{seconds:02}.{}", us / 100_000 % 10)
    } else {
        format!("{minutes:02}:{seconds:02}.{:02}", us / 10_000 % 100)
    }
}

/// Where Split caption splits `clip` with the playhead at `at_us`: at the first word starting at
/// or after it, when that is not the first word.
pub(crate) fn split_index(clip: &Clip, at_us: i64) -> Option<usize> {
    let words = &clip.caption.as_ref()?.words;
    let at = at_us - clip.start_us;
    words
        .iter()
        .position(|w| w.start_us >= at)
        .filter(|&i| i > 0)
}

/// The match count shown beside Replace all: "" before typing (so a search shows nothing to
/// replace until there is a query), then "0 matches", "1 match", "3 matches".
pub(crate) fn matches_text(query: &str, matches: usize) -> String {
    if query.trim().is_empty() {
        String::new()
    } else {
        tr_n("{n} match", "{n} matches", matches as i64)
    }
}

fn style_kind(style: CaptionStyle) -> CaptionsStyleKind {
    match style {
        CaptionStyle::Clean => CaptionsStyleKind::Clean,
        CaptionStyle::BoldPop => CaptionsStyleKind::BoldPop,
        CaptionStyle::Boxed => CaptionsStyleKind::Boxed,
        CaptionStyle::Karaoke => CaptionsStyleKind::Karaoke,
        CaptionStyle::Minimal => CaptionsStyleKind::Minimal,
    }
}

fn position_kind(position: CaptionPosition) -> CaptionsPositionKind {
    match position {
        CaptionPosition::Top => CaptionsPositionKind::Top,
        CaptionPosition::Middle => CaptionsPositionKind::Middle,
        CaptionPosition::Bottom => CaptionsPositionKind::Bottom,
    }
}

impl EditorVm {
    /// Fills the transcript and the look from the project.
    pub(super) fn refresh_transcript(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<CaptionsState>();
        let captions = captions(&project);
        let editing = &mut self.captions.editing;
        // A picked word that is gone is let go.
        if let Some(pick) = &editing.pick {
            let alive = captions.iter().any(|c| {
                c.id == pick.clip_id
                    && c.caption
                        .as_ref()
                        .is_some_and(|s| pick.index < s.words.len())
            });
            if !alive {
                editing.pick = None;
            }
        }
        editing.rows = captions.iter().map(|c| c.id.clone()).collect();
        let playhead = self.playhead();
        let query = self.captions.editing.find.clone().unwrap_or_default();
        let pick = self.captions.editing.pick.clone();
        let mut active = None;
        let rows: Vec<CaptionRowView> = captions
            .iter()
            .enumerate()
            .map(|(row, clip)| {
                let words = &clip.caption.as_ref().expect("a caption").words;
                let found: Vec<usize> = CaptionText::matches(words, &query)
                    .into_iter()
                    .flatten()
                    .collect();
                let on = (clip.start_us..clip.end_us()).contains(&playhead);
                if on && active.is_none() {
                    active = Some(row);
                }
                CaptionRowView {
                    time: format!(
                        "{} → {}",
                        clock(clip.start_us, true),
                        clock(clip.end_us(), true)
                    )
                    .into(),
                    active: on,
                    words: ModelRc::new(VecModel::from(
                        words
                            .iter()
                            .enumerate()
                            .map(|(i, w)| CaptionWordView {
                                text: w.text.clone().into(),
                                unsure: w.confidence < LOW_CONFIDENCE,
                                found: found.contains(&i),
                                picked: pick
                                    .as_ref()
                                    .is_some_and(|p| p.clip_id == clip.id && p.index == i),
                            })
                            .collect::<Vec<_>>(),
                    )),
                }
            })
            .collect();
        self.captions.editing.active = active;
        state.set_captions(ModelRc::new(VecModel::from(rows)));
        state.set_count(tr_n("{n} caption", "{n} captions", captions.len() as i64).into());
        let check = words_to_check(&captions);
        state.set_to_check(
            if check > 0 {
                tr_n("{n} word to check", "{n} words to check", check as i64)
            } else {
                String::new()
            }
            .into(),
        );

        // The languages: the captions as heard, then each translation.
        let shown = shown_language(&project);
        let spoken = project.spoken_caption_language();
        let mut chips = vec![CaptionLanguageView {
            label: match &spoken {
                Some(l) => trf("{} · original", &[&languages::code_label(l)]),
                None => tr("Original"),
            }
            .into(),
            selected: shown.is_empty(),
        }];
        chips.extend(
            project
                .translated_caption_languages()
                .iter()
                .map(|l| CaptionLanguageView {
                    label: languages::code_label(l).into(),
                    selected: shown == *l,
                }),
        );
        state.set_languages(ModelRc::new(VecModel::from(chips)));

        // Editing a word.
        let picked = pick.as_ref().and_then(|p| {
            let clip = captions.iter().find(|c| c.id == p.clip_id)?;
            Some((clip, p.index))
        });
        state.set_picking(picked.is_some());
        if let Some((clip, index)) = picked {
            let words = &clip.caption.as_ref().expect("a caption").words;
            state.set_picked_word(words[index].text.clone().into());
            state.set_can_split(index > 0);
            state.set_can_merge(
                captions
                    .iter()
                    .any(|c| c.id != clip.id && c.start_us >= clip.end_us()),
            );
        }

        // Search.
        let searching = self.captions.editing.find.is_some();
        state.set_searching(searching);
        state.set_find(query.clone().into());
        if !searching {
            state.set_replacement(String::new().into());
        }
        let matches: usize = captions
            .iter()
            .filter_map(|c| c.caption.as_ref())
            .map(|c| CaptionText::matches(&c.words, &query).len())
            .sum();
        state.set_matches(matches_text(&query, matches).into());
        state.set_has_matches(matches > 0);

        // The note.
        let message = match &self.captions.editing.message {
            Some((text, since)) if since.elapsed() < MESSAGE_TIME => text.clone(),
            _ => String::new(),
        };
        state.set_message(message.into());

        // The look every caption shares (the first one's).
        let look = captions.first().and_then(|c| c.caption.as_ref());
        state.set_has_look(look.is_some());
        if let (Some(look), Some(first)) = (look, captions.first()) {
            state.set_style(style_kind(look.style));
            state.set_position(position_kind(look.position));
            state.set_max_two_lines(look.max_two_lines);
            let scale = match self.captions.editing.pending_scale {
                Some((scale, _)) => scale,
                None => {
                    state.set_scale(look.scale);
                    look.scale
                }
            };
            let points = (CaptionStyles::look(look.style).base_pt as f32 * scale).round() as i32;
            state.set_points(trf("{} pt", &[&points]).into());
            let layer = project
                .layers
                .iter()
                .position(|l| l.clips.iter().any(|c| c.id == first.id))
                .unwrap_or(0);
            let line = if layer + 1 == project.layers.len() {
                trf("L{} · top of the stack", &[&(layer + 1)])
            } else {
                format!("L{}", layer + 1)
            };
            state.set_layer_line(line.into());
        }
    }

    /// Marks the caption under the playhead as it moves.
    pub(super) fn follow_captions(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let playhead = self.playhead();
        let active = captions(&project)
            .iter()
            .position(|c| (c.start_us..c.end_us()).contains(&playhead));
        if active != self.captions.editing.active {
            self.refresh_transcript(ui);
        }
    }

    pub(super) fn say_captions(&mut self, ui: &Rc<Ui>, text: String) {
        self.captions.editing.message = Some((text, Instant::now()));
        self.refresh_transcript(ui);
    }

    /// Clears a note that has shown long enough, and makes a size that has rested.
    pub(super) fn tick_editing(&mut self, ui: &Rc<Ui>) {
        if let Some((_, since)) = &self.captions.editing.message
            && since.elapsed() >= MESSAGE_TIME
        {
            self.captions.editing.message = None;
            self.refresh_transcript(ui);
        }
        if let Some((scale, since)) = self.captions.editing.pending_scale
            && since.elapsed() >= SCALE_SETTLE
        {
            self.captions.editing.pending_scale = None;
            self.edit(
                ui,
                SetCaptionLook {
                    scale: Some(scale),
                    ..Default::default()
                },
            );
        }
    }

    fn caption_at_row(&self, row: i32) -> Option<Clip> {
        let id = usize::try_from(row)
            .ok()
            .and_then(|i| self.captions.editing.rows.get(i))?
            .clone();
        let project = self.project();
        project.find_clip(&id).map(|(_, c)| c.clone())
    }

    pub(super) fn caption_clicked(&mut self, ui: &Rc<Ui>, row: i32) {
        if let Some(clip) = self.caption_at_row(row) {
            self.seek(clip.start_us);
            self.refresh_transcript(ui);
        }
    }

    pub(super) fn word_clicked(&mut self, ui: &Rc<Ui>, row: i32, index: i32) {
        let Some(clip) = self.caption_at_row(row) else {
            return;
        };
        self.seek(clip.start_us);
        self.captions.editing.pick = usize::try_from(index).ok().map(|index| WordPick {
            clip_id: clip.id.clone(),
            index,
        });
        self.refresh_transcript(ui);
    }

    /// Opens the first word to check.
    pub(super) fn first_to_check(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let pick = first_to_check(&captions(&project));
        if let Some(clip) = pick
            .as_ref()
            .and_then(|p| project.find_clip(&p.clip_id).map(|(_, c)| c.start_us))
        {
            self.seek(clip);
        }
        self.captions.editing.pick = pick;
        self.refresh_transcript(ui);
    }

    /// Retypes the picked word; empty takes it out.
    pub(super) fn save_word(&mut self, ui: &Rc<Ui>, text: &str) {
        let Some(pick) = self.captions.editing.pick.take() else {
            return;
        };
        let project = self.project();
        let current = project
            .find_clip(&pick.clip_id)
            .and_then(|(_, c)| c.caption.as_ref())
            .and_then(|c| c.words.get(pick.index))
            .map(|w| w.text.clone());
        if current.as_deref() != Some(text) {
            self.edit(
                ui,
                EditCaptionWord::new(pick.clip_id, pick.index as i32, text),
            );
        } else {
            self.refresh_transcript(ui);
        }
    }

    pub(super) fn split_at_word(&mut self, ui: &Rc<Ui>) {
        if let Some(pick) = self.captions.editing.pick.take() {
            self.edit(ui, SplitCaption::new(pick.clip_id, pick.index as i32));
        }
    }

    pub(super) fn merge_at_word(&mut self, ui: &Rc<Ui>) {
        if let Some(pick) = self.captions.editing.pick.take() {
            self.edit(ui, MergeCaptions::new(pick.clip_id));
        }
    }

    pub(super) fn close_word(&mut self, ui: &Rc<Ui>) {
        self.captions.editing.pick = None;
        self.refresh_transcript(ui);
    }

    /// Split caption on the toolbar: at the picked word, or the caption under the playhead at
    /// the first word after it.
    pub(super) fn split_caption_here(&mut self, ui: &Rc<Ui>) {
        if self.captions.editing.pick.is_some() {
            self.split_at_word(ui);
            return;
        }
        let project = self.project();
        let at = self.playhead();
        let target = captions(&project)
            .into_iter()
            .find(|c| (c.start_us..c.end_us()).contains(&at))
            .and_then(|c| split_index(c, at).map(|i| (c.id.clone(), i)));
        match target {
            Some((id, index)) => {
                self.edit(ui, SplitCaption::new(id, index as i32));
            }
            None => self.say(ui, EditorMessage::CantSplitHere),
        }
    }

    /// Merge with next on the toolbar: the picked word's caption, or the one under the playhead.
    pub(super) fn merge_caption_here(&mut self, ui: &Rc<Ui>) {
        if self.captions.editing.pick.is_some() {
            self.merge_at_word(ui);
            return;
        }
        let project = self.project();
        let at = self.playhead();
        match captions(&project)
            .into_iter()
            .find(|c| (c.start_us..c.end_us()).contains(&at))
        {
            Some(c) => {
                let id = c.id.clone();
                self.edit(ui, MergeCaptions::new(id));
            }
            None => self.say(ui, EditorMessage::CantSplitHere),
        }
    }

    pub(super) fn toggle_search(&mut self, ui: &Rc<Ui>) {
        let editing = &mut self.captions.editing;
        editing.find = match editing.find {
            Some(_) => None,
            None => Some(String::new()),
        };
        self.refresh_transcript(ui);
    }

    pub(super) fn find_changed(&mut self, ui: &Rc<Ui>, text: &str) {
        self.captions.editing.find = Some(text.to_owned());
        self.refresh_transcript(ui);
    }

    pub(super) fn replace_all(&mut self, ui: &Rc<Ui>, replacement: &str) {
        let Some(find) = self.captions.editing.find.clone() else {
            return;
        };
        if !find.trim().is_empty() {
            self.edit(ui, ReplaceInCaptions::new(find, replacement));
        }
    }

    /// Shows the captions in the language of chip `index`: the captions as heard, then each
    /// translation.
    pub(super) fn show_language(&mut self, ui: &Rc<Ui>, index: i32) {
        let project = self.project();
        let language = match usize::try_from(index) {
            Ok(0) => String::new(),
            Ok(i) => match project.translated_caption_languages().get(i - 1) {
                Some(l) => l.clone(),
                None => return,
            },
            Err(_) => return,
        };
        self.captions.editing.pick = None;
        self.edit(ui, ShowCaptionLanguage::new(language));
    }

    pub(super) fn set_caption_style(&mut self, ui: &Rc<Ui>, style: CaptionsStyleKind) {
        let style = match style {
            CaptionsStyleKind::Clean => CaptionStyle::Clean,
            CaptionsStyleKind::BoldPop => CaptionStyle::BoldPop,
            CaptionsStyleKind::Boxed => CaptionStyle::Boxed,
            CaptionsStyleKind::Karaoke => CaptionStyle::Karaoke,
            CaptionsStyleKind::Minimal => CaptionStyle::Minimal,
        };
        self.edit(
            ui,
            SetCaptionLook {
                style: Some(style),
                ..Default::default()
            },
        );
    }

    pub(super) fn set_caption_position(&mut self, ui: &Rc<Ui>, position: CaptionsPositionKind) {
        let position = match position {
            CaptionsPositionKind::Top => CaptionPosition::Top,
            CaptionsPositionKind::Middle => CaptionPosition::Middle,
            CaptionsPositionKind::Bottom => CaptionPosition::Bottom,
        };
        self.edit(
            ui,
            SetCaptionLook {
                position: Some(position),
                ..Default::default()
            },
        );
    }

    /// The size slider moved: shown at once, made once it rests.
    pub(super) fn scale_moved(&mut self, ui: &Rc<Ui>, scale: f32) {
        let scale = scale.clamp(SetCaptionLook::MIN_SCALE, SetCaptionLook::MAX_SCALE);
        self.captions.editing.pending_scale = Some((scale, Instant::now()));
        self.refresh_transcript(ui);
    }

    pub(super) fn set_max_two_lines(&mut self, ui: &Rc<Ui>, on: bool) {
        self.edit(
            ui,
            SetCaptionLook {
                max_two_lines: Some(on),
                ..Default::default()
            },
        );
    }

    /// Saves the captions shown to an .srt file the user picks.
    pub(super) fn save_srt(&mut self, _ui: &Rc<Ui>) {
        let project = self.project();
        if captions(&project).is_empty() {
            return;
        }
        let now = jiff::tz::TimeZone::system().to_datetime(jiff::Timestamp::now());
        let name = srt_files::file_name(&project, now);
        let title = tr("Save .srt");
        slint::spawn_local(async move {
            let mut folder = std::path::PathBuf::new();
            with_ui(|ui| folder = ui.ctx.dirs.exports());
            let _ = std::fs::create_dir_all(&folder);
            let Some(path) = pick_save_path(&title, &folder, &name).await else {
                return;
            };
            let saved = srt_files::write(&path, &project);
            with_editor(|e, ui| {
                let text = match saved {
                    Ok(()) => tr("Captions saved"),
                    Err(err) => {
                        log::warn!("can't save {}: {err}", path.display());
                        tr("Couldn't save the captions there")
                    }
                };
                e.say_captions(ui, text);
            });
        })
        .ok();
    }

    /// Import .srt: asks first when it would replace captions (mobile #233).
    pub(super) fn import_srt(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let replaces = import_replaces(&project);
        if replaces == 0 {
            self.pick_srt(ui);
            return;
        }
        let translated = !project.translated_caption_languages().is_empty();
        let text = if translated {
            tr_n(
                "Replaces the caption and its translations, edits included.",
                "Replaces the {n} captions and their translations, edits included.",
                replaces as i64,
            )
        } else {
            tr_n(
                "Replaces the caption, edits included.",
                "Replaces the {n} captions, edits included.",
                replaces as i64,
            )
        };
        let state = ui.window.global::<CaptionsState>();
        state.set_ask_import_text(text.into());
        state.set_ask_import(true);
    }

    pub(super) fn confirm_import(&mut self, ui: &Rc<Ui>) {
        ui.window.global::<CaptionsState>().set_ask_import(false);
        self.pick_srt(ui);
    }

    pub(super) fn cancel_import(&mut self, ui: &Rc<Ui>) {
        ui.window.global::<CaptionsState>().set_ask_import(false);
    }

    /// The file dialog, then the captions of the file picked in place of the project's.
    pub(super) fn pick_srt(&mut self, ui: &Rc<Ui>) {
        let title = tr("Import .srt");
        let language = ui.ctx.settings.borrow().language;
        slint::spawn_local(async move {
            let files =
                pick_files(FileKind::Subtitles, &title, crate::labels::file_type, false).await;
            let Some(path) = files.into_iter().next() else {
                return;
            };
            let cues = srt_files::read(&path, language);
            with_editor(|e, ui| e.import_cues(ui, cues));
        })
        .ok();
    }

    /// Puts `cues` in place of the project's captions, with their translations; from Auto
    /// captions, that finishes as a transcription would.
    fn import_cues(&mut self, ui: &Rc<Ui>, cues: Vec<clipra_model::Cue>) {
        let state = ui.window.global::<CaptionsState>();
        let from_setup = state.get_setup_open();
        if cues.is_empty() {
            if from_setup {
                self.captions.setup.import_failed = true;
                self.captions.setup.import_locked = false;
                self.refresh_setup(ui);
            } else {
                self.say_captions(ui, tr("Couldn't read captions from that file"));
            }
            return;
        }
        let count = cues.len();
        let imported = if from_setup {
            // A lock refuses the edit before the file's captions are thrown away; the setup
            // says why instead of the editor's toast (#414).
            match self.try_edit(ui, ImportCaptions::new(cues)) {
                Ok(()) => true,
                Err(refused) => {
                    self.captions.setup.import_refused(refused.reason);
                    self.refresh_setup(ui);
                    false
                }
            }
        } else {
            self.edit(ui, ImportCaptions::new(cues))
        };
        if imported {
            if from_setup {
                state.set_setup_open(false);
                ui.window
                    .global::<crate::EditorState>()
                    .set_tool(crate::EditorTool::Captions);
            }
            self.say_captions(
                ui,
                tr_n(
                    "Imported {n} caption",
                    "Imported {n} captions",
                    count as i64,
                ),
            );
        }
    }
}

/// Ported from the mobile `CaptionsEditScreenTest` and `CaptionsPanelsTest` checks of the state
/// they show.
#[cfg(test)]
mod tests {
    use clipra_model::{
        CaptionSpec, ClipType, EditCommand, Layer, LinkGroup, Transcript, TranslateCaptions, Word,
        WordKind,
    };

    use super::*;
    use std::sync::Arc;

    fn word(text: &str, start: i64, confidence: f32) -> Word {
        Word::with(text, start, start + 400_000, confidence, WordKind::Word)
    }

    fn caption(id: &str, start: i64, words: Vec<Word>) -> Clip {
        Clip {
            caption: Some(CaptionSpec::new(words)),
            ..Clip::new(id, ClipType::Caption, start, 2_000_000)
        }
    }

    fn project() -> Project {
        let mut project = Project::new("p", "Lisbon weekend");
        let mut source = Clip::new("src", ClipType::Video, 0, 10_000_000);
        source.source = Some(clipra_model::MediaRef::new("m", 0, 10_000_000));
        project.layers = vec![
            Layer {
                clips: vec![Arc::new(source)],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(caption(
                        "c1",
                        0,
                        vec![word("We", 0, 0.9), word("finally", 500_000, 0.3)],
                    )),
                    Arc::new(caption(
                        "c2",
                        3_000_000,
                        vec![word("made", 0, 0.9), word("it", 500_000, 0.2)],
                    )),
                ],
                ..Layer::new("L2")
            },
        ];
        project.links = vec![Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["src".into(), "c1".into(), "c2".into()],
        })];
        project.transcripts = vec![Arc::new(Transcript::new("src", "en", Vec::new()))];
        project
    }

    #[test]
    fn words_to_check_open_the_first() {
        let project = project();
        let shown = captions(&project);
        assert_eq!(2, words_to_check(&shown));
        assert_eq!(
            Some(WordPick {
                clip_id: "c1".into(),
                index: 1
            }),
            first_to_check(&shown)
        );
    }

    #[test]
    fn an_import_replaces_the_captions_as_heard_or_a_translation() {
        let project = project();
        assert_eq!(2, import_replaces(&project));
        let texts = [("c1", "My"), ("c2", "w końcu")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let translated = TranslateCaptions::new("pl", texts).apply(&project).unwrap();
        assert_eq!(2, import_replaces(&translated));
        // The translation is shown, so its captions are the ones listed.
        assert_eq!("pl", shown_language(&translated));
        assert_eq!(
            "My",
            captions(&translated)[0].caption.as_ref().unwrap().text()
        );
        assert_eq!(0, import_replaces(&Project::new("e", "Empty")));
    }

    #[test]
    fn clocks_show_hundredths_or_tenths() {
        assert_eq!("00:08.30", clock(8_300_000, false));
        assert_eq!("00:06.0", clock(6_000_000, true));
        assert_eq!("01:02.5", clock(62_500_000, true));
    }

    #[test]
    fn matches_text_counts_only_once_typing_starts() {
        assert_eq!("", matches_text("", 3));
        assert_eq!("", matches_text("   ", 1));
        assert_eq!("0 matches", matches_text("a", 0));
        assert_eq!("1 match", matches_text("a", 1));
        assert_eq!("3 matches", matches_text("a", 3));
    }

    #[test]
    fn split_caption_splits_after_the_playhead() {
        let project = project();
        let c1 = project.find_clip("c1").unwrap().1;
        assert_eq!(Some(1), split_index(c1, 300_000));
        // At the first word nothing would be left before it.
        assert_eq!(None, split_index(c1, 0));
        assert_eq!(None, split_index(c1, 1_900_000));
    }
}
