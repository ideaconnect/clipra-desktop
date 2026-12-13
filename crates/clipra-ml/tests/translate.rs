//! Marian on the machine (mobile #47, ADR 0005, mobile ADR 0007), as the mobile `MarianTest`
//! and `ChrfTest` check it: English to Polish with Mozilla's model.
//!
//! Each line is compared as a whole with what the model gives on x86-64, by chrF ([`chrf`]).
//! The int8 products are computed differently on other CPUs, so a machine may pick another word
//! now and then ("jedzimy" for "jedziemy", mobile #202). That costs a few points, while a broken
//! path, an untranslated line or another line's translation falls far below
//! [`SAME_TRANSLATION`].
//!
//! The model lives in the dev cache, in the `ModelStore` layout (`$CLIPRA_DEV_CACHE`, default
//! `~/.cache/clipra-dev`, then `models/`). With `CLIPRA_FETCH_MODELS=1` the test downloads it
//! there from Mozilla's registry. Without it, or in a build without Marian, the Marian test
//! skips with a message; the chrF tests need no model.

use std::path::PathBuf;
use std::time::Instant;

use clipra_ml::{
    CaptionTranslator, LineTranslator, Marian, ModelCatalog, ModelDownloader, ModelStore,
};

/// chrF (Popović, 2015) as sacrebleu computes it by default, chrF2: character n-grams of 1 to 6
/// with whitespace left out, precision and recall averaged over the orders, then their F-score
/// with recall weighted twice as much (beta 2). The score runs from 0 to 100. Ported from the
/// mobile `Chrf`.
fn chrf(hypothesis: &str, reference: &str) -> f64 {
    const ORDER: usize = 6;
    const BETA: f64 = 2.0;
    let chars = |text: &str| -> Vec<char> { text.chars().filter(|c| !c.is_whitespace()).collect() };
    fn ngrams(chars: &[char], n: usize) -> std::collections::HashMap<&[char], usize> {
        let mut counts = std::collections::HashMap::new();
        if chars.len() >= n {
            for start in 0..=chars.len() - n {
                *counts.entry(&chars[start..start + n]).or_default() += 1;
            }
        }
        counts
    }
    let (found_chars, wanted_chars) = (chars(hypothesis), chars(reference));
    let (mut precision, mut recall, mut orders) = (0.0, 0.0, 0);
    for n in 1..=ORDER {
        let found = ngrams(&found_chars, n);
        let wanted = ngrams(&wanted_chars, n);
        if found.is_empty() || wanted.is_empty() {
            continue;
        }
        let matches: usize = found
            .iter()
            .map(|(gram, &count)| count.min(wanted.get(gram).copied().unwrap_or(0)))
            .sum();
        precision += matches as f64 / found.values().sum::<usize>() as f64;
        recall += matches as f64 / wanted.values().sum::<usize>() as f64;
        orders += 1;
    }
    if orders == 0 {
        return 0.0;
    }
    precision /= f64::from(orders);
    recall /= f64::from(orders);
    if precision + recall == 0.0 {
        return 0.0;
    }
    let factor = BETA * BETA;
    100.0 * (1.0 + factor) * precision * recall / (factor * precision + recall)
}

/// The lowest score that still counts as the same translation. Of 32 lines translated with the
/// same model on a Galaxy S9 (arm64) and an x86-64 emulator, the 12 that came out differently
/// scored 64.6 to 99.4 against each other. Against the right line, another line's translation
/// scored at most 26.6, the untranslated English line at most 23.6 and an empty line 0.
const SAME_TRANSLATION: f64 = 50.0;

const LISBON: &str = "W końcu docieliśmy do Lizbonie";
const LIGHT: &str = "Światło tutaj jest nierealne";
const TRAM: &str = "Jutro jedziemy tramwajem do Alfamy 🚋";

/// Captions and what the model makes of them on x86-64. These are the model's own
/// translations, mistakes included ("docieliśmy do Lizbonie"): the test checks that Marian runs
/// the model right, not how well the model translates.
const LINES: [(&str, &str); 3] = [
    ("We finally made it to Lisbon", LISBON),
    ("The light here is unreal", LIGHT),
    ("Tomorrow we're taking the tram up to Alfama 🚋", TRAM),
];

#[test]
fn chrf_scores_as_sacrebleu_does() {
    // sacrebleu 2.6.0: CHRF().sentence_score(hypothesis, [reference]).score
    assert!((chrf(LIGHT, LIGHT) - 100.0).abs() < 1e-9);
    assert!((chrf("Jutro jedzimy tramwajem do Alfamy 🚋", TRAM) - 87.9301).abs() < 1e-4);
    assert!((chrf("Tomorrow we're taking the tram up to Alfama 🚋", TRAM) - 23.5843).abs() < 1e-4);
    assert!((chrf(LISBON, LIGHT) - 7.3868).abs() < 1e-4);
    assert!((chrf("ab", "abc") - 63.6364).abs() < 1e-4);
    assert_eq!(0.0, chrf("", LIGHT));
    assert_eq!(0.0, chrf(" ", ""));
}

