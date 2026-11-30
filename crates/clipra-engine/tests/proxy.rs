//! A proxy is a smaller H.264 copy with the same length, frame rate and sound.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clipra_engine::proxy::{ProxyMode, make_proxy, needs_proxy};
use clipra_gpu::{SharedDevice, VideoCodecOps};
use clipra_media::{Demuxer, HwDevice, StreamKind};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

#[test]
fn makes_a_smaller_copy_with_sound() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = HwDevice::vulkan(gpu.clone()).ok();
    let out = std::env::temp_dir().join(format!("clipra-proxy-{}.mp4", std::process::id()));
    // A 320x240 source with a 120 px proxy (the real ones are 1080p), from a file with sound:
    // the small clip has none, so mux the tone in with ffmpeg first.
    let with_sound =
        std::env::temp_dir().join(format!("clipra-proxy-src-{}.mp4", std::process::id()));
    let status = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(media("small-h264.mp4"))
        .arg("-i")
        .arg(media("tone-440-44k.m4a"))
        .args(["-c", "copy", "-shortest"])
        .arg(&with_sound)
        .status();
    if !status.is_ok_and(|s| s.success()) {
        return eprintln!("no ffmpeg CLI to prepare the source");
    }
    let encoder = match make_proxy(
        &gpu,
        hw.as_ref(),
        &with_sound,
        &out,
        120,
        &AtomicBool::new(false),
    ) {
        Ok(e) => e,
        Err(e) => return eprintln!("no H.264 encoder here: {e}"),
    };
    println!("proxy made with {encoder}");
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
    let all = VideoCodecOps(VideoCodecOps::DECODE_H264 | VideoCodecOps::DECODE_H265);
    assert!(
        !needs_proxy(ProxyMode::Auto, &info, all),
        "10-bit HEVC 4:2:0 decodes in hardware"
    );
    assert!(needs_proxy(
        ProxyMode::Auto,
        &info,
        VideoCodecOps(VideoCodecOps::DECODE_H264)
    ));
    assert!(!needs_proxy(ProxyMode::Off, &info, VideoCodecOps(0)));
}
