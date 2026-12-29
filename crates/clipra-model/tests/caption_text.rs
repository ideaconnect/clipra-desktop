//! The mobile `CaptionEditTest` (#46): retyping a word and replacing text across words
//! (`CaptionText`), and `EditCaptionWord`, `SplitCaption`, `MergeCaptions`, `ReplaceInCaptions`
//! and `ImportCaptions`. Its .srt tests are in `srt.rs`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use clipra_model::caption_text::CaptionText;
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

fn texts(line: &[Word]) -> String {
    line.iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_retyped_word_keeps_its_time_and_is_checked() {
    let retyped = CaptionText::retype(&words("up to Alfama"), 2, "Alfama!");
    assert_eq!(
        Word::with("Alfama!", 2 * SEC, 2_800_000, 1.0, WordKind::Word),
        retyped[2]
    );
    assert_eq!(words("up to Alfama")[..2], retyped[..2]);

    // Two words share the time by length; nothing takes the word out.
    let two = CaptionText::retype(&words("tram"), 0, "cable car");
    assert_eq!(
        vec!["cable", "car"],
        two.iter().map(|w| w.text.as_str()).collect::<Vec<_>>()
    );
    assert_eq!(0, two[0].start_us);
    assert_eq!(two[0].end_us, two[1].start_us);
    assert_eq!(800_000, two[1].end_us);
    assert!(CaptionText::retype(&words("tram"), 0, "  ").is_empty());
}

#[test]
fn replace_finds_parts_of_words_and_runs_over_several() {
    let line = words("Tomorrow we take the tram up to Alfama");
    assert_eq!(None, CaptionText::replace(&line, "Sintra", "x"));
    assert_eq!(vec![4..=4], CaptionText::matches(&line, "TRAM"));
    assert_eq!(vec![4..=6], CaptionText::matches(&line, "tram up to"));

    let car = CaptionText::replace(&line, "the tram", "a cable car").unwrap();
    assert_eq!("Tomorrow we take a cable car up to Alfama", texts(&car));
    // The new words fill the time of the words they replace.
    assert_eq!(3 * SEC, car[3].start_us);
    assert_eq!(4_800_000, car[5].end_us);
    assert_eq!(line[5], car[6]);

    // Part of a word, and more than once in it.
    let banana = CaptionText::replace(&words("banana split"), "an", "AN").unwrap();
    assert_eq!("bANANa split", texts(&banana));
}

// Not in the mobile tests: text beyond ASCII, where Rust and Kotlin count differently.

#[test]
fn words_share_their_time_by_kotlin_length() {
    // "żółw" is 4 long in Kotlin (UTF-16) but 7 bytes; "ok" is 2: a third of the time.
    let shared = CaptionText::words("żółw ok", 0, 600_000);
    assert_eq!(400_000, shared[0].end_us);
    assert_eq!(400_000, shared[1].start_us);
    // Polish letters match ignoring case.
    assert_eq!(
        vec![0..=0],
        CaptionText::matches(&words("ŻÓŁW idzie"), "żółw")
    );
    let replaced = CaptionText::replace(&words("Zażółć gęślą jaźń"), "GĘŚLĄ", "x").unwrap();
    assert_eq!("Zażółć x jaźń", texts(&replaced));
}

fn ids(values: &[&str]) -> impl Fn() -> String + Send + Sync + 'static {
    let queue = Mutex::new(
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<VecDeque<_>>(),
    );
    move || queue.lock().unwrap().pop_front().expect("an id")
}

fn caption(id: &str, start: i64, text: &str) -> Clip {
    Clip {
        caption: Some(CaptionSpec {
            style: CaptionStyle::Boxed,
            position: CaptionPosition::Top,
            ..CaptionSpec::new(words(text))
        }),
        ..Clip::new(
            id,
            ClipType::Caption,
            start,
            text.split(' ').count() as i64 * SEC,
        )
    }
}

