//! The mobile `CaptionTranslationTest`: captions in more languages (#47), the language chips,
//! the language Save .srt names, and sentences sent to the translator and shared back.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use clipra_model::srt::Srt;
use clipra_model::*;

/// The test's ids, "t0", "t1" and on, shared by every command given a clone.
fn new_id() -> impl Fn() -> String + Clone + Send + Sync + 'static {
    let ids = Arc::new(AtomicUsize::new(0));
    move || format!("t{}", ids.fetch_add(1, Ordering::Relaxed))
}

fn caption(id: &str, start: i64, duration: i64, words: &[&str]) -> Clip {
    Clip {
        caption: Some(CaptionSpec {
            style: CaptionStyle::Karaoke,
            ..CaptionSpec::new(
                words
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Word::new(*t, i as i64 * 100_000, (i as i64 + 1) * 100_000))
                    .collect(),
            )
        }),
        ..Clip::new(id, ClipType::Caption, start, duration)
    }
}

fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(Clip {
                    source: Some(MediaRef::new("m", 0, 10_000_000)),
                    ..Clip::new("src", ClipType::Video, 0, 10_000_000)
                })],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(caption("c1", 0, 2_000_000, &["We", "made", "it"])),
                    Arc::new(caption("c2", 3_000_000, 1_000_000, &["Hello"])),
                ],
                ..Layer::new("L2")
            },
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["src".into(), "c1".into(), "c2".into()],
        })],
        transcripts: vec![Arc::new(Transcript::new("src", "en", Vec::new()))],
        ..Project::new("p", "Lisbon")
    }
}

fn texts(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(id, text)| (id.to_string(), text.to_string()))
        .collect()
}

fn polish() -> HashMap<String, String> {
    texts(&[("c1", "Udało nam się"), ("c2", "Cześć")])
}

fn ids<'a>(clips: impl IntoIterator<Item = &'a Clip>) -> Vec<&'a str> {
    clips.into_iter().map(|c| c.id.as_str()).collect()
}

#[test]
fn a_translation_is_a_copy_of_the_captions_on_a_new_layer_shown_instead_of_them() {
    let edited = TranslateCaptions::new("pl", polish())
        .ids(new_id())
        .apply(&project())
        .unwrap();

    assert_eq!(3, edited.layers.len());
    let translated = &edited.layers.last().unwrap().clips;
    assert_eq!(
        vec![0, 3_000_000],
        translated.iter().map(|c| c.start_us).collect::<Vec<_>>()
    );
    assert_eq!(
        vec![2_000_000, 1_000_000],
        translated.iter().map(|c| c.duration_us).collect::<Vec<_>>()
    );
    let spec = |c: &Clip| c.caption.clone().unwrap();
    assert_eq!(
        vec!["Udało nam się", "Cześć"],
        translated
            .iter()
            .map(|c| spec(c).text())
            .collect::<Vec<_>>()
    );
    assert!(translated.iter().all(|c| spec(c).language == "pl"));
    // The look is the original's; the words share the caption's time by length.
    assert_eq!(CaptionStyle::Karaoke, spec(&translated[0]).style);
    assert_eq!(2_000_000, spec(&translated[0]).words.last().unwrap().end_us);
    // In step with the source: same link group.
    let partners = edited.linked_partners("src");
    assert!(translated.iter().all(|c| partners.contains(&c.id)));
    // The translation shows; the captions as heard hide.
    assert!(edited.layers[1].hidden);
    assert!(!edited.layers[2].hidden);
    assert_eq!(Some("pl".to_string()), edited.shown_caption_language());
    assert_eq!(vec!["pl"], edited.translated_caption_languages());
    assert_eq!(Some("en".to_string()), edited.spoken_caption_language());
}

#[test]
fn the_chips_switch_between_languages() {
    let translated = TranslateCaptions::new("pl", polish())
        .ids(new_id())
        .apply(&project())
        .unwrap();

    let heard = ShowCaptionLanguage::new("").apply(&translated).unwrap();
    assert!(!heard.layers[1].hidden);
    assert!(heard.layers[2].hidden);
    assert_eq!(Some(String::new()), heard.shown_caption_language());
    // The layer with the video is left alone.
    assert!(!heard.layers[0].hidden);
    assert_eq!(vec!["c1", "c2"], ids(heard.captions_in("")));
}

