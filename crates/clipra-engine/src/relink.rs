//! Relinking missing media (ADR 0003): a project copied from the phone, or whose files moved,
//! shows its media as missing; "Relink" searches a folder for files with the same fingerprint
//! and points each missing asset at its file, so every clip of it comes back as it was edited.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use clipra_media::fingerprint;
use clipra_model::{EditCommand, MediaAsset, Project, RelinkMedia};

use crate::import::inspect;
use crate::resolver::DesktopResolver;

/// Files larger than this are not considered (nothing a phone records is this big).
const MAX_FILE: u64 = 64 << 30;

/// The project's missing media.
pub fn missing(project: &Project) -> Vec<&MediaAsset> {
    project
        .media
        .iter()
        .filter(|a| DesktopResolver::is_missing(a))
        .collect()
}

/// Searches `folder` (and below, up to `depth` levels) for the missing media of `project`, by
/// fingerprint. Returns, for each one found, the command that relinks it.
pub fn find_in(project: &Project, folder: &Path, depth: usize) -> Vec<RelinkMedia> {
    let wanted: HashMap<&str, &MediaAsset> = missing(project)
        .into_iter()
        .map(|a| (a.id.as_str(), a))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    // Only files of a size a missing asset had (when known) need a fingerprint.
    let sizes: Vec<u64> = wanted
        .values()
        .filter(|a| a.size_bytes > 0)
        .map(|a| a.size_bytes as u64)
        .collect();
    let any_size = wanted.values().any(|a| a.size_bytes <= 0);
    let mut found = Vec::new();
    let mut files = Vec::new();
    collect(folder, depth, &mut files);
    for path in files {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_FILE || (!any_size && !sizes.contains(&meta.len())) {
            continue;
        }
        let Ok((id, _)) = fingerprint(&path) else {
            continue;
        };
        if !wanted.contains_key(id.as_str())
            || found.iter().any(|(i, _): &(String, PathBuf)| i == &id)
        {
            continue;
        }
        found.push((id, path));
    }
    found
        .into_iter()
        .filter_map(|(id, path)| {
            let asset = inspect(&path).ok()?;
            Some(RelinkMedia::new(id, asset))
        })
        .collect()
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() && depth > 0 => collect(&path, depth - 1, out),
            Ok(t) if t.is_file() => out.push(path),
            _ => {}
        }
    }
}

/// Applies every relink to `project` (as one step of the caller's history, or directly).
pub fn relink_all(project: &Project, relinks: &[RelinkMedia]) -> Project {
    relinks
        .iter()
        .fold(project.clone(), |p, r| r.apply(&p).unwrap_or(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{Clip, ClipType, Layer, MediaKind, MediaRef};
    use std::sync::Arc;

    #[test]
    fn a_phone_project_relinks_from_a_folder() {
        let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
        let original = inspect(&media.join("small-h264.mp4")).unwrap();
        // As the phone has it: same fingerprint, a content:// link.
        let mut phone = MediaAsset::new(
            original.id.clone(),
            "content://media/picker/0/video/42",
            MediaKind::Video,
        );
        phone.duration_us = original.duration_us;
        phone.size_bytes = original.size_bytes;
        let mut clip = Clip::new("c1", ClipType::Video, 0, 500_000);
        clip.source = Some(MediaRef::new(phone.id.clone(), 100_000, 600_000));
        let mut layer = Layer::new("L1");
        layer.clips.push(Arc::new(clip));
        let project = Project {
            media: vec![phone],
            layers: vec![layer],
            ..Project::new("p", "From the phone")
        };

        assert_eq!(missing(&project).len(), 1);
        let relinks = find_in(&project, &media, 2);
        assert_eq!(relinks.len(), 1);
        let fixed = relink_all(&project, &relinks);
        assert!(missing(&fixed).is_empty());
        assert!(fixed.media[0].uri.starts_with("file://"));
        // The clip keeps its in and out points.
        let source = fixed.layers[0].clips[0].source.as_ref().unwrap();
        assert_eq!(
            (source.in_point_us, source.out_point_us),
            (100_000, 600_000)
        );
    }
}
