//! A video with damaged packets (#325) shows its pictures around the damage: played on, sought
//! and reversed. A file that broke off shows its last one. A wrong time holds up no picture
//! (#355).
//!
//! The pictures are those of `golden/frame-numbers.mp4`: 180 frames, 60 a second, with a key
//! frame every second (see `tests/reversed.rs`). `frame-numbers-av1.mp4` holds them as AV1,
//! `frame-numbers-slow.mp4` three a second, over a minute, and `frame-numbers-long.mp4` five times
//! in a row. Made with ffmpeg:
//!
//! ```text
//! ffmpeg -i frame-numbers.mp4 -c:v libsvtav1 -crf 20 -preset 6 -svtav1-params keyint=60:scd=0
//!     -bitexact frame-numbers-av1.mp4
//! ffmpeg -itsscale 20 -i frame-numbers.mp4 -c:v copy -bitexact frame-numbers-slow.mp4
//! ffmpeg -stream_loop 4 -i frame-numbers.mp4 -c copy -bitexact frame-numbers-long.mp4
//! ```

mod common;
#[path = "../../clipra-media/tests/common/damage.rs"]
mod damage;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clipra_engine::render::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::source::{Kept, Playback, VideoSource};
use clipra_media::MediaError;
use clipra_model::Speed;
use common::*;
use damage::damaged;
use wrong_time::{LATE_PICTURES, late_inside, late_picture, late_stretch, picture_packets};

const WAIT: Duration = Duration::from_secs(30);

fn frame_numbers() -> PathBuf {
    media("frame-numbers.mp4")
}

fn av1() -> PathBuf {
    workspace().join("tests/media/frame-numbers-av1.mp4")
}

fn slow() -> PathBuf {
    workspace().join("tests/media/frame-numbers-slow.mp4")
}

fn long() -> PathBuf {
    workspace().join("tests/media/frame-numbers-long.mp4")
}

/// `bytes` in a file of this test's own.
fn file(name: &str, bytes: Vec<u8>) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("damaged");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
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

fn backwards() -> Playback {
    Playback::Backwards(Kept::for_frame(160))
}

/// The time of the picture `source` shows at `time_us`.
fn shown(source: &VideoSource, time_us: i64) -> i64 {
    let ready = source.wait_for(time_us, WAIT);
    let error = source.error();
    assert!(ready, "nothing at {time_us} us, {error:?}");
    source.frame_at(time_us).unwrap().pts_us.expect("its time")
}

/// The number of the picture `source` shows at `time_us`, at 60 a second.
fn picture(source: &VideoSource, time_us: i64) -> i64 {
    (shown(source, time_us) * 60 + 500_000) / 1_000_000
}

/// The middle of picture `number`.
fn time_of(number: i64) -> i64 {
    number * 1_000_000 / 60 + 8_000
}

/// Each damaged file: its packet that is overwritten, and the pictures that can show wrong or
/// not at all for it, up to the next key frame.
fn cases() -> [(PathBuf, usize, Range<i64>); 6] {
    [
        // The first packet, a key frame.
        (frame_numbers(), 0, 0..60),
        // A key frame.
        (frame_numbers(), 60, 60..120),
        // A picture between, and those before it that refer to it.
        (frame_numbers(), 90, 85..120),
        // The last key frame.
        (frame_numbers(), 120, 120..180),
        // dav1d leaves out a few pictures after the next key frame too.
        (av1(), 60, 60..140),
        (av1(), 120, 120..180),
    ]
}

#[test]
fn the_picture_due_shows_around_a_damaged_packet() {
    let Some(gpu) = gpu() else { return };
    for (n, (source, packet, broken)) in cases().into_iter().enumerate() {
        let bytes = damaged(&source, packet..packet + 1);
        let path = file(&format!("case-{n}.mp4"), bytes);
        let numbers: Vec<i64> = (0..180)
            .step_by(4)
            .filter(|k| !broken.contains(k))
            .collect();
        let assert_due = |how: &str, source: &VideoSource, number: i64| {
            let got = picture(source, time_of(number));
            assert_eq!(got, number, "case {n}, {how}");
        };

        let played = open(gpu, &path, Playback::Forwards, 0);
        for &number in &numbers {
            assert_due("played on", &played, number);
        }
        for &number in numbers.iter().rev() {
            played.seek(time_of(number));
            assert_due("sought", &played, number);
        }
        // In the damage a jump shows a picture too, broken or held from before.
        for number in broken.clone().step_by(4) {
            played.seek(time_of(number));
            let ready = played.wait_for(time_of(number), WAIT);
            assert!(ready, "case {n}, nothing in the damage at picture {number}");
        }
        let from_there = open(gpu, &path, Playback::Forwards, time_of(broken.start));
        let ready = from_there.wait_for(time_of(broken.start), WAIT);
        assert!(ready, "case {n}, a clip from the damage shows nothing");
        for &number in numbers.iter().filter(|&&k| k >= broken.end) {
            assert_due("a clip from there on", &from_there, number);
        }
        let reversed = open(gpu, &path, backwards(), time_of(179));
        for &number in numbers.iter().rev() {
            assert_due("reversed", &reversed, number);
        }
    }
}

