//! Importing files gives the mobile media id and the right kind and size.

use std::path::PathBuf;

use clipra_engine::import::inspect;
use clipra_model::MediaKind;

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

#[test]
fn a_video_a_sound_and_a_photo() {
    let video = inspect(&media("small-h264.mp4")).unwrap();
    assert_eq!(video.kind, MediaKind::Video);
    assert_eq!((video.width, video.height), (320, 240));
    assert!(
        (900_000..1_100_000).contains(&video.duration_us),
        "{}",
        video.duration_us
    );
    assert!(!video.has_audio);
    assert_eq!(video.id.len(), 64);
    assert_eq!(video.display_name, "small-h264.mp4");
    assert!(video.uri.starts_with("file:///"));

    let sound = inspect(&media("tone-440-44k.m4a")).unwrap();
    assert_eq!(sound.kind, MediaKind::Audio);
    assert!(sound.has_audio);

    let photo = inspect(&media("photo.png")).unwrap();
    assert_eq!(photo.kind, MediaKind::Photo);
    assert_eq!((photo.width, photo.height), (64, 48));
    assert_eq!(photo.duration_us, 0);
}
