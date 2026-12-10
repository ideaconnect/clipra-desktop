//! A project saved on the phone (Save project file, ideaconnect/clipra#339) opens here through
//! Import project, and Relink finds its media by fingerprint (ADR 0003).

use std::path::PathBuf;

use clipra_engine::library::{Library, new_id};
use clipra_engine::relink::{find_in, missing, relink_all};
use clipra_platform::AppDirs;

fn here(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// The fixture is the phone's own file: written by its Save project file
/// (`ProjectFileTransfer`), with its video named by the phone's fingerprint of
/// `tests/media/small-h264.mp4` and linked by a `content://` URI.
#[test]
fn a_project_file_saved_on_the_phone_opens_with_its_media_relinked() {
    let root = std::env::temp_dir().join(format!(
        "clipra-phone-file-{}-{}",
        std::process::id(),
        new_id()
    ));
    let library = Library::new(AppDirs::under(&root));

    let imported = library
        .import(
            &here("tests/fixtures/phone-tram-ride.clipra.json"),
            &new_id(),
        )
        .unwrap();

    assert_ne!(imported.id, "0b8e6f3a-5c2d-4e7f-9a1b-2c3d4e5f6a7b");
    assert_eq!(imported.name, "Tram ride");
    assert_eq!(library.load(&imported.id).unwrap(), imported);
    // The length of In the phone saved (mobile #332) is read.
    let text = &imported.layers[1].clips[0];
    assert_eq!(text.animation.as_ref().unwrap().enter_us, Some(300_000));

    // Its video is on the phone: missing here until Relink finds the same file.
    let phone = imported.media[0].clone();
    assert!(phone.uri.starts_with("content://"));
    assert_eq!(missing(&imported).len(), 1);
    let relinks = find_in(&imported, &here("../../tests/media"), 0);
    assert_eq!(relinks.len(), 1);
    let fixed = relink_all(&imported, &relinks);
    assert!(missing(&fixed).is_empty());
    assert_eq!(fixed.media[0].id, phone.id);
    assert!(fixed.media[0].uri.ends_with("/tests/media/small-h264.mp4"));
    assert_eq!(fixed.media[0].display_name, phone.display_name);
    // Every clip comes back as the phone left it.
    assert_eq!(fixed.layers, imported.layers);
    std::fs::remove_dir_all(root).ok();
}
