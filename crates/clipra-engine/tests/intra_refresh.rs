//! H.264 with intra refresh on the GPU (#415). Most key packets of such a file are pictures that need
//! earlier ones, and a decoder that starts at one has nothing to predict them from. FFmpeg makes that
//! up in software, but a GPU either refuses the packet (VA-API on the reference machine) or decodes
//! black (Vulkan Video there). So [`clipra_media::VideoDecoder`] has the software decoder take over,
//! and every picture is the same as if all was decoded in software, on both ways to decode on the GPU.
//! Skipped where there is neither.
//!
//! The files are those of `tests/start_time.rs`: `golden/frame-numbers.mp4`, whose pictures write
//! their number, with key pictures refreshed over up to 30 pictures.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use clipra_engine::export::{ExportControl, ExportRequest, export};
use clipra_engine::proxy::make_proxy;
use clipra_engine::render::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::source::{Kept, Playback, VideoSource};
use clipra_engine::{FrameImporter, TimelineCompositor};
use clipra_gpu::{SharedDevice, VideoCodecOps};
use clipra_media::{
    DecodePath, HwDevice, Picture, VideoCodecKind, VideoEncoder, VideoEncoderConfig, choose_decoder,
};
use clipra_model::Speed;
use clipra_model::export::VideoCodec;
use common::*;

/// Each file with pictures, how many it has and how many a second.
const FILES: [(&str, i64, i64); 3] = [
    ("frame-numbers-refresh.mp4", 180, 60),
    ("frame-numbers-refresh-end.mp4", 161, 60),
    ("frame-numbers-refresh-30fps.mp4", 180, 30),
];

fn file(name: &str) -> PathBuf {
    workspace().join("tests/media").join(name)
}

/// The GPU, once for each way to decode H.264 on it: with Vulkan Video, and without it, so with
/// VA-API.
fn gpus() -> &'static [(DecodePath, Gpu)] {
    static GPUS: OnceLock<Vec<(DecodePath, Gpu)>> = OnceLock::new();
    GPUS.get_or_init(|| {
        let ways = [DecodePath::Vulkan, DecodePath::Vaapi];
        ways.into_iter()
            .filter_map(|path| Some((path, decoding_on(path)?)))
            .collect()
    })
}

fn decoding_on(path: DecodePath) -> Option<Gpu> {
    let mut shared = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(shared) => shared,
        Err(e) => {
            eprintln!("skipped, no GPU to decode on: {e}");
            return None;
        }
    };
    if path == DecodePath::Vaapi {
        shared.caps.video.0 &= !VideoCodecOps::DECODE;
    }
    let shared = Arc::new(shared);
    let hw = HwDevice::vulkan(shared.clone()).ok()?;
    let h264 = Some(VideoCodecOps::DECODE_H264);
    if choose_decoder(h264, Picture::Yuv420, &hw.decode_support()) != path {
        eprintln!("skipped, no H.264 on {path:?} here");
        return None;
    }
    Some(Gpu {
        importer: Arc::new(FrameImporter::new(shared.clone()).expect("an importer")),
        shared,
        hw: Some(Arc::new(hw)),
    })
}

/// A timeline of one clip that plays `long_us` of the file from `from_us` on.
fn clip_of(path: &Path, (from_us, long_us): (i64, i64), fps: i64, reverse: bool) -> RenderTimeline {
    let source = RenderSource::Video {
        path: path.to_path_buf(),
        in_point_us: from_us,
        duration_us: from_us + long_us,
        has_audio: false,
    };
    let clip = RenderClip {
        speed: Speed {
            reverse,
            ..Speed::default()
        },
        source_span_us: long_us,
        ..RenderClip::new("numbers", 0, long_us, source)
    };
    let mut timeline = timeline(160, 96, long_us, vec![RenderLayer::new(vec![clip])]);
    timeline.frame_rate = fps as i32;
    timeline
}

