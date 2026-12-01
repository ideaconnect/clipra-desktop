//! Native file dialogs (spec section 3.1): the file chooser portal on Linux, the system dialogs
//! elsewhere.

use std::path::PathBuf;

/// What a dialog offers to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// Videos, photos and sounds.
    Media,
    /// Sounds (music for the Audio library).
    Sound,
    /// A project file (`project.json`).
    Project,
    /// A `.cube` LUT.
    Lut,
    /// A `.srt` subtitle file.
    Subtitles,
}

const VIDEO: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mts", "m2ts", "3gp", "mxf",
];
const PHOTO: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "heic", "heif", "avif", "bmp", "tif", "tiff", "gif",
];
const SOUND: &[&str] = &["mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "wma"];

fn dialog(kind: FileKind, title: &str) -> rfd::AsyncFileDialog {
    let d = rfd::AsyncFileDialog::new().set_title(title);
    match kind {
        FileKind::Media => {
            let all: Vec<&str> = VIDEO.iter().chain(PHOTO).chain(SOUND).copied().collect();
            d.add_filter("Media", &all)
                .add_filter("Videos", VIDEO)
                .add_filter("Photos", PHOTO)
                .add_filter("Sounds", SOUND)
        }
        FileKind::Sound => d.add_filter("Sounds", SOUND),
        FileKind::Project => d.add_filter("Clipra project", &["json"]),
        FileKind::Lut => d.add_filter("LUT", &["cube"]),
        FileKind::Subtitles => d.add_filter("Subtitles", &["srt"]),
    }
}

/// Asks for files to open; empty when cancelled.
pub async fn pick_files(kind: FileKind, title: &str, multiple: bool) -> Vec<PathBuf> {
    let d = dialog(kind, title);
    if multiple {
        d.pick_files()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.path().to_path_buf())
            .collect()
    } else {
        d.pick_file()
            .await
            .map(|f| vec![f.path().to_path_buf()])
            .unwrap_or_default()
    }
}

/// Asks where to save, starting in `folder` with `name`; `None` when cancelled.
pub async fn pick_save_path(title: &str, folder: &std::path::Path, name: &str) -> Option<PathBuf> {
    rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_directory(folder)
        .set_file_name(name)
        .save_file()
        .await
        .map(|f| f.path().to_path_buf())
}
