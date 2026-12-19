//! The mobile `CaptionCommandsTest`: how words become captions (`CaptionSegments`, #45), and
//! `CreateCaptions`, `DeleteClip`, `MoveClip`, `SplitClip` and `SetCaptionLook` on captions.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use clipra_model::captions::{CaptionSegments, CaptionStyles};
use clipra_model::*;

fn w(text: &str, start: f64, end: f64) -> Word {
    Word::new(text, (start * 1e6) as i64, (end * 1e6) as i64)
}

fn filler(text: &str, start: f64, end: f64) -> Word {
    Word {
        kind: WordKind::Filler,
        ..w(text, start, end)
    }
}

/// The test's ids, "id0", "id1" and on, shared by every command given a clone.
fn new_id() -> impl Fn() -> String + Clone + Send + Sync + 'static {
    let ids = Arc::new(AtomicUsize::new(0));
    move || format!("id{}", ids.fetch_add(1, Ordering::Relaxed))
}

/// Explicit ids for a command, so they cannot collide with `new_id`'s own counter.
fn ids(values: &[&str]) -> impl Fn() -> String + Send + Sync + 'static {
    let queue = Mutex::new(
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<VecDeque<_>>(),
    );
    move || queue.lock().unwrap().pop_front().expect("an id")
}

// A clip on the timeline at 10 s that plays its media from 2 s to 12 s.
fn source() -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 2_000_000, 12_000_000)),
        ..Clip::new("src", ClipType::Video, 10_000_000, 10_000_000)
    }
}

fn words() -> Vec<Word> {
    vec![
        w("Before", 1.0, 1.5), // before the clip's in-point: not played
        w("We", 2.0, 2.2),
        w("finally", 2.2, 2.6),
        w("made", 2.6, 2.9),
        w("it", 2.9, 3.0),
        filler("um", 3.0, 3.3),
        w("to", 3.3, 3.4),
        w("Lisbon.", 3.4, 4.0),
        w("The", 5.0, 5.2),
        w("light", 5.2, 5.5),
        w("here", 5.5, 5.8),
        w("is", 5.8, 5.9),
        w("unreal", 5.9, 6.5),
    ]
}

fn project_with(options: CaptionOptions) -> Project {
    Project {
        format: Format::default(),
        layers: vec![Layer {
            clips: vec![Arc::new(source())],
            ..Layer::new("L1")
        }],
        transcripts: vec![Arc::new(Transcript::new("src", "en", words()))],
        caption_options: options,
        ..Project::new("p", "p")
    }
}

fn project() -> Project {
    project_with(CaptionOptions::default())
}

fn caption(clip: &Clip) -> &CaptionSpec {
    clip.caption.as_ref().unwrap()
}

fn ids_of(group: &LinkGroup) -> std::collections::BTreeSet<&str> {
    group.clip_ids.iter().map(String::as_str).collect()
}

