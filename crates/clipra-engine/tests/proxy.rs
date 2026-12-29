//! A proxy is a smaller H.264 copy with the same length, frame rate and sound.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::library::new_id;
use clipra_engine::proxy::{ProxyMode, make_proxy, needs_proxy};
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_gpu::{SharedDevice, VideoCodecOps};
use clipra_media::{
    DecodeSupport, Demuxer, HwDevice, MediaError, StreamKind, VaapiDecode, VideoCodecKind,
    VideoDecoder, VideoEncoder, VideoEncoderConfig,
};

#[path = "common/bursts.rs"]
mod bursts;
#[path = "../../clipra-media/tests/common/damage.rs"]
mod damage;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use bursts::{GAP_MS, assert_bursts};
use damage::damaged;
use wrong_time::{CLUSTER_MS, LATE_CLUSTERS, late_inside, late_stretch, written};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

/// The GPU and its video hardware to make proxies with. `None`, with a message, only without a
/// GPU or an H.264 encoder that opens.
fn proxy_maker() -> Option<(Arc<SharedDevice>, Option<HwDevice>)> {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => {
            eprintln!("no GPU to test on: {e}");
            return None;
        }
    };
    let hw = HwDevice::vulkan(gpu.clone()).ok();
    let config = VideoEncoderConfig {
        codec: VideoCodecKind::H264,
        width: 160,
        height: 120,
        fps: 30,
        bitrate: 8_000_000,
        gop: 30,
    };
    if let Err(e) = VideoEncoder::open(config, hw.as_ref()) {
        eprintln!("no H.264 encoder here: {e}");
        return None;
    }
    Some((gpu, hw))
}

/// Makes the proxy of `source`, a 320x240 video at 30 fps, 120 px on the short side (the real ones
/// are 1080p). `None` where no proxy can be made ([`proxy_maker`]).
fn small_proxy(name: &str, source: &Path) -> Option<PathBuf> {
    let (gpu, hw) = proxy_maker()?;
    let out = std::env::temp_dir().join(format!("clipra-proxy-{name}-{}.mp4", std::process::id()));
    let stop = AtomicBool::new(false);
    let encoder = make_proxy(&gpu, hw.as_ref(), source, &out, 120, &stop).unwrap();
    println!("proxy made with {encoder}");
    Some(out)
}

/// A new folder for one test.
fn folder() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clipra-proxy-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The names of the files in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// How many pictures `path` decodes to.
fn pictures_in(path: &Path) -> usize {
    times_in(path).len()
}

/// When each picture of `path` shows, in microseconds.
fn times_in(path: &Path) -> Vec<i64> {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
    let (mut times, mut eof) = (Vec::new(), false);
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
        match decoder.receive() {
            Ok(Some(frame)) => times.push(frame.pts_us().expect("its time")),
            Ok(None) => {}
            Err(MediaError::Eof) => return times,
            Err(e) => panic!("{}: {e}", path.display()),
        }
    }
}

/// Two Clipra windows can make one media's proxy at once (#308), and neither spoils the other's.
#[test]
fn two_proxies_made_at_once_are_both_whole() {
    let Some((gpu, hw)) = proxy_maker() else {
        return;
    };
    let source = media("small-h264.mp4");
    let dir = folder();
    let out = dir.join("proxy.mp4");
    let stop = AtomicBool::new(false);
    let both = Barrier::new(2);
    std::thread::scope(|s| {
        let make = || {
            both.wait();
            make_proxy(&gpu, hw.as_ref(), &source, &out, 120, &stop)
        };
        let other = s.spawn(make);
        make().unwrap();
        other.join().unwrap().unwrap();
    });
    assert_eq!(pictures_in(&out), pictures_in(&source));
    assert_eq!(names(&dir), ["proxy.mp4"]);
    std::fs::remove_dir_all(dir).ok();
}

