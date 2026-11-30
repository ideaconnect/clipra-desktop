//! Text clips (#31) and their animations in and out (#33): Polish letters in every bundled
//! font, sharp text at 4K (ported from the mobile `TextRenderTest`), the letters at moments of
//! their animations, and the cache.

mod common;

use clipra_model::animations::TextMotion;
use clipra_model::{TextColors, TextFonts, TextSpec};
use clipra_text::fonts::Family;
use clipra_text::layout::{Face, Layouter};
use common::{Image, gpu, read};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;

fn day_two() -> TextSpec {
    TextSpec {
        font: TextFonts::BRICOLAGE.into(),
        weight: 800,
        size: 0.2,
        color: TextColors::WHITE,
        background: Some(TextColors::BLACK),
        ..TextSpec::new("DAY TWO")
    }
}

fn render(gpu: &common::Gpu, spec: &TextSpec, motion: Option<&TextMotion>) -> Image {
    let texture = gpu
        .text(|t| t.render_text(spec, true, WIDTH, HEIGHT, motion))
        .expect("draw the text");
    read(gpu, &texture)
}

/// Pixels lit by the white letters on the black card.
fn lit(image: &Image) -> usize {
    image.count(0.0, 1.0, |r, _, _| r > 128)
}

/// The middle of the lit pixels, in pixels.
fn centre(image: &Image) -> (f32, f32) {
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
    for y in 0..image.height {
        for x in 0..image.width {
            if image.rgb(x, y)[0] > 128 {
                sx += x as f32;
                sy += y as f32;
                n += 1.0;
            }
        }
    }
    (sx / n, sy / n)
}

#[test]
fn every_font_has_the_polish_letters() {
    let mut layouter = Layouter::new();
    for family in [Family::Bricolage, Family::Geist, Family::GeistMono] {
        for letter in "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ".chars() {
            let shaped = layouter.shape(
                &letter.to_string(),
                Face {
                    family,
                    weight: 400,
                    size: 20.0,
                },
            );
            let glyphs: Vec<u32> = shaped
                .runs
                .iter()
                .flat_map(|r| r.glyphs.iter().map(|g| g.id))
                .collect();
            assert!(
                !glyphs.is_empty() && glyphs.iter().all(|&id| id != 0),
                "{family:?} lacks {letter}"
            );
        }
    }
}

#[test]
fn polish_text_draws_its_letters() {
    let Some(gpu) = gpu() else { return };
    let spec = TextSpec {
        font: TextFonts::BRICOLAGE.into(),
        weight: 800,
        ..TextSpec::new("Zażółć gęślą jaźń")
    };
    let texture = gpu
        .text(|t| t.render_text(&spec, true, 1080, 1920, None))
        .expect("draw the text");
    let text = read(gpu, &texture);
    // White letters on the black card: a fair share of the middle band is lit.
    let lit = (0..1080).filter(|&x| text.rgb(x, 960)[0] > 200).count();
    assert!(lit > 40, "lit {lit}");
}

#[test]
fn text_is_drawn_at_four_k_and_stays_sharp() {
    let Some(gpu) = gpu() else { return };
    let spec = TextSpec {
        size: 0.3,
        weight: 400,
        ..TextSpec::new("IIII")
    };
    let texture = gpu
        .text(|t| t.render_text(&spec, true, 3840, 2160, None))
        .expect("draw the text");
    assert_eq!((texture.width(), texture.height()), (3840, 2160));
    let card = read(gpu, &texture);
    // Each stroke edge is at most two pixels of antialiasing.
    let y = 1080;
    let mut strokes = 0;
    let mut light = card.rgb(0, y)[0] > 128;
    for x in 1..card.width {
        let now = card.rgb(x, y)[0] > 128;
        if now != light {
            strokes += 1;
        }
        light = now;
    }
    let soft = (0..card.width)
        .filter(|&x| (40..=215).contains(&card.rgb(x, y)[0]))
        .count();
    assert!(strokes > 0, "no strokes");
    assert!(soft <= strokes * 2, "soft {soft} for {strokes} edges");
}

#[test]
fn text_over_video_is_clear_around_its_letters() {
    let Some(gpu) = gpu() else { return };
    let texture = gpu
        .text(|t| t.render_text(&day_two(), false, WIDTH, HEIGHT, None))
        .expect("draw the text");
    let text = read(gpu, &texture);
    assert_eq!(text.get(5, 5), [0, 0, 0, 0]);
    // Straight alpha: an opaque letter is white, and its antialiased edge is still white.
    let opaque = text.data.as_chunks::<4>().0.iter().filter(|p| p[3] == 255);
    assert!(opaque.clone().count() > 500);
    assert!(opaque.into_iter().all(|p| p[..3] == [255, 255, 255]));
    let edge = text
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] > 30 && p[3] < 220);
    assert!(edge.clone().count() > 50);
    assert!(edge.into_iter().all(|p| p[0] > 245), "edges stay white");
}