#[test]
fn translating_again_replaces_the_earlier_translation() {
    let new_id = new_id();
    let first = TranslateCaptions::new("pl", polish())
        .ids(new_id.clone())
        .apply(&project())
        .unwrap();
    let again = TranslateCaptions::new("pl", texts(&[("c1", "Jesteśmy")]))
        .ids(new_id)
        .apply(&first)
        .unwrap();

    assert_eq!(3, again.layers.len());
    assert_eq!(
        vec!["Jesteśmy"],
        again
            .captions_in("pl")
            .iter()
            .map(|c| c.caption.as_ref().unwrap().text())
            .collect::<Vec<_>>()
    );
    // The replaced copies leave the link group: the source, two captions and one copy.
    assert_eq!(1, again.links.len());
    assert_eq!(4, again.links[0].clip_ids.len());
}

#[test]
fn making_the_captions_again_takes_the_translations_with_them() {
    let new_id = new_id();
    let translated = TranslateCaptions::new("pl", polish())
        .ids(new_id.clone())
        .apply(&project())
        .unwrap();
    assert_eq!(4, translated.linked_partners("src").len());

    let again = CreateCaptions::new(["src"])
        .ids(new_id)
        .apply(&translated)
        .unwrap();

    assert!(again.captions_in("pl").is_empty());
    assert!(again.captions_in("").is_empty());
}

#[test]
fn save_srt_names_the_language_it_writes() {
    let project = project();
    // The captions as heard are in the transcript's language.
    assert_eq!(Some("en".to_string()), Srt::language(&project));
    let translated = TranslateCaptions::new("pl", polish())
        .ids(new_id())
        .apply(&project)
        .unwrap();
    assert_eq!(Some("pl".to_string()), Srt::language(&translated));
    assert_eq!("Cześć", Srt::cues(&translated).last().unwrap().text);
    assert_eq!(
        Some("en".to_string()),
        Srt::language(&ShowCaptionLanguage::new("").apply(&translated).unwrap())
    );
    // No caption layer shows: Save .srt writes the captions as heard.
    let mut all_hidden = translated.clone();
    for layer in &mut all_hidden.layers {
        layer.hidden = true;
    }
    assert_eq!(Some("en".to_string()), Srt::language(&all_hidden));
    // Captions imported from an .srt file have no transcript that says.
    let mut imported = project.clone();
    imported.transcripts.clear();
    assert_eq!(None, Srt::language(&imported));
    let mut untranscribed = translated.clone();
    untranscribed.transcripts.clear();
    assert_eq!(Some("pl".to_string()), Srt::language(&untranscribed));
}

#[test]
fn captions_are_translated_as_whole_sentences() {
    // As Whisper split a Polish talk into captions.
    let texts = [
        "Witam Was na moim kanale.",
        "I tutaj pewne wyjaśnienie, bo",
        "chociaż będziemy rozmawiać o",
        "rzeczy technicznej,",
        "technologicznej, to dlaczego ona",
        "trafia do sekcji tips a nie tech.",
        "Bo w sekcji tech",
    ];
    assert_eq!(vec![0..=0, 1..=5, 6..=6], CaptionSentences::group(&texts));
}

#[test]
fn a_translated_sentence_is_shared_over_its_captions_by_length() {
    let pieces = CaptionSentences::split(
        "And here is an explanation, because although we will talk about technical things",
        &[29, 28, 19],
    );
    assert_eq!(
        vec![
            "And here is an explanation,",
            "because although we will talk",
            "about technical things",
        ],
        pieces
    );
    // Every caption keeps a word while there are words enough.
    assert_eq!(
        vec!["Yes", "no", "maybe"],
        CaptionSentences::split("Yes no maybe", &[40, 1, 1])
    );
    assert_eq!(vec!["Yes", ""], CaptionSentences::split("Yes", &[5, 5]));
}