/// The pictures of `path`, played from its start on in software.
fn in_software(path: &Path, count: i64, fps: i64) -> Vec<Image> {
    static SOFTWARE: OnceLock<Option<Gpu>> = OnceLock::new();
    let gpu = SOFTWARE.get_or_init(|| {
        let gpu = gpu()?;
        Some(Gpu {
            shared: gpu.shared.clone(),
            importer: gpu.importer.clone(),
            hw: None,
        })
    });
    let timeline = clip_of(path, (0, count * 1_000_000 / fps), fps, false);
    let mut played = Offscreen::new(gpu.as_ref().expect("a GPU to draw on"));
    let pictures: Vec<Image> = (0..count)
        .map(|k| played.render(&timeline, middle(k, fps)))
        .collect();
    for (k, picture) in (0..).zip(&pictures) {
        assert_eq!(number(picture, 20), k, "{} in software", path.display());
    }
    pictures
}

/// The middle of picture `k`.
fn middle(k: i64, fps: i64) -> i64 {
    (2 * k + 1) * 1_000_000 / (2 * fps)
}

/// Opened at each 0.1 s and played on, played from the start, sought back and reversed. A black
/// picture, or one refreshed in part, has the right time, so the pictures themselves are compared.
#[test]
fn each_picture_is_the_software_decoders() {
    for (name, count, fps) in FILES {
        let gpus = gpus();
        if gpus.is_empty() {
            return;
        }
        let path = file(name);
        let expected = in_software(&path, count, fps);
        let span = (0, count * 1_000_000 / fps);
        let (forwards, reversed) = (
            clip_of(&path, span, fps, false),
            clip_of(&path, span, fps, true),
        );
        for (on, gpu) in gpus {
            let mut wrong = Vec::new();
            let mut compare = |how: &str, drawn: Image, k: i64| {
                if matched(&expected[k as usize], &drawn, 4) < 0.999 {
                    wrong.push(format!("{how}: picture {k} says {}", number(&drawn, 20)));
                }
            };
            for from in (0..count).step_by(fps as usize / 10) {
                let mut opened = Offscreen::new(gpu);
                for k in from..count.min(from + 12) {
                    let drawn = opened.render(&forwards, middle(k, fps));
                    compare(&format!("opened at {from}"), drawn, k);
                }
            }
            let mut played = Offscreen::new(gpu);
            for k in 0..count {
                compare("played on", played.render(&forwards, middle(k, fps)), k);
            }
            for k in (0..count).rev().step_by(7) {
                compare("sought", played.render(&forwards, middle(k, fps)), k);
            }
            let mut played = Offscreen::new(gpu);
            for k in 0..count {
                let drawn = played.render(&reversed, middle(k, fps));
                compare("reversed", drawn, count - 1 - k);
            }
            println!("{name} on {on:?}: {} wrong", wrong.len());
            assert!(
                wrong.is_empty(),
                "{name} on {on:?}, {} wrong: {wrong:#?}",
                wrong.len()
            );
        }
    }
}

/// Two pictures from a recovery point on are none in software either: the clip ends, without an
/// error.
#[test]
fn a_file_that_gives_no_picture_ends_without_an_error() {
    let path = file("frame-numbers-refresh-none.mp4");
    let backwards = Playback::Backwards(Kept::for_frame(160));
    for (on, gpu) in gpus() {
        for playback in [Playback::Forwards, backwards] {
            let source = VideoSource::open_as(
                path.clone(),
                playback,
                30_000,
                gpu.shared.clone(),
                gpu.hw.clone(),
                gpu.importer.clone(),
            )
            .unwrap();
            let began = Instant::now();
            assert!(!source.wait_for(30_000, Duration::from_secs(30)));
            let waited = began.elapsed();
            assert!(waited < Duration::from_secs(20), "{on:?}: {waited:?}");
            assert_eq!(source.error(), None, "{on:?}, {playback:?}");
        }
    }
}

