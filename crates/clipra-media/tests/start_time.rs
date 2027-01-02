//! Every file's times start at 0, whatever its container counts from (#306), and a seek takes
//! those times and lands on a key frame.
//!
//! `frame-numbers.mts` counts from 1.4 s, as every transport stream FFmpeg writes, and its sound
//! starts 21 ms before its picture. `frame-numbers-wrap.mts` starts 1.3 s before the clock of
//! transport streams begins again at 0, which FFmpeg gives as a start below 0, and its picture
//! starts first. Both hold the picture of `golden/frame-numbers.mp4`: 180 frames, 60 a second,
//! with a key frame every second and B-frames. `late-100s.mkv` and `bursts-from-100s.wma` start at
//! 100 s, and `small-mpeg2.vob` is a program stream. Made with ffmpeg, from
//! `golden/frame-numbers.mp4`, `media/bursts.wma` and `media/small-h264.mp4`:
//!
//! ```text
//! ffmpeg -i frame-numbers.mp4 -f lavfi -i "aevalsrc=if(lt(mod(t\,0.5)\,0.03)\,
//!     0.5*sin(2*PI*1000*t)\,0):s=48000:d=3" -map 0:v -map 1:a -c:v copy -c:a aac -b:a 64k
//!     -f mpegts frame-numbers.mts
//! ffmpeg -i frame-numbers.mp4 -itsoffset 0.7 -f lavfi -i "aevalsrc=if(lt(mod(t\,0.5)\,0.03)\,
//!     0.5*sin(2*PI*1000*t)\,0):s=48000:d=2.3" -map 0:v -map 1:a -c:v copy -c:a aac -b:a 64k
//!     -output_ts_offset 95441 -f mpegts frame-numbers-wrap.mts
//! ffmpeg -i frame-numbers.mp4 -c:v copy -output_ts_offset 100 -t 3 -bitexact late-100s.mkv
//! ffmpeg -i bursts.wma -c copy -output_ts_offset 100 -bitexact bursts-from-100s.wma
//! ffmpeg -i small-h264.mp4 -vf scale=160:120 -c:v mpeg2video -g 15 -sc_threshold 1000000000 -bf 2
//!     -q:v 2 -bitexact -f vob small-mpeg2.vob
//! ```
//!
//! An AVI says only when its packets are decoded (#323). `frame-numbers.avi` is the first 121
//! pictures, so it ends with a key frame, 2 s in. `frame-numbers-cut.avi` is cut out 0.5 s in: its
//! first key frame shows later than its first pictures, which need one before them.
//! `frame-numbers-refresh.mp4` has few whole key frames (#327), `frame-numbers-refresh-end.mp4`
//! ends two pictures after its last listed one, `frame-numbers-refresh-none.mp4` is two pictures
//! of the first from a recovery point on, which give a decoder nothing, and
//! `frame-numbers-refresh-30fps.mp4` is the first with 30 pictures a second; all four are for the
//! engine's tests.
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

use std::path::PathBuf;

use clipra_media::{AudioDecoder, Demuxer, MediaError, StreamKind, VideoDecoder};

/// Each file, and when its picture and its sound start.
const FILES: [(&str, i64, i64); 2] = [
    ("frame-numbers.mts", 21_333, 0),
    ("frame-numbers-wrap.mts", 0, 678_667),
];

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

fn open(name: &str) -> Demuxer {
    Demuxer::open(&media(name)).unwrap()
}

/// The times of a file's pictures, decoded from where `demuxer` is, in order.
fn pictures(mut demuxer: Demuxer) -> Vec<i64> {
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
    let mut times = Vec::new();
    loop {
        match decoder.receive() {
            Ok(Some(frame)) => times.push(frame.pts_us().unwrap()),
            Ok(None) => loop {
                match demuxer.read().unwrap() {
                    Some(packet) if packet.stream_index() != stream => {}
                    packet => break decoder.send(packet.as_ref()).unwrap(),
                }
            },
            Err(MediaError::Eof) => return times,
            Err(e) => panic!("{e}"),
        }
    }
}

/// When a file's first sound is heard.
fn first_sound(mut demuxer: Demuxer) -> i64 {
    let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
    let mut decoder = AudioDecoder::new(&demuxer, stream).unwrap();
    loop {
        if let Some(chunk) = decoder.receive().unwrap() {
            return chunk.pts_us;
        }
        let packet = demuxer.read().unwrap().expect("a sound");
        if packet.stream_index() == stream {
            decoder.send(Some(&packet)).unwrap();
        }
    }
}

