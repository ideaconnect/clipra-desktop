//! A proxy is a smaller H.264 copy with the same length, sound and times of its pictures.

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
use wrong_time::{CLUSTER_MS, LATE_CLUSTERS, late_inside, late_stretch, slower, written};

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

/// The key frames of `path`: when each shows, and how many pictures there are from it to the next.
fn groups_in(path: &Path) -> Vec<(i64, usize)> {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut groups = Vec::new();
    while let Some(packet) = demuxer.read().unwrap() {
        if packet.stream_index() != stream {
            continue;
        }
        if packet.is_key() {
            groups.push((demuxer.packet_time_us(&packet).expect("its time"), 0));
        }
        groups.last_mut().expect("a key frame first").1 += 1;
    }
    groups
}

/// The frame rate that `path` names.
fn rate_of(path: &Path) -> (i32, i32) {
    let demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    demuxer.stream_info(stream).frame_rate
}

/// The Matroska file `name`, saying that each of its pictures lasts `ns`: the rate it names. Their
/// times stay.
fn naming(name: &str, ns: u32) -> Vec<u8> {
    let mut bytes = std::fs::read(media(name)).unwrap();
    // `DefaultDuration`, a number of 3 or 4 bytes; the picture's is the first.
    let id = [0x23, 0xe3, 0x83];
    let at = bytes.windows(3).position(|w| w == id).unwrap() + 4;
    let long = usize::from(bytes[at - 1] & 0x7f);
    bytes[at..at + long].copy_from_slice(&ns.to_be_bytes()[4 - long..]);
    bytes
}

/// Asserts that each picture of `source`, which names the frame rate `rate`, shows in its proxy
/// exactly when it does in `source`, and that no key frame of the proxy has more than `most`
/// pictures up to the next. The proxy, or `None` where none can be made.
fn in_step(name: &str, source: &Path, rate: (i32, i32), most: usize) -> Option<PathBuf> {
    assert_eq!(rate_of(source), rate, "{name}: the rate the file names");
    let proxy = small_proxy(name, source)?;
    assert_eq!(times_in(&proxy), times_in(source), "{name}");
    let groups = groups_in(&proxy);
    assert!(groups.iter().all(|g| g.1 <= most), "{name}: {groups:?}");
    Some(proxy)
}

/// [`in_step`] for a Matroska file of `bytes`.
fn assert_in_step(name: &str, bytes: Vec<u8>, rate: (i32, i32), most: usize) {
    let source = written(bytes);
    let proxy = in_step(name, &source, rate, most);
    std::fs::remove_file(source).ok();
    if let Some(proxy) = proxy {
        std::fs::remove_file(proxy).ok();
    }
}

/// Pictures that come at uneven times, about 4 a second here, where the file names 30 (#452).
#[test]
fn a_proxy_keeps_uneven_times() {
    let bytes = slower(std::fs::read(media("bursts-gap.mkv")).unwrap(), 7);
    assert_in_step("uneven", bytes, (30, 1), 30);
}

/// Pictures that come faster than the file says: none is pushed back behind the one before (#452).
#[test]
fn a_proxy_keeps_times_closer_than_the_rate_named() {
    let bytes = naming("bursts-gap.mkv", 66_666_667);
    assert_in_step("closer", bytes, (15, 1), 15);
}

/// A rate of 1000 is no rate but how fine a file's times are: a recording of a browser that was
/// copied into a new file names it. The proxy has a key frame for every 30 pictures (#452).
#[test]
fn a_proxy_has_key_frames_where_the_file_names_1000_pictures_a_second() {
    let bytes = naming("frame-numbers.mkv", 1_000_000);
    assert_in_step("thousand", bytes, (1000, 1), 30);
}

/// Less than one picture in two seconds rounds to no rate at all, with which no encoder opens
/// (#452).
#[test]
fn a_file_that_names_a_picture_every_4_s_gets_a_proxy() {
    let bytes = naming("bursts-gap.mkv", 4_000_000_000);
    assert_in_step("slow", bytes, (1, 4), 1);
}

/// 59.94 pictures a second, which are not 60 (#452).
#[test]
fn a_proxy_keeps_the_times_of_a_broken_rate() {
    let mut bytes = std::fs::read(media("../golden/frame-numbers.mp4")).unwrap();
    // `mdhd`: version and flags, two dates, then how many ticks a second has.
    let at = bytes.windows(4).position(|w| w == b"mdhd").unwrap() + 16;
    assert_eq!(bytes[at..at + 4], 15_360u32.to_be_bytes());
    bytes[at..at + 4].copy_from_slice(&15_345u32.to_be_bytes());
    let source = folder().join("59.94.mp4");
    std::fs::write(&source, bytes).unwrap();
    let proxy = in_step("broken", &source, (15_345, 256), 60);
    std::fs::remove_dir_all(source.parent().unwrap()).ok();
    if let Some(proxy) = proxy {
        std::fs::remove_file(proxy).ok();
    }
}

/// A picture that starts after its file's sound, by 21.333 ms here, does so in the proxy (#452).
#[test]
fn a_late_picture_is_late_in_the_proxy() {
    let source = media("frame-numbers.mts");
    assert_eq!(times_in(&source)[0], 21_333);
    if let Some(proxy) = in_step("late-picture", &source, (60, 1), 60) {
        std::fs::remove_file(proxy).ok();
    }
}

