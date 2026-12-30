//! Importing files gives the mobile media id and the right kind and size.

use std::path::PathBuf;

use clipra_engine::import::inspect;
use clipra_media::MediaError;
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

/// A photo that can't be drawn is refused (#420): its file was cut short while it was copied, or
/// has zeros where the rest belongs. One that is drawn as far as it goes is imported.
#[test]
fn a_photo_that_cannot_be_drawn_is_refused() {
    let path =
        std::env::temp_dir().join(format!("clipra-cut-{}", clipra_engine::library::new_id()));
    let cut = |name: &str, percent: usize, zeros: bool| {
        let mut bytes = std::fs::read(media(name)).unwrap();
        let whole = bytes.len();
        bytes.truncate(whole * percent / 100);
        if zeros {
            bytes.resize(whole, 0);
        }
        std::fs::write(&path, bytes).unwrap();
        inspect(&path).map(|photo| (photo.width, photo.height))
    };
    let damaged = |import: &Result<_, MediaError>| matches!(import, Err(MediaError::Damaged));
    for (name, percent) in [
        ("photo.heic", 95),
        ("photo-grid.heic", 60),
        ("photo-grid-rot.heic", 80),
        ("photo.avif", 60),
        ("photo.webp", 60),
        ("photo.bmp", 60),
        ("photo.tif", 60),
        ("photo.png", 50),
    ] {
        let refused = cut(name, percent, false);
        assert!(damaged(&refused), "{name} at {percent}%: {refused:?}");
    }
    let refused = cut("photo-grid.heic", 60, true);
    assert!(damaged(&refused), "zeros: {refused:?}");
    for (name, percent, size) in [
        ("photo.jpg", 50, (64, 48)),
        ("photo.gif", 60, (64, 48)),
        // Only its thumbnail is cut off.
        ("photo-grid.heic", 95, (128, 96)),
        // Without its last bytes FFmpeg can't decode it, but it is drawn.
        ("photo-p3-cicp.png", 99, (128, 64)),
    ] {
        assert_eq!(cut(name, percent, false).ok(), Some(size), "{name}");
    }
    std::fs::remove_file(path).unwrap();
}

/// A JPEG XL, still or animated, is a photo where FFmpeg has a decoder for it and refused where it
/// has none (the FFmpeg we ship), never a video (#420).
#[test]
fn a_jpeg_xl_is_never_a_video() {
    // 8 x 8 pixels, made with FFmpeg's `libjxl` and `libjxl_anim`.
    const STILL: &[u8] =
        b"\xff\x0a\x41\x06\x00\x13\x88\x02\x00\xc4\x00\xb5\x9f\x20\x00\x00\x15\x2a\xa3\x8c\x1b\xbc\
        \x9c\xeb\xf9\xf2\x43\x87\xc5\xb4\x8d\xeb\x0c\x6d\xb5\x6d\x61\x09\x63\xb3\xbd\x30\x48\x48\
        \x38\x83\x8d\x8b\x1e\xbe\x39\x49\x03\xd3\x1b\x90\x90\x4a\x12\x00";
    const ANIMATED: &[u8] =
        b"\xff\x0a\x41\x04\x0d\x00\x20\x27\x00\x13\x08\x28\x00\xa8\x00\xb5\x9f\x20\x00\x00\x15\x2a\
        \xa3\x8c\x1b\xbc\x9c\xeb\xf9\xf2\x43\x87\xc5\xb4\x8d\xeb\x0c\x6d\xb5\x6d\x61\x09\x63\xb3\
        \xbd\x30\x48\x48\x28\x24\xc6\x06\x43\x2c\x95\x24\x00\x00\x13\x28\x0a\x00\xc4\x00\xb5\x9f\
        \x20\x00\x00\x15\x2a\xa3\x8c\x1b\xbc\x9c\xeb\xf9\xf2\x43\x87\xc5\xb4\x8d\xeb\x0c\x6d\xb5\
        \x6d\x61\x09\x63\xb3\xbd\x30\x48\x48\x38\x83\x8d\x8b\x1e\xbe\x39\x4b\x23\xd3\x19\x90\x90\
        \x4a\x12\x00";
    for (bytes, name) in [(STILL, "still"), (ANIMATED, "animated")] {
        let path =
            std::env::temp_dir().join(format!("clipra-jxl-{}", clipra_engine::library::new_id()));
        std::fs::write(&path, bytes).unwrap();
        let photo = inspect(&path);
        let drawn = clipra_engine::cache::still(&path, 0, 8);
        std::fs::remove_file(path).unwrap();
        assert_eq!(photo.is_ok(), drawn.is_ok(), "{name}: {photo:?}");
        assert!(!photo.is_ok_and(|p| p.kind != MediaKind::Photo), "{name}");
    }
}
