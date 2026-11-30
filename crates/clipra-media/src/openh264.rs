//! OpenH264, the software H.264 encoder (ADR 0002). Cisco's patent license covers only the
//! binary Cisco distributes, downloaded separately to the user's device, and the user must be
//! able to turn its use on and off. So Clipra never ships it: our FFmpeg loads it when the
//! encoder opens (packaging/ffmpeg/patches/0002), from the file its private option
//! `openh264_library` names. That is Cisco's binary, which the app downloads when the user
//! asks, or else the system's library, by the soname of its ABI (Fedora's Cisco-built
//! `openh264`). A system FFmpeg links OpenH264 instead and does not know the option.
//!
//! The app says what the user allows with [`configure`]. Software H.264 counts as available
//! only when the library really opens: [`library`] opens a 64x64 encoder once, keeps the
//! answer, and asks again after [`configure`] changes it (a download, a removal, the switch).

use std::ffi::{CStr, CString};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::encode::{EncoderBackend, VideoCodecKind, VideoEncoder, VideoEncoderConfig};
use crate::sys;

/// FFmpeg's name of the encoder.
pub const ENCODER: &str = "libopenh264";

/// The option of our FFmpeg's encoder that names the library to load (patch 0002).
pub const LIBRARY_OPTION: &CStr = c"openh264_library";

/// The library loaded by name: the soname of OpenH264's ABI, which versions 2.6 and 2.7 share
/// (as patch 0002's default).
pub const SYSTEM_LIBRARY: &str = if cfg!(windows) {
    "openh264-8.dll"
} else if cfg!(target_os = "macos") {
    "libopenh264.8.dylib"
} else {
    "libopenh264.so.8"
};

/// What the user allows, and what is on the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenH264Config {
    /// The user's "Use OpenH264" switch. Off: libopenh264 is never opened.
    pub enabled: bool,
    /// Cisco's binary, downloaded by the app, when it is there.
    pub downloaded: Option<PathBuf>,
}

impl OpenH264Config {
    /// On, with the system's library only: the state before the app says otherwise (tools
    /// and tests).
    pub const SYSTEM: Self = Self {
        enabled: true,
        downloaded: None,
    };
}

impl Default for OpenH264Config {
    fn default() -> Self {
        Self::SYSTEM
    }
}

/// Where FFmpeg takes OpenH264 from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Library {
    /// A file: Cisco's binary, downloaded by the app.
    File(PathBuf),
    /// The system's, by its soname ([`SYSTEM_LIBRARY`]).
    System,
    /// Linked into FFmpeg: a system FFmpeg, which has no `openh264_library` option.
    Linked,
}

impl Library {
    /// The value of [`LIBRARY_OPTION`] for this library; `None` when FFmpeg links it.
    pub fn option_value(&self) -> Option<CString> {
        let bytes = match self {
            // The path as FFmpeg takes it: bytes on Unix, UTF-8 on Windows.
            Library::File(path) => path.as_os_str().as_encoded_bytes().to_vec(),
            Library::System => SYSTEM_LIBRARY.as_bytes().to_vec(),
            Library::Linked => return None,
        };
        CString::new(bytes).ok()
    }
}

/// The libraries to try, in order: the downloaded binary, then the system's. None at all when
/// the user turned OpenH264 off; only FFmpeg's own when FFmpeg links it (`loads_at_run_time`
/// is false).
pub fn candidates(config: &OpenH264Config, loads_at_run_time: bool) -> Vec<Library> {
    if !config.enabled {
        return Vec::new();
    }
    if !loads_at_run_time {
        return vec![Library::Linked];
    }
    config
        .downloaded
        .iter()
        .cloned()
        .map(Library::File)
        .chain(std::iter::once(Library::System))
        .collect()
}

/// The options `avcodec_open2` gets for the encoder `name`: the library, for OpenH264.
pub(crate) fn open_options(name: &str, library: Option<&Library>) -> Vec<(&'static CStr, CString)> {
    match library.and_then(Library::option_value) {
        Some(value) if name == ENCODER => vec![(LIBRARY_OPTION, value)],
        _ => Vec::new(),
    }
}

struct State {
    config: OpenH264Config,
    /// The library that opened, once probed: `Some(None)` when none did.
    probed: Option<Option<Library>>,
}

static STATE: Mutex<State> = Mutex::new(State {
    config: OpenH264Config::SYSTEM,
    probed: None,
});

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets what the user allows and what is on the machine; when it changed, the next
/// [`library`] probes again.
pub fn configure(config: OpenH264Config) {
    let mut state = lock();
    if state.config != config {
        log::info!(
            "OpenH264: {}{}",
            if config.enabled { "on" } else { "off" },
            config
                .downloaded
                .as_ref()
                .map(|p| format!(", downloaded to {}", p.display()))
                .unwrap_or_default()
        );
        state.config = config;
        state.probed = None;
    }
}

