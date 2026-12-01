//! Golden images for the caption styles (#45) on the design's sunset scene, ported from the
//! mobile `CaptionGoldenTest`: "We finally made it to Lisbon" with "Lisbon" spoken, as on the
//! CaptionsEdit board, through the compositor as preview and export draw it.

mod common;

use clipra_gpu::wgpu;
use clipra_model::{CaptionPosition, CaptionSpec, CaptionStyle, Word};
use common::{Image, gpu, read};

const WIDTH: u32 = 270;
const HEIGHT: u32 = 480;

/// "Lisbon", as on the board.
const LAST: i32 = 5;

fn words(text: &str, step_us: i64, length_us: i64) -> Vec<Word> {
    text.split(' ')
        .enumerate()
        .map(|(i, t)| Word::new(t, i as i64 * step_us, i as i64 * step_us + length_us))
        .collect()
}

fn lisbon() -> Vec<Word> {
    words("We finally made it to Lisbon", 400_000, 350_000)
}

fn cases() -> Vec<(&'static str, CaptionSpec, i32)> {
    let style = |style| CaptionSpec {
        style,
        ..CaptionSpec::new(lisbon())
    };
    vec![
        ("clean", style(CaptionStyle::Clean), LAST),
        ("boldpop", style(CaptionStyle::BoldPop), LAST),
        ("boxed", style(CaptionStyle::Boxed), LAST),
        ("karaoke", style(CaptionStyle::Karaoke), LAST),
        ("minimal", style(CaptionStyle::Minimal), LAST),
        (
            "boldpop-top-large",
            CaptionSpec {
                position: CaptionPosition::Top,
                scale: 1.6,
                ..style(CaptionStyle::BoldPop)
            },
            LAST,
        ),
        // "made" spoken: the words still to come are dimmed, over their full shadow.
        ("karaoke-midline", style(CaptionStyle::Karaoke), 2),
    ]
}

fn caption(gpu: &common::Gpu, caption: &CaptionSpec, current: i32) -> wgpu::Texture {
    gpu.text(|t| t.render_caption(caption, current, WIDTH, HEIGHT))
        .expect("draw the caption")
}

/// Bold pop at 1.6 on its golden is laid out at 28.3 px in two lines, where "WE FINALLY MADE"
/// just fits the 243 px safe width with Android's hinted advances; with the font's exact
/// advances that line is 244.5 px, so the caption shrinks one more step (25.5 px), as the
/// mobile code would with these widths. The picture is then the same caption a little smaller,
/// which per-pixel and fine likeness can't follow; it compares coarsely, and by its layout.
const SHRINKS_FURTHER: &str = "boldpop-top-large";

#[test]
fn caption_styles_match_their_goldens() {
    let Some(gpu) = gpu() else { return };
    let scene = common::upload(gpu, &common::scenes::sunset(WIDTH, HEIGHT));
    let mut failures = Vec::new();
    for (name, spec, current) in cases() {
        // Composited as on mobile, where the bitmap reaches the compositor premultiplied.
        let picture = read(gpu, &caption(gpu, &spec, current)).as_uploaded_on_mobile();
        let picture = common::upload(gpu, &picture);
        let rendered = common::composite(gpu, WIDTH, HEIGHT, &[&scene, &picture]);
        let path = common::save(&format!("caption-{name}"), &rendered);
        let golden = common::golden(&format!("captions/{name}.png")).expect("a golden");
        let matched = common::matched(&golden, &rendered, 8);
        let likeness = common::likeness(&golden, &rendered);
        println!(
            "{name}: {matched:.4} of pixels match, {likeness} ({})",
            path.display()
        );
        // As on mobile: 98% of pixels within 8 levels; and alike region by region.
        let ok = if name == SHRINKS_FURTHER {
            likeness.within(common::Likeness::COARSE)
        } else {
            matched >= 0.98 && likeness.within(common::Likeness::FINE)
        };
        if !ok {
            failures.push(format!("{name} ({matched:.4}, {likeness})"));
        }
    }
    assert!(
        failures.is_empty(),
        "captions off their goldens: {failures:?}"
    );
}

