//! Replace (spec section 3, the clip tools; mobile `EditorViewModel.replace`, #6): the selected
//! video, photo or sound clip plays another file. The file dialog picks one media file, it is
//! imported, and `ReplaceMedia` swaps the clip's media for it in the same undo step: the clip
//! keeps its place and length (a shorter video or sound shortens it), its effects, color and the
//! rest; its speed goes back to normal and the new media plays from its start. With other media
//! the clip's transcript goes. A clip with a loudness target is measured on the new media before
//! the edit, so the same undo takes back both.

use std::rc::Rc;

use clipra_engine::cache::MediaCache;
use clipra_engine::import::inspect;
use clipra_engine::jobs::Priority;
use clipra_engine::{sound_analysis, sound_prep};
use clipra_model::{Clip, ClipType, EditCommand, EditRejected, MediaAsset, Project, ReplaceMedia};
use clipra_platform::{FileKind, pick_files};
use slint::ComponentHandle;

use super::{EditorVm, with_editor};
use crate::app::{Ui, post};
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
    /// The new media's loudness (LUFS) and true peak (dBTP) over what the clip plays of it.
    pub loudness: Option<(f32, f32)>,
}

impl ReplaceWithFile {
    pub(crate) fn new(clip_id: String, asset: MediaAsset) -> Self {
        Self {
            clip_id,
            asset,
            loudness: None,
        }
    }

    /// The edit with the new media measured, when `project`'s clip has a loudness target. It
    /// decodes the sound, so it runs on a job thread, before the edit: one undo takes back both.
    pub(crate) fn measured(self, project: &Project, cache: &MediaCache) -> Self {
        let loudness = self.apply(project).ok().and_then(|replaced| {
            let (_, clip) = replaced.find_clip(&self.clip_id)?;
            clip.audio.loudness_target?;
            let (path, from_us, to_us) = sound_prep::what_plays(&replaced, clip, cache)?;
            sound_analysis::loudness(&path, from_us, to_us)
                .map_err(|e| log::warn!("can't measure {}: {e}", path.display()))
                .ok()
                .flatten()
        });
        Self { loudness, ..self }
    }
}

