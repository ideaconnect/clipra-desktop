//! The AI models screen's view model (spec section 18; mobile `ModelsViewModel` and
//! `ModelsScreen`), the metered-connection prompt, and Home's on-device AI status (mobile
//! `aiStatus` in `HomeFormat.kt`).
//!
//! Downloads run on the [`ModelManager`]'s own thread for as long as the app runs, whatever
//! screen is open; each change comes back to the UI thread through [`post`].

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clipra_ml::{
    AiModel, DownloadFailure, HttpFetcher, ModelCatalog, ModelGroup, ModelManager, ModelState,
    ModelStatus, ModelStore,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::app::{AppContext, Ui, post, with_ui};
use crate::tr::{self, fill, tr, trf};
use crate::{
    AppWindow, HomeState, ModelAction, ModelColor, ModelGroupView, ModelRowView, ModelsState,
    Screen, StorageSlice,
};

/// The groups of the screen, in order, with their titles (mobile `GROUPS`).
const GROUPS: [ModelGroup; 3] = [
    ModelGroup::Captions,
    ModelGroup::VoiceCleanup,
    ModelGroup::Translation,
];

fn group_title(group: ModelGroup) -> String {
    match group {
        ModelGroup::Captions => tr("Captions · Whisper"),
        ModelGroup::VoiceCleanup => tr("Voice cleanup"),
        ModelGroup::Translation => tr("Caption translation · offline, per language pair"),
        // OpenH264 is a codec, shown in Settings and Export, never on this screen.
        ModelGroup::Codec => String::new(),
    }
}

/// The models and their downloads, for as long as the app runs.
pub struct ModelsVm {
    manager: ModelManager,
    /// "Ask before downloading on a metered connection", for the download thread.
    ask_on_metered: Arc<AtomicBool>,
    /// Downloads held for a metered connection that the user said "Not now" to: they wait
    /// for an unmetered one without asking again.
    declined: HashSet<String>,
    /// The screen Back returns to.
    back: Screen,
}

impl ModelsVm {
    /// The models in the app's folder, downloaded from their official sources over HTTPS.
    pub fn new(ctx: &AppContext) -> Self {
        let ask_on_metered = Arc::new(AtomicBool::new(ctx.settings.borrow().ask_on_metered));
        let ask = ask_on_metered.clone();
        let manager = ModelManager::new(
            ModelStore::new(ctx.dirs.models()),
            HttpFetcher::new(),
            move || {
                metered_needs_ok(
                    ask.load(Ordering::Relaxed),
                    clipra_platform::network_is_metered,
                )
            },
            || post(|ui| ui.models.borrow_mut().refresh(ui)),
        );
        Self {
            manager,
            ask_on_metered,
            declined: HashSet::new(),
            back: Screen::Home,
        }
    }

    /// The models on this machine, for the features that use them (captions, voice cleanup).
    pub fn manager(&self) -> &ModelManager {
        &self.manager
    }

    /// Fills the AI models screen, the metered prompt, Home's AI card and the size of the
    /// models in Settings.
    pub fn refresh(&mut self, ui: &Rc<Ui>) {
        let settings = ui.ctx.settings.borrow().clone();
        self.ask_on_metered
            .store(settings.ask_on_metered, Ordering::Relaxed);
        let states = self.manager.states(ModelCatalog::get().all());
        self.declined
            .retain(|id| states.iter().any(|s| held(s) && s.model.id == *id));
        show_states(&ui.window, &states, &self.declined, tr::locale());
        crate::settings_vm::models_changed(ui, installed_bytes(&states));
        let state = ui.window.global::<ModelsState>();
        state.set_ask_on_metered(settings.ask_on_metered);
        state.set_use_gpu(settings.use_gpu);
    }

    fn download(&mut self, ui: &Rc<Ui>, id: &str) {
        let Some(model) = ModelCatalog::get().by_id(id) else {
            return;
        };
        // The question follows Settings even if it changed since the last refresh.
        self.ask_on_metered
            .store(ui.ctx.settings.borrow().ask_on_metered, Ordering::Relaxed);
        self.declined.remove(id);
        self.manager.download(model);
    }

    fn cancel(&mut self, id: &str) {
        if let Some(model) = ModelCatalog::get().by_id(id) {
            self.declined.remove(id);
            self.manager.cancel(model);
        }
    }

    fn remove(&mut self, id: &str) {
        if let Some(model) = ModelCatalog::get().by_id(id)
            && let Err(e) = self.manager.remove(model)
        {
            log::warn!("can't remove the {id} model: {e}");
        }
    }

    /// The user's answer to the metered prompt: the held downloads go ahead, or wait for an
    /// unmetered connection.
    fn answer_metered(&mut self, allow: bool) {
        let catalog = ModelCatalog::get();
        for model in catalog.all() {
            let status = self.manager.status(model);
            let state = ModelState { model, status };
            if !held(&state) || self.declined.contains(&model.id) {
                continue;
            }
            if allow {
                self.manager.allow_metered(model);
            } else {
                self.declined.insert(model.id.clone());
            }
        }
    }
}

/// Shows the models' `states` in `window`: the AI models screen, the metered prompt for the
/// held downloads not `declined`, and Home's AI card. `locale` names translation directions.
pub fn show_states(
    window: &AppWindow,
    states: &[ModelState],
    declined: &HashSet<String>,
    locale: &str,
) {
    let home = window.global::<HomeState>();
    let status = ai_status(&installed(states), &tr("Whisper {}"), locale);
    home.set_ai_ready(status.as_ref().is_some_and(|s| s.ready));
    home.set_ai_models_summary(status.map(|s| s.summary).unwrap_or_default().into());

    let state = window.global::<ModelsState>();
    let groups = groups(states, locale);
    let shown = state.get_groups();
    let same_rows = shown.row_count() == groups.len()
        && groups.iter().enumerate().all(|(i, (_, rows))| {
            shown
                .row_data(i)
                .is_some_and(|g| g.models.row_count() == rows.len())
        });
    if same_rows {
        // Progress comes twice a second: only the rows that changed are set, so the list
        // keeps its keyboard focus and hover.
        for (i, (title, rows)) in groups.into_iter().enumerate() {
            let Some(group) = shown.row_data(i) else {
                continue;
            };
            for (j, row) in rows.into_iter().enumerate() {
                if group.models.row_data(j).as_ref() != Some(&row) {
                    group.models.set_row_data(j, row);
                }
            }
            if group.title != title {
                shown.set_row_data(
                    i,
                    ModelGroupView {
                        title: title.into(),
                        models: group.models,
                    },
                );
            }
        }
    } else {
        let groups: Vec<ModelGroupView> = groups
            .into_iter()
            .map(|(title, rows)| ModelGroupView {
                title: title.into(),
                models: ModelRc::new(VecModel::from(rows)),
            })
            .collect();
        state.set_groups(ModelRc::new(VecModel::from(groups)));
    }
    let (total, slices) = storage(states);
    state.set_storage_total(crate::tr::size(total).into());
    state.set_storage(ModelRc::new(VecModel::from(slices)));

    // The prompt asks about the held downloads the user has not answered yet.
    let asking: Vec<&ModelState> = states
        .iter()
        .filter(|s| held(s) && !declined.contains(&s.model.id))
        .collect();
    let size: u64 = asking.iter().map(|s| remaining(s)).sum();
    state.set_metered_size(crate::tr::size(size).into());
    state.set_metered_prompt(!asking.is_empty());
}

/// Whether a download needs the user's OK before it starts: only when they asked to be asked
/// and the system says the connection is metered. A connection the system cannot tell about
/// counts as unmetered (desktops are rarely metered); `metered` is only asked when it matters.
pub fn metered_needs_ok(ask_on_metered: bool, metered: impl FnOnce() -> Option<bool>) -> bool {
    ask_on_metered && metered() == Some(true)
}

/// A download held for the user's OK on a metered connection.
fn held(state: &ModelState) -> bool {
    matches!(state.status, ModelStatus::Waiting { metered: true, .. })
}

/// The bytes a held download still has to fetch.
fn remaining(state: &ModelState) -> u64 {
    let fetched = match state.status {
        ModelStatus::Waiting { bytes, .. } => bytes,
        _ => 0,
    };
    state.model.download_bytes().saturating_sub(fetched)
}

/// The downloaded models (built-in ones are not counted), for Home's AI card.
fn installed<'a>(states: &[ModelState<'a>]) -> Vec<&'a AiModel> {
    states
        .iter()
        .filter(|s| !s.model.is_built_in() && matches!(s.status, ModelStatus::Installed { .. }))
        .map(|s| s.model)
        .collect()
}