/// The next packet of `stream`: whether it is a key frame, and its time.
fn next_packet(demuxer: &mut Demuxer, stream: usize) -> (bool, Option<i64>) {
    loop {
        let packet = demuxer.read().unwrap().expect("a packet");
        if packet.stream_index() == stream {
            return (packet.is_key(), demuxer.packet_time_us(&packet));
        }
    }
}

/// Asserts that a time is `want`, give or take the rounding of two clocks.
fn assert_at(what: &str, got: i64, want: i64) {
    assert!((got - want).abs() <= 2, "{what} at {got} us, not {want}");
}

#[test]
fn the_times_start_at_0_and_the_sound_keeps_its_place() {
    for (name, picture_us, sound_us) in FILES {
        let times = pictures(open(name));
        assert_eq!(times.len(), 180, "{name}");
        for (k, &at) in times.iter().enumerate() {
            let want = picture_us + k as i64 * 1_000_000 / 60;
            assert_at(&format!("{name}: picture {k}"), at, want);
        }
        assert_at(
            &format!("{name}: the sound"),
            first_sound(open(name)),
            sound_us,
        );
    }
}

/// A transport stream has no list of its key frames: a seek finds the one that shows at the time,
/// so that decoding from there gives the picture due (#306).
#[test]
fn a_seek_lands_on_the_key_frame_before_the_time() {
    for (name, picture_us, _) in FILES {
        let mut demuxer = open(name);
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        // Backwards through the file, and from its end: nothing is left of the seek before.
        for (at, key_s) in [
            (2_950_000, 2),
            (1_500_000, 1),
            (1_030_000, 1),
            (990_000, 0),
            (0, 0),
            (2_950_000, 2),
        ] {
            demuxer.seek(stream, at).unwrap();
            let (key, key_us) = next_packet(&mut demuxer, stream);
            assert!(key, "{name}: not a key frame after {at}");
            assert_at(
                &format!("{name}: the key frame for {at}"),
                key_us.unwrap(),
                picture_us + key_s * 1_000_000,
            );
        }
        // The packets around 2.95 s are not given after a seek in the sound.
        let sound = demuxer.best_stream(StreamKind::Audio).unwrap();
        demuxer.seek(sound, 1_500_000).unwrap();
        let sound_us = next_packet(&mut demuxer, sound).1.unwrap();
        assert!(
            (1_200_000..=1_500_000).contains(&sound_us),
            "{name}: the sound from {sound_us} us on"
        );
        while demuxer.read().unwrap().is_some() {}
        demuxer.seek(stream, 1_500_000).unwrap();
        // Nothing of the key frame's group is missing.
        assert_eq!(pictures(demuxer).len(), 120, "{name}: from 1 s on");
    }
}

