//! Replace (spec section 3, the clip tools; mobile `EditorViewModel.replace`, #6): the selected
//! video, photo or sound clip plays another file. The file dialog picks one media file, it is
//! imported, and `ReplaceMedia` swaps the clip's media for it in the same undo step: the clip
//! keeps its place and length (a shorter video or sound shortens it), its effects, color and the
//! rest; its speed goes back to normal and the new media plays from its start.

use std::rc::Rc;

use clipra_engine::import::inspect;
use clipra_engine::jobs::Priority;
use clipra_model::{Clip, ClipType, EditCommand, EditRejected, MediaAsset, Project, ReplaceMedia};
use clipra_platform::{FileKind, pick_files};
use slint::ComponentHandle;

use super::{EditorVm, with_editor};
use crate::app::{Ui, post, with_ui};
use crate::tr::tr;
use crate::{EditorMessage, InspectorState};

/// Whether Replace is offered for `clip`: media clips only; text, captions and adjustment clips
/// have no media to replace.
pub(crate) fn replaceable(clip: &Clip) -> bool {
    matches!(
        clip.r#type,
        ClipType::Video | ClipType::Photo | ClipType::Audio
    )
}

/// Adds an imported file to the project and plays it in clip `clip_id` instead of its media, as
/// one edit (mobile: `ReplaceMedia(clipId, asset.id).apply(project.withAsset(asset))`).
pub(crate) struct ReplaceWithFile {
    pub clip_id: String,
    pub asset: MediaAsset,
}

impl EditCommand for ReplaceWithFile {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        ReplaceMedia::new(self.clip_id.clone(), self.asset.id.clone())
            .apply(&project.with_asset(self.asset.clone()))
    }
}

impl EditorVm {
    /// Replace on the selected clip: on a locked layer it says so; otherwise the file dialog,
    /// then the picked file is imported. Cancel changes nothing.
    pub(crate) fn replace_media(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let Some((layer, clip)) = self.selected().and_then(|id| project.find_clip(&id)) else {
            return;
        };
        if !replaceable(clip) {
            self.say(ui, EditorMessage::NotAvailable);
            return;
        }
        if layer.locked {
            self.say(ui, EditorMessage::LayerLocked);
            return;
        }
        let clip_id = clip.id.clone();
        let title = tr("Replace");
        slint::spawn_local(async move {
            let picked = pick_files(FileKind::Media, &title, crate::labels::file_type, false).await;
            let Some(file) = picked.into_iter().next() else {
                return;
            };
            with_ui(|ui| {
                ui.ctx
                    .jobs
                    .add(format!("replace {clip_id}"), Priority::Now, move || {
                        let asset = inspect(&file);
                        post(move |_| {
                            with_editor(|e, ui| match asset {
                                Ok(asset) => {
                                    e.edit(ui, ReplaceWithFile { clip_id, asset });
                                }
                                Err(err) => {
                                    log::warn!("can't import {}: {err}", file.display());
                                    e.say(ui, EditorMessage::ImportFailed);
                                }
                            })
                        });
                    });
            });
        })
        .ok();
    }
}

/// Connects the Clip tab's Replace (the clip menu's goes through `clip_menu`).
pub(super) fn bind(ui: &Rc<Ui>) {
    ui.window
        .global::<InspectorState>()
        .on_replace(|| with_editor(|e, ui| e.replace_media(ui)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{EditHistory, Layer, MediaKind, MediaRef, Reason, SetLayerLocked};
    use std::sync::Arc;

    const SEC: i64 = 1_000_000;

    /// A 6 s clip of a 20 s video, 2 s into it, at double speed, with an effect, and the sound
    /// to put in its place.
    fn beach() -> (Project, MediaAsset) {
        let mut project = Project::new("beach", "Beach day");
        project.media = vec![MediaAsset {
            duration_us: 20 * SEC,
            ..MediaAsset::new("waves", "file:///waves.mp4", MediaKind::Video)
        }];
        let mut clip = Clip::new("c1", ClipType::Video, 3 * SEC, 6 * SEC);
        clip.source = Some(MediaRef::new("waves", 2 * SEC, 14 * SEC));
        clip.speed.rate = 2.0;
        clip.effects = vec![clipra_model::Effect::new("vivid", 0.8)];
        let mut layer = Layer::new("L1");
        layer.clips = vec![Arc::new(clip)];
        project.layers = vec![layer];
        let gulls = MediaAsset {
            duration_us: 4 * SEC,
            display_name: "gulls.m4a".into(),
            ..MediaAsset::new("gulls", "file:///gulls.m4a", MediaKind::Audio)
        };
        (project, gulls)
    }

    #[test]
    fn replace_is_one_undo_step_with_the_import() {
        let (project, gulls) = beach();
        let mut history = EditHistory::new(project.clone());
        let replaced = history
            .apply(ReplaceWithFile {
                clip_id: "c1".into(),
                asset: gulls,
            })
            .unwrap();
        let (_, clip) = replaced.find_clip("c1").unwrap();
        assert_eq!(clip.r#type, ClipType::Audio);
        let source = clip.source.as_ref().unwrap();
        assert_eq!(source.media_id, "gulls");
        // Its place stays; the shorter sound shortens it, from its start, at normal speed.
        assert_eq!((clip.start_us, clip.duration_us), (3 * SEC, 4 * SEC));
        assert_eq!((source.in_point_us, source.out_point_us), (0, 4 * SEC));
        assert_eq!(clip.speed.rate, 1.0);
        assert_eq!(clip.effects.len(), 1);
        assert!(replaced.asset("gulls").is_some());

        // One undo brings the old media back, and the imported file goes with it.
        let undone = history.undo();
        assert_eq!(*undone, project);
        assert!(!history.can_undo());
    }

    #[test]
    fn a_locked_layer_refuses_and_keeps_the_project() {
        let (project, gulls) = beach();
        let locked = SetLayerLocked::new("L1", true).apply(&project).unwrap();
        let refused = ReplaceWithFile {
            clip_id: "c1".into(),
            asset: gulls,
        }
        .apply(&locked)
        .unwrap_err();
        assert_eq!(refused.reason, Reason::LayerLocked);
    }

    #[test]
    fn only_media_clips_are_replaced() {
        let kinds = [
            (ClipType::Video, true),
            (ClipType::Photo, true),
            (ClipType::Audio, true),
            (ClipType::Text, false),
            (ClipType::TextCard, false),
            (ClipType::Caption, false),
            (ClipType::Adjustment, false),
        ];
        for (r#type, expected) in kinds {
            let clip = Clip::new("c", r#type, 0, SEC);
            assert_eq!(replaceable(&clip), expected, "{type:?}");
        }
    }
}
