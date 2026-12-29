//! Damaged packets of a picture are passed over (#325): the decoder goes on with those after
//! them, and says that a stream is damaged only where it never puts out a picture of it. A picture
//! with a wrong time shows where it belongs (#355).
//!
//! The pictures are those of `golden/frame-numbers.mp4`: 180 frames, 60 a second, with a key
//! frame every second. `frame-numbers-av1.mp4` holds them as AV1, with hidden frames, as its
//! encoders write it. Made with ffmpeg:
//!
//! ```text
//! ffmpeg -i frame-numbers.mp4 -c:v libsvtav1 -crf 20 -preset 6 -svtav1-params keyint=60:scd=0
//!     -bitexact frame-numbers-av1.mp4
//! ```

#[path = "common/damage.rs"]
mod damage;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "common/wrong_time.rs"]
mod wrong_time;

use std::path::{Path, PathBuf};

use clipra_media::{Demuxer, MediaError, Packet, StreamKind, VideoDecoder};
use damage::damaged;
use wrong_time::{
    CLUSTER_MS, LATE_PICTURES, late_inside, late_picture, late_stretch, picture_packets,
    said_length, slower,
};

fn repository(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn good() -> PathBuf {
    repository("tests/golden/frame-numbers.mp4")
}

/// A copy of [`good`] with every packet damaged.
fn broken(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, damaged(&good(), 0..180)).unwrap();
    path
}

/// A decoder of the picture of `path`, and its packets.
fn open(path: &Path) -> (VideoDecoder, Vec<Packet>) {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.read().unwrap() {
        if packet.stream_index() == stream {
            packets.push(packet);
        }
    }
    (decoder, packets)
}

/// Sends `packet` and takes out the pictures there are, adding them to `pictures`.
fn decode(
    decoder: &mut VideoDecoder,
    packet: Option<&Packet>,
    pictures: &mut usize,
) -> Result<(), MediaError> {
    decoder.send(packet)?;
    while decoder.receive()?.is_some() {
        *pictures += 1;
    }
    Ok(())
}

