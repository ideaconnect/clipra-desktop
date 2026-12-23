//! Home's view model (spec section 2): the project library, the New project panel and the quick
//! actions (mobile `HomeViewModel`, `NewProjectViewModel` and `TabletHomeScreen`).

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use clipra_engine::cache;
use clipra_engine::import::uri_path;
use clipra_engine::jobs::Priority;
use clipra_engine::library::{LibraryError, ProjectEntry, new_id};
use clipra_model::{
    AspectRatio, Background, Clip, ClipType, Format, FrameRate, Layout, Project, Resolution,
    TextFonts, TextSpec,
};
use clipra_platform::{FileKind, pick_files};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::{Ui, post, with_ui};
use crate::labels;
use crate::tr::{tr, trf};
use crate::{
    HomeDialog, HomeMessage, HomeState, MosaicLayout, ProjectBackground, ProjectCardView,
    ProjectRatio, ProjectResolution,
};

/// How the library is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Edited,
    Name,
}

/// A text card lasts 3 s (mobile `NewProjectViewModel.CARD_US`).
const CARD_US: i64 = 3_000_000;
/// How long a toast stays, as the editor's.
const MESSAGE_TIME: std::time::Duration = std::time::Duration::from_secs(4);

/// What Home shows.
#[derive(Default)]
pub struct HomeVm {
    order: Order,
    /// The cards on screen, in their order: the project and its file.
    shown: Vec<ProjectEntry>,
    /// The project a Rename or Delete question is about.
    asking: Option<ProjectEntry>,
    /// Hides the toast.
    message_timer: slint::Timer,
}

/// Shows `message` in Home's toast for a few seconds.
pub fn say(ui: &Rc<Ui>, message: HomeMessage) {
    ui.window.global::<HomeState>().set_message(message);
    ui.home
        .borrow()
        .message_timer
        .start(slint::TimerMode::SingleShot, MESSAGE_TIME, || {
            with_ui(|ui| {
                ui.window
                    .global::<HomeState>()
                    .set_message(HomeMessage::None)
            })
        });
}

impl HomeVm {
    /// Reads the library again and fills the grid.
    pub fn refresh(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<HomeState>();
        let search = state.get_search_text().to_lowercase();
        let mut entries: Vec<ProjectEntry> = ui
            .ctx
            .library
            .list()
            .into_iter()
            .filter(|e| search.is_empty() || e.project.name.to_lowercase().contains(&search))
            .collect();
        if self.order == Order::Name {
            entries.sort_by_key(|e| e.project.name.to_lowercase());
        }
        let now = SystemTime::now();
        let cards: Vec<ProjectCardView> = entries
            .iter()
            .map(|e| {
                let size = e.project.format.output_size();
                ProjectCardView {
                    name: e.project.name.clone().into(),
                    format: labels::format_badge(&e.project.format).into(),
                    duration: labels::duration(e.project.duration_us()).into(),
                    edited: labels::edited(e.edited, now).into(),
                    thumbnail: cover(ui, &e.project).unwrap_or_default(),
                    aspect: size.width as f32 / size.height.max(1) as f32,
                }
            })
            .collect();
        state.set_projects(ModelRc::new(VecModel::from(cards)));
        state.set_sort_label(
            match self.order {
                Order::Edited => tr("Last edited"),
                Order::Name => tr("Name"),
            }
            .into(),
        );
        state.set_output_size(output_size(&format_of(&state)).into());
        self.shown = entries;
    }
}