/// Home's AI card status (mobile `AiStatus`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiStatus {
    pub ready: bool,
    pub summary: String,
}

/// The AI card's status (Main board): ready once a captions model is on the machine, naming
/// the downloaded models group by group, as "Whisper Base · DeepFilterNet 3"; `None` before
/// that, when the card says what the models are for. `whisper` names a captions model
/// ("Whisper {}").
pub fn ai_status(installed: &[&AiModel], whisper: &str, locale: &str) -> Option<AiStatus> {
    if !installed.iter().any(|m| m.group == ModelGroup::Captions) {
        return None;
    }
    let mut sorted = installed.to_vec();
    sorted.sort_by_key(|m| GROUPS.iter().position(|g| *g == m.group));
    let names: Vec<String> = sorted
        .iter()
        .map(|m| {
            if m.group == ModelGroup::Captions {
                fill(whisper, &[&m.name])
            } else {
                m.title(locale)
            }
        })
        .collect();
    Some(AiStatus {
        ready: true,
        summary: names.join(" · "),
    })
}

/// The screen's groups with their rows, in the catalog's order; empty groups are left out.
fn groups(states: &[ModelState], locale: &str) -> Vec<(String, Vec<ModelRowView>)> {
    GROUPS
        .iter()
        .map(|group| {
            let rows: Vec<ModelRowView> = states
                .iter()
                .filter(|s| s.model.group == *group)
                .map(|s| row(s, locale))
                .collect();
            (group_title(*group), rows)
        })
        .filter(|(_, rows)| !rows.is_empty())
        .collect()
}