/// Bands of rows that hold letters (alpha over half), top to bottom.
fn bands(image: &Image) -> Vec<(u32, u32)> {
    let mut bands: Vec<(u32, u32)> = Vec::new();
    for y in 0..image.height {
        if (0..image.width).any(|x| image.get(x, y)[3] > 128) {
            match bands.last_mut() {
                Some((_, bottom)) if *bottom + 1 >= y => *bottom = y,
                _ => bands.push((y, y)),
            }
        }
    }
    bands
}

#[test]
fn a_large_caption_at_the_top_keeps_two_lines_there() {
    let Some(gpu) = gpu() else { return };
    let (_, large, _) = cases()
        .into_iter()
        .find(|(name, _, _)| *name == SHRINKS_FURTHER)
        .expect("the case");
    let plain = read(gpu, &caption(gpu, &CaptionSpec::new(lisbon()), LAST));
    let large = read(gpu, &caption(gpu, &large, LAST));
    let (plain, large) = (bands(&plain), bands(&large));
    // Two lines of letters (and the highlight box, which joins the second), in the top
    // quarter, taller than the plain Bold pop's.
    assert_eq!(large.len(), 2, "{large:?}");
    assert!(
        large.iter().all(|&(_, bottom)| bottom < HEIGHT / 4),
        "{large:?}"
    );
    let height = |b: &[(u32, u32)]| b[0].1 - b[0].0;
    assert!(height(&large) > height(&plain), "{large:?} {plain:?}");
}

/// Rows of `image` that hold letters.
fn rows(image: &Image) -> usize {
    (0..image.height)
        .filter(|&y| (0..image.width).any(|x| image.get(x, y)[3] > 128))
        .count()
}

#[test]
fn a_long_caption_shrinks_to_two_lines() {
    let Some(gpu) = gpu() else { return };
    let long = words(
        "Tomorrow we are taking the old yellow tram all the way up to Alfama",
        300_000,
        250_000,
    );
    let two = read(gpu, &caption(gpu, &CaptionSpec::new(long.clone()), -1));
    let free = read(
        gpu,
        &caption(
            gpu,
            &CaptionSpec {
                max_two_lines: false,
                ..CaptionSpec::new(long)
            },
            -1,
        ),
    );
    // Fewer rows hold letters when the caption is held to two lines.
    assert!(rows(&two) < rows(&free), "{} {}", rows(&two), rows(&free));
}

#[test]
fn a_caption_without_words_is_clear() {
    let Some(gpu) = gpu() else { return };
    let empty = read(gpu, &caption(gpu, &CaptionSpec::new(Vec::new()), -1));
    assert!(empty.data.iter().all(|&v| v == 0));
}

/// Edited captions (#46) are burned in as typed: a retyped word draws as if it had been right
/// from the start, and the same words draw the same picture every time (the cache holds them
/// by what they say, not by when they were drawn).
#[test]
fn a_retyped_word_draws_as_typed() {
    let Some(gpu) = gpu() else { return };
    let typed = CaptionSpec::new(lisbon());
    let mut fixed = CaptionSpec::new(words("We finally made it to Lisbn", 400_000, 350_000));
    fixed.words[5].text = "Lisbon".into();
    let typo = CaptionSpec::new(words("We finally made it to Lisbn", 400_000, 350_000));
    let a = read(gpu, &caption(gpu, &typed, LAST));
    let b = read(gpu, &caption(gpu, &fixed, LAST));
    let c = read(gpu, &caption(gpu, &typo, LAST));
    assert_eq!(common::matched(&a, &b, 0), 1.0);
    assert!(common::matched(&a, &c, 0) < 0.999);
}
