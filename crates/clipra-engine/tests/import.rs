//! Importing files gives the mobile media id and the right kind and size.

use std::path::PathBuf;

use clipra_engine::import::inspect;
use clipra_model::{ClipType, MediaAsset, MediaKind};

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

/// Every type the import dialog offers under Photos is a photo of its upright size, placed as a
/// photo clip (#84). HEIC and AVIF are read by FFmpeg's MP4 demuxer: their brand tells them from
/// a video. A HEIC grid is its whole picture, not its first tile, and `irot` turns it.
#[test]
fn every_photo_type_is_a_photo() {
    for (name, size) in [
        ("photo.png", (64, 48)),
        ("photo.jpg", (64, 48)),
        ("photo.webp", (64, 48)),
        ("photo-alpha.webp", (64, 48)),
        ("photo.bmp", (64, 48)),
        ("photo.tif", (64, 48)),
        ("photo.gif", (64, 48)),
        ("photo.avif", (64, 48)),
        ("photo.heic", (64, 48)),
        ("photo-grid.heic", (128, 96)),
        ("photo-rot.heic", (48, 64)),
        ("photo-grid-rot.heic", (96, 128)),
        // Stored 64 x 48 and marked by their EXIF orientation (6: a quarter turn clockwise;
        // 5: the same turn and a mirror) to be shown upright as 48 x 64 (#110).
        ("photo-exif6.jpg", (48, 64)),
        ("photo-exif5.jpg", (48, 64)),
        ("photo-exif6.tif", (48, 64)),
        // A second picture in a JPEG and the frames of an animation don't make a video of it
        // (#398). The JPEG's first picture is stored 128 x 64 with orientation 6.
        ("photo-p3-exif6-mpf.jpg", (64, 128)),
        ("photo-anim.webp", (64, 48)),
        ("photo-anim.png", (64, 48)),
    ] {
        let photo = inspect(&media(name)).unwrap();
        assert_eq!(photo.kind, MediaKind::Photo, "{name}");
        assert_eq!((photo.width, photo.height), size, "{name}");
        // Photos are stored upright.
        assert_eq!(photo.rotation, 0, "{name}");
        assert_eq!(photo.duration_us, 0, "{name}");
        let clip = photo.clip_at("c", 0);
        assert_eq!(clip.r#type, ClipType::Photo, "{name}");
        assert_eq!(clip.duration_us, MediaAsset::PHOTO_DURATION_US, "{name}");
    }
    // HEVC in MP4 with an MP4 brand, a HEIC's nearest neighbour, stays a video.
    let video = inspect(&media("small-hevc.mp4")).unwrap();
    assert_eq!(video.kind, MediaKind::Video);
    assert!(video.duration_us > 0);
}