#[test]
fn chrf_lets_the_drift_between_cpus_through() {
    // Of 32 lines translated with the same model, the ones that came out differently on a
    // Galaxy S9 (arm64) and on an x86-64 emulator.
    let drift = [
        ("Jutro jedzimy tramwajem do Alfamy 🚋", TRAM),
        (
            "Nie zapomnij polubić i subskrybować",
            "Nie zapomnij polubić i zapisać się",
        ),
        (
            "Pogoda była straszna, więc zostaliśmy w środku przez cały dzień",
            "Pogoda była straszna, więc zostaliśmy w środku cały dzień",
        ),
        (
            "Muzeum otwiera się o dziewiątem i zamyka o szóstej",
            "Muzeum otwiera się o dziewiąte, zamyka o szóstej",
        ),
        (
            "Będziemy dziś razem gotować kolację",
            "Będziemy razem gotować kolację",
        ),
        (
            "Dziękuję bardzo za oglądanie",
            "Dziękuję bardzo za obejrzanie",
        ),
        (
            "Nasz pociąg został opóźniony o czety minuty",
            "Nasz pociąg został opóźniony o czety minut",
        ),
        (
            "Kupiliśmy świeży chleb i ser na targu",
            "Kupiliśmy świeży chleb i ser na rynku",
        ),
        (
            "Są przyjaciółmi od czasów szkoły podstawowej",
            "Przyjaźnią się od czasów szkoły podstawowej",
        ),
        (
            "Chciałbym zamówić dwie kawy i ciasto, proszę",
            "Chciałbym zamówić dwie kawy i ciasto",
        ),
        (
            "Do zobaczenia w następnym filmie!",
            "Do zobaczenia na następnym filmie!",
        ),
        (
            "Jecaliśmy wzdłuż wybrzeża, kiedy zaczęła się burza",
            "Jecaliśmy wzdłuż wybrzeża, gdy zaczęła się burza",
        ),
    ];
    for (arm64, x86) in drift {
        let score = chrf(arm64, x86);
        assert!(score >= SAME_TRANSLATION, "{arm64}: {score}");
    }
}

#[test]
fn chrf_catches_wrong_output() {
    let wrong = [
        // Untranslated
        ("We finally made it to Lisbon", LISBON),
        ("The light here is unreal", LIGHT),
        ("Tomorrow we're taking the tram up to Alfama 🚋", TRAM),
        // Empty
        ("", LISBON),
        ("", TRAM),
        // Another line's translation; the second pair was the closest of the 32 lines
        (LIGHT, TRAM),
        (TRAM, LISBON),
        (
            "Jeśli jutro spadnie deszcz, zamiast tego odwiedzimy zamek",
            "Moja siostra odwiedzi nas w przyszłym tygodniu",
        ),
        // Cut short and stuck on one word
        ("Jutro jedziemy", TRAM),
        ("Jutro Jutro Jutro Jutro Jutro Jutro", TRAM),
    ];
    for (output, expected) in wrong {
        let score = chrf(output, expected);
        assert!(
            score < SAME_TRANSLATION,
            "\"{output}\" for \"{expected}\": {score}"
        );
    }
}

fn dev_cache() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("CLIPRA_DEV_CACHE").or_else(|| {
        let cache = if cfg!(windows) {
            var("LOCALAPPDATA")
        } else {
            var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
        };
        cache.map(|c| c.join("clipra-dev"))
    })
}

fn fetch_allowed() -> bool {
    std::env::var("CLIPRA_FETCH_MODELS").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// The store with English to Polish installed, fetching it when allowed; `None` (with a
/// message) when it is not there.
fn store_with_english_to_polish() -> Option<ModelStore> {
    if !Marian::is_available() {
        println!("Skipped: this build has no Marian (CLIPRA_NO_MARIAN)");
        return None;
    }
    let Some(cache) = dev_cache() else {
        println!("Skipped: no cache folder for the models");
        return None;
    };
    let store = ModelStore::new(cache.join("models"));
    let model = &ModelCatalog::get().translate_en_pl;
    let complete = store.partial_bytes(model) == model.download_bytes();
    if !store.is_installed(model) && (complete || fetch_allowed()) {
        println!("Installing {} into {}", model.id, store.root().display());
        ModelDownloader::new(&store)
            .download(model, &mut |_| {}, &|| false)
            .expect("download the model");
    }
    if !store.is_installed(model) {
        println!(
            "Skipped: {} is not in {}; set CLIPRA_FETCH_MODELS=1 to download it",
            model.id,
            store.root().display()
        );
        return None;
    }
    Some(store)
}

fn assert_same_translation(expected: &str, actual: &str) {
    let score = chrf(actual, expected);
    println!("chrF {score:.1}: {actual}");
    assert!(
        score >= SAME_TRANSLATION,
        "\"{actual}\" scores chrF {score:.1} against \"{expected}\""
    );
}

#[test]
fn translates_captions_from_english_to_polish() {
    let Some(store) = store_with_english_to_polish() else {
        return;
    };
    let model = &ModelCatalog::get().translate_en_pl;
    let file = |i: usize| {
        let name = model.files().nth(i).unwrap().installed_name();
        store.file(model, name).expect("an installed file")
    };
    let lines: Vec<String> = LINES.iter().map(|(en, _)| en.to_string()).collect();
    let started = Instant::now();
    let mut marian = Marian::open(&file(0), &file(1), &file(2), 1).expect("load the model");
    println!("loaded in {} ms", started.elapsed().as_millis());
    let started = Instant::now();
    let polish = marian.translate(&lines).expect("translate");
    println!(
        "{} lines in {} ms",
        lines.len(),
        started.elapsed().as_millis()
    );
    assert_eq!(lines.len(), polish.len());
    for (actual, (_, expected)) in polish.iter().zip(LINES) {
        assert_same_translation(expected, actual);
    }
    // A second model in the same process, as a pair through English loads two. Without Marian
    // (`CLIPRA_NO_MARIAN=1`) `Marian` has no `Drop`, and clippy calls this drop a no-op.
    #[cfg_attr(not(clipra_marian), allow(clippy::drop_non_drop))]
    drop(marian);
    let translator = CaptionTranslator::new(&store);
    assert!(translator.is_ready("en", "pl"));
    let again = translator
        .translate(&lines[..1], "en", "pl", &|| false)
        .expect("translate again");
    assert_same_translation(LINES[0].1, &again[0]);
}
