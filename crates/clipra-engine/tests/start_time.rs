//! Clips of files whose own times don't start at 0 (#306): a transport stream's start 1.4 s in, or
//! below 0 when its clock begins again on the way, and a Matroska file's at 100 s. Each shows its
//! first frame at 0 and its last at the end, played on, sought and reversed.
//!
//! The pictures are those of `golden/frame-numbers.mp4`, which write their number: 180 frames, 60
//! a second, with a key frame every second (see `tests/reversed.rs`).
//!
//! The same pictures in files where the key frame a seek finds can show after the time asked for
//! (#323, #327): an AVI that ends with a key frame, one cut out 0.5 s in, and an MP4 with few
//! whole key frames, whole and ended before the decoder has recovered from its last one. Two
//! pictures of that MP4 from a recovery point on give a decoder nothing. The same kind of MP4
//! with 30 pictures a second takes going back more than once. Made with ffmpeg:
//!
//! ```text
//! ffmpeg -r 60 -i frame-numbers.mp4 -c:v copy -bitexact -frames:v 121 frame-numbers.avi
//! ffmpeg -r 60 -i frame-numbers.mp4 -ss 0.5 -c:v copy -copyinkf -bitexact frame-numbers-cut.avi
//! ffmpeg -i frame-numbers.mp4 -c:v libx264 -crf 12
//!     -x264-params "keyint=30:intra-refresh=1:bframes=0" -pix_fmt yuv420p -bitexact
//!     frame-numbers-refresh.mp4
//! ffmpeg -i frame-numbers.mp4 -c:v libx264 -crf 12
//!     -x264-params "keyint=30:intra-refresh=1:bframes=0" -pix_fmt yuv420p -bitexact
//!     -frames:v 161 frame-numbers-refresh-end.mp4
//! ffmpeg -ss 1.04 -i frame-numbers-refresh.mp4 -c copy -bitexact -frames:v 2
//!     frame-numbers-refresh-none.mp4
//! ffmpeg -r 30 -i frame-numbers.mp4 -c:v libx264 -crf 12
//!     -x264-params "keyint=30:intra-refresh=1:bframes=0" -pix_fmt yuv420p -bitexact
//!     frame-numbers-refresh-30fps.mp4
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clipra_engine::cache::{MediaCache, still, waveform};
use clipra_engine::import::inspect;
use clipra_engine::source::{Kept, Playback, VideoSource};
use common::*;

/// Each file, and when its first picture shows: its sound starts before it, or after.
const FILES: [(&str, i64); 2] = [("frame-numbers.mts", 21_333), ("frame-numbers-wrap.mts", 0)];

const TIMES: [i64; 6] = [0, 250_000, 1_000_000, 1_500_000, 2_500_000, 2_990_000];

fn file(name: &str) -> PathBuf {
    workspace().join("tests/media").join(name)
}

/// The number of the picture due at `time_us`, in a file whose first one shows at `first_us`: the
/// last one at or before the time.
fn due(time_us: i64, first_us: i64) -> i64 {
    // Two clocks round to a microsecond each.
    ((time_us - first_us + 2) * 60).div_euclid(1_000_000).max(0)
}

#[test]
fn a_still_is_the_picture_at_its_time() {
    for (name, first_us) in FILES {
        for time_us in TIMES {
            let picture = still(&file(name), time_us, 160).unwrap();
            let image = Image {
                width: picture.width,
                height: picture.height,
                data: picture.pixels,
            };
            // A still takes the first picture from its time on.
            let (got, due) = (number(&image, 20), due(time_us, first_us));
            assert!(
                (due..=due + 1).contains(&got),
                "{name} at {time_us} us: picture {got}, not {due}"
            );
        }
    }
}

