//! `Srt` (#46), from the mobile `CaptionEditTest` and `SrtDecodeTest`: the .srt round trip,
//! reading, and decoding its bytes. The language Save .srt names (`CaptionTranslationTest`) is
//! tested in `caption_translation.rs`.

use std::sync::Arc;

use clipra_model::srt::{Cue, LegacyEncoding, Srt};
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
            clips: vec![Arc::new(video)],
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
    ];
    project.links = vec![Arc::new(LinkGroup {
        id: "g".into(),
        clip_ids: vec!["v".into(), "c1".into(), "c2".into()],
    })];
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

// `SrtDecodeTest`: decoding an .srt file's bytes, with or without a byte order mark.

const PL_CUE_1: &str = "Zażółć gęślą jaźń";
const PL_CUE_2: &str = "Łódź, środa";
const EN_CUE_1: &str = "Café, naïve";
const EN_CUE_2: &str = "déjà vu";
const ASCII_CUE_1: &str = "Hello there";
const ASCII_CUE_2: &str = "and then the train";

/// Two cues with Windows line ends, as Save .srt and real tools write.
fn srt_text(cue1: &str, cue2: &str) -> String {
    format!(
        "1\r\n00:00:01,000 --> 00:00:02,000\r\n{cue1}\r\n\r\n\
         2\r\n00:00:03,000 --> 00:00:04,000\r\n{cue2}\r\n\r\n"
    )
}

/// Checks `bytes` decode to the exact `text`, and that its cues read back as `cue1`, `cue2`.
fn assert_decodes(bytes: &[u8], text: &str, cue1: &str, cue2: &str, fallback: LegacyEncoding) {
    let decoded = Srt::decode(bytes, fallback);
    assert_eq!(text, decoded);
    let texts: Vec<String> = Srt::read(&decoded).into_iter().map(|c| c.text).collect();
    assert_eq!(vec![cue1, cue2], texts);
}

