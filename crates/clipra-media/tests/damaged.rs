//! Damaged packets of a picture are passed over (#325): the decoder goes on with those after
//! them, and says that a stream is damaged only where it never puts out a picture of it.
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

use std::path::{Path, PathBuf};

use clipra_media::{Demuxer, MediaError, Packet, StreamKind, VideoDecoder};
use damage::damaged;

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