fn open(gpu: &Gpu, path: &Path, playback: Playback, start_us: i64) -> VideoSource {
    VideoSource::open_as(
        path.to_path_buf(),
        playback,
        start_us,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap()
}

#[test]
fn a_clip_shows_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let backwards = Playback::Backwards(Kept::for_frame(160));
    for (name, first_us) in FILES {
        let assert_due = |how: &str, source: &VideoSource, time_us: i64| {
            let ready = source.wait_for(time_us, Duration::from_secs(30));
            assert!(ready, "{name} {how}: nothing at {time_us} us");
            let shown_us = source.frame_at(time_us).unwrap().pts_us.unwrap();
            let got = ((shown_us - first_us) * 60 + 500_000).div_euclid(1_000_000);
            assert_eq!(
                got,
                due(time_us, first_us),
                "{name} {how}: the picture at {time_us} us"
            );
        };
        let played = open(gpu, &file(name), Playback::Forwards, 0);
        for time_us in TIMES {
            assert_due("played on", &played, time_us);
        }
        for time_us in TIMES.into_iter().rev() {
            played.seek(time_us);
            assert_due("sought", &played, time_us);
        }
        let reversed = open(gpu, &file(name), backwards, TIMES[5]);
        for time_us in TIMES.into_iter().rev() {
            assert_due("reversed", &reversed, time_us);
        }
    }
}

/// A file is imported as long as it plays, also when its container says when it ends.
#[test]
fn a_late_file_is_imported_at_its_length() {
    for name in [
        "late-100s.mkv",
        "bursts-from-5s.ogg",
        "bursts-from-100s.wma",
    ] {
        let length_us = inspect(&file(name)).unwrap().duration_us;
        assert!(
            (1_950_000..=3_050_000).contains(&length_us),
            "{name}: {length_us} us"
        );
    }
}

/// The waveform starts with the file, not with 1.4 s of silence: a burst every half second.
#[test]
fn the_waveform_starts_with_the_sound() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("start_time");
    let cache = MediaCache::new(&root);
    cache.clear().unwrap();
    let peaks = waveform(&cache, "mts", &file("frame-numbers.mts"));
    let peaks = peaks.unwrap().expect("a sound").0;
    assert!((145..=155).contains(&peaks.len()), "{}", peaks.len());
    // The encoder's 21 ms before the first burst are in the file.
    let first = peaks.iter().position(|&peak| peak > 60);
    assert_eq!(first, Some(1), "{:?}", &peaks[..10]);
    cache.clear().unwrap();
}

/// Files in which the key frame a seek finds shows after the time asked for: an AVI with B-frames
/// lists it by when it is decoded, and a decoder holds back what it has not recovered yet in a file
/// without whole key frames (#323, #327). Each with when its first and last pictures show.
const LATE: [(&str, i64, i64); 3] = [
    ("frame-numbers.avi", 33_333, 2_000_000),
    ("frame-numbers-cut.avi", 500_000, 2_483_333),
    ("frame-numbers-refresh.mp4", 0, 2_983_333),
];

/// Played to its end, sought back from there, and reversed: the same picture at each time.
#[test]
fn a_clip_shows_the_picture_due_whose_key_frame_comes_late() {
    let Some(gpu) = gpu() else { return };
    let backwards = Playback::Backwards(Kept::for_frame(160));
    for (name, first_us, last_us) in LATE {
        let assert_due = |how: &str, source: &VideoSource, time_us: i64| {
            let ready = source.wait_for(time_us, Duration::from_secs(30));
            let error = source.error();
            assert!(ready, "{name} {how}: nothing at {time_us} us, {error:?}");
            let shown_us = source.frame_at(time_us).unwrap().pts_us;
            let got = ((shown_us.expect("its time") - first_us) * 60 + 500_000) / 1_000_000;
            assert_eq!(
                got,
                due(time_us, first_us),
                "{name} {how}: the picture at {time_us} us"
            );
        };
        // Each in the middle of a picture, the last one first.
        let times: Vec<i64> = (0..)
            .map(|k| last_us + 8_000 - k * 100_000)
            .take_while(|&t| t > 0)
            .collect();
        let played = open(gpu, &file(name), Playback::Forwards, 0);
        for &time_us in times.iter().rev() {
            assert_due("played on", &played, time_us);
        }
        for &time_us in &times {
            played.seek(time_us);
            assert_due("sought", &played, time_us);
        }
        let reversed = open(gpu, &file(name), backwards, times[0]);
        for &time_us in &times {
            assert_due("reversed", &reversed, time_us);
        }
        // At its start it is done: the file is not read again and again for what comes before.
        std::thread::sleep(Duration::from_millis(200));
        let decoded = reversed.decoded_frames();
        assert!(decoded <= 200, "{name}: decoded {decoded}");
    }
}