fn texts(line: &[Word]) -> String {
    line.iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn sounds_whisper_notes_are_not_captioned() {
    let heard = [
        w("[MUZYKA]", 0.0, 5.5),
        w("Witam", 6.0, 6.3),
        w("(śmiech)", 6.3, 6.8),
        w("Was", 6.8, 7.0),
        w("[Muzyka", 7.0, 7.2),
        w("gra]", 7.2, 7.6),
        w("♪", 7.6, 7.8),
        w("na", 7.8, 7.9),
        w("*music*", 7.9, 8.0),
        w("kanale.", 8.0, 8.5),
    ];
    assert_eq!(
        vec!["Witam", "Was", "na", "kanale."],
        CaptionSegments::without_sound_tags(&heard)
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_sentences_last_word_joins_its_caption_instead_of_flashing_past() {
    // As Whisper heard a Polish talk: "tech." didn't fit its line and was left alone for 0.7 s,
    // too short to read.
    let heard = [
        w("trafia", 0.0, 0.3),
        w("na", 0.3, 0.4),
        w("do", 0.4, 0.5),
        w("sekcji", 0.5, 0.9),
        w("tips", 0.9, 1.2),
        w("a", 1.2, 1.3),
        w("nie", 1.3, 1.5),
        w("tech.", 1.5, 2.0),
        w("Bo", 2.2, 2.3),
        w("w", 2.3, 2.4),
        w("sekcji", 2.4, 2.8),
        w("tech", 2.8, 3.1),
        w("będziemy", 4.0, 4.5),
    ];
    let split = CaptionSegments::split(&heard, 34);
    assert_eq!("tech.", texts(&split[1]));
    let lines = CaptionSegments::readable(&split, 34, 10_000_000);
    assert_eq!(
        vec![
            "trafia na do sekcji tips a nie tech.",
            "Bo w sekcji tech",
            "będziemy"
        ],
        lines.iter().map(|l| texts(l)).collect::<Vec<_>>()
    );
    let ends = CaptionSegments::shown_until(&lines, 10_000_000);
    // Each caption gives way to the next; a gap too short to read as a pause is closed.
    assert_eq!(vec![2_200_000, 4_000_000], ends[..2]);
    // The last one holds half a second after its word, a second in all.
    assert_eq!(5_000_000, ends[2]);
    // But never past the end of the clip that speaks it.
    assert_eq!(
        4_700_000,
        CaptionSegments::shown_until(&lines, 4_700_000)[2]
    );
}

#[test]
fn segments_break_at_sentences_pauses_and_length() {
    let long: Vec<Word> = (0..12)
        .map(|i| w(&format!("word{i}"), i as f64 * 0.3, i as f64 * 0.3 + 0.25))
        .collect();
    let segments = CaptionSegments::split(&long, 30);
    assert!(segments.iter().all(|s| texts(s).len() <= 30));
    assert_eq!(12, segments.iter().map(Vec::len).sum::<usize>());
}

// Not in the mobile tests: the design's numbers, which the renderer reads.

#[test]
fn every_style_has_the_designs_look() {
    let bold = CaptionStyles::look(CaptionStyle::BoldPop);
    assert_eq!(TextFonts::BRICOLAGE, bold.font);
    assert!(bold.uppercase);
    assert_eq!(22, bold.base_pt);
    assert!(CaptionStyles::look(CaptionStyle::Boxed).r#box);
    assert_eq!(0.0, CaptionStyles::look(CaptionStyle::Boxed).shadow_alpha);
    assert_eq!(
        [18, 22, 18, 20, 16],
        [
            CaptionStyle::Clean,
            CaptionStyle::BoldPop,
            CaptionStyle::Boxed,
            CaptionStyle::Karaoke,
            CaptionStyle::Minimal,
        ]
        .map(|s| CaptionStyles::look(s).base_pt)
    );
    assert_eq!(34, CaptionSegments::max_chars(1080, 1920));
    assert_eq!(40, CaptionSegments::max_chars(1080, 1080));
    assert_eq!(48, CaptionSegments::max_chars(1920, 1080));
}

#[test]
fn caption_length_counts_as_kotlin_does() {
    // Kotlin counts a String's length in UTF-16 units: "będziemy" is 8 long, not 9 bytes.
    let words = [w("będziemy", 0.0, 0.5), w("tu", 0.5, 0.7)];
    assert_eq!(1, CaptionSegments::split(&words, 11).len());
    assert_eq!(2, CaptionSegments::split(&words, 10).len());
}

#[test]
fn words_become_captions_on_a_new_top_layer_linked_to_their_source() {
    let edited = CreateCaptions {
        style: CaptionStyle::Karaoke,
        ..CreateCaptions::new(["src"])
    }
    .ids(new_id())
    .apply(&project())
    .unwrap();
    assert_eq!(2, edited.layers.len());
    let captions = &edited.layers.last().unwrap().clips;
    assert_eq!(
        vec![
            "We finally made it um to Lisbon.",
            "The light here is unreal"
        ],
        captions
            .iter()
            .map(|c| caption(c).text())
            .collect::<Vec<_>>()
    );
    // "We" is at 2 s of media, which the clip plays at 10 s on the timeline.
    assert_eq!(10_000_000, captions[0].start_us);
    assert_eq!(0, caption(&captions[0]).words[0].start_us);
    assert_eq!(13_000_000, captions[1].start_us);
    assert!(
        captions
            .iter()
            .all(|c| caption(c).style == CaptionStyle::Karaoke)
    );
    assert_eq!(1, edited.links.len());
    let mut expected: std::collections::BTreeSet<&str> =
        captions.iter().map(|c| c.id.as_str()).collect();
    expected.insert("src");
    assert_eq!(expected, ids_of(&edited.links[0]));
}

#[test]
fn fillers_are_left_out_when_asked_and_again_runs_replace_the_old_captions() {
    let new_id = new_id();
    let first = CreateCaptions::new(["src"])
        .ids(new_id.clone())
        .apply(&project_with(CaptionOptions {
            remove_fillers: true,
            ..CaptionOptions::default()
        }))
        .unwrap();
    assert_eq!(
        "We finally made it to Lisbon.",
        caption(&first.layers.last().unwrap().clips[0]).text()
    );
    let mut asked = first.clone();
    asked.caption_options.new_layer = false;
    let again = CreateCaptions::new(["src"])
        .ids(new_id)
        .apply(&asked)
        .unwrap();
    assert_eq!(2, again.layers.len());
    assert_eq!(2, again.layers.last().unwrap().clips.len());
}

#[test]
fn a_deleted_caption_goes_alone_and_the_source_takes_its_captions() {
    let edited = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let captions = &edited.layers.last().unwrap().clips;
    let (first, second) = (&captions[0], &captions[1]);
    for ripple in [true, false] {
        let mut history = EditHistory::new(edited.clone());
        let deleted = history
            .apply(DeleteClip {
                clip_id: first.id.clone(),
                ripple,
            })
            .unwrap();
        // The source and the caption after it stay where they were, with their link.
        assert_eq!(vec![second.clone()], deleted.layers.last().unwrap().clips);
        assert_eq!(edited.layers[0], deleted.layers[0]);
        assert_eq!(1, deleted.links.len());
        assert_eq!(
            std::collections::BTreeSet::from(["src", second.id.as_str()]),
            ids_of(&deleted.links[0])
        );
        assert_eq!(edited, *history.undo());
    }

    let without_source = DeleteClip::new("src").apply(&edited).unwrap();
    assert!(without_source.layers.iter().all(|l| l.clips.is_empty()));
    assert!(without_source.links.is_empty());
}

/// #87: Ctrl+A then Delete takes the source and its captions together, as one undo step.
#[test]
fn ctrl_a_then_delete_takes_the_source_and_its_captions() {
    let edited = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let captions = &edited.layers.last().unwrap().clips;
    let clip_ids = vec![
        "src".to_string(),
        captions[0].id.clone(),
        captions[1].id.clone(),
    ];
    for ripple in [true, false] {
        let mut history = EditHistory::new(edited.clone());
        let deleted = history
            .apply(DeleteClips {
                clip_ids: clip_ids.clone(),
                ripple,
            })
            .unwrap();
        assert!(deleted.layers.iter().all(|l| l.clips.is_empty()));
        assert!(deleted.links.is_empty());
        assert_eq!(edited, *history.undo());
    }
}

#[test]
fn captions_move_and_split_with_their_source() {
    let new_id = new_id();
    let edited = CreateCaptions::new(["src"])
        .ids(new_id.clone())
        .apply(&project())
        .unwrap();
    let moved = MoveClip::new("src", 12_000_000).apply(&edited).unwrap();
    assert_eq!(12_000_000, moved.layers.last().unwrap().clips[0].start_us);

    // Splitting at 11 s cuts the first caption between "finally" and "made".
    let split = SplitClip::new("src", 11_000_000 - 400_000)
        .ids(new_id)
        .apply(&edited)
        .unwrap();
    let mut parts = split.layers.last().unwrap().clips.clone();
    parts.sort_by_key(|c| c.start_us);
    assert_eq!("We finally", caption(&parts[0]).text());
    assert_eq!("made it um to Lisbon.", caption(&parts[1]).text());
    assert_eq!(0, caption(&parts[1]).words[0].start_us);
    // The right part of the source keeps the transcript.
    assert_eq!(2, split.transcripts.len());
}

/// Suseł's evidence (#147): a split that lands in a caption's hold, after its last word and
/// before the next caption starts, must not leave an empty caption clip behind.
#[test]
fn a_split_in_a_captions_hold_leaves_no_empty_caption() {
    let edited = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let first = edited.layers.last().unwrap().clips[0].clone();
    // The first caption's last word ends at 12.0 s; it holds up to the next caption at 13.0 s.
    assert!(first.end_us() > 12_500_000);
    let split = SplitClip::new(first.id.clone(), 12_500_000)
        .ids(ids(&["hold-2", "src-2", "g2"]))
        .apply(&edited)
        .unwrap();
    assert!(
        split
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .filter(|c| c.r#type == ClipType::Caption)
            .all(|c| !caption(c).words.is_empty())
    );
}

/// #139: `split_clip` without `clip_id` must split the source and the caption under the time
/// together, in either order (the caption is linked to the source, not transitively through
/// `SplitClip`); the other caption, wholly after the cut, leaves the source's group and joins
/// the right parts' one (#147).
#[test]
fn split_clips_takes_the_source_and_its_caption_together() {
    for reversed in [false, true] {
        let edited = CreateCaptions::new(["src"])
            .ids(new_id())
            .apply(&project())
            .unwrap();
        let caption0 = edited.layers.last().unwrap().clips[0].id.clone();
        let caption1 = edited.layers.last().unwrap().clips[1].id.clone();
        let mut clip_ids = vec!["src".to_string(), caption0.clone()];
        if reversed {
            clip_ids.reverse();
        }
        let mut history = EditHistory::new(edited.clone());
        let split = history
            .apply(SplitClips::new(clip_ids, 11_000_000).ids(ids(&["src-2", "cap-2", "g2"])))
            .unwrap();
        let src_right = split.layers[0]
            .clips
            .iter()
            .find(|c| c.start_us == 11_000_000)
            .unwrap()
            .id
            .clone();
        let caption_right = split
            .layers
            .last()
            .unwrap()
            .clips
            .iter()
            .find(|c| c.start_us == 11_000_000)
            .unwrap()
            .id
            .clone();
        assert_eq!(
            vec![caption_right.clone(), caption1.clone()],
            split.linked_partners(&src_right)
        );
        assert_eq!(
            vec![src_right.clone(), caption1.clone()],
            split.linked_partners(&caption_right)
        );
        // caption1 is wholly after the cut: it leaves the source's group and joins the right
        // parts' one, but it is not itself split.
        let other = split
            .layers
            .last()
            .unwrap()
            .clips
            .iter()
            .find(|c| c.id == caption1)
            .unwrap();
        assert_eq!(13_000_000, other.start_us);
        assert_eq!(15_000_000, other.end_us());
        assert_eq!(2, split.links.len());
        let old_group = split
            .links
            .iter()
            .find(|g| g.clip_ids.contains(&"src".to_string()))
            .unwrap();
        assert_eq!(
            std::collections::BTreeSet::from(["src", caption0.as_str()]),
            ids_of(old_group)
        );
        assert_eq!(edited, *history.undo());
    }
}

#[test]
fn running_again_keeps_the_look_and_layer_and_captions_new_clips() {
    let new_id = new_id();
    let first = CreateCaptions::new(["src"])
        .ids(new_id.clone())
        .apply(&project())
        .unwrap();
    let home = first.layers.last().unwrap().id.clone();
    // A title shares the captions' layer.
    let title = Clip {
        text: Some(TextSpec::new("The end")),
        ..Clip::new("title", ClipType::Text, 40_000_000, 2_000_000)
    };
    let titled = first.clone().update_layer(&home, |mut l| {
        l.clips.push(Arc::new(title.clone()));
        l
    });
    let styled = SetCaptionLook {
        style: Some(CaptionStyle::Karaoke),
        position: Some(CaptionPosition::Top),
        scale: Some(1.5),
        ..SetCaptionLook::default()
    }
    .apply(&titled)
    .unwrap();
    let texts = styled
        .original_captions()
        .iter()
        .map(|c| (c.id.clone(), "Hello there".to_string()))
        .collect();
    let translated = TranslateCaptions::new("en", texts)
        .ids(new_id.clone())
        .apply(&styled)
        .unwrap();
    // A clip added since, with its own transcript.
    let added = Clip {
        source: Some(MediaRef::new("n", 0, 5_000_000)),
        ..Clip::new("new", ClipType::Video, 20_000_000, 5_000_000)
    };
    let heard = Transcript::new("new", "en", vec![w("Hi.", 1.0, 1.5)]);
    let mut with_clip = translated.clone().update_layer("L1", |mut l| {
        l.clips.push(Arc::new(added.clone()));
        l
    });
    with_clip.transcripts.push(Arc::new(heard));

    let again = CreateCaptions::new(["src", "new"])
        .ids(new_id)
        .apply(&with_clip)
        .unwrap();
    // The translation goes with the captions it translated; the new ones are shown.
    assert_eq!(
        vec!["L1", home.as_str()],
        again
            .layers
            .iter()
            .map(|l| l.id.as_str())
            .collect::<Vec<_>>()
    );
    let top = again.layers.last().unwrap();
    assert!(!top.hidden);
    let captions: Vec<&Clip> = top
        .clips
        .iter()
        .filter(|c| c.r#type == ClipType::Caption)
        .map(Arc::as_ref)
        .collect();
    let others: Vec<&str> = top
        .clips
        .iter()
        .filter(|c| c.r#type != ClipType::Caption)
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(vec!["title"], others);
    assert_eq!(3, captions.len());
    assert!(captions.iter().all(|c| {
        let spec = caption(c);
        spec.style == CaptionStyle::Karaoke
            && spec.position == CaptionPosition::Top
            && spec.scale == 1.5
            && spec.language.is_empty()
    }));
    assert_eq!(2, again.links.len());
}

#[test]
fn a_look_applies_to_every_caption() {
    let edited = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let restyled = SetCaptionLook {
        style: Some(CaptionStyle::Boxed),
        position: Some(CaptionPosition::Top),
        scale: Some(3.0),
        ..SetCaptionLook::default()
    }
    .apply(&edited)
    .unwrap();
    let captions: Vec<&CaptionSpec> = restyled
        .layers
        .last()
        .unwrap()
        .clips
        .iter()
        .map(|c| caption(c))
        .collect();
    assert!(
        captions
            .iter()
            .all(|c| c.style == CaptionStyle::Boxed && c.position == CaptionPosition::Top)
    );
    assert!(
        captions
            .iter()
            .all(|c| c.scale == SetCaptionLook::MAX_SCALE)
    );
}

#[test]
fn captions_stay_long_enough_to_read() {
    let edited = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let captions = &edited.layers.last().unwrap().clips;
    // "Lisbon." ends at 12 s on the timeline; held half a second, the caption would leave a gap
    // of half a second before the next one, which only flickers, so it stays on.
    assert_eq!(captions[1].start_us, captions[0].end_us());
    // "unreal" ends at 14.5 s; the last caption holds half a second more.
    assert_eq!(15_000_000, captions[1].end_us());
    assert!(
        captions
            .iter()
            .all(|c| c.duration_us >= CaptionSegments::MIN_SHOWN_US)
    );
}

// #414 (ideaconnect/clipra#414): a run again over captions on a locked layer is refused and
// changes nothing, instead of transcribing and throwing the result away.
#[test]
fn running_again_over_captions_on_a_locked_layer_is_refused_and_changes_nothing() {
    let first = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let home = first.layers.last().unwrap().id.clone();
    let locked = SetLayerLocked::new(home, true).apply(&first).unwrap();
    let mut history = EditHistory::new(locked.clone());
    let transcripts = vec![Transcript::new("src", "en", vec![w("Hi.", 1.0, 1.5)])];
    let command = all_of![
        SetTranscripts::new(transcripts, CaptionOptions::default()),
        CreateCaptions::new(["src"]).ids(new_id()),
    ];
    let error = history.apply(command).unwrap_err();
    assert_eq!(Reason::LayerLocked, error.reason);
    assert_eq!(locked, **history.project());
}

#[test]
fn running_again_over_a_translation_on_a_locked_layer_is_refused_and_changes_nothing() {
    let first = CreateCaptions::new(["src"])
        .ids(new_id())
        .apply(&project())
        .unwrap();
    let texts: HashMap<String, String> = first
        .original_captions()
        .iter()
        .map(|c| (c.id.clone(), "Cześć".to_string()))
        .collect();
    let translated = TranslateCaptions::new("pl", texts).apply(&first).unwrap();
    let translation_layer = translated.layers.last().unwrap().id.clone();
    let locked = SetLayerLocked::new(translation_layer, true)
        .apply(&translated)
        .unwrap();
    let mut history = EditHistory::new(locked.clone());
    let transcripts = vec![Transcript::new("src", "en", vec![w("Hi.", 1.0, 1.5)])];
    let command = all_of![
        SetTranscripts::new(transcripts, CaptionOptions::default()),
        CreateCaptions::new(["src"]).ids(new_id()),
    ];
    let error = history.apply(command).unwrap_err();
    assert_eq!(Reason::LayerLocked, error.reason);
    assert_eq!(locked, **history.project());
}
