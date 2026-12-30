//! Media import: what Clipra needs to know about a file the user adds (the desktop version of
//! the mobile `MediaInspector`): its fingerprint id (ADR 0003), kind, size, rotation, whether it
//! has sound, and when it was recorded.

use std::path::Path;

use clipra_media::{Demuxer, MediaError, StreamKind, fingerprint, photo_size};
use clipra_model::{MediaAsset, MediaKind};

/// Container formats that hold a still picture, or that Clipra shows as one: an animation (GIF,
/// WebP, PNG) as its first frame, and a JPEG with a second picture behind it (`jpeg_mpf`, new in
/// FFmpeg 9.1) as its first picture.
const PHOTO_FORMATS: &[&str] = &[
    "image2",
    "png_pipe",
    "apng",
    "jpeg_pipe",
    "jpeg_mpf",
    "webp_pipe",
    "webp_anim",
    "bmp_pipe",
    "tiff_pipe",
    "gif",
    "jpegxl_pipe",
];

/// Major brands of a still image in an ISO base media file (HEIF, HEIC and AVIF), which FFmpeg
/// reads with its MP4 demuxer. The brands of image sequences (`msf1`, `hevc`, `hevx`, `avis`)
/// mark timed tracks: those files are videos.
const PHOTO_BRANDS: &[&str] = &[
    "heic", "heix", "heim", "heis", "mif1", "mif2", "avif", "avci",
];

pub use clipra_platform::{file_uri, uri_path};

/// Inspects the file at `path` for the project's media list.
pub fn inspect(path: &Path) -> Result<MediaAsset, MediaError> {
    let (id, size) = fingerprint(path)?;
    let mut demuxer = Demuxer::open(path)?;
    let video = demuxer
        .best_stream(StreamKind::Video)
        .map(|i| demuxer.stream_info(i));
    let audio = demuxer.best_stream(StreamKind::Audio);
    let kind = kind_of(&demuxer)?;
    let mut asset = MediaAsset::new(id, file_uri(path), kind);
    asset.display_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    asset.size_bytes = size as i64;
    if let Some(v) = &video
        && kind != MediaKind::Audio
    {
        // A tile grid (a phone's HEIC) is the picture: the stream picked is one of its tiles.
        let (width, height, rotation) = match demuxer.tile_grid() {
            Some(grid) => (grid.width, grid.height, grid.rotation),
            None => (v.width, v.height, v.rotation),
        };
        // Photos are stored upright, as they are drawn; videos keep their rotation.
        let swap = rotation % 180 != 0;
        if kind == MediaKind::Photo {
            // The size thumbnails and stills show it at (`photo_size`): a single picture's
            // orientation (a JPEG's EXIF) is on its decoded frame, not on the stream. A first
            // frame that does not decode keeps the stream's size, turned by its rotation.
            (asset.width, asset.height) = photo_size(&mut demuxer).unwrap_or(if swap {
                (height, width)
            } else {
                (width, height)
            });
        } else {
            asset.width = width;
            asset.height = height;
            asset.rotation = rotation;
        }
    }
    if kind != MediaKind::Photo {
        asset.duration_us = demuxer.length_us();
        asset.has_audio = audio.is_some();
    }
    if kind == MediaKind::Video {
        asset.taken_at_millis = demuxer
            .metadata("creation_time")
            .map(|t| container_date(&t))
            .unwrap_or(0);
    }
    Ok(asset)
}

/// What the open file is: a photo when its container holds a still picture (an image format,
/// or the MP4 family with an image brand), else a video when it has a picture that is not cover
/// art, else a sound; a file with only cover art is a photo.
pub(crate) fn kind_of(demuxer: &Demuxer) -> Result<MediaKind, MediaError> {
    let video = demuxer
        .best_stream(StreamKind::Video)
        .map(|i| demuxer.stream_info(i));
    let audio = demuxer.best_stream(StreamKind::Audio);
    let format = demuxer.format_name();
    let is_photo = format.split(',').any(|f| PHOTO_FORMATS.contains(&f))
        || (format.split(',').any(|f| f == "mp4")
            && demuxer
                .metadata("major_brand")
                .is_some_and(|b| PHOTO_BRANDS.contains(&b.as_str())));
    Ok(match (&video, is_photo) {
        (Some(_), true) => MediaKind::Photo,
        (Some(v), false) if !v.attached_picture => MediaKind::Video,
        _ if audio.is_some() => MediaKind::Audio,
        (Some(_), _) => MediaKind::Photo,
        (None, _) => return Err(MediaError::Unsupported("no picture or sound".into())),
    })
}

/// The recording date a container holds ("2026-11-05T14:30:00.000000Z", UTC), in milliseconds;
/// 0 when there is none. Files whose date was never set say 1904 or 1970, the container's and
/// Unix's zero.
pub fn container_date(text: &str) -> i64 {
    let t = text.trim();
    let num = |a: usize, b: usize| t.get(a..b).and_then(|s| s.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) = (
        num(0, 4),
        num(5, 7),
        num(8, 10),
        num(11, 13),
        num(14, 16),
        num(17, 19),
    ) else {
        return 0;
    };
    if y <= 1970 || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return 0;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let (yy, mm) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    ((days * 24 + h) * 60 + mi) * 60_000 + s * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unix paths; `clipra_platform` tests the Windows forms on Windows.
    #[cfg(not(windows))]
    #[test]
    fn uris_round_trip() {
        let p = Path::new("/home/user/Wideo/wakacje 2026/plaża #1.mp4");
        let uri = file_uri(p);
        assert!(uri.starts_with("file:///home/user/Wideo/wakacje%202026/pla%C5%BCa%20%231.mp4"));
        assert_eq!(uri_path(&uri).unwrap(), p);
        assert_eq!(uri_path("content://media/picker/0/video/42"), None);
    }

    #[test]
    fn container_dates() {
        assert_eq!(
            container_date("2026-11-05T14:30:00.000000Z"),
            1_793_889_000_000
        );
        assert_eq!(container_date("1970-01-01T00:00:00.000000Z"), 0);
        assert_eq!(container_date("1904-01-01T00:00:00Z"), 0);
        assert_eq!(container_date("garbage"), 0);
    }
}