/// The same in a file without sound, as an AVI with B-frames: the proxy has that picture at 0 too,
/// as it counts from there. Without it, every picture would be 33 ms early (#452).
#[test]
fn a_late_picture_without_a_sound_is_late_in_the_proxy() {
    let source = media("frame-numbers.avi");
    let mut times = times_in(&source);
    assert_eq!(times[0], 33_333);
    times.insert(0, 0);
    let Some(proxy) = small_proxy("late-alone", &source) else {
        return;
    };
    assert_eq!(times_in(&proxy), times);
    std::fs::remove_file(proxy).ok();
}

/// MP4 can't say that a picture stands for more than 35 minutes in microseconds. Such a file gets
/// no proxy, rather than one in which everything after that picture is in the wrong place (#452).
#[test]
fn a_picture_that_stands_for_too_long_for_a_proxy_gets_none() {
    let Some((gpu, hw)) = proxy_maker() else {
        return;
    };
    let dir = folder();
    let (source, out) = (dir.join("still.png"), dir.join("proxy.mp4"));
    // Three pictures: how long the first one stands is a number of 2 bytes, over another one.
    let mut bytes = std::fs::read(media("photo-anim.png")).unwrap();
    let at = bytes.windows(4).position(|w| w == b"fcTL").unwrap() + 24;
    for (seconds, whole) in [(2_100u16, true), (2_200, false)] {
        bytes[at..at + 2].copy_from_slice(&seconds.to_be_bytes());
        bytes[at + 2..at + 4].copy_from_slice(&1u16.to_be_bytes());
        std::fs::write(&source, &bytes).unwrap();
        let times = times_in(&source);
        assert_eq!(times[1], i64::from(seconds) * 1_000_000);
        let stop = AtomicBool::new(false);
        let made = make_proxy(&gpu, hw.as_ref(), &source, &out, 120, &stop);
        assert_eq!(made.is_ok(), whole, "{seconds} s: {made:?}");
        if whole {
            assert_eq!(times_in(&out), times);
            std::fs::remove_file(&out).unwrap();
        }
        assert_eq!(names(&dir), ["still.png"]);
    }
    std::fs::remove_dir_all(dir).ok();
}

/// At a steady rate the proxy has that rate, and a key frame at each whole second.
#[test]
fn a_proxy_of_a_steady_rate_has_a_key_frame_every_second() {
    for (name, rate, seconds) in [
        ("small-h264.mp4", 30, 1),
        ("../golden/frame-numbers.mp4", 60, 3),
    ] {
        let most = rate as usize;
        let Some(proxy) = in_step("steady", &media(name), (rate, 1), most) else {
            return;
        };
        assert_eq!(rate_of(&proxy), (rate, 1), "{name}");
        let each_second: Vec<_> = (0..seconds).map(|s| (s * 1_000_000, most)).collect();
        assert_eq!(groups_in(&proxy), each_second, "{name}");
        std::fs::remove_file(proxy).ok();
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

/// Also where it begins and ends between two B-frames (#376). To a millisecond: with FFmpeg 9.0
/// some of the stretch's pictures go back to 1 ms before their place, and the proxy has them where
/// its source does.
#[test]
fn a_stretch_late_between_b_frames_is_in_place_in_the_proxy() {
    let numbers = media("frame-numbers-between.mkv");
    let source = written(late_inside(&numbers, &[(400, 32_768)]));
    let (whole, late) = (times_in(&numbers), times_in(&source));
    let proxy = small_proxy("late-between", &source);
    std::fs::remove_file(source).ok();
    let Some(proxy) = proxy else {
        return;
    };
    let times = times_in(&proxy);
    assert_eq!(times, late);
    assert_eq!((times.len(), whole.len()), (180, 180));
    let off = times.iter().zip(&whole).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(off <= Some(1_000), "{off:?} us off: {times:?}");
    std::fs::remove_file(proxy).ok();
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

/// A file of which no picture comes, with a sound or without one, gets no proxy: every reader
/// would take it in place of the file (#479).
#[test]
fn a_video_of_which_no_picture_comes_gets_no_proxy() {
    let Some((gpu, hw)) = proxy_maker() else {
        return;
    };
    // Cut from a recording with an intra refresh: its decoder recovers no picture before the end.
    let silent = media("frame-numbers-refresh-none.mp4");
    // The picture's track gets another number, so that no block of the file belongs to it.
    let mut bytes = std::fs::read(media("bursts-gap.mkv")).unwrap();
    let track_number = [0xd7, 0x81, 0x01];
    let at = bytes.windows(3).position(|w| w == track_number).unwrap() + 2;
    bytes[at] = 5;
    let sounding = written(bytes);
    let dir = folder();
    let out = dir.join("proxy.mp4");
    let stop = AtomicBool::new(false);
    for (source, sound) in [(&silent, false), (&sounding, true)] {
        let name = source.display();
        let demuxer = Demuxer::open(source).unwrap();
        assert_eq!(
            demuxer.best_stream(StreamKind::Audio).is_some(),
            sound,
            "{name}"
        );
        // It has a video stream, which gives no picture.
        assert_eq!(pictures_in(source), 0, "{name}");
        let made = make_proxy(&gpu, hw.as_ref(), source, &out, 120, &stop);
        let error = made.expect_err(&name.to_string()).to_string();
        assert!(error.contains("no picture"), "{name}: {error}");
        assert_eq!(names(&dir), [""; 0], "{name}");
    }
    std::fs::remove_file(sounding).ok();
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