/// The slow file, 60 s long, all damaged from 20 s on.
fn half_damaged(name: &str) -> PathBuf {
    file(name, damaged(&slow(), 60..180))
}

/// The search for a picture stops 10 s before the time asked for, and another jump starts anew.
#[test]
fn a_clip_far_into_the_damage_says_so_and_can_be_sought_back() {
    let Some(gpu) = gpu() else { return };
    let path = half_damaged("half.mp4");
    let source = open(gpu, &path, Playback::Forwards, 55_000_000);
    assert!(!source.wait_for(55_000_000, WAIT));
    assert_eq!(source.error(), Some(MediaError::Damaged.to_string()));

    source.seek(10_100_000);
    assert_eq!(shown(&source, 10_100_000), 10_000_000);
    assert_eq!(source.error(), None);
}

/// Drawn as the preview is, a jump into the damage ends without a picture, as a clip that starts
/// there does: the one from before the jump shows until that is certain, and no longer (#392).
#[test]
fn a_jump_far_into_the_damage_ends_without_the_picture_from_before() {
    let Some(gpu) = gpu() else { return };
    let path = half_damaged("half-jumps.mp4");
    let source = open(gpu, &path, Playback::Forwards, 10_100_000);
    for round in 0..2 {
        assert_eq!(shown(&source, 10_100_000), 10_000_000, "round {round}");
        source.seek(55_000_000);
        let started = Instant::now();
        loop {
            let (frame, is_final) = source.frame_and_final(55_000_000);
            let pts_us = frame.map(|f| f.pts_us);
            if is_final {
                assert_eq!(pts_us, None, "round {round}");
                break;
            }
            assert!(pts_us.is_some(), "round {round}: nothing on the way");
            assert!(started.elapsed() < WAIT, "round {round}");
        }
        source.seek(10_100_000);
    }
}

