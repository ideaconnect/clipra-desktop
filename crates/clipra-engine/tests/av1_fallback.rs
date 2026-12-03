//! #73: FFmpeg's AV1 decoder for the GPU (`av1`) decodes nothing in software, so where the GPU
//! refuses a stream, from its first frame or at a key frame that changes the profile on the
//! way, the decoder opens it again with dav1d: every frame comes out once, in order, and the
//! refused ones are dav1d's. The refused profile is 4:4:4 (AV1's High profile), which FFmpeg's
//! VA-API decoder doesn't take and GPUs don't decode, made with the ffmpeg CLI's libaom; the
//! 4:2:0 part with its SVT-AV1. Skipped without them, or where neither Vulkan Video nor VA-API
//! decodes AV1.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use clipra_gpu::{SharedDevice, VideoCodecOps};
use clipra_media::{DecodePath, Demuxer, HwDevice, MediaError, StreamKind, VideoDecoder, to_rgba};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

/// What came out of a decoder: each frame's time and, for a frame in memory, its pixels; and
/// where the decoder said it decoded at the end.
struct Decoded {
    frames: Vec<(Option<i64>, Option<Vec<u8>>)>,
    path: DecodePath,
}

/// Every frame of the file's video, decoded on `path`. Frames on the GPU are let go at once, so
/// the decoder's pool never runs dry.
fn decode_all(file: &Path, hw: Option<&HwDevice>, path: DecodePath) -> Decoded {
    let mut demuxer = Demuxer::open(file).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::open_with(&demuxer, stream, hw, path).unwrap();
    assert_eq!(decoder.path(), path, "FFmpeg has the decoder on {path:?}");
    let mut frames = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p)).unwrap(),
                Some(_) => continue,
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        loop {
            match decoder.receive() {
                Ok(Some(frame)) => {
                    let (width, height) = (frame.width() as u32, frame.height() as u32);
                    let pixels = (!frame.is_hardware())
                        .then(|| to_rgba(&frame, width, height).unwrap().pixels);
                    frames.push((frame.pts_us(), pixels));
                }
                Ok(None) => break,
                Err(MediaError::Eof) => {
                    return Decoded {
                        frames,
                        path: decoder.path(),
                    };
                }
                Err(e) => panic!("{path:?}: {e}"),
            }
        }
    }
}

/// FFmpeg's device on the GPU and the hardware paths that decode AV1 (4:2:0, 8 bits) on it.
fn av1_paths() -> Option<(HwDevice, Vec<DecodePath>)> {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(gpu) => Arc::new(gpu),
        Err(e) => {
            eprintln!("skipped, no GPU to test on: {e}");
            return None;
        }
    };
    let Ok(hw) = HwDevice::vulkan(gpu.clone()) else {
        eprintln!("skipped, no FFmpeg device on the GPU");
        return None;
    };
    let mut paths = Vec::new();
    if gpu.caps.video.has(VideoCodecOps::DECODE_AV1) {
        paths.push(DecodePath::Vulkan);
    }
    if hw
        .vaapi()
        .is_some_and(|va| va.decode.decodes(VideoCodecOps::DECODE_AV1, false))
    {
        paths.push(DecodePath::Vaapi);
    }
    if paths.is_empty() {
        eprintln!("skipped, {} decodes no AV1", gpu.caps.adapter_name);
    }
    Some((hw, paths))
}

/// Runs the ffmpeg CLI with `args` in `dir`; false (with a message) where it fails, as without
/// the CLI or its encoder.
fn ffmpeg(dir: &Path, args: &[&str]) -> bool {
    let ok = Command::new("ffmpeg")
        .current_dir(dir)
        .args(["-v", "error", "-y"])
        .args(args)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("skipped, no ffmpeg CLI to run {args:?}");
    }
    ok
}

/// A directory of its own for a test's clips, removed when dropped.
struct Clips(PathBuf);

