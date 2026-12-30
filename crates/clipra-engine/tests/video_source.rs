//! A video source seeks and hands out the frame due at a time.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipra_engine::FrameImporter;
use clipra_engine::render::{RenderClip, RenderLayer, RenderSource};
use clipra_engine::source::{Kept, Playback, VideoSource};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use common::{Offscreen, gpu, render_once, timeline};

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

#[test]
fn seeks_and_steps_through_frames() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = gpu
        .caps
        .has_video_decode()
        .then(|| Arc::new(HwDevice::vulkan(gpu.clone()).unwrap()));
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // 30 fps, one second: frames at 0, 33 333, 66 667 ... us.
    let source =
        VideoSource::open(media("small-h264.mp4"), 500_000, gpu.clone(), hw, importer).unwrap();
    assert!(
        source.wait_ready(Duration::from_secs(5)),
        "{:?}",
        source.error()
    );
    let at = |t| source.frame_at(t).map(|f| f.pts_us.unwrap());
    // The frame at 0.5 s is the one that started at or before it.
    let first = at(500_000).unwrap();
    assert!((466_000..=500_000).contains(&first), "{first}");
    // Later times step forward.
    std::thread::sleep(Duration::from_millis(200));
    let later = at(600_000).unwrap();
    assert!((566_000..=600_000).contains(&later), "{later}");
    // A seek back goes to the start.
    source.seek(0);
    assert!(source.wait_ready(Duration::from_secs(5)));
    assert_eq!(at(0), Some(0));
}

/// One frame at 30 fps.
const FRAME_US: i64 = 33_334;

/// Whether `pts` is the frame showing at `t`: the last one that started at or before it.
fn due(pts: i64, t: i64) -> bool {
    pts <= t && t - pts < FRAME_US
}

#[test]
fn every_seek_lands_on_the_frame_due() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = gpu
        .caps
        .has_video_decode()
        .then(|| Arc::new(HwDevice::vulkan(gpu.clone()).unwrap()));
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // One second at 30 fps with B-frames, key frames at 0 and 0.5 s: the frames before a seek's
    // that nothing refers to are skipped, steps and short jumps forward decode on.
    for name in ["small-h264.mp4", "small-hevc.mp4"] {
        // Opened deep into a GOP.
        let source = VideoSource::open(
            media(name),
            433_400,
            gpu.clone(),
            hw.clone(),
            importer.clone(),
        )
        .unwrap();
        let shown = |t: i64| {
            assert!(source.wait_for(t, Duration::from_secs(5)), "{name} at {t}");
            source.frame_at(t).and_then(|f| f.pts_us)
        };
        assert!(due(shown(433_400).unwrap(), 433_400), "{name}: open");
        // Frame steps, a jump just past the queue, back, far forward, and back to the start.
        let mut t = 433_400;
        for step in [1, 1, 1, 1, 1, 3, 6, -10, 8, -20, 2, 1] {
            t += step * FRAME_US;
            source.seek(t);
            let pts = shown(t).unwrap();
            assert!(
                due(pts, t),
                "{name}: after a step of {step} to {t}, {pts} shows"
            );
        }
        source.seek(0);
        assert_eq!(shown(0), Some(0), "{name}: back to the start");
        // After a seek, every frame comes: none of the later ones is skipped.
        let from = 266_700;
        source.seek(from);
        for k in 0..20 {
            let at = from + k * FRAME_US;
            let pts = shown(at).unwrap();
            assert!(
                due(pts, at),
                "{name}: frame {k} after the seek: {pts} at {at}"
            );
        }
    }
}

