//! Reading and writing .srt files (mobile #46, `SrtFiles`) the user picks with the file dialog;
//! nothing else is read or written, and nothing leaves the machine.

use std::path::Path;

use clipra_engine::settings::Language;
use clipra_model::{Cue, Project, Srt};

/// No caption file is this big; anything larger isn't one.
const MAX_BYTES: u64 = 4 << 20;

/// "Lisbon weekend 2026-11-07 142005.pl.srt" (mobile #234): the project's name, when the file
/// is saved and the captions' language, without characters file systems refuse. The language
/// tells the original and each translation apart and is what players look for next to a video
/// ("video.pl.srt"). The time keeps another save, or another project of the same name, from
/// taking the name.
pub(crate) fn file_name(project: &Project, saved_at: jiff::civil::DateTime) -> String {
    let cleaned: String = project
        .name
        .chars()
        .map(|c| if r#"\/:*?"<>|"#.contains(c) { ' ' } else { c })
        .collect();
    let name = match cleaned.trim() {
        "" => "captions",
        trimmed => trimmed,
    };
    let language: String = Srt::language(project)
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect();
    let suffix = if language.is_empty() {
        String::new()
    } else {
        format!(".{language}")
    };
    format!(
        "{name} {}{suffix}.srt",
        saved_at.strftime("%Y-%m-%d %H%M%S")
    )
}

/// Writes the captions shown (or the captions as heard) to `path`.
pub(crate) fn write(path: &Path, project: &Project) -> std::io::Result<()> {
    std::fs::write(path, Srt::write(&Srt::cues(project)))
}

/// The cues in the file at `path`, or none when it isn't captions. Decodes the bytes with
/// [`Srt::decode`]: UTF-8 with or without a byte order mark; UTF-16 with a mark, or
/// recognised by its NUL bytes; otherwise the legacy Windows code page of `language`.
pub(crate) fn read(path: &Path, language: Language) -> Vec<Cue> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() <= MAX_BYTES => {}
        _ => return Vec::new(),
    }
    match std::fs::read(path) {
        Ok(bytes) => Srt::read(&Srt::decode(&bytes, Srt::legacy_encoding(&language.code()))),
        Err(_) => Vec::new(),
    }
}

