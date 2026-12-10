//! Native file dialogs (spec section 3.1): the file chooser portal on Linux, the system dialogs
//! elsewhere. The caller names the file types the dialog lists, in the interface language, as it
//! does the title: this crate has no strings of its own.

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

impl FileKind {
    /// Every kind, for tests that check each one's dialog.
    pub const ALL: [FileKind; 5] = [
        FileKind::Media,
        FileKind::Sound,
        FileKind::Project,
        FileKind::Lut,
        FileKind::Subtitles,
    ];

    /// The file types its dialog lists, the first one chosen when it opens.
    pub fn types(self) -> &'static [FileType] {
        match self {
            FileKind::Media => &[
                FileType::Media,
                FileType::Videos,
                FileType::Photos,
                FileType::Sounds,
            ],
            FileKind::Sound => &[FileType::Sounds],
            FileKind::Project => &[FileType::Project],
            FileKind::Lut => &[FileType::Lut],
            FileKind::Subtitles => &[FileType::Subtitles],
        }
    }
}

/// One file type in a dialog's list (the portal's filter), which the caller names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    /// Videos, photos and sounds together.
    Media,
    Videos,
    Photos,
    Sounds,
    /// A Clipra project (`project.json`).
    Project,
    /// A `.cube` LUT.
    Lut,
    /// A `.srt` file.
    Subtitles,
}

const VIDEO: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mts", "m2ts", "3gp", "mxf",
];
const PHOTO: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "heic", "heif", "avif", "bmp", "tif", "tiff", "gif",
];
const SOUND: &[&str] = &["mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "wma"];

impl FileType {
    /// The extensions of the files it lists, lowercase and without the dot.
    pub fn extensions(self) -> Vec<&'static str> {
        match self {
            FileType::Media => VIDEO.iter().chain(PHOTO).chain(SOUND).copied().collect(),
            FileType::Videos => VIDEO.to_vec(),
            FileType::Photos => PHOTO.to_vec(),
            FileType::Sounds => SOUND.to_vec(),
            FileType::Project => vec!["json"],
            FileType::Lut => vec!["cube"],
            FileType::Subtitles => vec!["srt"],
        }
    }
}

fn dialog(kind: FileKind, title: &str, name: impl Fn(FileType) -> String) -> rfd::AsyncFileDialog {
    kind.types()
        .iter()
        .fold(rfd::AsyncFileDialog::new().set_title(title), |d, &t| {
            d.add_filter(name(t), &t.extensions())
        })
}

/// Asks for files to open; empty when cancelled. `name` names each of the kind's file types
/// (`FileKind::types`) in the interface language, as the dialog lists them.
pub async fn pick_files(
    kind: FileKind,
    title: &str,
    name: impl Fn(FileType) -> String,
    multiple: bool,
) -> Vec<PathBuf> {
    let d = dialog(kind, title, name);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Media lists every media file first, then videos, photos and sounds on their own.
    #[test]
    fn media_lists_all_then_each() {
        let types = FileKind::Media.types();
        assert_eq!(types[0], FileType::Media);
        let all = FileType::Media.extensions();
        for t in &types[1..] {
            assert!(t.extensions().iter().all(|e| all.contains(e)), "{t:?}");
        }
        assert_eq!(
            all.len(),
            types[1..]
                .iter()
                .map(|t| t.extensions().len())
                .sum::<usize>()
        );
    }

    /// Every kind lists at least one type, and every type has extensions.
    #[test]
    fn every_kind_lists_types_with_extensions() {
        for kind in FileKind::ALL {
            assert!(!kind.types().is_empty(), "{kind:?}");
            for t in kind.types() {
                assert!(!t.extensions().is_empty(), "{t:?}");
            }
        }
    }

    /// The MIME types that make a file manager offer Clipra for each extension the import dialog
    /// lists (`FileType::Media`), as the desktop file's `MimeType` names them (#169). Names from
    /// shared-mime-info 2.4 (`freedesktop.org.xml`): the type of the extension's pattern, or an
    /// alias of it (`video/x-msvideo`, `audio/x-wav`). Vorbis and Opus files are
    /// `audio/x-vorbis+ogg` and `audio/x-opus+ogg`, kinds of `audio/ogg`: GIO counts an app that
    /// names only `audio/ogg` as a fallback for them, not as a recommended app.
    const DESKTOP_TYPES: &[(&str, &str)] = &[
        ("mp4", "video/mp4"),
        ("mov", "video/quicktime"),
        ("m4v", "video/mp4"),
        ("mkv", "video/x-matroska"),
        ("webm", "video/webm"),
        ("avi", "video/x-msvideo"),
        ("mts", "video/mp2t"),
        ("m2ts", "video/mp2t"),
        ("3gp", "video/3gpp"),
        ("mxf", "application/mxf"),
        ("jpg", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        ("png", "image/png"),
        ("webp", "image/webp"),
        ("heic", "image/heif"),
        ("heif", "image/heif"),
        ("avif", "image/avif"),
        ("bmp", "image/bmp"),
        ("tif", "image/tiff"),
        ("tiff", "image/tiff"),
        ("gif", "image/gif"),
        ("mp3", "audio/mpeg"),
        ("m4a", "audio/mp4"),
        ("aac", "audio/aac"),
        ("wav", "audio/x-wav"),
        ("flac", "audio/flac"),
        ("ogg", "audio/ogg"),
        ("ogg", "audio/x-vorbis+ogg"),
        ("opus", "audio/ogg"),
        ("opus", "audio/x-opus+ogg"),
        ("wma", "audio/x-ms-wma"),
    ];

    /// The entries of the desktop file's `MimeType` key.
    fn desktop_mime_types() -> Vec<String> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/linux/tech.idct.Clipra.desktop");
        let entry = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = entry
            .lines()
            .filter_map(|l| l.strip_prefix("MimeType="))
            .collect();
        assert_eq!(lines.len(), 1, "one MimeType line in {}", path.display());
        lines[0]
            .split(';')
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Every extension the import dialog lists has a MIME type in `DESKTOP_TYPES`, and the table
    /// has no row for an extension the dialog does not list.
    #[test]
    fn every_media_extension_has_a_desktop_type() {
        let offered = FileType::Media.extensions();
        let without: Vec<_> = offered
            .iter()
            .filter(|e| !DESKTOP_TYPES.iter().any(|(x, _)| x == *e))
            .collect();
        assert!(
            without.is_empty(),
            "no MIME type for {without:?}: add a row and the type to the desktop file"
        );
        let stale: Vec<_> = DESKTOP_TYPES
            .iter()
            .filter(|(x, _)| !offered.contains(x))
            .collect();
        assert!(
            stale.is_empty(),
            "rows for extensions the dialog does not list: {stale:?}"
        );
    }

    /// The desktop file's `MimeType` names every type of `DESKTOP_TYPES`, so a file manager offers
    /// Clipra for every file the import dialog takes.
    #[test]
    fn the_desktop_file_names_every_media_type() {
        let listed = desktop_mime_types();
        let missing: Vec<_> = DESKTOP_TYPES
            .iter()
            .filter(|(_, t)| !listed.iter().any(|l| l == t))
            .collect();
        assert!(
            missing.is_empty(),
            "not in the desktop file's MimeType: {missing:?}"
        );
    }
}
