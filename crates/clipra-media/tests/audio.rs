//! Audio decodes to 48 kHz interleaved stereo float, whatever the source rate.

use std::path::PathBuf;

use clipra_media::{
    AudioChunk, AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind, VideoDecoder,
};

/// Opens a file of `tests/media` and finds its sound.
fn open(name: &str) -> (Demuxer, usize) {
    let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
    let demuxer = Demuxer::open(&media.join(name)).unwrap();
    let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
    (demuxer, stream)
}

/// Every chunk of a file's sound.
fn chunks((mut demuxer, stream): (Demuxer, usize)) -> Vec<AudioChunk> {
    let mut decoder = AudioDecoder::new(&demuxer, stream).unwrap();
    let mut chunks = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) if p.stream_index() != stream => continue,
                Some(p) => decoder.send(Some(&p)).unwrap(),
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(chunk)) => chunks.push(chunk),
            Ok(None) => {}
            Err(MediaError::Eof) => return chunks,
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn a_44k_mono_tone_becomes_48k_stereo() {
    let (demuxer, stream) = open("tone-440-44k.m4a");
    assert_eq!(demuxer.stream_info(stream).sample_rate, 44_100);
    let samples: Vec<f32> = chunks((demuxer, stream))
        .into_iter()
        .flat_map(|chunk| chunk.samples)
        .collect();
    let frames = samples.len() / CHANNELS;
    // One second, give or take the encoder's priming and padding.
    assert!(
        (SAMPLE_RATE as usize * 95 / 100..SAMPLE_RATE as usize * 105 / 100).contains(&frames),
        "{frames} frames"
    );
    // Both channels carry the tone: 440 Hz is 880 zero crossings a second.
    let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let right: Vec<f32> = samples.iter().skip(1).step_by(2).copied().collect();
    assert_eq!(left, right);
    let middle = &left[4_800..43_200];
    let crossings = middle
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count();
    let expected = 880.0 * middle.len() as f64 / SAMPLE_RATE as f64;
    assert!(
        (crossings as f64 - expected).abs() < 4.0,
        "{crossings} crossings, expected {expected}"
    );
}

/// A sound file's times start with its first sound, whatever the container counts from: before an
/// MP3's padding, with cover art or without, or 5 s (#305).
#[test]
fn the_times_of_a_sound_file_start_with_its_sound() {
    for name in [
        "tone-32k.mp3",
        "bursts-16k.mp3",
        "bursts-cover.mp3",
        "bursts-from-5s.ogg",
        "tone-440-44k.m4a",
    ] {
        let first = chunks(open(name))[0].pts_us;
        // Two roundings to a microsecond.
        assert!(first.abs() <= 1, "{name} starts at {first} us");
    }
    // Beside a picture a sound can start later.
    assert_eq!(chunks(open("tone-late.mp4"))[0].pts_us, 278_667);
}

/// Beside a picture a sound's time is only right together with the picture's. Both count from the
/// start of the file, 1.4 s in its own times, and the sound starts 21 ms before the picture (#306).
#[test]
fn a_sound_keeps_its_place_beside_a_picture() {
    let sound_us = chunks(open("tone-from-1s.mts"))[0].pts_us;
    let (mut demuxer, _) = open("tone-from-1s.mts");
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
    let picture = loop {
        match demuxer.read().unwrap() {
            Some(p) if p.stream_index() != stream => continue,
            packet => decoder.send(packet.as_ref()).unwrap(),
        }
        if let Some(frame) = decoder.receive().unwrap() {
            break frame;
        }
    };
    let picture_us = picture.pts_us().unwrap();
    assert_eq!(sound_us, 0);
    assert!((picture_us - 21_333).abs() <= 2, "{picture_us} us ahead");
}

/// A seek takes the times that packets and chunks are given with (#305).
#[test]
fn a_seek_in_a_sound_file_counts_from_its_sound() {
    let (mut demuxer, stream) = open("bursts-from-5s.ogg");
    demuxer.seek(stream, 1_500_000).unwrap();
    let packet = demuxer.read().unwrap().unwrap();
    let at_us = demuxer.packet_time_us(&packet).unwrap();
    // It lands where a page of the file begins, one a second.
    assert!((900_000..=1_500_000).contains(&at_us), "at {at_us} us");
}

/// Each chunk starts where the one before it ended, at any rate: the resampler's part of a chunk
/// that comes out with the next one is counted (#305).
#[test]
fn chunks_follow_each_other() {
    for name in ["tone-32k.mp3", "bursts-16k.mp3", "tone-440-44k.m4a"] {
        for pair in chunks(open(name)).windows(2) {
            let gap = pair[1].pts_us - (pair[0].pts_us + pair[0].duration_us());
            // A frame is 21 us.
            assert!(
                gap.abs() <= 25,
                "{name}: {gap} us before {}",
                pair[1].pts_us
            );
        }
    }
}
