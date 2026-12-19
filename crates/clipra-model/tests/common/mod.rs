//! A one-hour interview with Auto captions, made through the commands the editor runs (#256):
//! the video placed with `AddClip`, its transcript stored with `SetTranscripts`, then
//! `CreateCaptions`, which puts the captions on a layer of their own and links every one of them
//! to the video in one link group.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};

use clipra_model::{
    AddClip, CaptionOptions, CreateCaptions, EditCommand, LayerTarget, MediaAsset, MediaKind,
    Project, SetTranscripts, Transcript, Word,
};

pub const SEC: i64 = 1_000_000;

/// The video's clip, on L1.
pub const VIDEO: &str = "interview";

pub const CAPTIONS: usize = 1_500;

pub const WORDS_PER_CAPTION: usize = 6;

/// Each caption's words: short enough for one caption on any frame.
const SAID: [&str; WORDS_PER_CAPTION] = ["what", "we", "found", "in", "the", "data"];

/// How long a word is spoken, and the pause after every sixth one, which starts a caption.
const WORD_US: i64 = 300_000;
const PAUSE_US: i64 = 600_000;

/// The interview: 60 minutes of video on L1, 9,000 words heard in it, and 1,500 captions of six
/// words each on L2, all in one link group with the video.
pub fn interview() -> Project {
    let sentence_us = WORDS_PER_CAPTION as i64 * WORD_US + PAUSE_US;
    let mut talk = MediaAsset::new("talk", "file:///interview.mp4", MediaKind::Video);
    talk.duration_us = CAPTIONS as i64 * sentence_us;
    talk.width = 1920;
    talk.height = 1080;
    talk.has_audio = true;
    let empty = Project::new("interview", "Interview").with_asset(talk.clone());
    let placed = AddClip::new(talk.clip_at(VIDEO, 0), LayerTarget::existing("L1"))
        .apply(&empty)
        .expect("the video goes on L1");
    let words: Vec<Word> = (0..CAPTIONS * WORDS_PER_CAPTION)
        .map(|i| {
            let start = (i / WORDS_PER_CAPTION) as i64 * sentence_us
                + (i % WORDS_PER_CAPTION) as i64 * WORD_US;
            Word::new(SAID[i % WORDS_PER_CAPTION], start, start + WORD_US)
        })
        .collect();
    let heard = SetTranscripts::new(
        vec![Transcript::new(VIDEO, "en", words)],
        CaptionOptions::default(),
    )
    .apply(&placed)
    .expect("the transcript is stored");
    // Ids as long as the editor's random ones (`random_id`), so the link group is as big.
    let next = AtomicU64::new(0);
    CreateCaptions::new([VIDEO])
        .ids(move || {
            let n = next.fetch_add(1, Ordering::Relaxed);
            format!("00000000-0000-4000-8000-{n:012x}")
        })
        .apply(&heard)
        .expect("the captions are made")
}
