//! The mobile `TextCutsTest`: edit by text (#48), the design's numbers, and the stretches of
//! the timeline that go (`CutTimeRanges`) with captions, music and overlays kept in sync.

use std::sync::Arc;

use clipra_model::kotlin::round_to_long;
use clipra_model::text_cuts::{CutChoices, TextCuts, TokenKind};
use clipra_model::{
    CaptionOptions, Clip, ClipType, CreateCaptions, CutTimeRanges, EditCommand, Layer, MediaRef,
    Project, TextSpec, Transcript, Word, WordKind,
};

fn w(text: &str, at: f64, d: f64) -> Word {
    Word::new(text, round_to_long(at * 1e6), round_to_long((at + d) * 1e6))
}

fn filler(text: &str, at: f64, d: f64) -> Word {
    Word {
        kind: WordKind::Filler,
        ..w(text, at, d)
    }
}

fn clip(id: &str, r#type: ClipType, start: i64, duration: i64, source: Option<MediaRef>) -> Clip {
    let mut clip = Clip::new(id, r#type, start, duration);
    clip.source = source;
    clip
}

fn on(id: &str, clip: Clip) -> Layer {
    Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new(id)
    }
}

/// The project of design/canvas/Transcript.dc.html, its two transcripts in timeline time.
fn project() -> Project {
    let first = vec![
        filler("um", 5.5, 0.4),
        w("We", 6.0, 0.4),
        w("finally", 6.4, 0.5),
        w("made", 6.9, 0.4),
        w("it", 7.3, 0.3),
        w("to", 7.6, 0.3),
        w("Lisbon.", 7.9, 0.9),
        w("The", 9.4, 0.3),
        w("light", 9.7, 0.4),
        w("here", 10.1, 0.3),
        w("is,", 10.4, 0.2),
        filler("uh,", 10.6, 0.3),
        w("unreal.", 10.9, 0.7),
    ];
    let second = vec![
        w("Tomorrow", 12.1, 0.5),
        w("we’re", 12.6, 0.3),
        w("taking", 12.9, 0.4),
        w("the", 13.3, 0.2),
        w("tram", 13.5, 0.4),
        w("up", 13.9, 0.3),
        w("to", 14.2, 0.2),
        w("Alfama,", 14.4, 0.6),
        w("and", 15.6, 0.2),
        w("then", 15.8, 0.4),
        filler("um", 16.2, 0.4),
        w("the", 16.6, 0.2),
        w("train", 16.8, 0.4),
        w("out", 17.2, 0.3),
        w("to", 17.5, 0.2),
        w("Sintra,", 17.7, 0.5),
        w("if", 18.9, 0.2),
        w("the", 19.1, 0.2),
        w("weather", 19.3, 0.5),
        w("holds,", 19.8, 0.6),
        filler("you know.", 20.6, 0.4),
    ];
    let sunset = clip(
        "sunset",
        ClipType::Video,
        0,
        12_000_000,
        Some(MediaRef::new("v", 0, 12_000_000)),
    );
    let voiceover = clip(
        "voice",
        ClipType::Audio,
        12_000_000,
        30_000_000,
        Some(MediaRef::new("a", 12_000_000, 42_000_000)),
    );
    let music = clip(
        "music",
        ClipType::Audio,
        0,
        42_000_000,
        Some(MediaRef::new("m", 0, 42_000_000)),
    );
    let mut title = clip("title", ClipType::Text, 16_000_000, 2_000_000, None);
    title.text = Some(TextSpec::new("Sintra"));
    Project {
        layers: vec![
            on("L1", music),
            on("L2", sunset),
            on("L3", voiceover),
            on("L4", title),
        ],
        transcripts: vec![
            Arc::new(Transcript::new("sunset", "en", first)),
            Arc::new(Transcript::new("voice", "en", second)),
        ],
        caption_options: CaptionOptions {
            new_layer: true,
            ..CaptionOptions::default()
        },
        ..Project::new("p", "p")
    }
}

#[test]
fn the_designs_numbers() {
    let project = project();
    let sources = TextCuts::sources(&project);
    assert_eq!(
        vec!["sunset", "voice"],
        sources
            .iter()
            .map(|s| s.clip.id.as_str())
            .collect::<Vec<_>>()
    );
    let choices = CutChoices::default();
    let summary = TextCuts::summary(&sources, &choices);
    assert_eq!(4, summary.fillers);
    assert_eq!(3, summary.long_pauses);
    assert_eq!(7, summary.cuts);
    assert_eq!(3_400_000, summary.cut_us);
    // 0:42.0 becomes 0:38.6.
    assert_eq!(38_600_000, 42_000_000 - summary.cut_us);

    let stricter = CutChoices {
        threshold_us: 600_000,
        ..choices.clone()
    };
    assert_eq!(1, TextCuts::summary(&sources, &stricter).long_pauses);
    assert_eq!(5, TextCuts::summary(&sources, &stricter).cuts);

    let tokens: Vec<_> = sources.iter().flat_map(|s| &s.tokens).collect();
    let we = tokens.iter().find(|t| t.text == "We").unwrap();
    let um = tokens.iter().find(|t| t.kind == TokenKind::Filler).unwrap();
    let tapped = choices.toggle(we).toggle(um);
    assert_eq!(7, TextCuts::summary(&sources, &tapped).cuts);
    assert!(tapped.is_cut(we));
    assert!(!tapped.is_cut(um));
    // A restored filler stays uncut, and the tapped word cut, once the switches are off.
    let off = CutChoices {
        fillers: false,
        pauses: false,
        ..tapped
    };
    assert_eq!(1, TextCuts::summary(&sources, &off).cuts);
    let none = CutChoices {
        fillers: false,
        pauses: false,
        ..CutChoices::default()
    };
    assert_eq!(0, TextCuts::summary(&sources, &none).cuts);
}