impl EditCommand for ReplaceWithFile {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut replaced = ReplaceMedia::new(self.clip_id.clone(), self.asset.id.clone())
            .apply(&project.with_asset(self.asset.clone()))?;
        if let Some((lufs, true_peak_db)) = self.loudness
            && let Some((_, clip)) = replaced.find_clip(&self.clip_id)
        {
            let mut clip = clip.clone();
            clip.audio.measured_lufs = Some(lufs);
            clip.audio.true_peak_db = Some(true_peak_db);
            replaced = replaced.replace_clip(&clip);
        }
        Ok(replaced)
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
            with_editor(|e, ui| {
                let (project, cache) = (e.project(), ui.ctx.cache.clone());
                ui.ctx
                    .jobs
                    .add(format!("replace {clip_id}"), Priority::Now, move || {
                        let replace = inspect(&file).map(|asset| {
                            ReplaceWithFile::new(clip_id, asset).measured(&project, &cache)
                        });
                        post(move |_| {
                            with_editor(|e, ui| match replace {
                                Ok(replace) => {
                                    e.edit(ui, replace);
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
    use clipra_model::{
        AudioSettings, EditHistory, Layer, MediaKind, MediaRef, Reason, SetLayerLocked,
        VoiceCleanup,
    };
    use std::path::PathBuf;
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
            .apply(ReplaceWithFile::new("c1".into(), gulls))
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
        let refused = ReplaceWithFile::new("c1".into(), gulls)
            .apply(&locked)
            .unwrap_err();
        assert_eq!(refused.reason, Reason::LayerLocked);
    }

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
    }

    fn temp_cache() -> MediaCache {
        MediaCache::new(std::env::temp_dir().join(format!(
            "clipra-replace-{}",
            clipra_engine::library::new_id()
        )))
    }

    /// A 6 s sound clip, normalized to -14 LUFS and measured, with `audio` changed by `change`.
    fn normalized(change: impl FnOnce(&mut AudioSettings)) -> Project {
        let mut project = Project::new("talk", "Talk");
        project.media = vec![MediaAsset {
            duration_us: 20 * SEC,
            ..MediaAsset::new("old", "file:///old.m4a", MediaKind::Audio)
        }];
        let mut clip = Clip::new("c1", ClipType::Audio, 0, 6 * SEC);
        clip.source = Some(MediaRef::new("old", 0, 6 * SEC));
        clip.audio.loudness_target = Some(-14);
        clip.audio.measured_lufs = Some(-30.0);
        clip.audio.true_peak_db = Some(-9.0);
        change(&mut clip.audio);
        let mut layer = Layer::new("L1");
        layer.clips = vec![Arc::new(clip)];
        project.layers = vec![layer];
        project
    }

    fn measurement(project: &Project) -> (Option<f32>, Option<f32>) {
        let (_, clip) = project.find_clip("c1").unwrap();
        (clip.audio.measured_lufs, clip.audio.true_peak_db)
    }

    /// The measurement of the first `seconds` of the file at `path`.
    fn loudness_of(path: &std::path::Path, seconds: i64) -> (Option<f32>, Option<f32>) {
        let (lufs, peak) = sound_analysis::loudness(path, 0, seconds * SEC)
            .unwrap()
            .unwrap();
        (Some(lufs), Some(peak))
    }

    /// #374: a normalized clip plays the new file at its target, and one undo takes back the
    /// file and its measurement.
    #[test]
    fn a_normalized_clip_is_measured_on_the_new_file_in_the_same_step() {
        let project = normalized(|_| {});
        let cache = temp_cache();
        let speech = media("speech-english-16k.wav");
        let replace =
            ReplaceWithFile::new("c1".into(), inspect(&speech).unwrap()).measured(&project, &cache);
        let mut history = EditHistory::new(project.clone());
        let replaced = history.apply(replace).unwrap();

        // The 6 s the clip plays, not all 42 s of the file.
        assert_ne!(loudness_of(&speech, 6).0, loudness_of(&speech, 42).0);
        assert_eq!(measurement(&replaced), loudness_of(&speech, 6));

        assert_eq!(*history.undo(), project);
        assert!(!history.can_undo());
    }

    #[test]
    fn a_cleaned_voice_is_measured_on_what_plays() {
        let cleanup = VoiceCleanup::default();
        let project = normalized(|audio| audio.voice_cleanup = Some(cleanup));
        let cache = temp_cache();
        let speech = media("speech-english-16k.wav");
        let asset = inspect(&speech).unwrap();
        // The new file's cleaned mix is in the cache: here a tone.
        let mix = cache.voice_mix(&asset.id, cleanup);
        std::fs::create_dir_all(mix.parent().unwrap()).unwrap();
        std::fs::copy(media("tone-440-44k.m4a"), &mix).unwrap();

        let replaced = ReplaceWithFile::new("c1".into(), asset)
            .measured(&project, &cache)
            .apply(&project)
            .unwrap();

        assert_ne!(loudness_of(&mix, 6).0, loudness_of(&speech, 6).0);
        assert_eq!(measurement(&replaced), loudness_of(&mix, 6));
        cache.clear().unwrap();
    }

    #[test]
    fn without_a_target_or_a_sound_nothing_is_measured() {
        let cache = temp_cache();
        let rows = [
            (
                "no target",
                normalized(|audio| audio.loudness_target = None),
                "speech-english-16k.wav",
            ),
            ("a photo", normalized(|_| {}), "photo.jpg"),
        ];
        for (row, project, file) in rows {
            let replace = ReplaceWithFile::new("c1".into(), inspect(&media(file)).unwrap())
                .measured(&project, &cache);
            assert_eq!(replace.loudness, None, "{row}");
            // The old file's numbers are gone all the same.
            let replaced = replace.apply(&project).unwrap();
            assert_eq!(measurement(&replaced), (None, None), "{row}");
        }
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