/// A model's row: its name, its size or state, and what can be done with it.
fn row(state: &ModelState, locale: &str) -> ModelRowView {
    let model = state.model;
    let (detail, action) = match state.status {
        ModelStatus::BuiltIn => (tr("lite"), ModelAction::BuiltIn),
        ModelStatus::Installed { bytes } => (crate::tr::size(bytes), ModelAction::Installed),
        ModelStatus::Downloading { bytes, total } => (
            trf(
                "{}% of {}",
                &[&percent(bytes, total), &crate::tr::size(total)],
            ),
            ModelAction::Cancel,
        ),
        ModelStatus::Queued { .. } => (tr("Queued"), ModelAction::Cancel),
        ModelStatus::Waiting { metered: true, .. } => (
            tr("Waiting for an unmetered connection"),
            ModelAction::Cancel,
        ),
        ModelStatus::Waiting { metered: false, .. } => {
            (tr("Waiting for a connection"), ModelAction::Cancel)
        }
        ModelStatus::Missing { failure } => match failure {
            Some(DownloadFailure::Corrupt) => (tr("Download failed its check"), ModelAction::Retry),
            Some(DownloadFailure::Unavailable) => (tr("Source not available"), ModelAction::Retry),
            None => (crate::tr::size(model.download_bytes()), ModelAction::Get),
        },
    };
    let (downloading, progress) = match state.status {
        ModelStatus::Downloading { bytes, total } if total > 0 => {
            (true, (bytes as f64 / total as f64).clamp(0.0, 1.0) as f32)
        }
        ModelStatus::Downloading { .. } => (true, 0.0),
        _ => (false, 0.0),
    };
    ModelRowView {
        id: model.id.clone().into(),
        name: model.title(locale).into(),
        detail: detail.into(),
        failed: matches!(state.status, ModelStatus::Missing { failure: Some(_) }),
        is_default: model.is_default,
        action,
        downloading,
        progress,
    }
}

fn percent(bytes: u64, total: u64) -> u64 {
    (bytes * 100).checked_div(total).unwrap_or(0)
}

/// The models installed, with the bytes each takes on disk.
fn installed_sizes<'a>(states: &[ModelState<'a>]) -> Vec<(&'a AiModel, u64)> {
    states
        .iter()
        .filter_map(|s| match s.status {
            ModelStatus::Installed { bytes } => Some((s.model, bytes)),
            _ => None,
        })
        .collect()
}

/// The bytes the installed models take: the storage bar's total, and Settings' "AI models"
/// (mobile `SettingsViewModel`'s `modelBytes`). A download counts once it is installed.
fn installed_bytes(states: &[ModelState]) -> u64 {
    installed_sizes(states).iter().map(|(_, b)| b).sum()
}

/// The bytes the installed models take, and each one's share of the storage bar.
fn storage(states: &[ModelState]) -> (u64, Vec<StorageSlice>) {
    let installed = installed_sizes(states);
    let total = installed_bytes(states);
    let slices = installed
        .iter()
        .map(|(model, bytes)| StorageSlice {
            share: (*bytes).max(1) as f32 / total.max(1) as f32,
            color: model_color(model),
        })
        .collect();
    (total, slices)
}