/// The pictures left once the last packet is sent.
fn drain(decoder: &mut VideoDecoder) -> usize {
    decoder.send(None).unwrap();
    let mut pictures = 0;
    loop {
        match decoder.receive() {
            Ok(Some(_)) => pictures += 1,
            Ok(None) => {}
            Err(MediaError::Eof) => return pictures,
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn a_stream_that_is_all_damage_is_given_up_until_a_flush() {
    let (mut decoder, broken) = open(&broken("given-up.mp4"));
    let (mut sent, mut pictures) = (0, 0);
    let error = broken.iter().cycle().take(2000).find_map(|packet| {
        sent += 1;
        decode(&mut decoder, Some(packet), &mut pictures).err()
    });
    assert!(matches!(error, Some(MediaError::Damaged)), "{error:?}");
    assert!((600..=800).contains(&sent), "given up after {sent}");
    assert_eq!(pictures, 0);

    decoder.flush();
    for packet in &open(&good()).1 {
        decode(&mut decoder, Some(packet), &mut pictures).unwrap();
    }
    assert_eq!(pictures + drain(&mut decoder), 180);
}

#[test]
fn a_stream_that_gave_a_picture_is_never_given_up() {
    let broken = open(&broken("long-damage.mp4")).1;
    let (mut decoder, good) = open(&good());
    let (first, rest) = good.split_at(60);
    let mut pictures = 0;
    for packet in first
        .iter()
        .chain(broken.iter().cycle().take(2000))
        .chain(rest)
    {
        decode(&mut decoder, Some(packet), &mut pictures).unwrap();
    }
    assert_eq!(pictures + drain(&mut decoder), 180);
}

/// A full decoder takes no packet: it waits, and is not lost.
#[test]
fn every_picture_comes_out_when_one_is_taken_after_each_packet() {
    let (mut decoder, packets) = open(&repository("tests/media/frame-numbers-av1.mp4"));
    let mut pictures = 0;
    for packet in &packets {
        decoder.send(Some(packet)).unwrap();
        pictures += usize::from(decoder.receive().unwrap().is_some());
    }
    assert_eq!(pictures + drain(&mut decoder), 180);
}

/// `bytes` in a file of this test's own.
fn copy(name: &str, bytes: Vec<u8>) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// When each picture of `path` shows, in microseconds, in the order the decoder puts them out.
fn times_us(path: &Path) -> Vec<i64> {
    let (mut decoder, packets) = open(path);
    let mut times = Vec::new();
    for packet in packets.iter().map(Some).chain([None]) {
        decoder.send(packet).unwrap();
        loop {
            match decoder.receive() {
                Ok(Some(frame)) => times.push(frame.pts_us().expect("its time")),
                Ok(None) | Err(MediaError::Eof) => break,
                Err(e) => panic!("{e}"),
            }
        }
    }
    times
}

/// Asserts that every picture of `path` is within 1 ms of where `whole` has it.
fn assert_in_place(path: &Path, whole: &[i64]) {
    let times = times_us(path);
    let path = path.display();
    assert_eq!(times.len(), whole.len(), "{path}: {times:?}");
    let out: Vec<_> = (whole.iter().zip(&times).enumerate())
        .filter(|(_, (due, got))| due.abs_diff(**got) > 1_000)
        .collect();
    assert!(out.is_empty(), "{path}: (picture, (due, got)) {out:?}");
}

/// A cluster of Matroska with a wrong time is late as a whole.
#[test]
fn a_stretch_of_pictures_with_a_wrong_time_is_in_place() {
    let gap = repository("tests/media/bursts-gap.mkv");
    let whole = times_us(&gap);
    for cluster in [1, 2] {
        let bytes = late_stretch(&gap, cluster);
        assert_in_place(&copy(&format!("late-cluster-{cluster}.mkv"), bytes), &whole);
    }
}

/// Such a cluster is late inside the file's length too (#376): by more than it is long or by less,
/// over 2 s of the file, and twice in it, the second time by more.
#[test]
fn a_stretch_of_pictures_late_inside_the_file_is_in_place() {
    let gap = repository("tests/media/bursts-gap.mkv");
    let bytes = late_inside(&gap, &[(CLUSTER_MS[1], 32_768)]);
    assert_in_place(&copy("late-inside-gap.mkv", bytes), &times_us(&gap));

    let numbers = repository("tests/media/frame-numbers.mkv");
    let whole = times_us(&numbers);
    assert_eq!(whole.len(), 180);
    let cases: [&[(u16, u16)]; 5] = [
        &[(1_000, 32_768)],
        &[(500, 256)],
        &[(1_000, 512), (1_500, 512)],
        &[(500, 4_096), (1_000, 4_096), (1_500, 4_096), (2_000, 4_096)],
        &[(500, 2_048), (1_500, 32_768)],
    ];
    for (n, late) in cases.into_iter().enumerate() {
        let path = copy(&format!("late-inside-{n}.mkv"), late_inside(&numbers, late));
        assert_in_place(&path, &whole);
    }
}

/// A program ends a cluster where it is full, also between two B-frames. A picture that shows after
/// them is then in the cluster before, so the times jump ahead by less than the stretch is late and
/// go back by more (#376). In a file ten times slower those are up to 0.7 s.
#[test]
fn a_stretch_that_begins_or_ends_between_b_frames_is_in_place() {
    let between = repository("tests/media/frame-numbers-between.mkv");
    assert_in_place(&between, &times_us(&good()));
    let whole = times_us(&between);
    let late = |start_ms, late_ms| late_inside(&between, &[(start_ms, late_ms)]);
    // The first begins and ends between two, the second only begins there.
    for start_ms in [400, 1_050] {
        for late_ms in [512, 4_096, 32_768] {
            let name = format!("late-between-{start_ms}-{late_ms}.mkv");
            assert_in_place(&copy(&name, late(start_ms, late_ms)), &whole);
        }

        let slow = slower(late(start_ms, 512), 10);
        let times = times_us(&copy(&format!("late-between-slow-{start_ms}.mkv"), slow));
        assert_eq!(times.len(), whole.len());
        for (n, (time, whole)) in times.iter().zip(&whole).enumerate() {
            // The first late one follows the one before it, which shows for 16 ms.
            let early_us = whole * 10 - time;
            assert!(
                (-10_000..170_000).contains(&early_us),
                "slow, {start_ms} ms: picture {n} is {early_us} us early"
            );
        }
    }
}

/// One picture every 8 s, with B-frames: where the times at which they show go back, those at
/// which they are decoded don't, and every pause is one (#376).
#[test]
fn slides_keep_their_times() {
    let times = times_us(&repository("tests/media/slides.mkv"));
    let every_8_s: Vec<i64> = (0..77).map(|n| n * 8_000_000).collect();
    assert_eq!(times, every_8_s);
}

/// After a late stretch FFmpeg takes the times at which pictures show for those at which they are
/// decoded, in Matroska: they go back in good parts too then, by a third of a second at 6 pictures a
/// second. All but those of the stretch keep their times (#376).
#[test]
fn slow_pictures_after_a_late_stretch_keep_their_times() {
    let numbers = repository("tests/media/frame-numbers.mkv");
    let slow = |late: &[(u16, u16)]| slower(late_inside(&numbers, late), 10);
    let whole = times_us(&copy("slow.mkv", slow(&[])));
    assert_eq!((whole.len(), whole[179]), (180, 29_830_000));
    // From 5 to 10 s, 20 s late.
    let times = times_us(&copy("slow-late.mkv", slow(&[(500, 2_000)])));
    assert_eq!(times[..30], whole[..30]);
    assert_eq!(times[60..], whole[60..]);
    // Their distances are right. The first follows the one before it, which shows for 16 ms.
    for (n, (time, whole)) in times.iter().zip(&whole).enumerate().skip(30).take(30) {
        let early_us = whole - time;
        assert!(
            (0..170_000).contains(&early_us),
            "picture {n}: {early_us} us early"
        );
    }
}

#[test]
fn a_picture_with_a_wrong_time_is_in_place() {
    let gap = repository("tests/media/bursts-gap.mkv");
    let whole = times_us(&gap);
    for (picture, block) in LATE_PICTURES {
        let bytes = late_picture(&gap, block);
        assert_in_place(&copy(&format!("late-picture-{picture}.mkv"), bytes), &whole);
    }

    let mts = repository("tests/media/frame-numbers.mts");
    let whole = times_us(&mts);
    let good = std::fs::read(&mts).unwrap();
    let packets = picture_packets(&good);
    assert_eq!(packets.len(), 180);
    // Hours late: every 13th packet, from the second on.
    let mut late = good.clone();
    for &at in packets.iter().skip(1).step_by(13) {
        late[at + 9] |= 0x0e;
    }
    assert_in_place(&copy("late-packets.mts", late), &whole);
    // One packet 0.364 s early, which FFmpeg's own guess puts right.
    let mut early = good;
    let at = *packets[30..]
        .iter()
        .find(|&&at| early[at + 11] & 0x02 != 0)
        .unwrap();
    early[at + 11] &= !0x02;
    assert_in_place(&copy("early-packet.mts", early), &whole);
}

/// A length that is too short, or none, moves no picture of a file whose times are right.
#[test]
fn a_file_that_says_another_length_keeps_its_times() {
    let gap = repository("tests/media/bursts-gap.mkv");
    let whole = times_us(&gap);
    for ms in [0, 100, 600] {
        let bytes = said_length(&gap, f64::from(ms));
        let path = copy(&format!("length-{ms}.mkv"), bytes);
        assert_eq!(times_us(&path), whole, "a length of {ms} ms");
    }
}