/// Ported from the mobile `SrtFilesTest` and `SrtFilesReadTest`: each language and each save
/// gets its own name, and reading a file decodes its bytes under the interface language.
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use clipra_model::{
        CaptionSpec, Clip, ClipType, EditCommand, Layer, LinkGroup, MediaRef, Project,
        ShowCaptionLanguage, Transcript, TranslateCaptions, Word,
    };

    use super::*;

    fn saved_at() -> jiff::civil::DateTime {
        jiff::civil::date(2026, 11, 7).at(14, 20, 5, 0)
    }

    fn caption(id: &str, start: i64, text: &str) -> Clip {
        Clip {
            caption: Some(CaptionSpec::new(vec![Word::new(text, 0, 1_000_000)])),
            ..Clip::new(id, ClipType::Caption, start, 1_000_000)
        }
    }

    fn project(name: &str, language: &str) -> Project {
        let mut source = Clip::new("src", ClipType::Video, 0, 5_000_000);
        source.source = Some(MediaRef::new("m", 0, 5_000_000));
        let mut project = Project::new("p", name);
        project.layers = vec![
            Layer {
                clips: vec![Arc::new(source)],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(caption("c1", 0, "Hello")),
                    Arc::new(caption("c2", 2_000_000, "there")),
                ],
                ..Layer::new("L2")
            },
        ];
        project.links = vec![Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["src".into(), "c1".into(), "c2".into()],
        })];
        project.transcripts = vec![Arc::new(Transcript::new("src", language, Vec::new()))];
        project
    }

    fn translated(project: &Project) -> Project {
        let ids = AtomicUsize::new(0);
        let texts = [("c1", "Cześć"), ("c2", "wam")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        TranslateCaptions::new("pl", texts)
            .ids(move || format!("t{}", ids.fetch_add(1, Ordering::Relaxed)))
            .apply(project)
            .unwrap()
    }

    #[test]
    fn the_name_says_the_captions_language() {
        let english = project("Projekt bez nazwy", "en");
        let polish = translated(&english);
        assert_eq!(
            "Projekt bez nazwy 2026-11-07 142005.en.srt",
            file_name(&english, saved_at())
        );
        assert_eq!(
            "Projekt bez nazwy 2026-11-07 142005.pl.srt",
            file_name(&polish, saved_at())
        );
        // The language chips choose what is saved, and so its name.
        let shown = ShowCaptionLanguage::new("").apply(&polish).unwrap();
        assert_eq!(
            "Projekt bez nazwy 2026-11-07 142005.en.srt",
            file_name(&shown, saved_at())
        );
        // Whisper heard Polish.
        assert_eq!(
            "Lisbon weekend 2026-11-07 142005.pl.srt",
            file_name(&project("Lisbon weekend", "pl"), saved_at())
        );
    }

    #[test]
    fn captions_without_a_known_language_are_named_without_one() {
        // Captions imported from an .srt file: no transcript says what they are in.
        let mut imported = project("Lisbon weekend", "en");
        imported.transcripts.clear();
        assert_eq!(
            "Lisbon weekend 2026-11-07 142005.srt",
            file_name(&imported, saved_at())
        );
        assert_eq!(
            "Lisbon weekend 2026-11-07 142005.pl.srt",
            file_name(&translated(&imported), saved_at())
        );
    }

    #[test]
    fn another_save_gets_another_name() {
        // The same captions saved again, and two projects that kept the default name.
        let first = file_name(&project("Untitled project", "en"), saved_at());
        let again = file_name(
            &project("Untitled project", "en"),
            jiff::civil::date(2026, 11, 7).at(14, 20, 6, 0),
        );
        assert_eq!("Untitled project 2026-11-07 142006.en.srt", again);
        assert_ne!(first, again);
    }

    #[test]
    fn characters_file_systems_refuse_are_left_out() {
        assert_eq!(
            "Q1 report  draft 2026-11-07 142005.en.srt",
            file_name(&project("Q1 report: draft", "en"), saved_at())
        );
        assert_eq!(
            "a b c 2026-11-07 142005.en.srt",
            file_name(&project(r"a/b\c", "en"), saved_at())
        );
        assert_eq!(
            "captions 2026-11-07 142005.en.srt",
            file_name(&project(r#" "?*" "#, "en"), saved_at())
        );
        // The time has no colon, and the language nothing but its code.
        assert_eq!(
            "Trip 2026-11-07 142005.pt-BR.srt",
            file_name(&project("Trip", "pt-BR/.."), saved_at())
        );
    }

    #[test]
    fn a_file_that_is_not_captions_has_no_cues() {
        let dir = std::env::temp_dir().join(format!("clipra-srt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not.srt");
        std::fs::write(&file, "hello").unwrap();
        assert!(read(&file, Language::English).is_empty());
        let saved = dir.join("saved.srt");
        write(&saved, &project("Trip", "en")).unwrap();
        assert_eq!(2, read(&saved, Language::English).len());
        assert!(read(&dir.join("missing.srt"), Language::English).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder of its own (`clipra-srt-read-<id>`), not the pid-keyed one
    /// `a_file_that_is_not_captions_has_no_cues` uses.
    fn read_test_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "clipra-srt-read-{}",
            clipra_engine::library::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cue_texts(cues: &[Cue]) -> Vec<&str> {
        cues.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn windows1250_file_under_the_polish_locale() {
        let dir = read_test_dir();
        let bytes: &[u8] =
            b"1\r\n00:00:01,000 --> 00:00:02,000\r\nZa\xBF\xF3\xB3\xE6 g\xEA\x9Cl\xB9 ja\x9F\xF1\r\n\r\n\
              2\r\n00:00:03,000 --> 00:00:04,000\r\n\xA3\xF3d\x9F, \x9Croda\r\n\r\n";
        let file = dir.join("probe-1250.srt");
        std::fs::write(&file, bytes).unwrap();
        let cues = read(&file, Language::Polish);
        assert_eq!(vec!["Zażółć gęślą jaźń", "Łódź, środa"], cue_texts(&cues));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn utf16_le_file_with_a_mark() {
        let dir = read_test_dir();
        let text = "1\r\n00:00:01,000 --> 00:00:02,000\r\nZażółć gęślą jaźń\r\n\r\n\
                     2\r\n00:00:03,000 --> 00:00:04,000\r\nŁódź, środa\r\n\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let file = dir.join("probe-utf16le.srt");
        std::fs::write(&file, &bytes).unwrap();
        let cues = read(&file, Language::English);
        assert_eq!(vec!["Zażółć gęślą jaźń", "Łódź, środa"], cue_texts(&cues));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows1252_file_under_the_default_locale() {
        let dir = read_test_dir();
        let bytes: &[u8] = b"1\r\n00:00:01,000 --> 00:00:02,000\r\nCaf\xE9, na\xEFve\r\n\r\n";
        let file = dir.join("probe-1252.srt");
        std::fs::write(&file, bytes).unwrap();
        let cues = read(&file, Language::English);
        assert_eq!(vec!["Café, naïve"], cue_texts(&cues));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