/// Each model's colour in the storage bar, as in the design (mobile `modelColor`).
fn model_color(model: &AiModel) -> ModelColor {
    let catalog = ModelCatalog::get();
    match model {
        m if *m == catalog.whisper_tiny => ModelColor::Tiny,
        m if *m == catalog.whisper_base => ModelColor::Base,
        m if *m == catalog.whisper_small => ModelColor::Small,
        m if *m == catalog.whisper_large_turbo => ModelColor::Turbo,
        _ => ModelColor::Other,
    }
}

/// Opens the AI models screen; Back returns to the screen open now (Home, the editor or
/// Settings).
pub fn show(ui: &Rc<Ui>) {
    let current = ui.window.get_screen();
    let mut models = ui.models.borrow_mut();
    if current != Screen::Models {
        models.back = current;
    }
    models.refresh(ui);
    drop(models);
    ui.window.set_screen(Screen::Models);
}

fn back(ui: &Rc<Ui>) {
    let to = ui.models.borrow().back;
    if to == Screen::Editor && ui.editor.borrow().is_some() {
        ui.window.set_screen(Screen::Editor);
        if let Some(editor) = ui.editor.borrow_mut().as_mut() {
            editor.refresh(ui);
        }
        ui.window.invoke_focus_shortcuts();
    } else if to == Screen::Settings {
        // Settings keeps where it goes back to (Home or the editor).
        crate::settings_vm::refresh(ui);
        ui.window.set_screen(Screen::Settings);
    } else {
        ui.show_home().ok();
    }
}

fn save_settings(ui: &Rc<Ui>) {
    if let Err(e) = ui.ctx.settings.borrow().save(&ui.ctx.dirs.settings_file()) {
        log::warn!("can't save the settings: {e}");
    }
}

/// Runs `f` with the models' view model, then shows the result.
fn with_models(f: impl FnOnce(&mut ModelsVm, &Rc<Ui>)) {
    with_ui(|ui| {
        let mut models = ui.models.borrow_mut();
        f(&mut models, ui);
        models.refresh(ui);
    });
}