/// The picture of a project's card: its first picture's thumbnail (made on a job when missing).
fn cover(ui: &Rc<Ui>, project: &Project) -> Option<slint::Image> {
    let asset = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| matches!(c.r#type, ClipType::Video | ClipType::Photo))
        .min_by_key(|c| c.start_us)
        .and_then(|c| c.source.as_ref())
        .and_then(|s| project.asset(&s.media_id))?;
    thumbnail(ui, &asset.id, &asset.uri)
}

/// The thumbnail of media `id` at `uri`: decoded when cached, otherwise made in the background.
/// Until it is made, and for good when the original is gone, the one an older Clipra made.
pub fn thumbnail(ui: &Rc<Ui>, id: &str, uri: &str) -> Option<slint::Image> {
    let file = ui.ctx.cache.thumbnail(id);
    // Asked for before the job below, which deletes the old file.
    let shown = ui.image_or_old(&file, &ui.ctx.cache.old_thumbnail(id));
    if file.exists() {
        return shown;
    }
    let Some(path) = uri_path(uri).filter(|p| p.is_file()) else {
        return shown;
    };
    let (cache, id) = (ui.ctx.cache.clone(), id.to_string());
    ui.ctx
        .jobs
        .add(format!("thumbnail {id}"), Priority::Visible, move || {
            if let Err(e) = cache::thumbnail(&cache, &id, &path) {
                log::warn!("no thumbnail for {}: {e}", path.display());
                return;
            }
            post(|ui| ui.refresh());
        });
    shown
}

/// The project format the New project panel shows.
fn format_of(state: &HomeState<'_>) -> Format {
    Format {
        ratio: match state.get_ratio() {
            ProjectRatio::Reels => AspectRatio::Portrait9x16,
            ProjectRatio::Youtube => AspectRatio::Landscape16x9,
            ProjectRatio::Square => AspectRatio::Square1x1,
            ProjectRatio::Feed => AspectRatio::Portrait4x5,
            ProjectRatio::Classic => AspectRatio::Landscape4x3,
            ProjectRatio::Cinema => AspectRatio::Cinema21x9,
        },
        layout: match state.get_layout() {
            MosaicLayout::Single => Layout::Single,
            MosaicLayout::Split2 => Layout::Split2,
            MosaicLayout::Split3 => Layout::Split3,
            MosaicLayout::Grid2x2 => Layout::Grid2x2,
            MosaicLayout::Grid3x3 => Layout::Grid3x3,
        },
        resolution: match state.get_resolution() {
            ProjectResolution::Hd => Resolution::Hd,
            ProjectResolution::Fhd => Resolution::Fhd,
            ProjectResolution::Qhd => Resolution::Qhd,
            ProjectResolution::Uhd => Resolution::Uhd,
        },
        frame_rate: FrameRate::ALL
            .into_iter()
            .find(|f| f.fps() == state.get_frame_rate())
            .unwrap_or_default(),
        background: match state.get_background() {
            ProjectBackground::Black => Background::Black,
            ProjectBackground::White => Background::White,
            ProjectBackground::Yellow => Background::Yellow,
            ProjectBackground::Blur => Background::Blur,
        },
    }
}

/// "3840 × 2160"
fn output_size(format: &Format) -> String {
    let size = format.output_size();
    format!("{} × {}", size.width, size.height)
}

/// What opens after New project's Create.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Then {
    /// The editor.
    Edit,
    /// The editor with a card saying "Day one" in the project's colour (Text card).
    TextCard,
    /// The editor and the file dialog (Import).
    Import,
    /// The file dialog, then Auto captions over the editor (spec section 2).
    Captions,
    /// These files, imported (files opened with Clipra from the file manager).
    Files(Vec<PathBuf>),
}

/// Opens a new project with `files` in it, as Import on Home does after the file dialog.
pub fn open_files(ui: &Rc<Ui>, files: Vec<PathBuf>) {
    create(ui, Then::Files(files));
}

/// Text card's card on Home: "Day one" in the project's `background` colour, black for Blur,
/// with words that stand out on it (#93; mobile does the same since ideaconnect/clipra#335).
fn day_one(background: Background) -> Clip {
    let mut card = Clip::new(clipra_model::random_id(), ClipType::TextCard, 0, CARD_US);
    let mut text = TextSpec::new(tr("Day one"));
    text.font = TextFonts::BRICOLAGE.into();
    text.weight = 800;
    text.size = 0.08;
    text.color = background.words_color();
    text.background = Some(background.color());
    card.text = Some(text);
    card
}

