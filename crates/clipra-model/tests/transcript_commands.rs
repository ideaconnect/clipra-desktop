//! The mobile `TranscriptCommandsTest`: Auto captions' transcripts (#44) and fillers.

use std::collections::HashSet;
use std::sync::Arc;

use clipra_model::*;

#[test]
fn new_transcripts_replace_their_clips_only() {
    let old = Transcript::new("a", "en", vec![Word::new("old", 0, 100_000)]);
    let other = Transcript::new("b", "en", vec![Word::new("kept", 0, 100_000)]);
    let project = Project {
        transcripts: vec![Arc::new(old), Arc::new(other.clone())],
        ..Project::new("p", "p")
    };
    let fresh = Transcript::new("a", "pl", vec![Word::new("nowe", 0, 200_000)]);
    let options = CaptionOptions {
        highlight_words: false,
        remove_fillers: true,
        ..CaptionOptions::default()
    };
    let edited = SetTranscripts::new(vec![fresh.clone()], options)
        .apply(&project)
        .unwrap();
    let as_set = |ts: &[Arc<Transcript>]| {
        ts.iter()
            .map(|t| format!("{t:?}"))
            .collect::<HashSet<String>>()
    };
    assert_eq!(as_set(&shared([fresh, other])), as_set(&edited.transcripts));
    assert_eq!(options, edited.caption_options);
}

#[test]
fn fillers_are_recognized_per_language() {
    assert!(Fillers::is_filler("Um,", "en"));
    assert!(Fillers::is_filler("erm", "en"));
    assert!(Fillers::is_filler("Yyy...", "pl"));
    assert!(Fillers::is_filler("hmm", "pl"));
    assert!(!Fillers::is_filler("yyy", "en"));
    assert!(!Fillers::is_filler("umbrella", "en"));
    assert!(!Fillers::is_filler("...", "en"));
}