/// Connects the screen's callbacks and fills Home's AI card.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<ModelsState>();
    state.on_back(|| with_ui(back));
    state.on_download(|id| with_models(|m, ui| m.download(ui, &id)));
    state.on_cancel(|id| with_models(|m, _| m.cancel(&id)));
    state.on_remove(|id| with_models(|m, _| m.remove(&id)));
    state.on_ask_on_metered_changed(|on| {
        with_models(|m, ui| {
            ui.ctx.settings.borrow_mut().ask_on_metered = on;
            save_settings(ui);
            m.ask_on_metered.store(on, Ordering::Relaxed);
            if !on {
                // Held downloads may start now.
                m.manager.recheck();
            }
        })
    });
    state.on_use_gpu_changed(|on| {
        with_models(|_, ui| {
            ui.ctx.settings.borrow_mut().use_gpu = on;
            save_settings(ui);
        })
    });
    state.on_metered_allow(|| {
        with_models(|m, _| m.answer_metered(true));
        with_ui(|ui| ui.window.invoke_focus_shortcuts());
    });
    state.on_metered_decline(|| {
        with_models(|m, _| m.answer_metered(false));
        with_ui(|ui| ui.window.invoke_focus_shortcuts());
    });
    ui.models.borrow_mut().refresh(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_ml::decimal_size;

    fn state(model: &AiModel, status: ModelStatus) -> ModelState<'_> {
        ModelState { model, status }
    }

    /// The AI card as on the Main board: "On-device AI ready", Whisper Base and DeepFilterNet 3.
    #[test]
    fn the_ai_card_names_the_downloaded_models() {
        let catalog = ModelCatalog::get();
        let installed = [
            &catalog.translate_en_pl,
            &catalog.deep_filter_net,
            &catalog.whisper_base,
        ];

        let status = ai_status(&installed, "Whisper {}", "en");

        assert_eq!(
            Some(AiStatus {
                ready: true,
                summary: "Whisper Base · DeepFilterNet 3 · English → Polish".into(),
            }),
            status
        );
    }

    /// Without a captions model the card says what the models are for.
    #[test]
    fn the_ai_card_is_not_ready_without_captions() {
        let catalog = ModelCatalog::get();
        assert_eq!(None, ai_status(&[], "Whisper {}", "en"));
        assert_eq!(
            None,
            ai_status(&[&catalog.deep_filter_net], "Whisper {}", "en")
        );
    }

    #[test]
    fn the_ai_card_counts_downloaded_models_only() {
        let catalog = ModelCatalog::get();
        let states = [
            state(&catalog.whisper_small, ModelStatus::Installed { bytes: 1 }),
            state(
                &catalog.whisper_tiny,
                ModelStatus::Missing { failure: None },
            ),
            state(&catalog.rnnoise, ModelStatus::BuiltIn),
            state(
                &catalog.deep_filter_net,
                ModelStatus::Downloading { bytes: 1, total: 2 },
            ),
        ];
        assert_eq!(vec![&catalog.whisper_small], installed(&states));
        assert_eq!(
            "Whisper Small",
            ai_status(&installed(&states), "Whisper {}", "en")
                .unwrap()
                .summary
        );
    }

    /// As in the design: Base and DeepFilterNet 3 installed, with their real sizes on disk
    /// (mobile `ModelsScreenTest.designState`).
    fn design_state() -> Vec<ModelState<'static>> {
        let catalog = ModelCatalog::get();
        catalog
            .all()
            .into_iter()
            .map(|model| {
                let status = if *model == catalog.whisper_base || *model == catalog.deep_filter_net
                {
                    ModelStatus::Installed {
                        bytes: model.installed_bytes(),
                    }
                } else if model.is_built_in() {
                    ModelStatus::BuiltIn
                } else {
                    ModelStatus::Missing { failure: None }
                };
                state(model, status)
            })
            .collect()
    }

    #[test]
    fn models_with_their_real_sizes() {
        let states = design_state();
        let groups = groups(&states, "en");
        let titles: Vec<&str> = groups.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            vec![
                "Captions · Whisper",
                "Voice cleanup",
                "Caption translation · offline, per language pair"
            ],
            titles
        );
        let shown: Vec<Vec<(String, String, ModelAction)>> = groups
            .iter()
            .map(|(_, rows)| {
                rows.iter()
                    .map(|r| (r.name.to_string(), r.detail.to_string(), r.action))
                    .collect()
            })
            .collect();
        let row = |name: &str, detail: &str, action| (name.into(), detail.into(), action);
        assert_eq!(
            vec![
                vec![
                    row("Tiny", "78 MB", ModelAction::Get),
                    row("Base", "148 MB", ModelAction::Installed),
                    row("Small", "488 MB", ModelAction::Get),
                    row("Large v3 Turbo", "574 MB", ModelAction::Get),
                ],
                vec![
                    row("DeepFilterNet 3", "8.6 MB", ModelAction::Installed),
                    row("RNNoise", "lite", ModelAction::BuiltIn),
                ],
                vec![
                    row("English → Polish", "25 MB", ModelAction::Get),
                    row("Polish → English", "26 MB", ModelAction::Get),
                    row("English → German", "26 MB", ModelAction::Get),
                    row("German → English", "25 MB", ModelAction::Get),
                ],
            ],
            shown
        );
        let defaults: Vec<&str> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().filter(|r| r.is_default))
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(vec!["whisper-base"], defaults);

        // 147,951,465 + 8,589,309 bytes on disk.
        let (total, slices) = storage(&states);
        assert_eq!("157 MB", decimal_size(total));
        let colors: Vec<ModelColor> = slices.iter().map(|s| s.color).collect();
        assert_eq!(vec![ModelColor::Base, ModelColor::Other], colors);
        assert!(
            (slices[0].share - 0.945).abs() < 0.001,
            "{}",
            slices[0].share
        );
        assert!((slices.iter().map(|s| s.share).sum::<f32>() - 1.0).abs() < 1e-5);
    }

    /// Settings' "AI models" follows the list (issue #219, mobile `modelBytes`): a finished
    /// download adds its bytes and a removal takes them away; downloads under way, queued,
    /// held or failed and the built-in models count nothing.
    #[test]
    fn the_installed_bytes_follow_downloads_and_removals() {
        let catalog = ModelCatalog::get();
        let mut states = vec![
            state(
                &catalog.whisper_base,
                ModelStatus::Installed { bytes: 147_951_465 },
            ),
            state(
                &catalog.whisper_tiny,
                ModelStatus::Downloading {
                    bytes: 38_845_857,
                    total: 77_691_713,
                },
            ),
            state(
                &catalog.whisper_small,
                ModelStatus::Waiting {
                    metered: true,
                    bytes: 87_601_967,
                },
            ),
            state(&catalog.deep_filter_net, ModelStatus::Queued { bytes: 0 }),
            state(
                &catalog.translate_en_pl,
                ModelStatus::Missing {
                    failure: Some(DownloadFailure::Corrupt),
                },
            ),
            state(&catalog.rnnoise, ModelStatus::BuiltIn),
        ];
        assert_eq!(147_951_465, installed_bytes(&states));

        // Tiny's download finishes.
        states[1].status = ModelStatus::Installed { bytes: 77_691_713 };
        assert_eq!(147_951_465 + 77_691_713, installed_bytes(&states));

        // Base is removed.
        states[0].status = ModelStatus::Missing { failure: None };
        assert_eq!(77_691_713, installed_bytes(&states));
        // The storage bar on the AI models screen shows the same total.
        assert_eq!(installed_bytes(&states), storage(&states).0);
    }

    #[test]
    fn translations_show_their_languages_in_polish() {
        let states = design_state();
        let groups = groups(&states, "pl");
        assert_eq!("Angielski → Polski", groups[2].1[0].name.as_str());
    }

    #[test]
    fn downloads_show_progress_waiting_and_failures() {
        let catalog = ModelCatalog::get();
        let states = [
            state(
                &catalog.whisper_tiny,
                ModelStatus::Downloading {
                    bytes: 38_845_857,
                    total: 77_691_713,
                },
            ),
            state(
                &catalog.whisper_base,
                ModelStatus::Waiting {
                    metered: true,
                    bytes: 0,
                },
            ),
            state(
                &catalog.whisper_small,
                ModelStatus::Missing {
                    failure: Some(DownloadFailure::Corrupt),
                },
            ),
            state(
                &catalog.whisper_large_turbo,
                ModelStatus::Missing {
                    failure: Some(DownloadFailure::Unavailable),
                },
            ),
            state(
                &catalog.deep_filter_net,
                ModelStatus::Waiting {
                    metered: false,
                    bytes: 0,
                },
            ),
            state(&catalog.translate_en_pl, ModelStatus::Queued { bytes: 0 }),
        ];
        let rows: Vec<ModelRowView> = states.iter().map(|s| row(s, "en")).collect();
        let shown: Vec<(&str, ModelAction, bool)> = rows
            .iter()
            .map(|r| (r.detail.as_str(), r.action, r.failed))
            .collect();
        assert_eq!(
            vec![
                ("50% of 78 MB", ModelAction::Cancel, false),
                (
                    "Waiting for an unmetered connection",
                    ModelAction::Cancel,
                    false
                ),
                ("Download failed its check", ModelAction::Retry, true),
                ("Source not available", ModelAction::Retry, true),
                ("Waiting for a connection", ModelAction::Cancel, false),
                ("Queued", ModelAction::Cancel, false),
            ],
            shown
        );
        assert!(rows[0].downloading);
        assert!((rows[0].progress - 0.5).abs() < 0.001);
        assert!(rows[1..].iter().all(|r| !r.downloading));
        // Nothing installed: "0 B" on this computer.
        assert_eq!("0 B", decimal_size(storage(&states).0));
    }

    #[test]
    fn a_held_download_counts_what_is_left_to_fetch() {
        let catalog = ModelCatalog::get();
        let small = state(
            &catalog.whisper_small,
            ModelStatus::Waiting {
                metered: true,
                bytes: 87_601_967,
            },
        );
        assert!(held(&small));
        assert_eq!("400 MB", decimal_size(remaining(&small)));
        let retrying = state(
            &catalog.whisper_small,
            ModelStatus::Waiting {
                metered: false,
                bytes: 0,
            },
        );
        assert!(!held(&retrying));
    }

    /// The metered decision: ask only when asked to and the system says the connection is
    /// metered; without the question the system is not even asked.
    #[test]
    fn the_metered_prompt_needs_the_setting_and_a_metered_connection() {
        assert!(metered_needs_ok(true, || Some(true)));
        assert!(!metered_needs_ok(true, || Some(false)));
        assert!(!metered_needs_ok(true, || None));
        assert!(!metered_needs_ok(false, || panic!("not asked")));
    }

    #[test]
    fn percentages_round_down() {
        assert_eq!(0, percent(0, 0));
        assert_eq!(49, percent(499, 1000));
        assert_eq!(100, percent(1000, 1000));
    }
}