/// A file can end before the decoder has recovered from its last key frame: decoding from there
/// gives no picture, and reversed play starts further back (#327). The last of its 161 pictures
/// are the ones that key frame should have given.
#[test]
fn a_reversed_clip_shows_the_picture_due_where_the_last_key_frame_gives_none() {
    let Some(gpu) = gpu() else { return };
    let backwards = Playback::Backwards(Kept::for_frame(160));
    // Each in the middle of a picture, the last one first.
    let times: Vec<i64> = (0..27).map(|k| 2_674_666 - k * 100_000).collect();
    let reversed = open(
        gpu,
        &file("frame-numbers-refresh-end.mp4"),
        backwards,
        times[0],
    );
    for time_us in times {
        let ready = reversed.wait_for(time_us, Duration::from_secs(30));
        assert!(ready, "nothing at {time_us} us, {:?}", reversed.error());
        let shown_us = reversed.frame_at(time_us).unwrap().pts_us.unwrap();
        let got = (shown_us * 60 + 500_000) / 1_000_000;
        assert_eq!(got, due(time_us, 0), "the picture at {time_us} us");
    }
}

/// Read forwards, such a file takes going back too: sought, and opened at each place (#345).
#[test]
fn a_clip_shows_the_picture_due_where_the_last_key_frame_gives_none() {
    let Some(gpu) = gpu() else { return };
    let file = file("frame-numbers-refresh-end.mp4");
    let assert_due = |how: &str, source: &VideoSource, time_us: i64| {
        let ready = source.wait_for(time_us, Duration::from_secs(30));
        assert!(
            ready,
            "{how}: nothing at {time_us} us, {:?}",
            source.error()
        );
        let shown_us = source.frame_at(time_us).unwrap().pts_us.unwrap();
        let got = (shown_us * 60 + 500_000) / 1_000_000;
        assert_eq!(got, due(time_us, 0), "{how}: the picture at {time_us} us");
    };
    // Each in the middle of a picture, the last one first.
    let times: Vec<i64> = (0..27).map(|k| 2_674_666 - k * 100_000).collect();
    let sought = open(gpu, &file, Playback::Forwards, 0);
    for &time_us in &times {
        sought.seek(time_us);
        assert_due("sought", &sought, time_us);
    }
    for &time_us in &times {
        let opened = open(gpu, &file, Playback::Forwards, time_us);
        assert_due("opened", &opened, time_us);
    }
}

/// Going back once may not be far enough: a jump and reversed play go on until a picture comes
/// (#325).
#[test]
fn a_clip_goes_back_as_far_as_it_takes() {
    let Some(gpu) = gpu() else { return };
    let file = file("frame-numbers-refresh-30fps.mp4");
    let assert_due = |how: &str, source: &VideoSource, time_us: i64| {
        let ready = source.wait_for(time_us, Duration::from_secs(30));
        assert!(
            ready,
            "{how}: nothing at {time_us} us, {:?}",
            source.error()
        );
        let shown_us = source.frame_at(time_us).unwrap().pts_us.unwrap();
        let got = (shown_us * 30 + 500_000) / 1_000_000;
        assert_eq!(
            got,
            time_us * 30 / 1_000_000,
            "{how}: the picture at {time_us} us"
        );
    };
    let times: Vec<i64> = (0..60).map(|k| 5_983_000 - k * 100_000).collect();
    let sought = open(gpu, &file, Playback::Forwards, times[0]);
    for &time_us in &times {
        sought.seek(time_us);
        assert_due("sought", &sought, time_us);
    }
    let backwards = Playback::Backwards(Kept::for_frame(160));
    let reversed = open(gpu, &file, backwards, times[0]);
    for &time_us in &times {
        assert_due("reversed", &reversed, time_us);
    }
}

/// Where no picture comes even from the file's start, reversed play ends: it does not search the
/// file again and again (#327).
#[test]
fn a_reversed_clip_of_a_file_that_gives_no_picture_ends() {
    let Some(gpu) = gpu() else { return };
    let reversed = open(
        gpu,
        &file("frame-numbers-refresh-none.mp4"),
        Playback::Backwards(Kept::for_frame(160)),
        30_000,
    );
    let began = Instant::now();
    assert!(!reversed.wait_for(30_000, Duration::from_secs(30)));
    let waited = began.elapsed();
    assert!(
        waited < Duration::from_secs(20),
        "still searching: {waited:?}"
    );
    assert_eq!(reversed.error(), None);
}