#[test]
fn typewriter_shows_the_first_letters() {
    let Some(gpu) = gpu() else { return };
    let spec = day_two();
    let still = lit(&render(gpu, &spec, None));
    let typed = |p| {
        lit(&render(
            gpu,
            &spec,
            Some(&TextMotion::new("typewriter", p, false)),
        ))
    };
    assert_eq!(typed(0.0), 0);
    let (third, two_thirds) = (typed(0.34), typed(0.67));
    assert!(0 < third && third < two_thirds && two_thirds < still);
    assert_eq!(typed(1.0), still);
    // The first letters show first: the lit part sits left of the whole text's middle.
    let partial = render(
        gpu,
        &spec,
        Some(&TextMotion::new("typewriter", 0.34, false)),
    );
    assert!(centre(&partial).0 < WIDTH as f32 / 2.0 - 50.0);
}

#[test]
fn whole_text_animations_move_and_fade_it() {
    let Some(gpu) = gpu() else { return };
    let spec = day_two();
    let still = render(gpu, &spec, None);
    let (cx, cy) = centre(&still);
    let at = |id: &str, p: f32, exit: bool| render(gpu, &spec, Some(&TextMotion::new(id, p, exit)));

    // Nothing at the start of a fade up, a pop or a slide; all there at the end.
    for id in ["fade_up", "pop", "slide"] {
        assert_eq!(lit(&at(id, 0.0, false)), 0, "{id} in at 0");
        assert_eq!(at(id, 1.0, false), still, "{id} in at 1");
    }
    // Fade up rises into place; a bounce falls into it.
    assert!(centre(&at("fade_up", 0.3, false)).1 > cy + 2.0);
    assert!(centre(&at("bounce", 0.2, false)).1 < cy - 2.0);
    assert_eq!(at("bounce", 1.0, false), still);
    // Slide comes in from the left and goes out to the right.
    assert!(centre(&at("slide", 0.5, false)).0 < cx - 2.0);
    assert!(centre(&at("slide", 0.3, true)).0 > cx + 2.0);
    // A pop starts small; a pop out ends small.
    assert!(lit(&at("pop", 0.15, false)) < lit(&still));
    assert!(lit(&at("pop", 0.8, true)) < lit(&still));
    // Fading out halfway leaves the letters half as bright.
    let half = at("fade", 0.5, true);
    let (x, y) = (cx as u32, cy as u32);
    let brightest = (0..half.width).map(|x| half.rgb(x, y)[0]).max().unwrap();
    assert!((120..=135).contains(&brightest), "{brightest} at {x},{y}");
    assert_eq!(lit(&at("fade", 1.0, true)), 0);
}

#[test]
fn wave_lifts_each_letter_in_turn() {
    let Some(gpu) = gpu() else { return };
    let spec = day_two();
    let still = render(gpu, &spec, None);
    let wave = |p| render(gpu, &spec, Some(&TextMotion::new("wave", p, false)));
    assert_eq!(lit(&wave(0.0)), 0);
    // Early on the first letters are in and the last ones not yet.
    let early = wave(0.3);
    assert!(lit(&early) > 0);
    assert!(centre(&early).0 < centre(&still).0);
    // At the end every letter is in its place.
    let done = wave(1.0);
    assert!(common::matched(&still, &done, 8) > 0.999);
}

#[test]
fn glitch_jitters_in_bands_then_settles() {
    let Some(gpu) = gpu() else { return };
    let spec = day_two();
    let still = render(gpu, &spec, None);
    let glitch = |p| render(gpu, &spec, Some(&TextMotion::new("glitch", p, false)));
    assert_eq!(glitch(0.9), still);
    let early = glitch(0.1);
    assert_ne!(early, still);
    assert!(lit(&early) > 0);
    // A frame always glitches the same.
    assert_eq!(glitch(0.1), early);
}

#[test]
fn the_same_text_is_drawn_once() {
    let Some(gpu) = gpu() else { return };
    let spec = TextSpec {
        effect: Some("neon".into()),
        ..day_two()
    };
    let first = gpu
        .text(|t| t.render_text(&spec, true, WIDTH, HEIGHT, None))
        .expect("draw the text");
    let again = gpu
        .text(|t| t.render_text(&spec, true, WIDTH, HEIGHT, None))
        .expect("draw the text");
    assert_eq!(first, again, "the cached picture");
    let other = gpu
        .text(|t| t.render_text(&spec, false, WIDTH, HEIGHT, None))
        .expect("draw the text");
    assert_ne!(first, other);
}
