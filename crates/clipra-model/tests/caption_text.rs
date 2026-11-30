//! `CaptionText` (#46), from the mobile `CaptionEditTest`: retyping a word and replacing text
//! across words. The tests of `EditCaptionWord`, `SplitCaption`, `MergeCaptions`,
//! `ReplaceInCaptions` and `ImportCaptions` are ported with the edit commands.

use clipra_model::caption_text::CaptionText;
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
