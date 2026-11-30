//! `Srt` (#46), from the mobile `CaptionEditTest`: the .srt round trip and reading. The language
//! Save .srt names (`CaptionTranslationTest`) is tested in `caption_translation.rs`.

use clipra_model::srt::{Cue, Srt};
use clipra_model::*;

const SEC: i64 = 1_000_000;

/// Words a second apart from 0 (clip time), each 0.8 s long.
fn words(text: &str) -> Vec<Word> {
    text.split(' ')
        .enumerate()
        .map(|(i, t)| {
            let at = i as i64 * SEC;
            Word::with(t, at, at + 800_000, 0.9, WordKind::Word)
        })
        .collect()
}

fn caption(id: &str, start: i64, text: &str) -> Clip {
    let mut clip = Clip::new(
        id,
        ClipType::Caption,
        start,
        text.split(' ').count() as i64 * SEC,
    );
    clip.caption = Some(CaptionSpec {
        style: CaptionStyle::Boxed,
        position: CaptionPosition::Top,
        ..CaptionSpec::new(words(text))
    });
    clip
}

/// The `CaptionEditTest` project. L1: the video the captions came from. L2: two captions
/// linked to it.
fn project() -> Project {
    let mut video = Clip::new("v", ClipType::Video, 0, 20 * SEC);
    video.source = Some(MediaRef::new("m", 0, 20 * SEC));
    let mut project = Project::new("p", "Lisbon");
    project.layers = vec![
        Layer {
            clips: vec![video],
            ..Layer::new("L1")
        },
        Layer {
            clips: vec![
                caption("c1", 6 * SEC, "Tomorrow we take the tram up to Alfama"),
                caption("c2", 15 * SEC, "and then the train"),
            ],
            ..Layer::new("L2")
        },
    ];
    project.links = vec![LinkGroup {
        id: "g".into(),
        clip_ids: vec!["v".into(), "c1".into(), "c2".into()],
    }];
    project
}

#[test]
fn srt_round_trips_the_captions() {
    let project = project();
    let srt = Srt::write(&Srt::cues(&project));
    assert_eq!(
        "1\n00:00:06,000 --> 00:00:14,000\nTomorrow we take the tram up to Alfama\n\n\
         2\n00:00:15,000 --> 00:00:19,000\nand then the train\n\n",
        srt
    );
    assert_eq!(Srt::cues(&project), Srt::read(&srt));
}

#[test]
fn srt_reads_what_players_accept() {
    let text = "\u{FEFF}1\r\n00:00:01.5 --> 00:00:03,250\r\n<i>Hello</i>\r\nthere\r\n\
                2\r\n00:00:04,000 --> 00:00:05,000\r\n{\\an8}Up top\r\n\r\n\
                garbage\r\n\r\n3\r\n00:00:09,000 --> 00:00:08,000\r\nBackwards\r\n";
    assert_eq!(
        vec![
            Cue::new(1_500_000, 3_250_000, "Hello there"),
            Cue::new(4 * SEC, 5 * SEC, "Up top"),
        ],
        Srt::read(text)
    );
}

// Not in the mobile tests: what the regular expressions accept, hand-written here.

#[test]
fn srt_timings_are_read_as_the_mobile_patterns_read_them() {
    // Hours of one digit, a timing inside other text, and spaces around the arrow.
    let text = "0:00:01,000-->0:00:02,5\nOne\n\nx 00:00:03,000   -->  00:00:04,000 y\nTwo\n";
    assert_eq!(
        vec![
            Cue::new(SEC, 2_500_000, "One"),
            Cue::new(3 * SEC, 4 * SEC, "Two")
        ],
        Srt::read(text)
    );
    // Four digits after the first clock's comma are no timing; after the second, three count.
    assert!(Srt::read("00:00:01,0000 --> 00:00:02,000\nNo\n").is_empty());
    assert_eq!(
        vec![Cue::new(SEC, 2_123_000, "Yes")],
        Srt::read("00:00:01,000 --> 00:00:02,1234\nYes\n")
    );
    // A tag left open stays; a closed one goes, across lines and from its first `<`.
    assert_eq!(
        vec![Cue::new(SEC, 2 * SEC, "a < b")],
        Srt::read("00:00:01,000 --> 00:00:02,000\na < b\n")
    );
    assert_eq!(
        vec![Cue::new(SEC, 2 * SEC, "a and c")],
        Srt::read("00:00:01,000 --> 00:00:02,000\na < b <font\ncolor=red>and c\n")
    );
    assert_eq!("01:01:01,001", Srt::time(3_661_001_000));
}