/// Once a jump is there, one back to an earlier time of the same picture keeps it, and decodes
/// nothing again: a slowed down clip stepped back by a frame of the project (#364).
#[test]
fn a_jump_back_within_the_picture_showing_keeps_it() {
    let Some(gpu) = gpu() else { return };
    // Three pictures a second.
    let source = VideoSource::open(
        media("frame-numbers-slow.mp4"),
        5_300_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    assert!(source.wait_for(5_300_000, Duration::from_secs(30)));
    for time_us in [5_200_000, 5_100_000, 5_000_000] {
        source.seek(time_us);
        let shown = source.frame_at(time_us).and_then(|f| f.pts_us);
        assert_eq!(shown, Some(5_000_000), "at {time_us} us");
    }
}

/// So does one from a later time of the file's last picture, though no later one comes to show that
/// the jump there arrived (#364).
#[test]
fn a_jump_back_within_the_files_last_picture_keeps_it() {
    let Some(gpu) = gpu() else { return };
    // Three pictures a second for a minute.
    let source = VideoSource::open(
        media("frame-numbers-slow.mp4"),
        59_950_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    assert!(source.wait_for(59_950_000, Duration::from_secs(30)));
    let decoded = source.decoded_frames();
    for time_us in [59_900_000, 59_800_000, 59_700_000] {
        source.seek(time_us);
        let shown = source.frame_at(time_us).and_then(|f| f.pts_us);
        assert_eq!(shown, Some(59_666_667), "at {time_us} us");
    }
    assert_eq!(source.decoded_frames(), decoded);
}

/// A scan back jumps again before the last jump is there. Only the first one goes back to the key
/// frame: the next ones keep the picture showing and decode on, or none would get there (#364).
#[test]
fn a_scan_back_decodes_on() {
    let Some(gpu) = gpu() else { return };
    let source = VideoSource::open(
        common::media("frame-numbers.mp4"),
        10_000_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    // All of them are times of picture 24, so each can decode on from any picture before it. The
    // second one goes back to the key frame too when the file had ended before the first.
    for time_us in [414_000, 411_000] {
        source.seek(time_us);
        assert!(source.wait_ready(Duration::from_secs(30)));
    }
    for time_us in [408_000, 405_000, 402_000] {
        source.seek(time_us);
        assert!(source.frame_at(time_us).is_some(), "at {time_us} us");
    }
    assert!(source.wait_for(402_000, Duration::from_secs(30)));
    let shown = source.frame_at(402_000).and_then(|f| f.pts_us);
    assert_eq!(shown, Some(400_000));

    // None was left out since the first jump that came too early. One to a later time leaves them
    // out again.
    decoded_once_ahead(&source);
    source.seek(1_958_000);
    // Counted from here: under load the decoder can still have been at work for the last jump.
    let before = source.decoded_frames();
    assert!(source.wait_for(1_958_000, Duration::from_secs(30)));
    let decoded = source.decoded_frames() - before;
    // From the key frame at 1 s on: at most 57 with those it decodes ahead, and 60 or more with
    // every one decoded.
    assert!(decoded <= 58, "decoded {decoded}");
}

/// Wherever a scan back stops, the picture due shows, though the decoder was on its way to a later
/// one, and so do the pictures after it (#364).
#[test]
fn a_scan_back_ends_on_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let source = VideoSource::open(
        common::media("frame-numbers.mp4"),
        990_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    // 60 pictures a second.
    let picture = |time_us: i64| {
        assert!(source.wait_for(time_us, Duration::from_secs(30)));
        let pts = source.frame_at(time_us).and_then(|f| f.pts_us).unwrap();
        (pts * 60 + 500_000) / 1_000_000
    };
    // Each step comes once a picture shows that is at most this long before the time asked for:
    // any from the key frame on, or one of the last on the way.
    let come_near = |time_us: i64, near_us: i64| {
        let started = Instant::now();
        while source
            .frame_at(time_us)
            .is_none_or(|f| f.pts_us.unwrap() < time_us - near_us)
        {
            assert!(started.elapsed() < Duration::from_secs(30), "at {time_us}");
        }
    };
    for near_us in [500_000, 100_000, 50_000] {
        for (step_us, most) in [(7_000, 20), (40_000, 12)] {
            for steps in 1..=most {
                source.seek(990_000);
                come_near(990_000, 1_000_000);
                let mut time_us = 490_000;
                for _ in 0..steps {
                    time_us -= step_us;
                    source.seek(time_us);
                    come_near(time_us, near_us);
                }
                let due = time_us * 60 / 1_000_000;
                let scan = format!("{steps} steps of {step_us} us, {near_us} us near");
                assert_eq!(picture(time_us), due, "{scan}");
                for next in due + 1..due + 20 {
                    // In the middle of its time.
                    let later = next * 1_000_000 / 60 + 8_000;
                    assert_eq!(picture(later), next, "after {scan}");
                }
            }
        }
    }
}

/// `field-pictures.mp4` stores each picture as two fields in packets of their own, as AVCHD cameras
/// do (#328; `scripts/goldens/field_pictures.py` makes it): 26 pictures, 25 a second. Picture n is
/// one grey, luma 20 + 8n.
#[test]
fn a_jump_shows_both_fields_of_the_picture_due() {
    const PICTURE_US: i64 = 40_000;
    const LENGTH_US: i64 = 26 * PICTURE_US;
    let Some(gpu) = gpu() else { return };
    let video = RenderSource::Video {
        path: media("field-pictures.mp4"),
        in_point_us: 0,
        duration_us: LENGTH_US,
        has_audio: false,
    };
    let clip = RenderClip::new("fields", 0, LENGTH_US, video);
    let timeline = timeline(16, 32, LENGTH_US, vec![RenderLayer::new(vec![clip])]);
    let mut wrong = Vec::new();
    // At both ends and in the middle of each field.
    for offset_us in [0, 10_000, 19_990, 20_000, 30_000, 39_990] {
        // The first one opens the file there and each of the others is earlier, so all are jumps.
        let mut offscreen = Offscreen::new(gpu);
        for picture in (0..25).rev() {
            let image = offscreen.render(&timeline, picture * PICTURE_US + offset_us);
            let grey = (4 + 8 * picture as i32) * 255 / 219;
            // A row of the top field and one of the bottom field.
            let rows = [16, 17].map(|row| image.rgb(8, row)[1]);
            if rows.iter().any(|row| (row - grey).abs() > 3) {
                wrong.push(format!(
                    "picture {picture} + {offset_us} us: {rows:?}, not {grey}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// A source opened at `time_us` of `path`.
fn opened_at(gpu: &common::Gpu, path: PathBuf, time_us: i64) -> VideoSource {
    VideoSource::open(
        path,
        time_us,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap()
}

/// The time of the picture `source` shows at `time_us`, once it is certain.
fn due_at(source: &VideoSource, time_us: i64) -> i64 {
    assert!(source.wait_for(time_us, Duration::from_secs(30)));
    source.frame_at(time_us).and_then(|f| f.pts_us).unwrap()
}

/// A copy of `name`, under the name `copy`, that ends after `pictures` of its `all` pictures:
/// the length in the last entry of its first edit list, the picture's, is cut to that. FFmpeg
/// marks the packets past it to be discarded.
fn trimmed(name: &str, copy: &str, pictures: u64, all: u64) -> PathBuf {
    let mut bytes = std::fs::read(media(name)).unwrap();
    let list = bytes.windows(4).position(|w| w == b"elst").unwrap();
    let number =
        |bytes: &[u8], at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    // Behind the box's type: version and flags, the number of entries, and 12 bytes each.
    let last = list + 12 + 12 * (number(&bytes, list + 8) as usize - 1);
    let length = u64::from(number(&bytes, last)) * pictures / all;
    bytes[last..last + 4].copy_from_slice(&(length as u32).to_be_bytes());
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("trimmed");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(copy);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// `slides.mkv` holds 77 pictures, one every 8 s, and its packets say that each shows for 16 ms.
/// A jump into the pause after one shows it, though no other may refer to it (#394).
#[test]
fn a_jump_into_a_pause_shows_the_picture_before_it() {
    const APART_US: i64 = 8_000_000;
    let Some(gpu) = gpu() else { return };
    let mut wrong = Vec::new();
    for picture in 0..77 {
        let time_us = picture * APART_US + APART_US / 2;
        let shown = due_at(&opened_at(gpu, media("slides.mkv"), time_us), time_us);
        if shown != picture * APART_US {
            wrong.push(format!("picture {picture}: {shown} us shows"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// `bursts-gap.mp4` trimmed to 10 of its 30 pictures, with sound to 3 s: past the last picture's
/// time none follows, so that one shows, though no other may refer to it (#394).
#[test]
fn a_jump_past_the_last_picture_shows_it() {
    let Some(gpu) = gpu() else { return };
    let file = trimmed("bursts-gap.mp4", "past-the-end.mp4", 10, 30);
    let mut wrong = Vec::new();
    for time_us in [310_000, 400_000, 1_000_000, 2_900_000] {
        let source = opened_at(gpu, file.clone(), time_us);
        let there = due_at(&source, time_us);
        source.seek(320_000);
        let back = due_at(&source, 320_000);
        if (there, back) != (300_000, 300_000) {
            wrong.push(format!("at {time_us} us: {there}, then back {back}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// `field-pictures.mp4` trimmed to 12 of its 26 pictures: the last one is two fields in packets
/// of their own, and the packets after them are not shown (#394).
#[test]
fn a_jump_past_the_last_picture_shows_both_its_fields() {
    const LENGTH_US: i64 = 1_000_000;
    let Some(gpu) = gpu() else { return };
    let video = RenderSource::Video {
        path: trimmed("field-pictures.mp4", "two-fields.mp4", 12, 26),
        in_point_us: 0,
        duration_us: LENGTH_US,
        has_audio: false,
    };
    let clip = RenderClip::new("fields", 0, LENGTH_US, video);
    let timeline = timeline(16, 32, LENGTH_US, vec![RenderLayer::new(vec![clip])]);
    // Picture 11, from 440 ms on.
    let grey = (4 + 8 * 11) * 255 / 219;
    let mut wrong = Vec::new();
    for time_us in [
        450_000, 470_000, 490_000, 510_000, 530_000, 550_000, 900_000,
    ] {
        // Each opens the file there, so each is a jump.
        let image = render_once(gpu, &timeline, time_us);
        let rows = [16, 17].map(|row| image.rgb(8, row)[1]);
        if rows.iter().any(|row| (row - grey).abs() > 3) {
            wrong.push(format!("at {time_us} us: {rows:?}, not {grey}"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// Past a file's end the pictures before the last ones are still left out: with every one decoded,
/// 13 of `field-pictures.mp4` come and 15 of `tone-late.mp4` (#394).
#[test]
fn a_jump_past_the_end_leaves_out_pictures() {
    let Some(gpu) = gpu() else { return };
    for (name, time_us, most) in [
        ("field-pictures.mp4", 1_200_000, 7),
        ("tone-late.mp4", 1_250_000, 10),
    ] {
        let source = opened_at(gpu, media(name), time_us);
        // There once the file has ended, so all that is decoded is.
        assert!(source.wait_for(time_us, Duration::from_secs(30)));
        let decoded = source.decoded_frames();
        assert!(decoded <= most, "{name}: decoded {decoded}");
    }
}

/// On the way to a jump's picture, those before it that no other refers to are not decoded: 6 of
/// the 57 before 958 ms in `frame-numbers.mp4`, which has a key frame at 0 and B-frames.
#[test]
fn a_jump_leaves_out_pictures_that_no_other_needs() {
    let Some(gpu) = gpu() else { return };
    let source = VideoSource::open(
        common::media("frame-numbers.mp4"),
        958_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    assert!(source.wait_for(958_000, Duration::from_secs(30)));
    let shown = source.frame_at(958_000).and_then(|f| f.pts_us);
    assert_eq!(shown, Some(950_000));
    // 61 with every picture decoded.
    let decoded = decoded_once_ahead(&source);
    assert!(decoded <= 57, "decoded {decoded}");
}

/// A jump back from the file's end leaves out as many: the jump there has arrived, though no later
/// picture shows it (#364).
#[test]
fn a_jump_back_from_the_files_end_leaves_out_pictures() {
    let Some(gpu) = gpu() else { return };
    let source = VideoSource::open(
        common::media("frame-numbers.mp4"),
        2_995_000,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    assert!(source.wait_for(2_995_000, Duration::from_secs(30)));
    let before = source.decoded_frames();
    source.seek(958_000);
    assert!(source.wait_for(958_000, Duration::from_secs(30)));
    let shown = source.frame_at(958_000).and_then(|f| f.pts_us);
    assert_eq!(shown, Some(950_000));
    // 61 with every picture decoded.
    let decoded = decoded_once_ahead(&source) - before;
    assert!(decoded <= 57, "decoded {decoded}");
}

/// The source's `decoded_frames`, once it has decoded as far ahead as it does.
fn decoded_once_ahead(source: &VideoSource) -> u64 {
    let mut decoded = source.decoded_frames();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let now = source.decoded_frames();
        if now == decoded {
            return decoded;
        }
        decoded = now;
    }
}

/// Opens `frame-numbers.mp4` at 958 ms, some 50 pictures after its key frame, and checks that
/// few of them are still held once the one due is there. Nothing draws meanwhile, as while the
/// export waits for a clip's first picture (#347).
fn assert_pictures_on_the_way_are_freed(playback: Playback) {
    // A device of its own: on a shared one, other tests' submissions free the pictures.
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // No hardware decoder: each picture is uploaded to textures of its own.
    let source = VideoSource::open_as(
        common::media("frame-numbers.mp4"),
        playback,
        958_000,
        gpu.clone(),
        None,
        importer,
    )
    .unwrap();
    assert!(source.wait_for(958_000, Duration::from_secs(30)));
    // Counted before anything else submits or polls, which would free them.
    let report = gpu.device.generate_allocator_report().unwrap();
    let held = report
        .allocations
        .iter()
        .filter(|a| a.name == "luma")
        .count();
    // More than 50 when all are held; none would mean the uploads are named otherwise.
    assert!((1..25).contains(&held), "{held} pictures held");
    let decoded = source.decoded_frames();
    assert!(decoded >= 50, "decoded {decoded}");
}

#[test]
fn a_jump_frees_the_pictures_on_the_way() {
    assert_pictures_on_the_way_are_freed(Playback::Forwards);
}

#[test]
fn a_reversed_jump_frees_the_pictures_on_the_way() {
    // Four pictures at their own size: a scaled one is copied with a submission, which would
    // free the others without a poll.
    assert_pictures_on_the_way_are_freed(Playback::Backwards(Kept {
        frame_side: 0,
        budget_bytes: 4 * 160 * 96 * 4,
    }));
}