/// A jump back can come while the search for the picture of the last one gives up. It looks further
/// back than that one did, so it finds the last good picture (#392).
#[test]
fn a_jump_back_as_the_search_gives_up_goes_on_with_it() {
    let Some(gpu) = gpu() else { return };
    let path = half_damaged("half-gives-up.mp4");
    // Without the hardware decoder, which is not to be fed this much damage.
    let source = VideoSource::open(
        path,
        10_100_000,
        gpu.shared.clone(),
        None,
        gpu.importer.clone(),
    )
    .unwrap();
    let mut takes = Duration::ZERO;
    let mut wrong = Vec::new();
    for round in 0..160 {
        source.seek(10_100_000);
        assert_eq!(shown(&source, 10_100_000), 10_000_000);
        // 10 s back from there all is damaged. The second jump leaves nothing out, so the next one
        // back can go on with it.
        source.seek(31_000_000);
        source.seek(30_999_999);
        let started = Instant::now();
        if round % 20 == 0 {
            assert!(!source.wait_for(30_999_999, WAIT));
            takes = started.elapsed();
            continue;
        }
        // From a tenth before the search has ended to right after it.
        let wait = takes.mul_f64(0.9 + 0.007 * f64::from(round % 20));
        while started.elapsed() < wait {
            std::hint::spin_loop();
        }
        source.seek(29_500_000);
        source.wait_for(29_500_000, WAIT);
        let pts_us = source.frame_at(29_500_000).and_then(|f| f.pts_us);
        if pts_us != Some(19_666_667) {
            wrong.push((round, pts_us));
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:?}", wrong.len());
}

/// Reversed, the clip plays towards the good part: it is looked for as far back as it is.
#[test]
fn a_reversed_clip_shows_the_last_good_picture_over_the_damage() {
    let Some(gpu) = gpu() else { return };
    let path = half_damaged("half-reversed.mp4");
    let source = open(gpu, &path, backwards(), 55_000_000);
    assert_eq!(shown(&source, 55_000_000), 19_666_667);
    assert_eq!(shown(&source, 30_000_000), 19_666_667);
    assert_eq!(shown(&source, 10_100_000), 10_000_000);
}

#[test]
fn a_file_without_a_good_picture_ends_with_an_error() {
    let Some(gpu) = gpu() else { return };
    let path = file("all.mp4", damaged(&frame_numbers(), 0..180));
    for playback in [Playback::Forwards, backwards()] {
        for start_us in [0, 2_500_000] {
            let source = open(gpu, &path, playback, start_us);
            assert!(!source.wait_for(start_us, WAIT));
            assert_eq!(
                source.error(),
                Some(MediaError::Damaged.to_string()),
                "{playback:?} from {start_us} us"
            );
        }
    }
}

/// The long file's first 12 s are damaged: a clip that starts there finds no picture back to the
/// file's start. That ends what it was asked for, and not its thread.
#[test]
fn a_clip_without_a_picture_back_to_the_start_can_be_sought_out_of_it() {
    let Some(gpu) = gpu() else { return };
    let path = file("long.mp4", damaged(&long(), 0..720));
    for playback in [Playback::Forwards, backwards()] {
        let source = open(gpu, &path, playback, 1_000_000);
        assert!(!source.wait_for(1_000_000, WAIT));
        assert_eq!(
            source.error(),
            Some(MediaError::Damaged.to_string()),
            "{playback:?}"
        );

        source.seek(time_of(840));
        assert_eq!(picture(&source, time_of(840)), 840, "{playback:?}");
        assert_eq!(source.error(), None, "{playback:?}");
    }
}

/// A download that broke off inside a packet: the file says it is 3 s long, and its pictures end
/// about half way.
#[test]
fn a_clip_of_a_file_that_broke_off_shows_its_last_picture() {
    let Some(gpu) = gpu() else { return };
    let bytes = std::fs::read(frame_numbers()).unwrap()[..6_700].to_vec();
    let path = file("broke-off.mp4", bytes);
    for playback in [Playback::Forwards, backwards()] {
        let source = open(gpu, &path, playback, 2_999_000);
        let last = shown(&source, 2_999_000);
        assert!(
            (1_300_000..=1_500_000).contains(&last),
            "{playback:?}: {last} us"
        );
        for (time_us, number) in [(1_108_000, 66), (508_000, 30)] {
            source.seek(time_us);
            assert_eq!(picture(&source, time_us), number, "{playback:?}");
        }
    }
}

/// Stretches and single pictures with a time after the file's end, in `bursts-gap.mkv`: each of
/// its 30 pictures, 30 a second, still shows when it does in the unchanged file (within 1 ms),
/// however the copy is read.
#[test]
fn a_picture_with_a_wrong_time_shows_when_it_is_due() {
    let Some(gpu) = gpu() else { return };
    let gap = workspace().join("tests/media/bursts-gap.mkv");
    let middle = |n: usize| n as i64 * 1_000_000 / 30 + 16_000;
    let unchanged = open(gpu, &gap, Playback::Forwards, 0);
    let due: Vec<i64> = (0..30).map(|n| shown(&unchanged, middle(n))).collect();
    let stretches = [1, 2].map(|c| (format!("cluster-{c}"), late_stretch(&gap, c)));
    let pictures =
        LATE_PICTURES.map(|(n, block)| (format!("picture-{n}"), late_picture(&gap, block)));
    for (name, bytes) in stretches.into_iter().chain(pictures) {
        let path = file(&format!("late-{name}.mkv"), bytes);
        let assert_due = |how: &str, source: &VideoSource, n: usize| {
            let got = shown(source, middle(n));
            assert!(
                got.abs_diff(due[n]) <= 1_000,
                "{name}, {how}: picture {n} shows the one at {got} us"
            );
        };

        let played = open(gpu, &path, Playback::Forwards, 0);
        for n in 0..30 {
            assert_due("played on", &played, n);
        }
        for n in (0..30).rev() {
            played.seek(middle(n));
            assert_due("sought", &played, n);
        }
        // A clip that starts at the picture, as a trim would.
        for (n, &due) in due.iter().enumerate() {
            let from_there = open(gpu, &path, Playback::Forwards, due + 1_000);
            let got = shown(&from_there, due + 1_000);
            assert!(
                got.abs_diff(due) <= 1_000,
                "{name}, a clip from there: picture {n} shows the one at {got} us"
            );
        }
        let reversed = open(gpu, &path, backwards(), middle(29));
        for n in (0..30).rev() {
            assert_due("reversed", &reversed, n);
        }
    }
}

/// A key picture with a time after the file's end: reversed play goes back for the pictures due at
/// once, and doesn't decode the file to its end first.
#[test]
fn a_reversed_clip_goes_back_from_a_late_key_picture_at_once() {
    let Some(gpu) = gpu() else { return };
    let gap = workspace().join("tests/media/bursts-gap.mkv");
    // Picture 15, the second of the file's two key frames.
    let path = file("late-key.mkv", late_picture(&gap, LATE_PICTURES[2].1));
    let at = 17 * 1_000_000 / 30 + 16_000;
    let source = open(gpu, &path, backwards(), at);
    assert_eq!(shown(&source, at), 567_000);
    // Pictures 0 to 17, the one after them, and the first again, where the file is played to its
    // start. From the key frame to the file's end there are 15.
    let decoded = source.decoded_frames();
    assert!(decoded <= 20, "{decoded} pictures decoded");
}

/// The block of the first picture of `bursts-gap.mkv`, which is not one of [`LATE_PICTURES`]:
/// with its time wrong it shows 33 ms in, played forwards too.
const FIRST_PICTURE: [u8; 4] = [0x81, 0x00, 0x00, 0x80];

/// The file's first key picture with a time after the file's end: there is no earlier one to go
/// back to, so reversed play leaves no picture out for leading it (#377).
#[test]
fn a_reversed_clip_shows_a_picture_after_a_late_first_picture() {
    let Some(gpu) = gpu() else { return };
    let gap = workspace().join("tests/media/bursts-gap.mkv");
    let path = file("late-first.mkv", late_picture(&gap, FIRST_PICTURE));
    let at = 316_000;
    let source = open(gpu, &path, backwards(), at);
    assert_eq!(shown(&source, at), 300_000);
    // Pictures 0 to 9, the one after them, and the first again, where the file is played to its
    // start. The file has 30.
    let decoded = source.decoded_frames();
    assert!(decoded <= 15, "{decoded} pictures decoded");
}

/// Played into them from the next key picture, picture 15: back to front from picture 19, what is
/// drawn is what the unchanged file shows forwards. By the picture, as the first one says 33 ms.
#[test]
fn a_reversed_clip_plays_into_the_pictures_after_a_late_first_picture() {
    let Some(gpu) = gpu() else { return };
    let gap = workspace().join("tests/media/bursts-gap.mkv");
    let path = file("late-first-played.mkv", late_picture(&gap, FIRST_PICTURE));
    let middle = |n: i64| n * 1_000_000 / 30 + 16_000;
    // Pictures 0 to 19, 30 a second, at their own size.
    let first_twenty = |path: &Path, reverse: bool| {
        let span_us = 20 * 1_000_000 / 30;
        let source = RenderSource::Video {
            path: path.to_path_buf(),
            in_point_us: 0,
            duration_us: 3_000_000,
            has_audio: false,
        };
        let clip = RenderClip {
            speed: Speed {
                reverse,
                ..Speed::default()
            },
            source_span_us: span_us,
            ..RenderClip::new("gap", 0, span_us, source)
        };
        timeline(320, 240, span_us, vec![RenderLayer::new(vec![clip])])
    };

    let (forwards, reversed) = (first_twenty(&gap, false), first_twenty(&path, true));
    let (mut ahead, mut back) = (Offscreen::new(gpu), Offscreen::new(gpu));
    let due: Vec<Image> = (0..20)
        .map(|n| ahead.render(&forwards, middle(n)))
        .collect();
    for (k, due) in due.iter().rev().enumerate() {
        let drawn = back.render(&reversed, middle(k as i64));
        // Two pictures of this file next to each other differ in more than 0.1% of it.
        assert_similar(
            &format!("late first, picture {}", 19 - k),
            due,
            &drawn,
            3,
            0.999,
        );
    }
}

/// A timeline of one clip, `path`'s 3 s, at 60 pictures a second.
fn clip_of(path: &Path, reverse: bool) -> RenderTimeline {
    const LONG_US: i64 = 3_000_000;
    let source = RenderSource::Video {
        path: path.to_path_buf(),
        in_point_us: 0,
        duration_us: LONG_US,
        has_audio: false,
    };
    let clip = RenderClip {
        speed: Speed {
            reverse,
            ..Speed::default()
        },
        source_span_us: LONG_US,
        ..RenderClip::new("numbers", 0, LONG_US, source)
    };
    let mut timeline = timeline(160, 96, LONG_US, vec![RenderLayer::new(vec![clip])]);
    timeline.frame_rate = 60;
    timeline
}

/// Clusters that are late inside the file's length (#376): every picture is the one due, by the
/// number in it. A wrong one would have the right time.
#[test]
fn the_picture_due_shows_around_a_stretch_late_inside_the_file() {
    let Some(gpu) = gpu() else { return };
    let cases: [(&str, &[(u16, u16)]); 3] = [
        // From 1 to 2 s, a key frame and all that need it, and the second half of that.
        ("frame-numbers.mkv", &[(1_000, 32_768), (1_500, 32_768)]),
        ("frame-numbers.mkv", &[(1_500, 4_096)]),
        // From between two B-frames to between two others.
        ("frame-numbers-between.mkv", &[(400, 32_768)]),
    ];
    for (n, (numbers, late)) in cases.into_iter().enumerate() {
        let numbers = workspace().join("tests/media").join(numbers);
        let path = file(
            &format!("late-numbers-{n}.mkv"),
            late_inside(&numbers, late),
        );
        let (forwards, reversed) = (clip_of(&path, false), clip_of(&path, true));
        let assert_due = |how: &str, drawn: Image, due: i64| {
            assert_eq!(number(&drawn, 20), due, "case {n}, {how}");
        };

        let mut played = Offscreen::new(gpu);
        for k in 0..180 {
            assert_due("played on", played.render(&forwards, time_of(k)), k);
        }
        // Each further back is a jump.
        for k in (0..180).rev().step_by(7) {
            assert_due("sought", played.render(&forwards, time_of(k)), k);
        }
        for k in (0..180).step_by(7) {
            assert_due("from there", render_once(gpu, &forwards, time_of(k)), k);
        }
        let mut played = Offscreen::new(gpu);
        for k in 0..180 {
            let drawn = played.render(&reversed, time_of(k));
            assert_due("reversed", drawn, 179 - k);
        }
        for k in (0..180).step_by(7) {
            let drawn = render_once(gpu, &reversed, time_of(k));
            assert_due("reversed from there", drawn, 179 - k);
        }
    }
}

/// A wrong time inside the file's length is believed: its picture is not seen in its place, and
/// those after it don't wait for it. Nor for two in a row: a source holds four pictures.
#[test]
fn a_picture_late_inside_the_file_holds_up_no_other() {
    let Some(gpu) = gpu() else { return };
    let good = std::fs::read(workspace().join("tests/media/frame-numbers.mts")).unwrap();
    // The 41st packet, and the two after it, whose pictures show one after the other.
    for late in [40..41, 41..43] {
        let mut bytes = good.clone();
        for &at in &picture_packets(&good)[late.clone()] {
            // 0.728 s late.
            bytes[at + 11] |= 0x04;
        }
        let path = file(&format!("late-inside-{}.mts", late.start), bytes);
        let source = open(gpu, &path, Playback::Forwards, 0);
        // The picture starts 21 ms after the file's sound. `wait_for` is content with the late
        // picture at the end of the queue, so ask as the preview does, for up to a second.
        let unseen: Vec<i64> = (0..180)
            .filter(|&n| {
                let due = 21_333 + n * 1_000_000 / 60;
                let since = Instant::now();
                loop {
                    let got = source.frame_at(due + 8_000).and_then(|f| f.pts_us);
                    if got.is_some_and(|got| got.abs_diff(due) <= 1_000) {
                        return false;
                    }
                    if since.elapsed() > Duration::from_secs(1) {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
            .collect();
        assert_eq!(
            unseen.len(),
            late.len(),
            "packets {late:?} late, pictures not seen in their place: {unseen:?}"
        );
    }
}