/// A copy of `name`, whose packets have `packet` bytes, with `zeros` more bytes between two in the
/// middle.
fn with_zeros(name: &str, packet: usize, zeros: usize) -> PathBuf {
    let mut bytes = std::fs::read(media(name)).unwrap();
    let middle = bytes.len() / 2 / packet * packet;
    bytes.splice(middle..middle, std::iter::repeat_n(0, zeros));
    let copy = format!("clipra-start-time-{}-{zeros}-{name}", std::process::id());
    let path = std::env::temp_dir().join(copy);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Seeks to `at` in `stream`: whether the next packet of it is a key frame, and its time.
fn seek_to(mut demuxer: Demuxer, stream: usize, at: i64, what: &str) -> (bool, Option<i64>) {
    demuxer
        .seek(stream, at)
        .unwrap_or_else(|error| panic!("{what}: {error}"));
    next_packet(&mut demuxer, stream)
}

/// A recording can have a stretch of zeros in it, from a damaged card or an unfinished download.
/// FFmpeg's search for a time gives up there, also for times well behind it (#463). Nothing of
/// the file is lost here, so a seek has to find what it finds in the whole one. Among 70,000 zeros
/// a second search can succeed where the first failed, and land on the sound after the time.
#[test]
fn a_seek_gets_past_a_stretch_of_zeros() {
    use StreamKind::{Audio, Video};
    // The program stream has no sound.
    for (name, packet, kinds) in [
        ("frame-numbers.mts", 188, &[Video, Audio][..]),
        ("frame-numbers-wrap.mts", 188, &[Video, Audio][..]),
        ("small-mpeg2.vob", 2048, &[Video][..]),
    ] {
        let length_us = open(name).duration_us();
        for zeros in [70_000, 300_000, 10_000_000] {
            let file = with_zeros(name, packet, zeros);
            for &kind in kinds {
                let stream = open(name).best_stream(kind).unwrap();
                for k in 0..20 {
                    let at = length_us * k / 20;
                    let what = format!("{name} with {zeros} zeros, {kind:?} at {at} us");
                    let whole_us = seek_to(open(name), stream, at, &what).1.unwrap();
                    let (key, got_us) = seek_to(Demuxer::open(&file).unwrap(), stream, at, &what);
                    assert!(key, "{what}: not a key frame");
                    let got_us = got_us.expect("its time");
                    // The first picture shows after 0: a seek there finds it in both. A sound
                    // can be found closer to the time than in the whole file.
                    let want = whole_us..=whole_us.max(at);
                    assert!(
                        want.contains(&got_us),
                        "{what}: from {got_us} us on, not {want:?}"
                    );
                }
            }
            std::fs::remove_file(file).ok();
        }
    }
}

/// A program stream (`.mpg`, `.vob`) has no list of its key frames either, and its packets are not
/// cut where its pictures are: one that starts in the middle of a packet has no time in the file,
/// nor has the first one FFmpeg gives after a seek (#306).
#[test]
fn a_program_stream_shows_every_picture_at_its_time() {
    // 30 pictures, 30 a second, with key frames at 0, 0.5 and, without a time, 0.93 s.
    for (at, first) in [
        (None, 0),
        (Some(960_000), 15),
        (Some(500_000), 15),
        (Some(490_000), 0),
        (Some(0), 0),
    ] {
        let mut demuxer = open("small-mpeg2.vob");
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        if let Some(at) = at {
            demuxer.seek(stream, at).unwrap();
            let (key, key_us) = next_packet(&mut demuxer, stream);
            assert!(key, "not a key frame after {at}");
            let want = first as i64 * 1_000_000 / 30;
            assert_at(
                &format!("the key frame for {at}"),
                key_us.expect("its time"),
                want,
            );
            demuxer.seek(stream, at).unwrap();
        }
        let times = pictures(demuxer);
        assert_eq!(times.len(), 30 - first, "from {at:?} on: {times:?}");
        for (k, &time) in times.iter().enumerate() {
            let want = (first + k) as i64 * 1_000_000 / 30;
            assert_at(&format!("from {at:?} on: picture {k}"), time, want);
        }
    }
}

/// Containers that say when they end, not how long they are, in files whose times start late.
#[test]
fn a_late_file_is_as_long_as_it_plays() {
    for (name, length_us) in [
        ("late-100s.mkv", 3_000_000),
        ("bursts-from-5s.ogg", 2_000_000),
        ("bursts-from-100s.wma", 2_042_000),
        // These say how long they are.
        ("frame-numbers.mts", 3_021_333),
        ("frame-numbers-wrap.mts", 3_000_000),
        ("small-h264.mp4", 1_000_000),
    ] {
        let got = open(name).length_us();
        let off = got - length_us;
        assert!(off.abs() <= 10_000, "{name} is {got} us long");
    }
}

/// An AVI says only when its packets are decoded. The last picture shows then too when it is all a
/// decoder is given: this file ends with a key frame, 2 s in (#323).
#[test]
fn a_last_picture_without_a_time_shows_when_it_is_decoded() {
    let mut demuxer = open("frame-numbers.avi");
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
    // First a picture from the start, whose time says nothing of the last one's.
    let first = loop {
        match decoder.receive().unwrap() {
            Some(frame) => break frame.pts_us(),
            None => decoder.send(demuxer.read().unwrap().as_ref()).unwrap(),
        }
    };
    assert_at("the first picture", first.expect("its time"), 33_333);
    demuxer.seek(stream, 2_010_000).unwrap();
    decoder.flush();
    let mut times = Vec::new();
    loop {
        match decoder.receive() {
            Ok(Some(frame)) => times.push(frame.pts_us()),
            Ok(None) => decoder.send(demuxer.read().unwrap().as_ref()).unwrap(),
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(times.len(), 1, "{times:?}");
    assert_at("the last picture", times[0].expect("its time"), 2_000_000);
}

/// A file cut out of a longer one can start with pictures that need a key frame before them: before
/// its first key frame a seek lands on that one, not on an error (#323).
#[test]
fn a_seek_before_the_first_key_frame_lands_on_it() {
    for at in [0, 300_000, 700_000] {
        let mut demuxer = open("frame-numbers-cut.avi");
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        demuxer.seek(stream, at).unwrap();
        assert!(next_packet(&mut demuxer, stream).0, "not a key frame");
        demuxer.seek(stream, at).unwrap();
        let times = pictures(demuxer);
        assert_eq!(times.len(), 120, "from {at} on");
        assert_at(&format!("from {at} on"), times[0], 500_000);
    }
}
