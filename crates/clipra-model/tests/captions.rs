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

// #387: a run hears "a" (2 to 12 s of "old", a word a second) and "b" (0 to 5 s of "other"), and
// its result only goes to the clips it still fits when it ends.

const SEC: i64 = 1_000_000;

/// A video clip that plays `from` to `to` seconds of `media`, starting at `at` seconds.
fn video(id: &str, media: &str, from: i64, to: i64, at: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new(media, from * SEC, to * SEC)),
        ..Clip::new(id, ClipType::Video, at * SEC, (to - from) * SEC)
    }
}

fn asset(id: &str) -> MediaAsset {
    MediaAsset {
        duration_us: 30 * SEC,
        has_audio: true,
        ..MediaAsset::new(id, format!("file:///{id}.mp4"), MediaKind::Video)
    }
}

/// The words said from `from` to `to` seconds of `media`, one a second: "old2", "old3" and on.
fn one_a_second(media: &str, from: i64, to: i64) -> Vec<String> {
    (from..to).map(|s| format!("{media}{s}")).collect()
}

fn transcript(clip_id: &str, media: &str, from: i64, to: i64) -> Transcript {
    let words = one_a_second(media, from, to)
        .into_iter()
        .zip(from..)
        .map(|(text, s)| Word::new(text, s * SEC, s * SEC + SEC / 2))
        .collect();
    Transcript::new(clip_id, "en", words)
}

/// Ids "`prefix`0", "`prefix`1" and on: a prefix of its own for each command, so none collide.
fn numbered(prefix: &'static str) -> impl Fn() -> String + Send + Sync + 'static {
    let next = AtomicUsize::new(0);
    move || format!("{prefix}{}", next.fetch_add(1, Ordering::Relaxed))
}

/// The project as the run began: "a" from 0 to 10 s and "b" from 20 to 25 s.
fn heard_project() -> Project {
    Project {
        media: vec![asset("old"), asset("other"), asset("new")],
        layers: vec![Layer {
            clips: vec![
                Arc::new(video("a", "old", 2, 12, 0)),
                Arc::new(video("b", "other", 0, 5, 20)),
            ],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "p")
    }
}

/// `project` with captions on "a" from an earlier run.
fn captioned(mut project: Project) -> Project {
    project.transcripts.push(Arc::new(Transcript::new(
        "a",
        "en",
        vec![w("Earlier.", 3.0, 3.5)],
    )));
    CreateCaptions::new(["a"])
        .ids(numbered("earlier"))
        .apply(&project)
        .unwrap()
}

/// What the run hands back: it began on `started` and heard "a" and "b".
fn run(started: &Project) -> CaptionsIfTheyFit {
    CaptionsIfTheyFit::new(
        Arc::new(started.clone()),
        vec!["a".into(), "b".into()],
        vec![
            transcript("a", "old", 2, 12),
            transcript("b", "other", 0, 5),
        ],
        CaptionOptions::default(),
    )
    .ids(numbered("run"))
}

/// The captions made from `clip_id`, in timeline order.
fn captions_of<'a>(project: &'a Project, clip_id: &str) -> Vec<&'a Clip> {
    let mut captions: Vec<&Clip> = project
        .captions_made_from(&[clip_id.to_string()])
        .iter()
        .map(|id| project.find_clip(id).unwrap().1)
        .collect();
    captions.sort_by_key(|c| c.start_us);
    captions
}

/// The words of `clip_id`'s transcript, and those of the captions made from it.
fn says(project: &Project, clip_id: &str) -> (Vec<String>, Vec<String>) {
    let transcript = project
        .transcripts
        .iter()
        .filter(|t| t.clip_id == clip_id)
        .flat_map(|t| t.words.iter().map(|w| w.text.clone()))
        .collect();
    let captions = captions_of(project, clip_id)
        .iter()
        .flat_map(|c| caption(c).words.iter().map(|w| w.text.clone()))
        .collect();
    (transcript, captions)
}

/// [`says`] of a clip that has `transcript` and captions of `shown`.
fn both(transcript: &[String], shown: &[String]) -> (Vec<String>, Vec<String>) {
    (transcript.to_vec(), shown.to_vec())
}

