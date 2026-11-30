//! Translate offline (mobile #47, `CaptionsEditViewModel.translate`, `TranslateDialog`): the
//! captions as heard go to Marian as whole sentences, on the CPU (ADR 0005), and come back as a
//! copy of the captions in the new language, on its own layer, shown. Nothing leaves the
//! machine.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clipra_ml::{CaptionTranslator, ModelStore, TranslateError, decimal_size};
use clipra_model::kotlin::utf16_len;
use clipra_model::{CaptionSentences, TranslateCaptions};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::languages;
use super::models::request_download;
use crate::app::{Ui, post};
use crate::editor::{EditorVm, with_editor};
use crate::tr::{tr, trf};
use crate::{CaptionsState, TranslateTargetView};

/// A translation under way: its language, and whether it waits for its models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Busy {
    pub language: String,
    pub waiting: bool,
}

/// The Translate offline dialog while it is open.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sheet {
    /// The captions' language: the transcript's, or the one picked when none says.
    pub from: Option<String>,
    pub busy: Option<Busy>,
    /// Stops the translation under way.
    pub stop: Option<Arc<AtomicBool>>,
}

/// `translation` of the captions `texts` (whole sentences, mobile `CaptionSentences`): the
/// sentences to translate, and how to share each translation back over its captions.
pub(crate) fn sentences(texts: &[String]) -> (Vec<String>, Vec<Vec<i32>>) {
    let groups = CaptionSentences::group(texts);
    let lines = groups
        .iter()
        .map(|run| {
            run.clone()
                .map(|i| texts[i].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let lengths = groups
        .iter()
        .map(|run| run.clone().map(|i| utf16_len(&texts[i]) as i32).collect())
        .collect();
    (lines, lengths)
}

/// The translated `lines` shared back over the captions, one piece per caption.
pub(crate) fn shared(lines: &[String], lengths: &[Vec<i32>]) -> Vec<String> {
    lines
        .iter()
        .zip(lengths)
        .flat_map(|(line, lengths)| CaptionSentences::split(line, lengths))
        .collect()
}

impl EditorVm {
    fn store(ui: &Rc<Ui>) -> ModelStore {
        ModelStore::new(ui.ctx.dirs.models())
    }

    /// Fills the Translate offline dialog.
    pub(super) fn refresh_translate(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<CaptionsState>();
        let Some(sheet) = &self.captions.sheet else {
            state.set_translate_open(false);
            return;
        };
        let store = Self::store(ui);
        let translator = CaptionTranslator::new(&store);
        state.set_translate_open(true);
        state.set_translate_knows_source(sheet.from.is_some());
        state.set_translate_busy(sheet.busy.is_some());
        let sources: Vec<slint::SharedString> = CaptionTranslator::languages()
            .iter()
            .map(|l| languages::name(l).into())
            .collect();
        state.set_translate_sources(ModelRc::new(VecModel::from(sources)));
        let Some(from) = &sheet.from else {
            return;
        };
        state.set_translate_from(trf("From {} into", &[&languages::name(from)]).into());
        let targets: Vec<TranslateTargetView> = CaptionTranslator::targets(from)
            .iter()
            .map(|to| {
                let busy = sheet.busy.as_ref().filter(|b| b.language == *to);
                let missing = translator.missing_bytes(from, to);
                let detail = match busy {
                    Some(b) if b.waiting => tr("Downloading…"),
                    Some(_) => tr("Translating…"),
                    None if missing > 0 => trf("Download {}", &[&decimal_size(missing)]),
                    None => tr("On this computer"),
                };
                TranslateTargetView {
                    name: languages::name(to).into(),
                    detail: detail.into(),
                    busy: busy.is_some(),
                }
            })
            .collect();
        state.set_translate_targets(ModelRc::new(VecModel::from(targets)));
    }

    pub(super) fn open_translate(&mut self, ui: &Rc<Ui>) {
        if self.captions.sheet.is_none() {
            let from = self.project().spoken_caption_language();
            self.captions.sheet = Some(Sheet {
                from,
                ..Sheet::default()
            });
        }
        self.refresh_translate(ui);
    }

    /// Picks the captions' language when no transcript says, as after an .srt import.
    pub(super) fn pick_source(&mut self, ui: &Rc<Ui>, index: i32) {
        let languages = CaptionTranslator::languages();
        if let (Some(sheet), Some(language)) = (
            self.captions.sheet.as_mut(),
            usize::try_from(index).ok().and_then(|i| languages.get(i)),
        ) && sheet.busy.is_none()
        {
            sheet.from = Some(language.clone());
        }
        self.refresh_translate(ui);
    }

    /// Closes the dialog, and stops the translation under way.
    pub(super) fn close_translate(&mut self, ui: &Rc<Ui>) {
        if let Some(stop) = self.captions.sheet.take().and_then(|s| s.stop) {
            stop.store(true, Ordering::Relaxed);
        }
        self.refresh_translate(ui);
    }

    /// Translates the captions as heard into target `index`: asks for the models the route
    /// still needs and goes on once they are installed, translates on the CPU, and adds the
    /// captions in that language as one undo step, shown.
    pub(super) fn translate_to(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(sheet) = &self.captions.sheet else {
            return;
        };
        let (Some(from), None) = (sheet.from.clone(), &sheet.busy) else {
            return;
        };
        let Some(to) = usize::try_from(index)
            .ok()
            .and_then(|i| CaptionTranslator::targets(&from).get(i).cloned())
        else {
            return;
        };
        let store = Self::store(ui);
        let ready = CaptionTranslator::new(&store).is_ready(&from, &to);
        if !ready {
            for model in CaptionTranslator::route(&from, &to)
                .unwrap_or_default()
                .into_iter()
                .filter(|m| !store.is_installed(m))
            {
                request_download(ui, model);
            }
        }
        if let Some(sheet) = self.captions.sheet.as_mut() {
            sheet.busy = Some(Busy {
                language: to,
                waiting: !ready,
            });
        }
        if ready {
            self.start_translation(ui);
        } else {
            self.refresh_translate(ui);
        }
    }

    /// Translates once the models asked for are installed.
    pub(super) fn check_translation_models(&mut self, ui: &Rc<Ui>) {
        let Some(sheet) = &self.captions.sheet else {
            return;
        };
        let (Some(from), Some(busy)) = (&sheet.from, &sheet.busy) else {
            return;
        };
        if busy.waiting && CaptionTranslator::new(&Self::store(ui)).is_ready(from, &busy.language) {
            self.start_translation(ui);
        }
    }

    fn start_translation(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let Some(sheet) = self.captions.sheet.as_mut() else {
            return;
        };
        let (Some(from), Some(busy)) = (sheet.from.clone(), sheet.busy.as_mut()) else {
            return;
        };
        busy.waiting = false;
        let to = busy.language.clone();
        let stop = Arc::new(AtomicBool::new(false));
        sheet.stop = Some(stop.clone());
        let originals = project.original_captions();
        let ids: Vec<String> = originals.iter().map(|c| c.id.clone()).collect();
        let texts: Vec<String> = originals
            .iter()
            .map(|c| c.caption.as_ref().map(|s| s.text()).unwrap_or_default())
            .collect();
        let models = ui.ctx.dirs.models();
        self.refresh_translate(ui);
        let spawned = std::thread::Builder::new()
            .name("translate".into())
            .spawn(move || {
                let store = ModelStore::new(models);
                let (lines, lengths) = sentences(&texts);
                let result = CaptionTranslator::new(&store)
                    .translate(&lines, &from, &to, &|| stop.load(Ordering::Relaxed))
                    .map(|lines| shared(&lines, &lengths));
                post(move |_| with_editor(|e, ui| e.translated(ui, &to, ids, result)));
            });
        if let Err(e) = spawned {
            log::warn!("can't start translating: {e}");
            self.translation_failed(ui);
        }
    }

    fn translated(
        &mut self,
        ui: &Rc<Ui>,
        to: &str,
        ids: Vec<String>,
        result: Result<Vec<String>, TranslateError>,
    ) {
        // Closed meanwhile: the translation is dropped.
        if self
            .captions
            .sheet
            .as_ref()
            .and_then(|s| s.busy.as_ref())
            .is_none_or(|b| b.language != to)
        {
            return;
        }
        match result {
            Ok(lines) => {
                let texts: HashMap<String, String> = ids.into_iter().zip(lines).collect();
                self.captions.sheet = None;
                self.refresh_translate(ui);
                if self.edit(ui, TranslateCaptions::new(to, texts)) {
                    self.say_captions(ui, trf("Captions in {} added", &[&languages::name(to)]));
                }
            }
            Err(TranslateError::Cancelled) => {}
            Err(e) => {
                log::warn!("translation failed: {e}");
                self.translation_failed(ui);
            }
        }
    }

    fn translation_failed(&mut self, ui: &Rc<Ui>) {
        if let Some(sheet) = self.captions.sheet.as_mut() {
            sheet.busy = None;
            sheet.stop = None;
        }
        self.refresh_translate(ui);
        self.say_captions(ui, tr("Couldn't translate the captions. Try again."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_go_as_sentences_and_come_back_per_caption() {
        let texts: Vec<String> = [
            "We finally made it",
            "to Lisbon.",
            "The light here is unreal",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (lines, lengths) = sentences(&texts);
        assert_eq!(
            vec!["We finally made it to Lisbon.", "The light here is unreal"],
            lines
        );
        assert_eq!(vec![vec![18, 10], vec![24]], lengths);
        let back = shared(
            &[
                "W końcu dotarliśmy do Lizbony.".to_string(),
                "Światło tutaj jest nierealne".to_string(),
            ],
            &lengths,
        );
        assert_eq!(3, back.len());
        assert_eq!("Światło tutaj jest nierealne", back[2]);
        assert_eq!(
            "W końcu dotarliśmy do Lizbony.",
            format!("{} {}", back[0], back[1])
        );
    }
}