/// A proxy stopped while another one of the same media is made takes only its own file (#308).
#[test]
fn a_stopped_proxy_leaves_the_one_being_made() {
    let Some((gpu, hw)) = proxy_maker() else {
        return;
    };
    let source = media("small-h264.mp4");
    let dir = folder();
    let out = dir.join("proxy.mp4");
    let (go, stopped) = (AtomicBool::new(false), AtomicBool::new(true));
    std::thread::scope(|s| {
        let first = s.spawn(|| make_proxy(&gpu, hw.as_ref(), &source, &out, 120, &go));
        // Under way once its file is there.
        let since = Instant::now();
        while names(&dir).is_empty() {
            assert!(
                since.elapsed() < Duration::from_secs(30),
                "no proxy started"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(make_proxy(&gpu, hw.as_ref(), &source, &out, 120, &stopped).is_err());
        first.join().unwrap().unwrap();
    });
    assert_eq!(pictures_in(&out), pictures_in(&source));
    assert_eq!(names(&dir), ["proxy.mp4"]);
    std::fs::remove_dir_all(dir).ok();
}

/// Sound that starts after its file's picture does so in the proxy too, which the preview plays
/// (#303).
#[test]
fn a_late_sound_is_late_in_the_proxy() {
    let Some(proxy) = small_proxy("late", &media("tone-late.mp4")) else {
        return;
    };
    let heard = heard(&proxy, 1_000_000);
    let first = heard.iter().position(|s| s.abs() > 0.05).expect("the tone");
    assert!(first.abs_diff(14_400) < 96, "heard at {} ms", first / 48);
    std::fs::remove_file(proxy).ok();
}

/// The first `to_us` of the proxy's sound as the preview plays it, one side.
fn heard(proxy: &Path, to_us: i64) -> Vec<f32> {
    let source = RenderSource::audio(proxy.to_path_buf(), 0);
    let timeline = RenderTimeline {
        width: 160,
        height: 120,
        frame_rate: 30,
        duration_us: to_us,
        background: 0,
        blurred_fill: false,
        layers: vec![RenderLayer::new(vec![RenderClip::new(
            "c", 0, to_us, source,
        )])],
    };
    let frames = (to_us * 48 / 1_000) as usize;
    let mixed = PreviewMixer::for_export(Arc::new(timeline), 0).mix(frames);
    mixed.chunks(2).map(|frame| frame[0]).collect()
}

/// The proxy's sound is in step after a gap in the file's (#307).
#[test]
fn a_gap_in_the_sound_is_in_the_proxy() {
    let Some(proxy) = small_proxy("gap", &media("bursts-gap.mp4")) else {
        return;
    };
    assert_bursts("the proxy", &heard(&proxy, 2_900_000), &GAP_MS);
    std::fs::remove_file(proxy).ok();
}

/// A time after the file's end makes the proxy no longer (#333, #355). Clusters 1 and 2 hold
/// pictures and sound, 4 to 7 sound only.
#[test]
fn a_stretch_with_a_wrong_time_is_in_place_in_the_proxy() {
    for cluster in LATE_CLUSTERS {
        let bytes = late_stretch(&media("bursts-gap.mkv"), cluster);
        assert_whole_proxy(&format!("late-{cluster}"), bytes);
    }
}

/// Nor does one inside the file's length (#376).
#[test]
fn a_stretch_late_inside_the_file_is_in_place_in_the_proxy() {
    for (cluster, late_ms) in [(1, 32_768), (4, 32_768), (5, 32_768), (6, 32_768), (4, 256)] {
        let bytes = late_inside(&media("bursts-gap.mkv"), &[(CLUSTER_MS[cluster], late_ms)]);
        assert_whole_proxy(&format!("late-inside-{cluster}-{late_ms}"), bytes);
    }
}

/// Also where it begins and ends between two B-frames (#376).
#[test]
fn a_stretch_late_between_b_frames_is_in_place_in_the_proxy() {
    let numbers = media("frame-numbers-between.mkv");
    let source = written(late_inside(&numbers, &[(400, 32_768)]));
    let proxies = small_proxy("between", &numbers).zip(small_proxy("late-between", &source));
    std::fs::remove_file(source).ok();
    let Some((whole, late)) = proxies else {
        return;
    };
    assert_eq!(times_in(&whole).len(), 180);
    assert_eq!(times_in(&late), times_in(&whole));
    std::fs::remove_file(whole).ok();
    std::fs::remove_file(late).ok();
}

/// Asserts that a copy of `bursts-gap.mkv` of `bytes` gets a proxy as long as the whole one's,
/// with its pictures and its sound in place. Nothing where no proxy can be made.
fn assert_whole_proxy(name: &str, bytes: Vec<u8>) {
    let source = written(bytes);
    let proxy = small_proxy(name, &source);
    std::fs::remove_file(source).ok();
    let Some(proxy) = proxy else {
        return;
    };
    assert_bursts(name, &heard(&proxy, 2_900_000), &GAP_MS);
    let length_us = Demuxer::open(&proxy).unwrap().duration_us();
    assert!(length_us < 3_200_000, "{name}: {length_us} us");
    let pictures = times_in(&proxy);
    assert_eq!(pictures.len(), 30, "{name}: {pictures:?}");
    assert!(pictures[29] < 1_000_000, "{name}: {pictures:?}");
    std::fs::remove_file(proxy).ok();
}

/// A damaged packet of the sound costs neither the proxy nor the sound around it (#307).
#[test]
fn a_damaged_sound_still_gets_a_proxy() {
    // The picture ends at 1 s, so the last of the data is sound only.
    let mut bytes = std::fs::read(media("bursts-gap.mp4")).unwrap();
    let end = bytes.windows(4).rposition(|name| name == b"moov").unwrap();
    for (i, byte) in bytes[end - 700..end - 500].iter_mut().enumerate() {
        *byte = (i * 37 + 11) as u8;
    }
    let source =
        std::env::temp_dir().join(format!("clipra-damaged-src-{}.mp4", std::process::id()));
    std::fs::write(&source, bytes).unwrap();
    let proxy = small_proxy("damaged", &source);
    std::fs::remove_file(source).ok();
    let Some(proxy) = proxy else {
        return;
    };
    // The last burst can be in the damage.
    assert_bursts("the proxy", &heard(&proxy, 2_400_000), &GAP_MS[..4]);
    std::fs::remove_file(proxy).ok();
}

/// A damaged packet of the picture costs its picture and no more (#325). A file of which no
/// picture can be decoded gets no proxy.
#[test]
fn a_damaged_picture_still_gets_a_proxy_of_its_full_length() {
    let Some((gpu, hw)) = proxy_maker() else {
        return;
    };
    let good = media("../golden/frame-numbers.mp4");
    let dir = folder();
    let source = dir.join("damaged.mp4");
    let out = dir.join("proxy.mp4");
    let stop = AtomicBool::new(false);
    std::fs::write(&source, damaged(&good, 60..61)).unwrap();
    make_proxy(&gpu, hw.as_ref(), &source, &out, 120, &stop).unwrap();
    assert_eq!(pictures_in(&out), 179);
    let length_us = Demuxer::open(&out).unwrap().duration_us();
    assert!((2_950_000..=3_050_000).contains(&length_us), "{length_us}");
    std::fs::remove_file(&out).unwrap();

    std::fs::write(&source, damaged(&good, 0..180)).unwrap();
    let error = make_proxy(&gpu, hw.as_ref(), &source, &out, 120, &stop).unwrap_err();
    assert!(matches!(error, MediaError::Damaged), "{error}");
    assert_eq!(names(&dir), ["damaged.mp4"]);
    std::fs::remove_dir_all(dir).ok();
}

/// AV1 has packets that dav1d takes only once a picture is out, and none is lost (#325).
#[test]
fn a_proxy_of_av1_has_every_picture() {
    let Some(proxy) = small_proxy("av1", &media("frame-numbers-av1.mp4")) else {
        return;
    };
    assert_eq!(pictures_in(&proxy), 180);
    std::fs::remove_file(proxy).ok();
}

#[test]
fn makes_a_smaller_copy_with_sound() {
    // The small clip has no sound, so mux the tone in with ffmpeg first.
    let with_sound =
        std::env::temp_dir().join(format!("clipra-proxy-src-{}.mp4", std::process::id()));
    let status = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(media("small-h264.mp4"))
        .arg("-i")
        .arg(media("tone-440-44k.m4a"))
        .args(["-c", "copy", "-t", "1"])
        .arg(&with_sound)
        .status();
    if !status.is_ok_and(|s| s.success()) {
        return eprintln!("no ffmpeg CLI to prepare the source");
    }
    let Some(out) = small_proxy("copy", &with_sound) else {
        return;
    };
    let demuxer = Demuxer::open(&out).unwrap();
    let v = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    assert_eq!((v.width, v.height), (160, 120));
    assert_eq!(v.codec, "h264");
    assert_eq!(v.frame_rate, (30, 1));
    assert!(
        demuxer.best_stream(StreamKind::Audio).is_some(),
        "the proxy keeps the sound"
    );
    assert!(
        (900_000..1_100_000).contains(&demuxer.duration_us()),
        "{}",
        demuxer.duration_us()
    );
    std::fs::remove_file(out).ok();
    std::fs::remove_file(with_sound).ok();
}

#[test]
fn auto_proxies_only_what_the_gpu_cannot_decode() {
    let demuxer = Demuxer::open(&media("small-hevc10.mp4")).unwrap();
    let info = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    let vulkan = |ops: u32| DecodeSupport {
        vulkan: VideoCodecOps(ops),
        ..DecodeSupport::default()
    };
    let all = vulkan(VideoCodecOps::DECODE_H264 | VideoCodecOps::DECODE_H265);
    assert!(
        !needs_proxy(ProxyMode::Auto, &info, &all),
        "10-bit HEVC 4:2:0 decodes in hardware"
    );
    assert!(needs_proxy(
        ProxyMode::Auto,
        &info,
        &vulkan(VideoCodecOps::DECODE_H264)
    ));
    assert!(!needs_proxy(
        ProxyMode::Off,
        &info,
        &DecodeSupport::default()
    ));
}

/// #33: media that VA-API decodes on the GPU, where Vulkan Video doesn't, is hardware-decodable:
/// no proxy under Auto. At the depth VA-API decodes it only.
#[test]
fn auto_counts_vaapi_decoding_as_hardware() {
    let demuxer = Demuxer::open(&media("small-hevc10.mp4")).unwrap();
    let ten_bit_hevc = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    let demuxer = Demuxer::open(&media("small-h264.mp4")).unwrap();
    let h264 = demuxer.stream_info(demuxer.best_stream(StreamKind::Video).unwrap());
    let hevc = VideoCodecOps::DECODE_H265;
    let h264_op = VideoCodecOps::DECODE_H264;
    let vaapi = |eight_bit: u32, ten_bit: u32| DecodeSupport {
        vulkan: VideoCodecOps(h264_op),
        vaapi: VaapiDecode {
            eight_bit: VideoCodecOps(eight_bit),
            ten_bit: VideoCodecOps(ten_bit),
        },
    };
    // Vulkan Video decodes H.264 only; VA-API decodes HEVC at both depths.
    let both = vaapi(hevc, hevc);
    assert!(!needs_proxy(ProxyMode::Auto, &ten_bit_hevc, &both));
    assert!(!needs_proxy(ProxyMode::Auto, &h264, &both));
    // VA-API decodes 8-bit HEVC only: the 10-bit file gets a proxy.
    assert!(needs_proxy(ProxyMode::Auto, &ten_bit_hevc, &vaapi(hevc, 0)));
    // Always still proxies a large source, and Off never does, whatever decodes it.
    let mut large = ten_bit_hevc.clone();
    (large.width, large.height) = (3840, 2160);
    assert!(needs_proxy(ProxyMode::Always, &large, &both));
    assert!(!needs_proxy(
        ProxyMode::Off,
        &large,
        &DecodeSupport::default()
    ));
    // Above 4096 pixels, Auto proxies whatever decodes it.
    (large.width, large.height) = (8192, 4320);
    assert!(needs_proxy(ProxyMode::Auto, &large, &both));
}
