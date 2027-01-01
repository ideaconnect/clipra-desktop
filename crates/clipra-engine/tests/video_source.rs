//! A video source seeks and hands out the frame due at a time.

mod common;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipra_engine::FrameImporter;
use clipra_engine::render::{RenderClip, RenderLayer, RenderSource};
use clipra_engine::source::{Kept, Playback, VideoSource};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use common::{Offscreen, gpu, render_once, timeline};
use wrong_time::{unfinished, written};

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

/// The frame that the preview goes on showing after a jump is none of the new place's: who asks for
/// one of those never gets it (#392).
#[test]
fn the_frame_from_before_a_jump_is_the_previews_alone() {
    let Some(gpu) = gpu() else { return };
    for playback in [
        Playback::Forwards,
        Playback::Backwards(Kept::for_frame(160)),
    ] {
        let source = VideoSource::open_as(
            media("frame-numbers-slow.mp4"),
            playback,
            39_500_000,
            gpu.shared.clone(),
            gpu.hw.clone(),
            gpu.importer.clone(),
        )
        .unwrap();
        assert!(source.wait_for(39_500_000, Duration::from_secs(30)));
        source.seek(19_900_000);
        // Whatever has come by now is no later than the time asked for; the frame from before is.
        let ready = source.wait_ready(Duration::ZERO);
        let at = source.frame_at(19_900_000).and_then(|f| f.pts_us);
        let waited = source
            .frame_for(19_900_000, Duration::ZERO)
            .and_then(|f| f.pts_us);
        assert!(!ready || at.is_some(), "{playback:?}: ready without one");
        for shown in [at, waited] {
            assert!(
                shown.is_none_or(|pts| pts <= 19_900_000),
                "{playback:?}: {shown:?}"
            );
        }
        assert_eq!(due_at(&source, 19_900_000), 19_666_667, "{playback:?}");
    }
}

/// `source` jumps to `first_us`, and to `then_us` once a frame has come from the first jump, which no
/// draw shows. The time of the frame that the preview shows then.
fn shown_after_two_jumps(source: &VideoSource, first_us: i64, then_us: i64) -> i64 {
    source.seek(first_us);
    assert!(source.wait_ready(Duration::from_secs(30)));
    source.seek(then_us);
    let shown = source.frame_and_final(then_us).0.and_then(|f| f.pts_us);
    shown.unwrap_or_else(|| panic!("nothing at {then_us} us"))
}

/// Of the frames there are at a jump the nearest goes on showing. Here that is one which came after
/// the last draw (#392).
#[test]
fn a_frame_that_no_draw_showed_stays_when_it_is_nearer() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, media("frame-numbers-slow.mp4"), 59_900_000);
    assert_eq!(due_at(&source, 59_900_000), 59_666_667);
    // All of the first jump's are from before 40 s.
    let shown = shown_after_two_jumps(&source, 39_900_000, 5_000_000);
    assert!(shown < 40_000_000, "{shown}");
}

/// Here it is the one from before both jumps, as only the key frame's has come since (#392).
#[test]
fn a_frame_from_before_two_jumps_stays_when_it_is_nearer() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 991_000);
    for round in 0..20 {
        source.seek(991_000);
        assert_eq!(due_at(&source, 991_000), 983_333);
        let shown = shown_after_two_jumps(&source, 957_000, 941_000);
        let off = shown.abs_diff(941_000);
        assert!(off <= 983_333 - 941_000, "round {round}: {shown}");
    }
}

/// Jumps back that follow each other faster than a picture can come don't keep the decoder from it:
/// from the key frame's packet on they don't start it again (#392).
#[test]
fn a_scan_back_faster_than_the_decoder_gets_a_picture() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 2_995_000);
    assert!(source.wait_for(2_995_000, Duration::from_secs(30)));
    let mut time_us = 990_000;
    source.seek(time_us);
    let started = Instant::now();
    // The picture from before is 2 s away, farther than any of the new place.
    while source
        .frame_and_final(time_us)
        .0
        .is_none_or(|f| f.is_kept())
    {
        assert!(started.elapsed() < Duration::from_secs(5), "at {time_us}");
        std::thread::sleep(Duration::from_micros(300));
        time_us -= 1;
        source.seek(time_us);
    }
    assert_eq!(due_at(&source, time_us), 983_333);
}

