//! Audio decodes to 48 kHz interleaved stereo float, whatever the source rate.

// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "common/wrong_time.rs"]
mod wrong_time;

use std::path::{Path, PathBuf};

use clipra_media::{
    AudioChunk, AudioDecoder, AudioEncoder, CHANNELS, Demuxer, MediaError, Muxer, SAMPLE_RATE,
    StreamKind, VideoDecoder,
};
use wrong_time::{
    CLUSTER_MS, LATE_CLUSTERS, late_inside, late_packet, late_stretch, said_length, written,
};

/// A file of `tests/media`.
fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

/// Opens a file and finds its sound.
fn open_at(path: &Path) -> (Demuxer, usize) {
    let demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
    (demuxer, stream)
}

/// Opens a file of `tests/media` and finds its sound.
fn open(name: &str) -> (Demuxer, usize) {
    open_at(&media(name))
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

/// A file with a sound of each of `bitrates`, the first of which says that its codec is `codec`.
fn sounds_of<const N: usize>(bitrates: [i64; N], codec: &[u8; 4]) -> PathBuf {
    let name = format!("clipra-{N}-sounds-{}.m4a", std::process::id());
    let path = std::env::temp_dir().join(name);
    let mut sounds = bitrates.map(|bitrate| AudioEncoder::open(bitrate).unwrap());
    let mut muxer = Muxer::create(&path).unwrap();
    let tracks = sounds
        .each_ref()
        .map(|sound| muxer.add_audio(sound).unwrap());
    muxer.start().unwrap();
    // A second of noise, so that each encoder needs the bits it was given.
    let mut seed = 435u32;
    let noise: Vec<f32> = std::iter::repeat_with(|| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as f32 / 65_536.0 - 0.5
    })
    .take(SAMPLE_RATE as usize * CHANNELS)
    .collect();
    for (sound, track) in sounds.iter_mut().zip(tracks) {
        sound.push(&noise).unwrap();
        sound.finish().unwrap();
        while let Ok(Some(packet)) = sound.receive() {
            muxer.write(track, packet).unwrap();
        }
    }
    muxer.finish().unwrap();
    assert_eq!(open_at(&path).1, 0, "the first sound is the main one");

    // `esds` would say AAC again.
    let mut bytes = std::fs::read(&path).unwrap();
    for (name, other) in [(b"mp4a", codec), (b"esds", b"free")] {
        let at = bytes.windows(4).position(|w| w == name).unwrap();
        bytes[at..at + 4].copy_from_slice(other);
    }
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Where the main sound has no decoder, the best of the file's others is taken, wherever it is
/// among them (#435). Some iPhone videos are like that: a spatial sound that FFmpeg can't decode,
/// then a stereo one. No FFmpeg knows the codec `zzzz`.
#[test]
fn a_sound_without_a_decoder_gives_way_to_the_best_one_with_it() {
    let path = sounds_of([192_000, 64_000, 160_000, 96_000], b"zzzz");
    let opened = open_at(&path);
    assert_eq!(opened.1, 2);
    let frames: usize = chunks(opened).iter().map(AudioChunk::frames).sum();
    assert!(frames >= SAMPLE_RATE as usize, "{frames}");
    std::fs::remove_file(path).unwrap();
}

/// A codec that FFmpeg knows but can't decode is named as FFmpeg names it, not by the file's four
/// letters (#435): `apac` is Apple's spatial sound, and FFmpeg has another codec of that name. A
/// file's only sound is its main one all the same.
#[test]
fn a_known_codec_without_a_decoder_has_ffmpegs_name() {
    let path = sounds_of([64_000], b"apac");
    let (demuxer, stream) = open_at(&path);
    let refused = demuxer.check_decoder(stream).unwrap_err();
    assert_eq!(refused.to_string(), "no decoder for apple_apac");
    // Windows doesn't delete an open file.
    drop(demuxer);
    std::fs::remove_file(path).unwrap();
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

/// When each chunk of the sound of the file at `path` starts.
fn times_us(path: &Path) -> Vec<i64> {
    chunks(open_at(path))
        .iter()
        .map(|chunk| chunk.pts_us)
        .collect()
}

/// Asserts that the chunks of a file of `bytes` start when those of the whole `bursts-gap.mkv`
/// do. Matroska's times are whole milliseconds, so a chunk placed after the one before it can be
/// up to 1 ms off.
fn assert_times_as_whole(what: &str, bytes: Vec<u8>) {
    assert_times(what, bytes, &times_us(&media("bursts-gap.mkv")));
}

/// Asserts that the chunks of a file of `bytes` start at the times of `whole`.
fn assert_times(what: &str, bytes: Vec<u8>, whole: &[i64]) {
    let file = written(bytes);
    let heard = times_us(&file);
    assert_eq!(heard.len(), whole.len(), "{what}: chunks");
    for (n, (heard, whole)) in heard.iter().zip(whole).enumerate() {
        assert!(
            (heard - whole).abs() <= 1_000,
            "{what}: chunk {n} at {heard} us, not at {whole}"
        );
    }
    std::fs::remove_file(file).ok();
}

/// A time after the file's end is not believed (#333): the chunk follows the one before it.
#[test]
fn a_stretch_with_a_wrong_time_is_where_it_belongs() {
    for cluster in LATE_CLUSTERS {
        let bytes = late_stretch(&media("bursts-gap.mkv"), cluster);
        assert_times_as_whole(&format!("cluster {cluster}"), bytes);
    }
}

/// Nor is one inside the file's length, when the times go back after it (#376): also when the
/// stretch is late by less than it is long, and when another one is late by more.
#[test]
fn a_stretch_late_inside_the_file_is_where_it_belongs() {
    let file = media("bursts-gap.mkv");
    for cluster in [1, 4, 5, 6] {
        for late_ms in [256, 512, 32_768] {
            let bytes = late_inside(&file, &[(CLUSTER_MS[cluster], late_ms)]);
            assert_times_as_whole(&format!("cluster {cluster}, {late_ms} ms"), bytes);
        }
    }
    let bytes = late_inside(&file, &[(CLUSTER_MS[4], 512), (CLUSTER_MS[6], 32_768)]);
    assert_times_as_whole("clusters 4 and 6", bytes);
}

/// A pause shortly before a late stretch, with sound between them, is no part of it (#376), be it
/// shorter than the stretch is late or longer.
#[test]
fn a_pause_before_a_late_stretch_stays() {
    let file = media("bursts-gap.mkv");
    // The sound's times are 21 ms less than the file says, for the encoder's padding.
    let from_us = i64::from(CLUSTER_MS[4] - 22) * 1_000;
    for pause_ms in [700, 3_000] {
        let mut late: Vec<_> = CLUSTER_MS[4..].iter().map(|&ms| (ms, pause_ms)).collect();
        late[1].1 += 2_048;
        let mut whole = times_us(&file);
        for time in whole.iter_mut().filter(|time| **time >= from_us) {
            *time += i64::from(pause_ms) * 1_000;
        }
        let what = format!("cluster 5, after a pause of {pause_ms} ms");
        assert_times(&what, late_inside(&file, &late), &whole);
    }
}

/// Nor is a pause late because of a stretch after it that is much too early (#376).
#[test]
fn a_pause_before_an_early_stretch_stays() {
    let file = media("bursts-gap.mkv");
    let pause_ms = 700_u16;
    let mut late: Vec<_> = CLUSTER_MS[4..].iter().map(|&ms| (ms, pause_ms)).collect();
    late[2].1 = pause_ms.wrapping_sub(2_400);
    let copy = written(late_inside(&file, &late));
    let (whole, heard) = (times_us(&file), times_us(&copy));
    std::fs::remove_file(copy).ok();
    // The sound's times are 21 ms less than the file says, for the encoder's padding.
    let from_us = |cluster: usize| i64::from(CLUSTER_MS[cluster] - 22) * 1_000;
    for (n, whole) in whole.iter().enumerate() {
        if (from_us(4)..from_us(6)).contains(whole) {
            let due = whole + i64::from(pause_ms) * 1_000;
            assert!(
                heard[n].abs_diff(due) <= 1_000,
                "chunk {n}: {} us",
                heard[n]
            );
        }
    }
}

/// The first sound too: a file starts at 0.
#[test]
fn a_first_sound_with_a_wrong_time_is_at_the_start() {
    let bytes = late_packet(&media("bursts-gap.mkv"), 1);
    assert_times_as_whole("the second packet", bytes);
}

/// With no length, or too short a one, the file's times are all there is, so its gap stays.
#[test]
fn a_file_with_no_length_or_a_short_one_keeps_its_gap() {
    for ms in [600.0, 0.0] {
        let bytes = said_length(&media("bursts-gap.mkv"), ms);
        assert_times_as_whole(&format!("length {ms} ms"), bytes);
    }
}

#[test]
fn without_a_length_every_time_is_taken_as_it_is() {
    let late = written(late_packet(&media("bursts-gap.mkv"), 1));
    let file = written(said_length(&late, 0.0));
    assert_eq!(times_us(&file)[0], 16_384_000);
    std::fs::remove_file(late).ok();
    std::fs::remove_file(file).ok();
}

/// Nor is one told from the times after it once the file holds more than it says (#376).
#[test]
fn after_a_short_length_every_time_is_taken_as_it_is() {
    let late = written(late_inside(
        &media("bursts-gap.mkv"),
        &[(CLUSTER_MS[5], 32_768)],
    ));
    let file = written(said_length(&late, 600.0));
    let first = times_us(&media("bursts-gap.mkv"))
        .iter()
        .position(|&us| us > i64::from(CLUSTER_MS[5] - 22) * 1_000);
    // 21 ms are the encoder's padding.
    let said_us = i64::from(CLUSTER_MS[5] - 21 + 32_768) * 1_000;
    let got_us = times_us(&file)[first.unwrap()];
    assert!(
        (got_us - said_us).abs() <= 1_000,
        "{got_us} us, not {said_us}"
    );
    std::fs::remove_file(late).ok();
    std::fs::remove_file(file).ok();
}

/// A file can give every packet the time 0. Its sound goes on all the same, counted in frames
/// (#334).
#[test]
fn a_sound_whose_times_stand_still_goes_on() {
    let mut frames = 0;
    for chunk in chunks(open("bursts-still.mov")) {
        let counted_us = frames as i64 * 1_000_000 / i64::from(SAMPLE_RATE);
        assert!(
            (chunk.pts_us - counted_us).abs() <= 1,
            "{} us after {frames} frames",
            chunk.pts_us
        );
        frames += chunk.frames();
    }
    // 1.6 s.
    assert_eq!(frames, 76_800);
}

/// A sound is decoded to its last sample: at another rate than 48 kHz the resampler holds some
/// back until it is asked for them at the end (#357).
#[test]
fn a_sound_is_decoded_to_its_last_sample() {
    for (name, length) in [
        ("tone-440-44k.m4a", 48_000),
        ("tone-32k.mp3", 96_000),
        ("bursts-16k.mp3", 96_000),
        ("bursts-still.mov", 76_800),
        ("speech-english-16k.wav", 2_016_000),
    ] {
        let frames: usize = chunks(open(name)).iter().map(AudioChunk::frames).sum();
        assert_eq!(frames, length, "{name}");
    }
}

/// A flush forgets the last time too (#334): what a seek lands on a second time is at its time
/// again, and does not count as standing still.
#[test]
fn a_flush_forgets_the_last_time() {
    let (mut demuxer, stream) = open("speech-english-16k.wav");
    let mut decoder = AudioDecoder::new(&demuxer, stream).unwrap();
    let mut time_us = || {
        demuxer.seek(stream, 1_500_000).unwrap();
        decoder.flush();
        let packet = demuxer.read().unwrap().unwrap();
        decoder.send(Some(&packet)).unwrap();
        decoder.receive().unwrap().unwrap().pts_us
    };
    let (once, again) = (time_us(), time_us());
    assert!(once > 1_000_000, "{once} us");
    assert_eq!(again, once);
}