#[test]
fn after_cutting_captions_music_and_overlays_stay_in_sync() {
    let captioned = CreateCaptions::new(["sunset", "voice"])
        .apply(&project())
        .unwrap();
    let sources = TextCuts::sources(&captioned);
    let ranges = TextCuts::ranges(&sources, &CutChoices::default());
    let removed: i64 = ranges.iter().map(|r| r.end() - r.start()).sum();
    assert_eq!(3_400_000, removed);
    let cut = CutTimeRanges::new(ranges.clone())
        .apply(&captioned)
        .unwrap();

    // The length, and the overlay moved up by what was cut before it.
    assert_eq!(42_000_000 - removed, cut.duration_us());
    let before: i64 = ranges
        .iter()
        .filter(|r| *r.end() <= 16_000_000)
        .map(|r| r.end() - r.start())
        .sum();
    assert_eq!(
        16_000_000 - before,
        cut.find_clip("title").unwrap().1.start_us
    );

    // Every caption word shows when its source clip plays it.
    let captions = &cut.layers.last().unwrap().clips;
    assert!(!captions.is_empty());
    for caption in captions {
        for word in &caption.caption.as_ref().unwrap().words {
            let shown = caption.start_us + word.start_us;
            let played = played_at(&cut, &word.text, shown);
            assert!(
                (shown - played).abs() <= 1,
                "{} shown at {shown}, played at {played}",
                word.text
            );
        }
    }
    // The music was cut with everything else and still covers the whole video.
    let music_parts = &cut.layers[0].clips;
    assert_eq!(
        cut.duration_us(),
        music_parts.iter().map(|c| c.duration_us).sum::<i64>()
    );
    assert!(
        music_parts
            .windows(2)
            .all(|w| w[0].end_us() == w[1].start_us)
    );
    // Cut words are gone from the edit-by-text view; the rest remain.
    let after: Vec<_> = TextCuts::sources(&cut)
        .into_iter()
        .flat_map(|s| s.tokens)
        .collect();
    assert!(after.iter().all(|t| t.kind != TokenKind::Filler));
    assert_eq!(
        30,
        after.iter().filter(|t| t.kind == TokenKind::Word).count()
    );
}

#[test]
fn words_cut_together_leave_no_slivers_and_their_caption_goes() {
    let captioned = CreateCaptions::new(["sunset"]).apply(&project()).unwrap();
    let sources = TextCuts::sources(&captioned);
    let tokens = &sources[0].tokens;
    // "We finally made it to Lisbon." has 0.1 s gaps in it, too short to be pauses.
    let mut choices = CutChoices {
        fillers: false,
        pauses: false,
        ..CutChoices::default()
    };
    for text in ["We", "finally", "made", "it", "to", "Lisbon."] {
        choices = choices.toggle(tokens.iter().find(|t| t.text == text).unwrap());
    }
    let ranges = TextCuts::ranges(&sources, &choices);
    assert_eq!(vec![6_000_000..=8_800_000], ranges);
    let cut = CutTimeRanges::new(ranges).apply(&captioned).unwrap();
    let captions: Vec<String> = cut
        .layers
        .last()
        .unwrap()
        .clips
        .iter()
        .map(|c| c.caption.as_ref().unwrap().text())
        .collect();
    assert!(
        captions
            .iter()
            .all(|c| !c.is_empty() && !c.contains("Lisbon"))
    );
    // The source is split around the cut, nothing more.
    assert_eq!(2, cut.layers[1].clips.len());
}

/// Where the source clip that has `text` in its transcript plays it, nearest `near`.
fn played_at(project: &Project, text: &str, near: i64) -> i64 {
    project
        .transcripts
        .iter()
        .flat_map(|transcript| {
            let clip = project.find_clip(&transcript.clip_id).unwrap().1;
            let media = clip.source.as_ref().unwrap();
            transcript
                .words
                .iter()
                .filter(|w| w.text == text)
                .map(move |w| clip.start_us + (w.start_us - media.in_point_us))
                .filter(move |t| (clip.start_us..clip.end_us()).contains(t))
        })
        .min_by_key(|t| (t - near).abs())
        .unwrap()
}
