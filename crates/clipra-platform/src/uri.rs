//! `file://` URIs of paths, as projects store media (ADR 0003): `file:///home/me/a.mp4` on Linux,
//! `file:///D:/clips/a.mp4` and `file://server/share/a.mp4` on Windows.

use std::path::{Path, PathBuf};

/// The `file://` URI of an absolute path.
pub fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    let text = {
        let slashed = text.replace('\\', "/");
        let slashed = slashed
            .strip_prefix("//?/UNC/")
            .map_or(slashed.clone(), |rest| format!("//{rest}"));
        let slashed = slashed
            .strip_prefix("//?/")
            .map_or(slashed.clone(), str::to_string);
        match slashed.strip_prefix("//") {
            // A share: the server is the URI's host.
            Some(share) => share.to_string(),
            // A drive: "/D:/clips/a.mp4".
            None => format!("/{slashed}"),
        }
    };
    let mut uri = String::from("file://");
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                uri.push(byte as char)
            }
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

/// The path of a `file://` URI, or `None` for other URIs (such as `content://` from a phone).
pub fn uri_path(uri: &str) -> Option<PathBuf> {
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
    let text = String::from_utf8(out).ok()?;
    #[cfg(windows)]
    let text = {
        let drive = text.as_bytes();
        if drive.len() >= 3
            && drive[0] == b'/'
            && drive[1].is_ascii_alphabetic()
            && drive[2] == b':'
        {
            // "/D:/clips/a.mp4"
            text[1..].replace('/', "\\")
        } else if let Some(local) = text.strip_prefix('/') {
            local.replace('/', "\\")
        } else {
            // "server/share/a.mp4"
            format!("\\\\{}", text.replace('/', "\\"))
        }
    };
    Some(PathBuf::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn unix_paths_round_trip() {
        let path = Path::new("/home/me/Wideo/łódź 2026 #1.mp4");
        let uri = file_uri(path);
        assert_eq!(
            uri,
            "file:///home/me/Wideo/%C5%82%C3%B3d%C5%BA%202026%20%231.mp4"
        );
        assert_eq!(uri_path(&uri).as_deref(), Some(path));
        assert_eq!(uri_path("content://media/picker/0/30"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_round_trip() {
        let path = Path::new(r"D:\clips\łódź 2026.mp4");
        let uri = file_uri(path);
        assert_eq!(uri, "file:///D:/clips/%C5%82%C3%B3d%C5%BA%202026.mp4");
        assert_eq!(uri_path(&uri).as_deref(), Some(path));
        let share = Path::new(r"\\nas\video\a.mp4");
        assert_eq!(file_uri(share), "file://nas/video/a.mp4");
        assert_eq!(uri_path("file://nas/video/a.mp4").as_deref(), Some(share));
    }
}
