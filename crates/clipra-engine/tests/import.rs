//! Importing files gives the mobile media id and the right kind and size.

#[path = "../../clipra-media/tests/common/damage.rs"]
mod damage;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use std::path::PathBuf;

use clipra_engine::import::inspect;
use clipra_media::MediaError;
use clipra_model::{ClipType, MediaAsset, MediaKind};
use damage::damaged;
use wrong_time::{unfinished, written};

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

/// A video or a sound that FFmpeg has no decoder for is refused, and the error names its codec
/// (#435): its clip would be empty or silent. The files are whole ones whose codec was given a
/// name that no FFmpeg knows.
#[test]
fn a_file_without_a_decoder_is_refused() {
    let path =
        std::env::temp_dir().join(format!("clipra-codec-{}", clipra_engine::library::new_id()));
    let import = |bytes: &[u8]| {
        std::fs::write(&path, bytes).unwrap();
        inspect(&path)
    };
    let read = |name: &str| std::fs::read(media(name)).unwrap();
    let renamed = |mut bytes: Vec<u8>, codec: &[u8; 4]| {
        let places: Vec<usize> = (0..bytes.len() - 3)
            .filter(|&at| bytes[at..].starts_with(codec))
            .collect();
        assert!(!places.is_empty(), "{codec:?}");
        for at in places {
            bytes[at..at + 4].copy_from_slice(b"zzzz");
        }
        import(&bytes)
    };
    // A cover (14: a PNG) at the end of `moov`, the last box of the file.
    let boxed = |name: &[u8; 4], content: &[u8]| {
        let size = (content.len() as u32 + 8).to_be_bytes();
        [&size[..], name, content].concat()
    };
    let png = [&[0, 0, 0, 14, 0, 0, 0, 0], &read("photo.png")[..]].concat();
    let cover = boxed(b"ilst", &boxed(b"covr", &boxed(b"data", &png)));
    let mut covered = read("bursts-gap.mp4");
    let moov = covered.windows(4).position(|w| w == b"moov").unwrap() - 4;
    let size = (covered.len() - moov + cover.len()) as u32;
    covered[moov..moov + 4].copy_from_slice(&size.to_be_bytes());
    covered.extend(cover);

    let (named, unnamed) = ("no decoder for zzzz", "no decoder for an unknown codec");
    for (what, bytes, codec, says) in [
        ("a video", read("small-h264.mp4"), b"avc1", named),
        // Not taken as a sound, though it has one, nor for its cover.
        ("with a sound", read("bursts-gap.mp4"), b"avc1", named),
        ("with a cover", covered, b"avc1", named),
        // Matroska names its codecs in words, which FFmpeg doesn't pass on.
        ("a sound", read("bursts-gap.mka"), b"_AAC", unnamed),
    ] {
        let refused = renamed(bytes, codec).map_err(|e| e.to_string());
        assert_eq!(refused, Err(says.to_string()), "{what}");
    }
    // A video is imported for its picture, whatever its sound is.
    let silent = renamed(read("bursts-gap.mkv"), b"_AAC").unwrap();
    assert_eq!(silent.kind, MediaKind::Video);
    // So is one that is only damaged, even in every packet (#325).
    let packets = import(&damaged(&media("small-h264.mp4"), 0..30)).unwrap();
    assert_eq!(packets.kind, MediaKind::Video);
    std::fs::remove_file(path).unwrap();
}

/// A file that doesn't say how long it is, as a Matroska recording that was never finished or a
/// FLAC written to a pipe, is as long as its packets. It is refused when they give no length
/// either, and so is a sound without a single sample (#448). `tone-pipe.flac` was made with:
///
/// ```text
/// ffmpeg -f lavfi -i "aevalsrc='0.4*sin(2*PI*440*t)':s=8000:d=0.5" -c:a flac -bitexact -f flac -
///     > tone-pipe.flac
/// ```
#[test]
fn a_file_that_says_no_length() {
    let import = |bytes: &[u8]| {
        let file = written(bytes.to_vec());
        let asset = inspect(&file);
        std::fs::remove_file(file).ok();
        asset
    };
    let refused = |bytes: &[u8]| import(bytes).map_err(|e| e.to_string());
    let no_length = Err("no length: neither the file nor its packets give one".to_string());
    for (name, kind) in [
        ("bursts-gap.mkv", MediaKind::Video),
        ("bursts-gap.mka", MediaKind::Audio),
    ] {
        let mut bytes = unfinished(&media(name));
        let asset = import(&bytes).unwrap();
        assert_eq!(asset.kind, kind, "{name}");
        let length_us = asset.duration_us;
        let three_s = 2_998_000..=3_002_000;
        assert!(three_s.contains(&length_us), "{name}: {length_us} us");
        // Cut off in its first cluster, before any packet is whole.
        let cluster = [0x1f, 0x43, 0xb6, 0x75];
        let at = bytes.windows(4).position(|w| w == cluster).unwrap();
        bytes.truncate(at + 100);
        assert_eq!(refused(&bytes), no_length, "{name}");
    }

    let piped = inspect(&media("tone-pipe.flac")).unwrap();
    assert_eq!((piped.kind, piped.duration_us), (MediaKind::Audio, 500_000));

    // 16-bit mono at 8 kHz, and no data.
    let empty_wav = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\
        \x02\0\x10\0data\0\0\0\0";
    assert_eq!(refused(empty_wav), no_length);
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
