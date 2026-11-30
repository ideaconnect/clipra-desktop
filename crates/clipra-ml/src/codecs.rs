//! The codecs Clipra downloads, only when the user asks, with the models' machinery: Cisco's
//! OpenH264 binary, the software H.264 encoder (ADR 0002, spec section 16).
//!
//! Cisco's patent license covers the binary only as Cisco distributes it, downloaded separately
//! to the user's device. So Clipra fetches it from Cisco's own server, pinned to a release, and
//! checks the archive and the unpacked library (size and SHA-256, checked on 2026-11-30); it
//! never ships or mirrors it. A file that moves or changes fails its download; the fix ships in
//! an app update. The app keeps it in `$XDG_DATA_HOME/clipra/codecs`, and FFmpeg loads it from
//! there (`clipra_media::openh264`).

use std::path::PathBuf;
use std::sync::LazyLock;

use crate::catalog::{AiModel, ModelFile, ModelGroup};
use crate::store::ModelStore;

/// Cisco's server for the OpenH264 binaries.
pub const CISCO: &str = "https://ciscobinary.openh264.org/";

/// The text Cisco's license asks for wherever the user controls OpenH264 (condition 3).
pub const OPENH264_NOTICE: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";

/// OpenH264 2.7.0 for Linux on x86_64 (ABI `libopenh264.so.8`).
pub fn openh264_linux_x86_64() -> AiModel {
    openh264_model(ModelFile::bzipped(
        format!("{CISCO}libopenh264-2.7.0-linux64.8.so.bz2"),
        628_667,
        "44ad0dd2c5af2bac84d26f89f2eb4e268708b8739323d15d33837f7221ce4980",
        1_701_040,
        "1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3",
    ))
}

/// OpenH264 2.7.0 for Windows on x86_64. Windows is not packaged yet; the code stays portable.
pub fn openh264_windows_x86_64() -> AiModel {
    openh264_model(ModelFile::bzipped(
        format!("{CISCO}openh264-2.7.0-win64.dll.bz2"),
        456_237,
        "7073fda55e904ac515f787d9728c4bcf9965ec7c91c9f84eae3f260ef9b9b37c",
        975_352,
        "0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288",
    ))
}

fn openh264_model(file: ModelFile) -> AiModel {
    AiModel::downloaded("openh264", "OpenH264", ModelGroup::Codec, file)
}

static OPENH264: LazyLock<Option<AiModel>> = LazyLock::new(|| {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(openh264_linux_x86_64())
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some(openh264_windows_x86_64())
    } else {
        None
    }
});

/// Cisco's OpenH264 binary for this machine; `None` where Clipra pins none.
pub fn openh264() -> Option<&'static AiModel> {
    OPENH264.as_ref()
}

/// The downloaded OpenH264 library in `store`, once installed.
pub fn openh264_library(store: &ModelStore) -> Option<PathBuf> {
    let model = openh264()?;
    let file = model.download.as_ref()?;
    store.file(model, file.installed_name())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::decimal_size;

    fn is_hex(s: &str) -> bool {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// Cisco's own server, the pinned release, both files checked, and the library's name once
    /// unpacked.
    #[test]
    fn openh264_comes_from_cisco_pinned_and_checked() {
        for (model, installed) in [
            (openh264_linux_x86_64(), "libopenh264-2.7.0-linux64.8.so"),
            (openh264_windows_x86_64(), "openh264-2.7.0-win64.dll"),
        ] {
            let file = model.download.as_ref().unwrap();
            assert!(file.url.starts_with(CISCO), "{}", file.url);
            assert!(file.name().contains("-2.7.0-"), "{}", file.url);
            assert!(file.is_bzip2());
            assert!(is_hex(&file.sha256));
            assert!(is_hex(file.unpacked_sha256.as_deref().unwrap()));
            assert_eq!(installed, file.installed_name());
            assert_eq!(ModelGroup::Codec, model.group);
            assert_eq!(1, model.file_count());
        }
        let linux = openh264_linux_x86_64();
        assert_eq!("629 kB", decimal_size(linux.download_bytes()));
        assert_eq!("1.7 MB", decimal_size(linux.installed_bytes()));
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(Some(&linux), openh264());
        }
    }

    #[test]
    fn the_notice_is_cisco_s_text() {
        assert_eq!(
            "OpenH264 Video Codec provided by Cisco Systems, Inc.",
            OPENH264_NOTICE
        );
    }
}