/// Nor do they start it again when a picture has come that is far from the playhead still: each one
/// on the way is decoded once (#392).
#[test]
fn a_scan_back_far_from_the_key_frame_decodes_on() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 2_995_000);
    assert!(source.wait_for(2_995_000, Duration::from_secs(30)));
    let mut time_us = 989_999;
    source.seek(time_us + 1);
    source.seek(time_us);
    let before = source.decoded_frames();
    let started = Instant::now();
    let mut last = None;
    loop {
        let (frame, is_final) = source.frame_and_final(time_us);
        let shown = frame.filter(|f| !f.is_kept()).and_then(|f| f.pts_us);
        if is_final {
            assert_eq!(shown, Some(983_333));
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "at {last:?}");
        // One jump for each picture that comes.
        if shown.is_some() && shown != last {
            last = shown;
            time_us -= 1;
            source.seek(time_us);
        }
    }
    // 60 up to the one due, and those it decodes ahead. Hundreds when each jump starts it again until
    // the last 500 ms.
    let decoded = source.decoded_frames() - before;
    assert!(decoded <= 90, "decoded {decoded}");
}

/// Nor does the time asked for last, asked for again and again, as a scan over a frozen frame asks
/// for it: not while no picture has come, and not once one has that is far from it still (#414).
#[test]
fn the_same_jump_again_and_again_gets_its_picture() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 2_995_000);
    assert!(source.wait_for(2_995_000, Duration::from_secs(30)));
    let before = decoded_once_ahead(&source);
    let started = Instant::now();
    loop {
        source.seek(958_000);
        // The frame holds the source's lock: it is gone before the pause.
        let (frame, is_final) = source.frame_and_final(958_000);
        let shown = frame.and_then(|f| f.pts_us);
        if is_final {
            assert_eq!(shown, Some(950_000));
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "{shown:?}");
        std::thread::sleep(Duration::from_micros(300));
    }
    // 61 with every picture decoded.
    let decoded = decoded_once_ahead(&source) - before;
    assert!(decoded <= 57, "decoded {decoded}");
}

/// Once playback has gone past the time asked for last, a jump to it goes back for its picture
/// (#414).
#[test]
fn after_playing_on_the_same_jump_goes_back() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 958_000);
    assert_eq!(due_at(&source, 958_000), 950_000);
    assert_eq!(due_at(&source, 1_208_000), 1_200_000);
    source.seek(958_000);
    assert_eq!(due_at(&source, 958_000), 950_000);
}

/// At the file's end the same jump decodes nothing: no picture is left to come, as for a clip
/// whose sound goes on after its last one (#414).
#[test]
fn the_same_jump_at_the_files_end_decodes_nothing() {
    let Some(gpu) = gpu() else { return };
    // 77 pictures, one every 8 s: the last one from 608 s on.
    let source = opened_at(gpu, media("slides.mkv"), 612_000_000);
    assert_eq!(due_at(&source, 612_000_000), 608_000_000);
    let decoded = source.decoded_frames();
    for _ in 0..3 {
        source.seek(612_000_000);
        assert_eq!(due_at(&source, 612_000_000), 608_000_000);
    }
    assert_eq!(source.decoded_frames(), decoded);
}

/// Jumps to `over_us` and back from there, right after or up to `most_us` later, to the middle of
/// each of `pictures`, in `rounds` steps. Those that end on another picture, at 60 a second: the
/// step, the picture due and the one showing. With `twice` the first jump is two, so that no
/// picture is left out on the way and the jump back may decode on.
fn wrong_after_a_jump_back(
    source: &VideoSource,
    (over_us, twice): (i64, bool),
    pictures: &[i64],
    (rounds, most_us): (u32, u32),
) -> Vec<(u32, i64, i64)> {
    let mut wrong = Vec::new();
    for round in 0..rounds {
        for &due in pictures {
            // From a place that is there, so that the first jump is none on the way.
            source.seek(2_950_000);
            assert!(source.wait_for(2_950_000, Duration::from_secs(30)));
            source.seek(over_us);
            if twice {
                source.seek(over_us - 1);
            }
            let started = Instant::now();
            let wait = Duration::from_micros(u64::from(round * most_us / rounds));
            while started.elapsed() < wait {
                std::hint::spin_loop();
            }
            let time_us = due * 1_000_000 / 60 + 8_000;
            source.seek(time_us);
            let shown = (due_at(source, time_us) * 60 + 500_000) / 1_000_000;
            if shown != due {
                wrong.push((round, due, shown));
            }
        }
    }
    wrong
}