#[test]
fn utf8_without_a_mark_is_never_read_as_the_legacy_fallback() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    assert_decodes(
        text.as_bytes(),
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn utf8_with_a_mark() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(text.as_bytes());
    assert_decodes(
        &bytes,
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn utf16_le_with_a_mark() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    assert_decodes(
        &bytes,
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn utf16_be_with_a_mark() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    let mut bytes = vec![0xFE, 0xFF];
    bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    assert_decodes(
        &bytes,
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn utf16_le_without_a_mark_polish_text() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_decodes(
        &bytes,
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn windows1250_with_the_polish_fallback() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    let bytes: &[u8] =
        b"1\r\n00:00:01,000 --> 00:00:02,000\r\nZa\xBF\xF3\xB3\xE6 g\xEA\x9Cl\xB9 ja\x9F\xF1\r\n\r\n\
          2\r\n00:00:03,000 --> 00:00:04,000\r\n\xA3\xF3d\x9F, \x9Croda\r\n\r\n";
    assert_decodes(
        bytes,
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn windows1252_with_the_default_fallback() {
    let text = srt_text(EN_CUE_1, EN_CUE_2);
    let bytes: &[u8] = b"1\r\n00:00:01,000 --> 00:00:02,000\r\nCaf\xE9, na\xEFve\r\n\r\n\
          2\r\n00:00:03,000 --> 00:00:04,000\r\nd\xE9j\xE0 vu\r\n\r\n";
    assert_decodes(
        bytes,
        &text,
        EN_CUE_1,
        EN_CUE_2,
        LegacyEncoding::Windows1252,
    );
}

#[test]
fn utf16_le_without_a_mark_ascii_only() {
    let text = srt_text(ASCII_CUE_1, ASCII_CUE_2);
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_decodes(
        &bytes,
        &text,
        ASCII_CUE_1,
        ASCII_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn utf16_be_without_a_mark() {
    let text = srt_text(PL_CUE_1, PL_CUE_2);
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    assert_decodes(
        &bytes,
        &text,
        PL_CUE_1,
        PL_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn utf8_with_one_nul_byte_inside_a_caption_is_still_read_as_utf8() {
    let with_nul = "Hel\u{0}lo there";
    let text = srt_text(with_nul, ASCII_CUE_2);
    assert_decodes(
        text.as_bytes(),
        &text,
        with_nul,
        ASCII_CUE_2,
        LegacyEncoding::Windows1250,
    );
}

#[test]
fn legacy_charset_follows_the_language() {
    assert_eq!(LegacyEncoding::Windows1250, Srt::legacy_encoding("pl"));
    assert_eq!(LegacyEncoding::Windows1250, Srt::legacy_encoding("cs"));
    assert_eq!(LegacyEncoding::Windows1252, Srt::legacy_encoding("en"));
    assert_eq!(LegacyEncoding::Windows1252, Srt::legacy_encoding("de"));
}

// Not in the mobile tests: what the decode tables and the UTF-16 fallback cover beyond
// mobile's own texts, which use only 10 bytes of the 1250 page and 3 of the 1252 page.

#[test]
fn every_byte_of_both_code_pages() {
    let bytes: Vec<u8> = (0x80u16..=0xFF).map(|b| b as u8).collect();
    let windows1250 = "\u{20AC}\u{FFFD}\u{201A}\u{FFFD}\u{201E}\u{2026}\u{2020}\u{2021}\u{FFFD}\
        \u{2030}\u{0160}\u{2039}\u{015A}\u{0164}\u{017D}\u{0179}\u{FFFD}\u{2018}\u{2019}\u{201C}\
        \u{201D}\u{2022}\u{2013}\u{2014}\u{FFFD}\u{2122}\u{0161}\u{203A}\u{015B}\u{0165}\u{017E}\
        \u{017A}\u{00A0}\u{02C7}\u{02D8}\u{0141}\u{00A4}\u{0104}\u{00A6}\u{00A7}\u{00A8}\u{00A9}\
        \u{015E}\u{00AB}\u{00AC}\u{00AD}\u{00AE}\u{017B}\u{00B0}\u{00B1}\u{02DB}\u{0142}\u{00B4}\
        \u{00B5}\u{00B6}\u{00B7}\u{00B8}\u{0105}\u{015F}\u{00BB}\u{013D}\u{02DD}\u{013E}\u{017C}\
        \u{0154}\u{00C1}\u{00C2}\u{0102}\u{00C4}\u{0139}\u{0106}\u{00C7}\u{010C}\u{00C9}\u{0118}\
        \u{00CB}\u{011A}\u{00CD}\u{00CE}\u{010E}\u{0110}\u{0143}\u{0147}\u{00D3}\u{00D4}\u{0150}\
        \u{00D6}\u{00D7}\u{0158}\u{016E}\u{00DA}\u{0170}\u{00DC}\u{00DD}\u{0162}\u{00DF}\u{0155}\
        \u{00E1}\u{00E2}\u{0103}\u{00E4}\u{013A}\u{0107}\u{00E7}\u{010D}\u{00E9}\u{0119}\u{00EB}\
        \u{011B}\u{00ED}\u{00EE}\u{010F}\u{0111}\u{0144}\u{0148}\u{00F3}\u{00F4}\u{0151}\u{00F6}\
        \u{00F7}\u{0159}\u{016F}\u{00FA}\u{0171}\u{00FC}\u{00FD}\u{0163}\u{02D9}";
    let windows1252 = "\u{20AC}\u{FFFD}\u{201A}\u{0192}\u{201E}\u{2026}\u{2020}\u{2021}\u{02C6}\
        \u{2030}\u{0160}\u{2039}\u{0152}\u{FFFD}\u{017D}\u{FFFD}\u{FFFD}\u{2018}\u{2019}\u{201C}\
        \u{201D}\u{2022}\u{2013}\u{2014}\u{02DC}\u{2122}\u{0161}\u{203A}\u{0153}\u{FFFD}\u{017E}\
        \u{0178}\u{00A0}\u{00A1}\u{00A2}\u{00A3}\u{00A4}\u{00A5}\u{00A6}\u{00A7}\u{00A8}\u{00A9}\
        \u{00AA}\u{00AB}\u{00AC}\u{00AD}\u{00AE}\u{00AF}\u{00B0}\u{00B1}\u{00B2}\u{00B3}\u{00B4}\
        \u{00B5}\u{00B6}\u{00B7}\u{00B8}\u{00B9}\u{00BA}\u{00BB}\u{00BC}\u{00BD}\u{00BE}\u{00BF}\
        \u{00C0}\u{00C1}\u{00C2}\u{00C3}\u{00C4}\u{00C5}\u{00C6}\u{00C7}\u{00C8}\u{00C9}\u{00CA}\
        \u{00CB}\u{00CC}\u{00CD}\u{00CE}\u{00CF}\u{00D0}\u{00D1}\u{00D2}\u{00D3}\u{00D4}\u{00D5}\
        \u{00D6}\u{00D7}\u{00D8}\u{00D9}\u{00DA}\u{00DB}\u{00DC}\u{00DD}\u{00DE}\u{00DF}\u{00E0}\
        \u{00E1}\u{00E2}\u{00E3}\u{00E4}\u{00E5}\u{00E6}\u{00E7}\u{00E8}\u{00E9}\u{00EA}\u{00EB}\
        \u{00EC}\u{00ED}\u{00EE}\u{00EF}\u{00F0}\u{00F1}\u{00F2}\u{00F3}\u{00F4}\u{00F5}\u{00F6}\
        \u{00F7}\u{00F8}\u{00F9}\u{00FA}\u{00FB}\u{00FC}\u{00FD}\u{00FE}\u{00FF}";
    assert_eq!(128, windows1250.chars().count());
    assert_eq!(128, windows1252.chars().count());
    assert_eq!(
        windows1250,
        Srt::decode(&bytes, LegacyEncoding::Windows1250)
    );
    assert_eq!(
        windows1252,
        Srt::decode(&bytes, LegacyEncoding::Windows1252)
    );
}

#[test]
fn an_odd_last_byte_of_utf16_reads_as_a_replacement_character() {
    assert_eq!(
        "A\u{FFFD}",
        Srt::decode(&[0xFF, 0xFE, 0x41, 0x00, 0x42], LegacyEncoding::Windows1250)
    );
}
