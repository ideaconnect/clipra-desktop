//! Media import: what Clipra needs to know about a file the user adds (the desktop version of
//! the mobile `MediaInspector`): its fingerprint id (ADR 0003), kind, size, rotation, whether it
//! has sound, and when it was recorded.

use std::path::Path;

use clipra_media::{Demuxer, MediaError, StreamKind, fingerprint};
use clipra_model::{MediaAsset, MediaKind};

/// Container formats that hold a still picture.
const PHOTO_FORMATS: &[&str] = &[
    "image2",
    "png_pipe",
    "jpeg_pipe",
    "webp_pipe",
    "heif",
    "avif",
    "bmp_pipe",
    "tiff_pipe",
    "gif",
    "jpegxl_pipe",
];

/// The `file://` URI of an absolute path, as projects store it on the desktop (ADR 0003).
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(byte as char)
            }
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

/// The path of a `file://` URI, or `None` for other URIs (such as `content://` from a phone).
pub fn uri_path(uri: &str) -> Option<std::path::PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(std::path::PathBuf::from(String::from_utf8(out).ok()?))
}

/// Inspects the file at `path` for the project's media list.
pub fn inspect(path: &Path) -> Result<MediaAsset, MediaError> {
    let (id, size) = fingerprint(path)?;
    let demuxer = Demuxer::open(path)?;
    let format = demuxer.format_name();
    let video = demuxer
        .best_stream(StreamKind::Video)
        .map(|i| demuxer.stream_info(i));
    let audio = demuxer.best_stream(StreamKind::Audio);
    let is_photo = format.split(',').any(|f| PHOTO_FORMATS.contains(&f));
    let kind = match (&video, is_photo) {
        (Some(_), true) => MediaKind::Photo,
        (Some(v), false) if !v.attached_picture => MediaKind::Video,
        _ if audio.is_some() => MediaKind::Audio,
        (Some(_), _) => MediaKind::Photo,
        (None, _) => return Err(MediaError::Unsupported("no picture or sound".into())),
    };
    let mut asset = MediaAsset::new(id, file_uri(path), kind);
    asset.display_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    asset.size_bytes = size as i64;
    if let Some(v) = &video {
        if kind != MediaKind::Audio {
            // Photos are stored upright, as they are drawn; videos keep their rotation.
            let swap = v.rotation % 180 != 0;
            if kind == MediaKind::Photo && swap {
                asset.width = v.height;
                asset.height = v.width;
            } else {
                asset.width = v.width;
                asset.height = v.height;
                asset.rotation = v.rotation;
            }
        }
    }
    if kind != MediaKind::Photo {
        asset.duration_us = demuxer.duration_us();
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
