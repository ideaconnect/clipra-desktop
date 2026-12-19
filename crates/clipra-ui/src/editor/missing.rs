//! Missing media (#213, #216): clips whose file is gone are marked on the timeline, their label
//! opens the Missing media sheet, and Find file relinks the media, which brings every clip of it
//! back as it was edited (mobile `MissingMediaSheet`, `relink`, `confirmRelink`). On desktop,
//! the folder of a found file is then searched for the project's other missing files.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use clipra_engine::import::inspect;
use clipra_engine::jobs::Priority;
use clipra_engine::relink;
use clipra_engine::resolver::DesktopResolver;
use clipra_model::{AllOf, EditCommand, MediaAsset, MediaKind, Project, RelinkMedia};
use clipra_platform::{FileKind, pick_files};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{EditorVm, with_editor};
use crate::app::{Ui, post, with_ui};
use crate::labels;
use crate::tr::{tr, tr_n, trf};
use crate::{ClipKind, EditorMessage, EditorState, MissingFileView};

/// A file picked for missing media that isn't the same file: used only once confirmed.
pub(crate) struct RelinkCandidate {
    media_id: String,
    asset: MediaAsset,
    folder: Option<PathBuf>,
}

/// A file in the sheet: the project's media and how many clips play it.
pub(crate) struct MissingFile<'a> {
    pub asset: &'a MediaAsset,
    pub clips: usize,
}

/// The media of `project` in `missing`, in the project's order, with their clips counted
/// (mobile `missingFiles`).
pub(crate) fn missing_files<'a>(
    project: &'a Project,
    missing: &HashSet<String>,
) -> Vec<MissingFile<'a>> {
    project
        .media
        .iter()
        .filter(|a| missing.contains(&a.id))
        .map(|asset| MissingFile {
            asset,
            clips: project
                .layers
                .iter()
                .flat_map(|l| &l.clips)
                .filter(|c| c.source.as_ref().is_some_and(|s| s.media_id == asset.id))
                .count(),
        })
        .collect()
}

fn kind_name(kind: MediaKind) -> String {
    match kind {
        MediaKind::Video => tr("Video"),
        MediaKind::Photo => tr("Photo"),
        MediaKind::Audio => tr("Sound"),
    }
}

/// A row of the sheet: kind, length and size; when it was taken and its clips.
fn row(file: &MissingFile<'_>) -> MissingFileView {
    let asset = file.asset;
    let kind = kind_name(asset.kind);
    let mut details = vec![kind.clone()];
    if asset.kind != MediaKind::Photo && asset.duration_us > 0 {
        details.push(labels::duration(asset.duration_us));
    }
    if asset.size_bytes > 0 {
        details.push(crate::tr::size(asset.size_bytes as u64));
    }
    let mut usage = Vec::new();
    if asset.taken_at_millis > 0
        && let Ok(t) = jiff::Timestamp::from_millisecond(asset.taken_at_millis)
    {
        let date = t.to_zoned_datetime(jiff::tz::TimeZone::system()).date();
        usage.push(trf("Taken {}", &[&labels::medium_date(date)]));
    }
    usage.push(if file.clips == 0 {
        tr("Not on the timeline")
    } else {
        tr_n("{n} clip", "{n} clips", file.clips as i64)
    });
    MissingFileView {
        name: if asset.display_name.is_empty() {
            kind
        } else {
            asset.display_name.clone()
        }
        .into(),
        kind: match asset.kind {
            MediaKind::Video => ClipKind::Video,
            MediaKind::Photo => ClipKind::Photo,
            MediaKind::Audio => ClipKind::Audio,
        },
        details: details.join(" · ").into(),
        usage: usage.join(" · ").into(),
    }
}

/// The question when another file is picked (mobile `RelinkDialog`).
fn relink_body(project: &Project, media_id: &str, asset: &MediaAsset) -> String {
    let name = if asset.display_name.is_empty() {
        tr("This file")
    } else {
        asset.display_name.clone()
    };
    let mut body = trf(
        "{} isn't the file the project used. Use it anyway?",
        &[&name],
    );
    let (refitted, clips) = RelinkMedia::refitted(project, media_id, asset);
    if refitted > 0 {
        body.push(' ');
        body.push_str(&if clips == 1 {
            tr("Its clip doesn't fit in it and will play another part of it.")
        } else {
            trf(
                "Clips that don't fit in it will play another part of it: {} of {}.",
                &[&refitted, &clips],
            )
        });
    }
    body
}