/// What each video clip says, in timeline order, with the seconds of its media it plays.
fn spoken(project: &Project) -> Vec<(i64, i64, Vec<String>, Vec<String>)> {
    let mut clips: Vec<&Clip> = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .map(Arc::as_ref)
        .filter(|c| c.r#type == ClipType::Video)
        .collect();
    clips.sort_by_key(|c| c.start_us);
    clips
        .iter()
        .map(|c| {
            let (transcript, captions) = says(project, &c.id);
            let source = c.source.as_ref().unwrap();
            (
                source.in_point_us / SEC,
                source.out_point_us / SEC,
                transcript,
                captions,
            )
        })
        .collect()
}

#[test]
fn a_run_leaves_out_a_clip_replaced_while_it_ran() {
    let started = captioned(heard_project());
    let mut history = EditHistory::new(started.clone());
    let replaced = history.apply(ReplaceMedia::new("a", "new")).unwrap();
    let done = history.apply(run(&started)).unwrap();
    assert_eq!((vec![], vec!["Earlier.".to_string()]), says(&done, "a"));
    assert_eq!(captions_of(&replaced, "a"), captions_of(&done, "a"));
    let other = one_a_second("other", 0, 5);
    assert_eq!(both(&other, &other), says(&done, "b"));
    assert_eq!(replaced, history.undo());

    // With the Replace undone before the run ends, the clip gets its words.
    history.undo();
    let done = history.apply(run(&started)).unwrap();
    let old = one_a_second("old", 2, 12);
    assert_eq!(both(&old, &old), says(&done, "a"));
}

#[test]
fn a_run_leaves_no_transcript_of_a_deleted_clip() {
    let started = heard_project();
    let deleted = DeleteClip::new("a").apply(&started).unwrap();
    let done = run(&started).apply(&deleted).unwrap();
    assert!(done.transcripts.iter().all(|t| t.clip_id == "b"));
    let other = one_a_second("other", 0, 5);
    assert_eq!(both(&other, &other), says(&done, "b"));
}

#[test]
fn a_clip_trimmed_moved_or_sped_up_while_the_run_went_on_keeps_its_words() {
    let started = heard_project();
    let twice = Speed {
        rate: 2.0,
        ..Speed::default()
    };
    let edits: [(Box<dyn EditCommand>, i64); 3] = [
        (Box::new(TrimClip::new("a", Edge::Start, 2 * SEC)), 4),
        (Box::new(MoveClip::new("a", 40 * SEC)), 2),
        (Box::new(SetSpeed::new("a", twice)), 2),
    ];
    let heard = one_a_second("old", 2, 12);
    for (edit, first_played) in edits {
        let edited = edit.apply(&started).unwrap();
        let mut command = run(&started);
        command.options.highlight_words = !command.options.highlight_words;
        let done = command.apply(&edited).unwrap();
        let played = one_a_second("old", first_played, 12);
        assert_eq!(both(&heard, &played), says(&done, "a"));
        assert_eq!(command.options, done.caption_options);
    }
}

#[test]
fn a_run_with_no_clip_left_is_refused_and_records_no_step() {
    let started = heard_project();
    let mut history = EditHistory::new(started.clone());
    history.apply(ReplaceMedia::new("a", "new")).unwrap();
    let before = history.apply(DeleteClip::new("b")).unwrap();
    let mut command = run(&started);
    command.options.highlight_words = !command.options.highlight_words;
    let refused = history.apply(command).unwrap_err();
    assert_eq!(Reason::ClipNotFound, refused.reason);
    assert_eq!(before, *history.project());
    // The two edits are all there is to undo.
    history.undo();
    history.undo();
    assert!(!history.can_undo());
}

#[test]
fn a_clip_cut_while_the_run_went_on_gets_the_words_of_every_part() {
    let started = heard_project();
    let cuts: [fn(&Project) -> Project; 4] = [
        |p| {
            let split = SplitClip::new("a", 4 * SEC).ids(numbered("cut"));
            split.apply(p).unwrap()
        },
        |p| {
            let range = 3 * SEC..=5 * SEC;
            let cut = CutTimeRanges::new(vec![range]).ids(numbered("cut"));
            cut.apply(p).unwrap()
        },
        |p| {
            let freeze = FreezeFrame::new("a", 4 * SEC).ids(numbered("cut"));
            freeze.apply(p).unwrap()
        },
        |p| {
            let copied = CopiedClips::of(p, &["a".to_string()]).unwrap();
            let paste = PasteClips::new(copied, 30 * SEC).ids(numbered("cut"));
            paste.apply(p).unwrap()
        },
    ];
    for cut in cuts {
        let during = spoken(&run(&started).apply(&cut(&started)).unwrap());
        let after = spoken(&cut(&run(&started).apply(&started).unwrap()));
        assert_eq!(after, during);
        // "a", the part cut off it or the copy, and "b"; a still plays no stretch of its media.
        let captioned = during
            .iter()
            .filter(|(from, to, _, captions)| from < to && !captions.is_empty())
            .count();
        assert_eq!(3, captioned, "{during:?}");
    }
}

#[test]
fn a_run_gives_no_words_to_clips_it_did_not_hear() {
    // "c" plays the same media as "a" and was there when the run began, but was not heard.
    let started = heard_project().update_layer("L1", |mut l| {
        l.clips.insert(1, Arc::new(video("c", "old", 4, 6, 12)));
        l
    });
    let mut history = EditHistory::new(started.clone());
    history
        .apply(ExtractAudio::new("a").ids(numbered("sound")))
        .unwrap();
    // The whole file added again.
    let again = asset("old").clip_at("again", 0);
    history
        .apply(AddClip::new(again, LayerTarget::NewOnTop("top".into())))
        .unwrap();
    // The same media from before "a"'s stretch into it, and from inside it to past its end.
    for (id, from, to) in [("early", 1, 6), ("late", 6, 13)] {
        let clip = video(id, "old", from, to, 0);
        history
            .apply(AddClip::new(clip, LayerTarget::NewOnTop(id.into())))
            .unwrap();
    }
    let done = history.apply(run(&started)).unwrap();
    for id in ["sound0", "again", "c", "early", "late"] {
        assert!(done.find_clip(id).is_some(), "{id}");
        assert_eq!((vec![], vec![]), says(&done, id), "{id}");
    }
    let old = one_a_second("old", 2, 12);
    assert_eq!(both(&old, &old), says(&done, "a"));
}

#[test]
fn a_part_split_off_gets_the_words_without_its_first_part() {
    let started = heard_project();
    let split = SplitClip::new("a", 4 * SEC)
        .ids(numbered("cut"))
        .apply(&started)
        .unwrap();
    let replaced = ReplaceMedia::new("a", "new").apply(&split).unwrap();
    let done = run(&started).apply(&replaced).unwrap();
    assert_eq!((vec![], vec![]), says(&done, "a"));
    let (heard, played) = (one_a_second("old", 2, 12), one_a_second("old", 6, 12));
    assert_eq!(both(&heard, &played), says(&done, "cut0"));
}

#[test]
fn a_part_of_two_heard_clips_gets_its_words_once() {
    // "twin" plays the same stretch as "a", and the run hears both.
    let mut started = heard_project();
    started.layers.push(Layer {
        clips: vec![Arc::new(video("twin", "old", 2, 12, 0))],
        ..Layer::new("L2")
    });
    let mut command = run(&started);
    command.clip_ids.push("twin".into());
    command.transcripts.push(transcript("twin", "old", 2, 12));
    let split = SplitClip::new("a", 4 * SEC)
        .ids(numbered("cut"))
        .apply(&started)
        .unwrap();
    let done = command.apply(&split).unwrap();
    let (heard, played) = (one_a_second("old", 2, 12), one_a_second("old", 6, 12));
    assert_eq!(both(&heard, &played), says(&done, "cut0"));
    let first_part = one_a_second("old", 2, 6);
    assert_eq!(both(&heard, &first_part), says(&done, "a"));
    assert_eq!(both(&heard, &heard), says(&done, "twin"));
}

#[test]
fn a_locked_captions_layer_refuses_the_run_only_while_their_clip_still_fits() {
    let started = captioned(heard_project());
    let home = started.layers.last().unwrap().id.clone();
    let locked = SetLayerLocked::new(home, true).apply(&started).unwrap();
    let mut history = EditHistory::new(locked.clone());
    let refused = history.apply(run(&started)).unwrap_err();
    assert_eq!(Reason::LayerLocked, refused.reason);
    assert_eq!(locked, **history.project());

    history.apply(ReplaceMedia::new("a", "new")).unwrap();
    let done = history.apply(run(&started)).unwrap();
    assert_eq!(captions_of(&locked, "a"), captions_of(&done, "a"));
    let other = one_a_second("other", 0, 5);
    assert_eq!(both(&other, &other), says(&done, "b"));
}
