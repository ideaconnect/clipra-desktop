//! Clips of files whose own times don't start at 0 (#306): a transport stream's start 1.4 s in, or
//! below 0 when its clock begins again on the way, and a Matroska file's at 100 s. Each shows its
//! first frame at 0 and its last at the end, played on, sought and reversed.
//!
//! The pictures are those of `golden/frame-numbers.mp4`, which write their number: 180 frames, 60
//! a second, with a key frame every second (see `tests/reversed.rs`).

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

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