/// The configuration set last.
pub fn config() -> OpenH264Config {
    lock().config.clone()
}

/// Whether FFmpeg has the OpenH264 encoder at all, so that a library would let it encode.
pub fn supported() -> bool {
    let name = CString::new(ENCODER).unwrap();
    // SAFETY: a lookup by a NUL-terminated name.
    unsafe { !sys::avcodec_find_encoder_by_name(name.as_ptr()).is_null() }
}

/// Whether FFmpeg loads OpenH264 at run time (our build, with patch 0002), rather than linking
/// it (a system FFmpeg).
pub fn loads_at_run_time() -> bool {
    let name = CString::new(ENCODER).unwrap();
    // SAFETY: the codec and its class are static data of libavcodec; `av_opt_find` with
    // AV_OPT_SEARCH_FAKE_OBJ takes a pointer to a class pointer.
    unsafe {
        let codec = sys::avcodec_find_encoder_by_name(name.as_ptr());
        if codec.is_null() || (*codec).priv_class.is_null() {
            return false;
        }
        let mut class = (*codec).priv_class;
        let class = (&mut class as *mut *const sys::AVClass).cast::<std::ffi::c_void>();
        !sys::av_opt_find(
            class,
            LIBRARY_OPTION.as_ptr(),
            std::ptr::null(),
            0,
            sys::AV_OPT_SEARCH_FAKE_OBJ as i32,
        )
        .is_null()
    }
}

/// The library software H.264 encodes with here: probed once (a 64x64 encoder opened and
/// closed) and kept until [`configure`] changes. `None` when the user turned OpenH264 off,
/// FFmpeg has no OpenH264 encoder, or no library opens.
pub fn library() -> Option<Library> {
    let mut state = lock();
    if let Some(found) = &state.probed {
        return found.clone();
    }
    let found = if supported() {
        candidates(&state.config, loads_at_run_time())
            .into_iter()
            .find(opens)
    } else {
        None
    };
    match &found {
        Some(library) => log::info!("OpenH264 encodes with {library:?}"),
        None if state.config.enabled => log::info!("OpenH264 is not available"),
        None => {}
    }
    state.probed = Some(found.clone());
    found
}

/// Whether an OpenH264 encoder opens with `library`.
fn opens(library: &Library) -> bool {
    let config = VideoEncoderConfig {
        codec: VideoCodecKind::H264,
        width: 64,
        height: 64,
        fps: 30,
        bitrate: 200_000,
        gop: 30,
    };
    match VideoEncoder::open_one(
        ENCODER,
        EncoderBackend::Software,
        config,
        None,
        Some(library),
    ) {
        Ok(_) => true,
        Err(e) => {
            log::info!("OpenH264 does not open with {library:?}: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_download_comes_first_then_the_system() {
        let downloaded = PathBuf::from("codecs")
            .join("openh264")
            .join("libopenh264.so");
        let config = OpenH264Config {
            enabled: true,
            downloaded: Some(downloaded.clone()),
        };
        assert_eq!(
            candidates(&config, true),
            [Library::File(downloaded), Library::System]
        );
        assert_eq!(
            candidates(&OpenH264Config::default(), true),
            [Library::System]
        );
    }

    /// The user's switch wins: off, OpenH264 is never opened, downloaded or not.
    #[test]
    fn off_means_never_opened() {
        let config = OpenH264Config {
            enabled: false,
            downloaded: Some(PathBuf::from("libopenh264.so")),
        };
        assert!(candidates(&config, true).is_empty());
        assert!(candidates(&config, false).is_empty());
    }

    /// A system FFmpeg links OpenH264: there is nothing to choose.
    #[test]
    fn a_linked_openh264_is_the_only_choice() {
        let config = OpenH264Config {
            enabled: true,
            downloaded: Some(PathBuf::from("libopenh264.so")),
        };
        assert_eq!(candidates(&config, false), [Library::Linked]);
    }

    /// The library reaches FFmpeg through the encoder's option; other encoders get none, and
    /// a linked OpenH264 needs none.
    #[test]
    fn the_library_goes_to_the_openh264_encoder_only() {
        let file = Library::File(PathBuf::from("/data/clipra/codecs/openh264/libopenh264.so"));
        assert_eq!(
            open_options(ENCODER, Some(&file)),
            [(
                LIBRARY_OPTION,
                CString::new("/data/clipra/codecs/openh264/libopenh264.so").unwrap()
            )]
        );
        assert_eq!(
            open_options(ENCODER, Some(&Library::System)),
            [(LIBRARY_OPTION, CString::new(SYSTEM_LIBRARY).unwrap())]
        );
        assert!(open_options(ENCODER, Some(&Library::Linked)).is_empty());
        assert!(open_options("h264_vulkan", Some(&file)).is_empty());
        assert!(open_options(ENCODER, None).is_empty());
        assert_eq!(LIBRARY_OPTION, c"openh264_library");
    }
}