/// Whether an H.264 encoder opens on `gpu` for pictures of `width` x `height`.
fn encodes(gpu: &Gpu, (width, height): (i32, i32)) -> bool {
    let config = VideoEncoderConfig {
        codec: VideoCodecKind::H264,
        width,
        height,
        fps: 60,
        bitrate: 4_000_000,
        gop: 60,
    };
    let opened = VideoEncoder::open(config, gpu.hw.as_deref());
    if let Err(e) = &opened {
        eprintln!("skipped, no H.264 encoder here: {e}");
    }
    opened.is_ok()
}

/// A folder of a test's own, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("clipra-refresh-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// A clip trimmed to 1.8 s in, between two key packets that need earlier pictures: the export left it
/// out, and said that all went well.
#[test]
fn an_export_from_the_middle_has_its_pictures() {
    let folder = Folder::new("export");
    let long_us = 1_000_000;
    let path = file("frame-numbers-refresh.mp4");
    for (on, gpu) in gpus() {
        let mut timeline = clip_of(&path, (1_800_000, long_us), 60, false);
        (timeline.width, timeline.height) = (320, 192);
        if !encodes(gpu, (320, 192)) {
            continue;
        }
        let request = ExportRequest {
            timeline: Arc::new(timeline),
            codec: VideoCodec::H264,
            bitrate: 4_000_000,
            fps: 60,
            out: folder.0.join(format!("{on:?}.mp4")),
            extras: Default::default(),
            project: None,
            cover_us: 0,
        };
        let result = export(
            &gpu.shared,
            gpu.hw.as_ref(),
            &gpu.importer,
            &mut TimelineCompositor::new(1920),
            &request,
            &ExportControl::default(),
            &mut |_| {},
        );
        assert_eq!(result.unwrap().frames, 60, "{on:?}");
        let exported = clip_of(&request.out, (0, long_us), 60, false);
        let mut played = Offscreen::new(gpu);
        let numbers: Vec<i64> = (0..60)
            .map(|k| number(&played.render(&exported, middle(k, 60)), 20))
            .collect();
        assert_eq!(numbers, (108..168).collect::<Vec<i64>>(), "{on:?}");
    }
}

/// A file cut out from such a key packet on, without encoding it again, gets its proxy: with VA-API it
/// ended in the error. Cut with the ffmpeg program, and skipped without it.
#[test]
fn a_file_that_starts_at_a_refreshed_picture_gets_its_proxy() {
    let folder = Folder::new("proxy");
    let cut = folder.0.join("cut.mp4");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-ss", "1.6", "-i"])
        .arg(file("frame-numbers-refresh.mp4"))
        .args(["-c", "copy", "-bitexact"])
        .arg(&cut)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return eprintln!("skipped, no ffmpeg program to cut the file with");
    }
    for (on, gpu) in gpus() {
        if !encodes(gpu, (160, 96)) {
            continue;
        }
        let proxy = folder.0.join(format!("{on:?}.mp4"));
        let (hw, stop) = (gpu.hw.as_deref(), AtomicBool::new(false));
        let result = make_proxy(&gpu.shared, hw, &cut, &proxy, 1080, &stop);
        result.unwrap_or_else(|e| panic!("{on:?}: {e}"));
        let shown = |path: &Path| -> Vec<i64> {
            let clip = clip_of(path, (0, 1_000_000), 60, false);
            let mut played = Offscreen::new(gpu);
            (0..60)
                .map(|k| number(&played.render(&clip, middle(k, 60)), 20))
                .collect()
        };
        // It starts at picture 94, and the first one that shows is one that the decoder has all of:
        // on a GPU a later one, which then stays until its own time (#452). The next I picture is
        // 128.
        let numbers = shown(&proxy);
        assert!((94..128).contains(&numbers[0]), "{on:?}: {numbers:?}");
        assert_eq!(numbers, shown(&cut), "{on:?}");
    }
}