/// Makes a project with the New project panel's format and opens it.
fn create(ui: &Rc<Ui>, then: Then) {
    let state = ui.window.global::<HomeState>();
    let mut project = Project::new(new_id(), tr("Untitled project"));
    project.format = format_of(&state);
    project.created_at_millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    if matches!(then, Then::TextCard) {
        let card = day_one(project.format.background);
        project.layers[0].clips.push(Arc::new(card));
    }
    // A full disk keeps Home open instead of ending the app.
    if let Err(e) = ui.ctx.library.save(&project) {
        log::error!("can't create the project: {e}");
        return;
    }
    if ui.open_editor(project).is_err() {
        return;
    }
    if let Some(editor) = ui.editor.borrow_mut().as_mut() {
        match then {
            Then::Edit => {}
            Then::TextCard => editor.select_first(ui),
            Then::Import => editor.import_media(ui),
            Then::Captions => crate::captions::start_from_home(ui),
            Then::Files(files) => crate::editor::import_files(ui, files),
        }
    }
}

/// The project card at `index`.
fn shown(ui: &Rc<Ui>, index: i32) -> Option<ProjectEntry> {
    let home = ui.home.borrow();
    usize::try_from(index)
        .ok()
        .and_then(|i| home.shown.get(i).cloned())
}

/// Asks `dialog` about the project at `index`.
fn ask(ui: &Rc<Ui>, index: i32, dialog: HomeDialog) {
    let Some(entry) = shown(ui, index) else {
        return;
    };
    let state = ui.window.global::<HomeState>();
    state.set_dialog_name(entry.project.name.clone().into());
    state.set_dialog_title(trf("Delete \"{}\"?", &[&entry.project.name]).into());
    state.set_dialog(dialog);
    ui.home.borrow_mut().asking = Some(entry);
}

/// The answer to Rename or Delete (mobile `HomeViewModel.rename`, `delete`). A disk too full
/// to write leaves the library as it was.
fn answered(ui: &Rc<Ui>, confirmed: bool) {
    let state = ui.window.global::<HomeState>();
    let dialog = state.get_dialog();
    state.set_dialog(HomeDialog::None);
    let Some(entry) = ui.home.borrow_mut().asking.take() else {
        return;
    };
    if confirmed {
        let done = match dialog {
            HomeDialog::Rename => {
                let name = state.get_dialog_name().trim().to_string();
                if name.is_empty() {
                    Ok(())
                } else {
                    ui.ctx.library.rename(&entry.project.id, &name).map(|_| ())
                }
            }
            HomeDialog::Delete => ui.ctx.library.delete(&entry.project.id),
            HomeDialog::None => Ok(()),
        };
        match done {
            Ok(()) => {}
            Err(LibraryError::OpenElsewhere(_)) => say(ui, HomeMessage::OpenElsewhere),
            Err(e) => log::warn!("can't change the project {}: {e}", entry.project.id),
        }
    }
    ui.home.borrow_mut().refresh(ui);
    ui.window.invoke_focus_shortcuts();
}