impl Clips {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("clipra-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// The H.264 clip made into `name` with the ffmpeg CLI's `args`.
    fn make(&self, name: &str, args: &[&str]) -> Option<PathBuf> {
        let source = media("small-h264.mp4");
        let mut all = vec!["-i", source.to_str().unwrap(), "-an"];
        all.extend(args);
        all.push(name);
        ffmpeg(&self.0, &all).then(|| self.0.join(name))
    }
}

impl Drop for Clips {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

const SVT_AV1: [&str; 6] = ["-c:v", "libsvtav1", "-preset", "10", "-crf", "35"];
const AOM_444: [&str; 8] = [
    "-c:v",
    "libaom-av1",
    "-cpu-used",
    "8",
    "-crf",
    "35",
    "-pix_fmt",
    "yuv444p",
];

/// A 4:4:4 stream, forced onto each hardware path that decodes AV1, is refused at its first
/// frame and decodes with dav1d from there: the same frames as dav1d alone.
#[test]
fn av1_the_gpu_refuses_decodes_with_dav1d() {
    let Some((hw, paths)) = av1_paths() else {
        return;
    };
    let clips = Clips::new("av1-refused");
    let Some(clip) = clips.make("refused.mp4", &AOM_444) else {
        return;
    };
    let software = decode_all(&clip, None, DecodePath::Software);
    assert_eq!(software.frames.len(), 30, "the clip's frames");
    for path in paths {
        let decoded = decode_all(&clip, Some(&hw), path);
        if decoded.path == path {
            eprintln!("{path:?}: the GPU decodes 4:4:4 AV1, nothing refused");
            continue;
        }
        assert_eq!(decoded.path, DecodePath::Software, "{path:?}");
        assert_eq!(decoded.frames.len(), software.frames.len(), "{path:?}");
        for (i, (got, want)) in decoded.frames.iter().zip(&software.frames).enumerate() {
            assert_eq!(got.0, want.0, "{path:?}: frame {i}'s time");
            assert!(got.1.is_some(), "{path:?}: frame {i} in memory");
            assert!(got.1 == want.1, "{path:?}: frame {i} is dav1d's");
        }
    }
}

/// libavcodec of FFmpeg 9.1 (63.24.100), the one the app ships. Before it, FFmpeg's Vulkan AV1
/// decoder kept its session through a sequence header that changes the pictures' format (9.0.2,
/// 63.1.102): it never refuses the 4:4:4 part but decodes it as 4:2:0, and the GPU faults.
const AVCODEC_9_1: u32 = (63 << 16) | (24 << 8) | 100;

/// A stream that turns 4:4:4 at its second key frame decodes on the GPU up to it, then with
/// dav1d from that key frame on: no frame lost or put out twice.
#[test]
fn av1_refused_on_the_way_goes_on_with_dav1d() {
    let Some((hw, mut paths)) = av1_paths() else {
        return;
    };
    // SAFETY: reads a constant.
    if unsafe { clipra_media::sys::avcodec_version() } < AVCODEC_9_1 {
        eprintln!("Vulkan Video skipped: FFmpeg before 9.1 doesn't renegotiate it");
        paths.retain(|&p| p != DecodePath::Vulkan);
    }
    let clips = Clips::new("av1-refused-on-the-way");
    // IVF keeps each part's sequence header in its key frame and the times in one time base.
    let (Some(_), Some(_)) = (
        clips.make("first.ivf", &SVT_AV1),
        clips.make("second.ivf", &AOM_444),
    ) else {
        return;
    };
    std::fs::write(
        clips.0.join("parts.txt"),
        "file 'first.ivf'\nfile 'second.ivf'\n",
    )
    .unwrap();
    if !ffmpeg(
        &clips.0,
        &["-f", "concat", "-i", "parts.txt", "-c", "copy", "both.ivf"],
    ) {
        return;
    }
    let clip = clips.0.join("both.ivf");
    let software = decode_all(&clip, None, DecodePath::Software);
    assert_eq!(software.frames.len(), 60, "both parts' frames");
    for path in paths {
        let decoded = decode_all(&clip, Some(&hw), path);
        let times = |d: &Decoded| d.frames.iter().map(|f| f.0).collect::<Vec<_>>();
        assert_eq!(
            times(&decoded),
            times(&software),
            "{path:?}: every frame once"
        );
        let on_gpu = decoded.frames.iter().filter(|f| f.1.is_none()).count();
        if decoded.path == path {
            eprintln!("{path:?}: the GPU decodes 4:4:4 AV1, nothing refused");
            continue;
        }
        assert_eq!(decoded.path, DecodePath::Software, "{path:?}");
        assert_eq!(on_gpu, 30, "{path:?}: the 4:2:0 part decodes on the GPU");
        for (i, (got, want)) in decoded
            .frames
            .iter()
            .zip(&software.frames)
            .enumerate()
            .skip(30)
        {
            assert!(got.1 == want.1, "{path:?}: frame {i} is dav1d's");
        }
    }
}