// L1: the video the captions came from. L2: two captions linked to it.
fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(Clip {
                    source: Some(MediaRef::new("m", 0, 20 * SEC)),
                    ..Clip::new("v", ClipType::Video, 0, 20 * SEC)
                })],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(caption(
                        "c1",
                        6 * SEC,
                        "Tomorrow we take the tram up to Alfama",
                    )),
                    Arc::new(caption("c2", 15 * SEC, "and then the train")),
                ],
                ..Layer::new("L2")
            },
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["v".into(), "c1".into(), "c2".into()],
        })],
        ..Project::new("p", "Lisbon")
    }
}

fn spec<'a>(project: &'a Project, id: &str) -> &'a CaptionSpec {
    project.find_clip(id).unwrap().1.caption.as_ref().unwrap()
}

fn text(project: &Project, id: &str) -> String {
    spec(project, id).text()
}

fn apply_and_check_inverse(command: impl EditCommand, from: &Project) -> Project {
    let mut history = EditHistory::new(from.clone());
    let edited = history.apply(command).unwrap();
    assert_eq!(*from, *history.undo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

#[test]
fn editing_a_word_checks_it_and_an_empty_caption_goes() {
    let edited = apply_and_check_inverse(EditCaptionWord::new("c1", 7, "Alfama."), &project());
    assert_eq!(
        "Tomorrow we take the tram up to Alfama.",
        text(&edited, "c1")
    );
    assert_eq!(1.0, spec(&edited, "c1").words[7].confidence);
    // The look stays.
    assert_eq!(CaptionStyle::Boxed, spec(&edited, "c1").style);

    let mut gone = project();
    for _ in 0..4 {
        gone = EditCaptionWord::new("c2", 0, "").apply(&gone).unwrap();
    }
    assert!(gone.find_clip("c2").is_none());
    assert_eq!(1, gone.links.len());
    assert_eq!(vec!["v", "c1"], gone.links[0].clip_ids);
}

#[test]
fn a_split_caption_starts_at_its_word_and_stays_linked() {
    let split = apply_and_check_inverse(SplitCaption::new("c1", 5).ids(ids(&["c1b"])), &project());
    assert_eq!("Tomorrow we take the tram", text(&split, "c1"));
    assert_eq!("up to Alfama", text(&split, "c1b"));
    let right = split.find_clip("c1b").unwrap().1;
    assert_eq!(11 * SEC, right.start_us);
    assert_eq!(3 * SEC, right.duration_us);
    assert_eq!(0, right.caption.as_ref().unwrap().words[0].start_us);
    assert_eq!(5 * SEC, split.find_clip("c1").unwrap().1.duration_us);
    assert!(split.linked_partners("v").contains(&"c1b".to_string()));

    assert!(SplitCaption::new("c1", 0).apply(&project()).is_err());
    assert!(SplitCaption::new("c2", 4).apply(&project()).is_err());
}

// Not in the mobile tests (#338).
#[test]
fn a_split_captions_animation_goes_on_in_both_parts() {
    fn keyframes<T>(value: impl Fn(f32) -> T) -> Vec<Keyframe<T>> {
        // None on the word the caption is split at, which starts at 5 s.
        [
            (0, Easing::EaseInOut, 0.1),
            (2 * SEC, Easing::EaseInOut, 0.3),
            (6 * SEC, Easing::Linear, 0.9),
            (8 * SEC, Easing::Linear, 0.5),
        ]
        .into_iter()
        .map(|(time, easing, v)| Keyframe::with_easing(time, value(v), easing))
        .collect()
    }
    let oval = Mask {
        shape: MaskShape::Oval,
        ..Mask::default()
    };
    let old = Clip {
        transform: Keyframed::with_keyframes(
            Transform::default(),
            keyframes(|x| Transform {
                x,
                ..Transform::default()
            }),
        ),
        opacity: Keyframed::with_keyframes(1.0, keyframes(|x| x)),
        mask: Some(oval.clone()),
        mask_keyframes: keyframes(|x| Mask { x, ..oval.clone() }),
        ..project().find_clip("c1").unwrap().1.clone()
    };
    let animated = project().replace_clip(&old);
    let split = apply_and_check_inverse(SplitCaption::new("c1", 5).ids(ids(&["c1b"])), &animated);
    for (id, from) in [("c1", 0), ("c1b", 5 * SEC)] {
        let part = split.find_clip(id).unwrap().1;
        for time in (0..=part.duration_us).step_by(100_000) {
            assert_eq!(
                old.transform_at(from + time),
                part.transform_at(time),
                "{id} at {time}"
            );
            assert_eq!(
                old.opacity_at(from + time),
                part.opacity_at(time),
                "{id} at {time}"
            );
            assert_eq!(
                old.mask_at(from + time),
                part.mask_at(time),
                "{id} at {time}"
            );
        }
    }
    assert_eq!(
        animated,
        apply_and_check_inverse(MergeCaptions::new("c1"), &split)
    );
}

#[test]
fn merging_joins_the_next_caption_with_its_times() {
    let merged = apply_and_check_inverse(MergeCaptions::new("c1"), &project());
    assert!(merged.find_clip("c2").is_none());
    let clip = merged.find_clip("c1").unwrap().1;
    assert_eq!(6 * SEC, clip.start_us);
    assert_eq!(13 * SEC, clip.duration_us);
    assert_eq!(
        "Tomorrow we take the tram up to Alfama and then the train",
        clip.caption.as_ref().unwrap().text()
    );
    // "and" was at 15 s on the timeline: 9 s into the merged caption.
    assert_eq!(9 * SEC, clip.caption.as_ref().unwrap().words[8].start_us);
    assert!(MergeCaptions::new("c2").apply(&project()).is_err());
}

#[test]
fn replace_all_is_one_step_over_every_caption() {
    let replaced = apply_and_check_inverse(ReplaceInCaptions::new("the", "THE"), &project());
    assert_eq!(
        "Tomorrow we take THE tram up to Alfama",
        text(&replaced, "c1")
    );
    assert_eq!("and THEn THE train", text(&replaced, "c2"));
    // Nothing found, nothing changes.
    assert_eq!(
        project(),
        ReplaceInCaptions::new("Sintra", "x")
            .apply(&project())
            .unwrap()
    );
}

#[test]
fn imported_captions_replace_the_old_ones_with_their_look() {
    let cues = vec![
        Cue::new(SEC, 4 * SEC, "We finally made it"),
        // Overlaps the next: it ends where that one starts.
        Cue::new(5 * SEC, 9 * SEC, "to Lisbon"),
        Cue::new(8 * SEC, 10 * SEC, "today"),
    ];
    let imported = apply_and_check_inverse(
        ImportCaptions::new(cues.clone()).ids(ids(&["a", "b", "c", "L9"])),
        &project(),
    );
    assert!(imported.find_clip("c1").is_none());
    let on_l2: Vec<&Layer> = imported.layers.iter().filter(|l| l.id == "L2").collect();
    assert_eq!(1, on_l2.len());
    let layer = on_l2[0];
    assert_eq!(
        vec!["a", "b", "c"],
        layer
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(3 * SEC, layer.clips[1].duration_us);
    let first = layer.clips[0].caption.as_ref().unwrap();
    assert_eq!(CaptionStyle::Boxed, first.style);
    assert_eq!(CaptionPosition::Top, first.position);
    assert_eq!(
        vec!["We", "finally", "made", "it"],
        first
            .words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(3 * SEC, first.words.last().unwrap().end_us);
    assert_eq!(
        cues.iter().map(|c| c.text.clone()).collect::<Vec<_>>(),
        Srt::cues(&imported)
            .into_iter()
            .map(|c| c.text)
            .collect::<Vec<_>>()
    );

    // With no captions yet, they go on a new layer at the top.
    let mut bare = project();
    bare.layers.truncate(1);
    bare.links.clear();
    let fresh = ImportCaptions::new(cues)
        .ids(ids(&["a", "b", "c", "L9"]))
        .apply(&bare)
        .unwrap();
    assert_eq!("L9", fresh.layers.last().unwrap().id);
    assert!(ImportCaptions::new(Vec::new()).apply(&project()).is_err());
}
