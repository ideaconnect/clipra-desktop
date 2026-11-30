//! `CaptionSegments` (#45), from the mobile `CaptionCommandsTest`: the tests of how words
//! become captions. The tests of `CreateCaptions`, `DeleteClip`, `MoveClip`, `SplitClip` and
//! `SetCaptionLook` on captions are ported with the edit commands.

use clipra_model::captions::{CaptionSegments, CaptionStyles};
use clipra_model::*;

fn w(text: &str, start: f64, end: f64) -> Word {
    Word::new(text, (start * 1e6) as i64, (end * 1e6) as i64)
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
