//! Cisco's OpenH264 binary end to end (ADR 0002): the pinned archive installs through the models'
//! downloader, FFmpeg loads the library from where it landed, and H.264 encodes in software with
//! it. Before that, with the user's switch off, OpenH264 is never opened.
//!
//! The archive comes from the dev cache (`$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`,
//! then `openh264/`), served to the downloader from disk; without it the test skips. Built
//! against our FFmpeg (`FFMPEG_DIR` from `cargo xtask ffmpeg`), it checks patch 0002: the
//! library loads at run time from the path given. A system FFmpeg links OpenH264 itself.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use clipra_media::openh264::{self, Library, OpenH264Config};
use clipra_media::{EncoderBackend, MediaError, VideoCodecKind, VideoEncoder, VideoEncoderConfig};
use clipra_ml::{DownloadError, Fetched, Fetcher, ModelDownloader, ModelStore, codecs};

fn dev_cache() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("CLIPRA_DEV_CACHE").or_else(|| {
        let cache = if cfg!(windows) {
            var("LOCALAPPDATA")
        } else {
            var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
        };
        cache.map(|c| c.join("clipra-dev"))
    })
}

/// Serves one file from disk, from any offset, whatever the URL.
struct FromDisk(PathBuf);

impl Fetcher for FromDisk {
    fn open(&self, _url: &str, offset: u64) -> Result<Fetched, DownloadError> {
        let mut file = File::open(&self.0)?;
        let total = file.metadata()?.len();
        file.seek(SeekFrom::Start(offset))?;
        Ok(Fetched {
            reader: Box::new(file),
            offset,
            total: Some(total),
        })
    }
}

/// Whether this process has an OpenH264 library mapped (Linux). The test's own binary is
/// called `openh264-<hash>`, so only the libraries' names count.
fn openh264_mapped() -> Option<bool> {
    let mut maps = String::new();
    File::open("/proc/self/maps")
        .ok()?
        .read_to_string(&mut maps)
        .ok()?;
    Some(maps.contains("libopenh264"))
}

fn config() -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: VideoCodecKind::H264,
        width: 128,
        height: 96,
        fps: 30,
        bitrate: 500_000,
        gop: 30,
    }
}

/// Encodes 30 frames, getting lighter, and returns the packets: (count, key frames).
fn encode(encoder: &mut VideoEncoder) -> (usize, usize) {
    let (mut packets, mut keys) = (0, 0);
    let mut take = |encoder: &mut VideoEncoder| loop {
        match encoder.receive() {
            Ok(Some(packet)) => {
                packets += 1;
                keys += usize::from(packet.is_key());
            }
            Ok(None) | Err(MediaError::Eof) => return,
            Err(e) => panic!("{e}"),
        }
    };
    for i in 0..30 {
        let frame = encoder.input_frame().unwrap();
        // SAFETY: a YUV 4:2:0 frame with its own buffers.
        unsafe {
            let f = frame.raw();
            for (plane, rows, value) in [(0, 96, 16 + i as u8 * 4), (1, 48, 128), (2, 48, 128)] {
                let stride = (*f).linesize[plane] as usize;
                std::ptr::write_bytes((*f).data[plane], value, stride * rows);
            }
        }
        encoder.send(Some((&frame, i))).unwrap();
        take(encoder);
    }
    encoder.send(None).unwrap();
    take(encoder);
    (packets, keys)
}

#[test]
fn cisco_s_binary_installs_loads_and_encodes() {
    let Some(model) = codecs::openh264() else {
        return println!("Skipped: no OpenH264 binary is pinned for this platform");
    };
    let name = model.download.as_ref().unwrap().name().to_owned();
    let Some(archive) = dev_cache()
        .map(|c| c.join("openh264").join(&name))
        .filter(|p| p.is_file())
    else {
        return println!("Skipped: {name} is not in the dev cache (openh264/)");
    };
    if !openh264::supported() {
        return println!("Skipped: this FFmpeg has no OpenH264 encoder");
    }
    let runtime = openh264::loads_at_run_time();

    // The switch off: OpenH264 is never opened, even when the system has it.
    openh264::configure(OpenH264Config {
        enabled: false,
        downloaded: None,
    });
    assert_eq!(None, openh264::library());
    assert!(
        VideoEncoder::available(VideoCodecKind::H264, None)
            .iter()
            .all(|(name, _)| *name != openh264::ENCODER)
    );
    assert!(VideoEncoder::open(config(), None).is_err());
    if runtime && let Some(mapped) = openh264_mapped() {
        assert!(!mapped, "OpenH264 was loaded while turned off");
    }

    // The download: checked, unpacked, checked again and installed.
    let dir = std::env::temp_dir().join(format!("clipra-openh264-{}", std::process::id()));
    let store = ModelStore::new(dir.join("codecs"));
    ModelDownloader::with_fetcher(&store, FromDisk(archive))
        .download(model, &mut |_| {}, &|| false)
        .unwrap();
    let library = codecs::openh264_library(&store).expect("the installed library");
    assert!(library.starts_with(dir.join("codecs").join("openh264")));
    assert!(!store.root().join("openh264.part").exists());

    // Downloading turns it on: FFmpeg loads the downloaded file.
    openh264::configure(OpenH264Config {
        enabled: true,
        downloaded: Some(library.clone()),
    });
    let found = openh264::library();
    if runtime {
        assert_eq!(Some(Library::File(library.clone())), found);
    } else {
        assert_eq!(Some(Library::Linked), found);
    }
    let mut encoder = VideoEncoder::open(config(), None).unwrap();
    assert_eq!(openh264::ENCODER, encoder.name);
    assert_eq!(EncoderBackend::Software, encoder.backend);
    if runtime && cfg!(target_os = "linux") {
        // Loaded from the download, not from the system.
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        assert!(maps.contains(&*library.to_string_lossy()), "{maps}");
    }
    let (packets, keys) = encode(&mut encoder);
    assert_eq!(30, packets);
    assert!(keys >= 1);
    drop(encoder);

    // A download that is gone falls back to the system's library, or to none.
    if runtime {
        openh264::configure(OpenH264Config {
            enabled: true,
            downloaded: Some(dir.join("gone").join("libopenh264.so")),
        });
        assert!(matches!(openh264::library(), None | Some(Library::System)));
    }
    openh264::configure(OpenH264Config::default());
    std::fs::remove_dir_all(&dir).ok();
}

/// The pinned archive from Cisco's server itself, through the app's own HTTP client, checked and
/// installed. Network: runs only with `CLIPRA_FETCH_MODELS=1`, as the model downloads do.
#[test]
fn cisco_s_server_serves_the_pinned_archive() {
    if std::env::var_os("CLIPRA_FETCH_MODELS").is_none_or(|v| v != "1") {
        return println!("Skipped: set CLIPRA_FETCH_MODELS=1 to download from Cisco's server");
    }
    let Some(model) = codecs::openh264() else {
        return println!("Skipped: no OpenH264 binary is pinned for this platform");
    };
    let dir = std::env::temp_dir().join(format!("clipra-openh264-net-{}", std::process::id()));
    let store = ModelStore::new(dir.join("codecs"));
    ModelDownloader::new(&store)
        .download(model, &mut |_| {}, &|| false)
        .unwrap();
    let library = codecs::openh264_library(&store).expect("the installed library");
    assert!(library.is_file());
    std::fs::remove_dir_all(&dir).ok();
}