impl EditorVm {
    /// The project's media whose file is gone.
    pub(crate) fn find_missing_media(&self) -> HashSet<String> {
        self.project()
            .media
            .iter()
            .filter(|a| DesktopResolver::is_missing(a))
            .map(|a| a.id.clone())
            .collect()
    }

    /// Fills the sheet's rows; closes it when nothing is missing any more.
    pub(crate) fn refresh_missing(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let files = missing_files(&project, &self.missing);
        self.missing_rows = files.iter().map(|f| f.asset.id.clone()).collect();
        let state = ui.window.global::<EditorState>();
        let rows: Vec<MissingFileView> = files.iter().map(row).collect();
        if rows.is_empty() {
            state.set_missing_shown(false);
        }
        state.set_missing_files(ModelRc::new(VecModel::from(rows)));
    }

    /// Opens the Missing media sheet, when anything is missing.
    pub(crate) fn show_missing(&mut self, ui: &Rc<Ui>) {
        self.missing = self.find_missing_media();
        self.refresh_missing(ui);
        if !self.missing.is_empty() {
            ui.window.global::<EditorState>().set_missing_shown(true);
        }
    }

    /// Find file for row `index`: the file dialog, then the picked file is looked at.
    fn find_missing(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(media_id) = usize::try_from(index)
            .ok()
            .and_then(|i| self.missing_rows.get(i))
            .cloned()
        else {
            return;
        };
        let _ = ui;
        let title = tr("Find file");
        slint::spawn_local(async move {
            let picked = pick_files(FileKind::Media, &title, labels::file_type, false).await;
            let Some(file) = picked.into_iter().next() else {
                return;
            };
            with_ui(|ui| {
                ui.ctx
                    .jobs
                    .add(format!("relink {media_id}"), Priority::Now, move || {
                        let asset = inspect(&file);
                        let folder = file.parent().map(PathBuf::from);
                        post(move |_| {
                            with_editor(|e, ui| match asset {
                                Ok(asset) => e.relink_picked(ui, media_id, asset, folder),
                                Err(err) => {
                                    log::warn!("can't read {}: {err}", file.display());
                                    e.say(ui, EditorMessage::ImportFailed);
                                }
                            })
                        });
                    });
            });
        })
        .ok();
    }

    /// The same file (the same fingerprint) relinks at once; another kind of media is refused;
    /// another file of the same kind waits for the user's answer (mobile `relink`).
    fn relink_picked(
        &mut self,
        ui: &Rc<Ui>,
        media_id: String,
        asset: MediaAsset,
        folder: Option<PathBuf>,
    ) {
        let project = self.project();
        let Some(missing) = project.asset(&media_id) else {
            return;
        };
        if asset.kind != missing.kind {
            self.say(ui, EditorMessage::RelinkWrongKind);
        } else if asset.id == media_id {
            self.apply_relink(ui, media_id, asset, folder);
        } else {
            let state = ui.window.global::<EditorState>();
            state.set_relink_body(relink_body(&project, &media_id, &asset).into());
            state.set_relink_shown(true);
            self.relink_candidate = Some(RelinkCandidate {
                media_id,
                asset,
                folder,
            });
        }
    }

    fn relink_answered(&mut self, ui: &Rc<Ui>, use_it: bool) {
        ui.window.global::<EditorState>().set_relink_shown(false);
        if let Some(c) = self.relink_candidate.take()
            && use_it
        {
            self.apply_relink(ui, c.media_id, c.asset, c.folder);
        }
    }

    /// Relinks `media_id` to `asset`; then looks next to it for the other missing files.
    fn apply_relink(
        &mut self,
        ui: &Rc<Ui>,
        media_id: String,
        asset: MediaAsset,
        folder: Option<PathBuf>,
    ) {
        if !self.edit(ui, RelinkMedia::new(media_id, asset)) {
            return;
        }
        self.say(ui, EditorMessage::Relinked);
        let project = self.project();
        let Some(folder) = folder.filter(|_| !relink::missing(&project).is_empty()) else {
            return;
        };
        ui.ctx
            .jobs
            .add("relink folder", Priority::Background, move || {
                let found = relink::find_in(&project, &folder, 1);
                if found.is_empty() {
                    return;
                }
                post(move |_| {
                    with_editor(|e, ui| {
                        let commands: Vec<Box<dyn EditCommand>> = found
                            .into_iter()
                            .map(|r| Box::new(r) as Box<dyn EditCommand>)
                            .collect();
                        e.edit(ui, AllOf::new(commands));
                    })
                });
            });
    }
}

