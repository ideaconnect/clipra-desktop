//! Audio decodes to 48 kHz interleaved stereo float, whatever the source rate.

use std::path::PathBuf;

use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind};

#[test]
fn a_44k_mono_tone_becomes_48k_stereo() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/tone-440-44k.m4a");
    let mut demuxer = Demuxer::open(&path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
    assert_eq!(demuxer.stream_info(stream).sample_rate, 44_100);
    let mut decoder = AudioDecoder::new(&demuxer, stream).unwrap();
    let mut samples = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) => decoder.send(Some(&p)).unwrap(),
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(chunk)) => samples.extend_from_slice(&chunk.samples),
            Ok(None) => {}
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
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