/// Whatever the decoder has done for a jump by the time of the next one back, the picture due shows,
/// though it may have been left out for the first (#364, #392).
#[test]
fn a_jump_back_right_after_another_shows_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 2_950_000);
    let pictures: Vec<i64> = (3..58).step_by(4).chain([58]).collect();
    let wrong = wrong_after_a_jump_back(&source, (990_000, false), &pictures, (12, 4_800));
    assert!(wrong.is_empty(), "{} wrong: {wrong:?}", wrong.len());
}

/// So it does when it comes from before the key frame that the decoder started from (#392).
#[test]
fn a_jump_back_to_before_the_key_frame_shows_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, common::media("frame-numbers.mp4"), 2_950_000);
    let wrong = wrong_after_a_jump_back(&source, (1_500_000, true), &[53], (60, 3_600));
    assert!(wrong.is_empty(), "{} wrong: {wrong:?}", wrong.len());
}

/// It starts anew at once then, at the key frame before its own time. Going on to the first picture of
/// the last jump's, and back from there, it would come to an earlier one still (#392).
#[test]
fn a_jump_back_to_before_the_key_frame_starts_anew() {
    let Some(gpu) = gpu() else { return };
    // Three pictures a second, a key frame every 20 s.
    let source = opened_at(gpu, media("frame-numbers-slow.mp4"), 10_100_000);
    // The fewest of a few tries: on a busy machine the decoder can get far on its way to the first
    // jumps before the last one comes.
    let decoded = (0..5).map(|_| {
        source.seek(10_100_000);
        assert!(source.wait_for(10_100_000, Duration::from_secs(30)));
        // Two, so that no picture is left out and the jump back may decode on.
        source.seek(59_900_000);
        source.seek(59_899_999);
        let before = source.decoded_frames();
        source.seek(20_500_000);
        assert_eq!(due_at(&source, 20_500_000), 20_333_333);
        source.decoded_frames() - before
    });
    // Two pictures from the key frame at 20 s, and those it decodes ahead; 60 more from the one at 0.
    let least = decoded.min().unwrap();
    assert!(least <= 30, "decoded {least}");
}

/// The picture due shows also when the first one from the decoder's key frame is later than that:
/// from the key frame listed at picture 94 of this file the first to come is picture 102, so those
/// between come from further back (#327, #392).
#[test]
fn a_jump_back_to_before_the_first_picture_shows_the_one_due() {
    let Some(gpu) = gpu() else { return };
    let source = opened_at(gpu, media("frame-numbers-refresh.mp4"), 2_950_000);
    let wrong = wrong_after_a_jump_back(&source, (2_050_000, true), &[96, 100], (200, 4_000));
    assert!(wrong.is_empty(), "{} wrong: {wrong:?}", wrong.len());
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

/// A recording that was never finished says no length and has no list of its places. Jumps in it,
/// forwards and back, show what they show in the whole file (#448).
#[test]
fn jumps_in_an_unfinished_recording_show_what_the_whole_file_shows() {
    let Some(gpu) = gpu() else { return };
    let copy = written(unfinished(&media("bursts-gap.mkv")));
    let [whole, cut] = [media("bursts-gap.mkv"), copy.clone()].map(|path| opened_at(gpu, path, 0));
    // Across the key frame at 0.5 s, and past the last picture.
    for time_us in [
        900_000, 200_000, 700_000, 0, 566_700, 433_400, 1_500_000, 100_000,
    ] {
        whole.seek(time_us);
        cut.seek(time_us);
        let (shown, due) = (due_at(&cut, time_us), due_at(&whole, time_us));
        assert_eq!(shown, due, "at {time_us} us");
    }
    drop(cut);
    std::fs::remove_file(copy).ok();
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
