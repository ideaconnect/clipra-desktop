//! A proxy is a smaller H.264 copy with the same length, frame rate and sound.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clipra_engine::proxy::{ProxyMode, make_proxy, needs_proxy};
use clipra_gpu::{SharedDevice, VideoCodecOps};
use clipra_media::{DecodeSupport, Demuxer, HwDevice, StreamKind, VaapiDecode};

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