/// Connects the sheet's and the dialog's callbacks.
pub(super) fn bind(state: &EditorState<'_>) {
    state.on_missing_clicked(|_| with_editor(|e, ui| e.show_missing(ui)));
    state.on_find_missing(|index| with_editor(|e, ui| e.find_missing(ui, index)));
    state.on_relink_use(|| with_editor(|e, ui| e.relink_answered(ui, true)));
    state.on_relink_cancel(|| with_editor(|e, ui| e.relink_answered(ui, false)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{Clip, ClipType, Layer, MediaRef};
    use std::sync::Arc;

    const SEC: i64 = 1_000_000;

    /// Mobile `MissingMediaSheetTest`'s project: a picker video split in three, a picker photo
    /// and a sound, all gone, and one more photo gone that no clip uses any more.
    fn lisbon() -> Project {
        // Noon on 5 November 2026, UTC: the same day in every time zone tests run in.
        let taken = 1_793_880_000_000;
        let asset =
            |id: &str, kind, name: &str, duration_us, size_bytes, taken_at_millis| MediaAsset {
                display_name: name.into(),
                duration_us,
                size_bytes,
                taken_at_millis,
                ..MediaAsset::new(id, format!("content://media/picker/0/{id}"), kind)
            };
        let clip = |id: &str, r#type, start, length, media: &str, from, to| Clip {
            source: Some(MediaRef::new(media, from, to)),
            ..Clip::new(id, r#type, start, length)
        };
        let mut project = Project::new("lisbon", "Lisbon weekend");
        project.media = vec![
            asset(
                "tram",
                MediaKind::Video,
                "30.mp4",
                12_400_000,
                48_300_000,
                taken,
            ),
            asset("stamp", MediaKind::Photo, "74.jpg", 0, 3_100_000, taken),
            asset(
                "habitat",
                MediaKind::Audio,
                "habitat.mp3",
                187_000_000,
                7_400_000,
                0,
            ),
            asset("old", MediaKind::Photo, "12.jpg", 0, 0, 0),
        ];
        let mut l1 = Layer::new("L1");
        l1.clips = vec![
            Arc::new(clip("t1", ClipType::Video, 0, 4 * SEC, "tram", 0, 4 * SEC)),
            Arc::new(clip(
                "t2",
                ClipType::Video,
                4 * SEC,
                4 * SEC,
                "tram",
                4 * SEC,
                8 * SEC,
            )),
            Arc::new(clip(
                "t3",
                ClipType::Video,
                8 * SEC,
                4 * SEC,
                "tram",
                8 * SEC,
                12 * SEC,
            )),
        ];
        let mut l2 = Layer::new("L2");
        l2.clips = vec![Arc::new(clip(
            "s",
            ClipType::Photo,
            0,
            3 * SEC,
            "stamp",
            0,
            0,
        ))];
        let mut l3 = Layer::new("L3");
        l3.clips = vec![Arc::new(clip(
            "m",
            ClipType::Audio,
            0,
            12 * SEC,
            "habitat",
            0,
            12 * SEC,
        ))];
        project.layers = vec![l1, l2, l3];
        project
    }

    fn all_missing() -> HashSet<String> {
        ["tram", "stamp", "habitat", "old"].map(String::from).into()
    }

    #[test]
    fn missing_files_count_their_clips() {
        let project = lisbon();
        let files = missing_files(&project, &all_missing());
        let ids: Vec<&str> = files.iter().map(|f| f.asset.id.as_str()).collect();
        assert_eq!(ids, ["tram", "stamp", "habitat", "old"]);
        let clips: Vec<usize> = files.iter().map(|f| f.clips).collect();
        assert_eq!(clips, [3, 1, 1, 0]);
        assert!(missing_files(&project, &HashSet::new()).is_empty());
    }

    #[test]
    fn each_missing_file_says_what_it_is() {
        let project = lisbon();
        let files = missing_files(&project, &all_missing());
        let rows: Vec<MissingFileView> = files.iter().map(row).collect();
        assert_eq!(rows[0].details, "Video · 0:12 · 48 MB");
        assert_eq!(rows[0].usage, "Taken Nov 5, 2026 · 3 clips");
        assert_eq!(rows[1].details, "Photo · 3.1 MB");
        assert_eq!(rows[2].details, "Sound · 3:07 · 7.4 MB");
        assert_eq!(rows[3].usage, "Not on the timeline");
    }
}