/// Connects Home's callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<HomeState>();
    state.on_rename_project(|index| with_ui(|ui| ask(ui, index, HomeDialog::Rename)));
    state.on_delete_project(|index| with_ui(|ui| ask(ui, index, HomeDialog::Delete)));
    state.on_dialog_confirmed(|| with_ui(|ui| answered(ui, true)));
    state.on_dialog_cancelled(|| with_ui(|ui| answered(ui, false)));
    state.on_duplicate_project(|index| {
        with_ui(|ui| {
            let Some(entry) = shown(ui, index) else {
                return;
            };
            let name = trf("{} copy", &[&entry.project.name]);
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            if let Err(e) = ui.ctx.library.duplicate(&entry.project.id, &name, now) {
                log::warn!("can't duplicate {}: {e}", entry.project.id);
            }
            ui.home.borrow_mut().refresh(ui);
        })
    });
    state.on_search_changed(|_| with_ui(|ui| ui.home.borrow_mut().refresh(ui)));
    state.on_sort_clicked(|| {
        with_ui(|ui| {
            let mut home = ui.home.borrow_mut();
            home.order = match home.order {
                Order::Edited => Order::Name,
                Order::Name => Order::Edited,
            };
            home.refresh(ui);
        })
    });
    state.on_new_project_changed(|| {
        with_ui(|ui| {
            let state = ui.window.global::<HomeState>();
            state.set_output_size(output_size(&format_of(&state)).into());
        })
    });
    state.on_create_project(|| with_ui(|ui| create(ui, Then::Edit)));
    state.on_text_card(|| with_ui(|ui| create(ui, Then::TextCard)));
    state.on_import_media(|| with_ui(|ui| create(ui, Then::Import)));
    state.on_auto_captions(|| with_ui(|ui| create(ui, Then::Captions)));
    // On the tablet, Mosaic layout presets the New project panel (mobile `onMosaic`).
    state.on_mosaic_layout(|| {
        with_ui(|ui| {
            let state = ui.window.global::<HomeState>();
            state.set_layout(MosaicLayout::Grid2x2);
            state.set_output_size(output_size(&format_of(&state)).into());
        })
    });
    state.on_open_project(|index| {
        with_ui(|ui| {
            // Refused while it is open elsewhere: the toast says so.
            if let Some(entry) = shown(ui, index) {
                ui.open_editor(entry.project).ok();
            }
        })
    });
    state.on_show_in_file_manager(|index| {
        with_ui(|ui| {
            if let Some(entry) = shown(ui, index)
                && let Err(e) = clipra_platform::show_in_folder(&entry.path)
            {
                log::warn!("can't show {}: {e}", entry.path.display());
            }
        })
    });
    state.on_import_project(|| {
        let title = tr("Import project");
        slint::spawn_local(async move {
            let files: Vec<PathBuf> =
                pick_files(FileKind::Project, &title, labels::file_type, false).await;
            with_ui(|ui| {
                for file in files {
                    match ui.ctx.library.import(&file, &new_id()) {
                        // Its media are relinked in the editor (spec section 2).
                        Ok(project) => {
                            if ui.open_editor(project).is_ok()
                                && let Some(e) = ui.editor.borrow_mut().as_mut()
                            {
                                e.show_missing(ui);
                            }
                        }
                        Err(e) => {
                            log::warn!("can't import {}: {e}", file.display());
                            say(ui, HomeMessage::ImportFailed);
                        }
                    }
                }
            });
        })
        .ok();
    });
    state.on_ai_models(|| with_ui(crate::models_vm::show));
    state.on_manage_models(|| with_ui(crate::models_vm::show));
    state.on_settings(|| with_ui(crate::settings_vm::open));
}

#[cfg(test)]
mod tests {
    use clipra_model::TextColors;

    use super::*;

    /// #93: Home's Text card is in the project's colour, as the spec says, its words standing
    /// out on it; Blur's card is black.
    #[test]
    fn the_text_card_is_in_the_projects_colour() {
        let colours = |background| {
            let card = day_one(background);
            assert_eq!(card.r#type, ClipType::TextCard);
            let text = card.text.unwrap();
            (text.background, text.color)
        };
        assert_eq!(
            colours(Background::White),
            (Some(TextColors::WHITE), TextColors::BLACK)
        );
        assert_eq!(
            colours(Background::Yellow),
            (Some(TextColors::YELLOW), TextColors::BLACK)
        );
        assert_eq!(
            colours(Background::Black),
            (Some(TextColors::BLACK), TextColors::WHITE)
        );
        assert_eq!(
            colours(Background::Blur),
            (Some(TextColors::BLACK), TextColors::WHITE)
        );
    }
}
