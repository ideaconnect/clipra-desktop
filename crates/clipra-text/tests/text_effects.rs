//! The 12 text effects (#32), "DAY TWO" in heavy Bricolage as on the Text board, ported from
//! the mobile `TextEffectGoldenTest`: each draws what its design tile shows (checked by its
//! colours: the orange outline, the cyan and red glitch, the yellow box and so on), and matches
//! its golden image (drawn on mobile by Android's Canvas).

mod common;

use clipra_model::{TextColors, TextEffects, TextFonts, TextSpec};
use common::{Image, gpu, read};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;

/// A mid-grey card, so shadows and light both show.
const CARD: i64 = 0xFF6E6E6E;

fn effects() -> Vec<Option<&'static str>> {
    std::iter::once(None)
        .chain(TextEffects::ALL.iter().map(|e| Some(*e)))
        .collect()
}

fn spec(effect: Option<&str>) -> TextSpec {
    TextSpec {
        font: TextFonts::BRICOLAGE.into(),
        weight: 800,
        size: 0.2,
        color: TextColors::WHITE,
        background: Some(CARD),
        effect: effect.map(str::to_owned),
        ..TextSpec::new("DAY TWO")
    }
}

fn render(gpu: &common::Gpu, spec: &TextSpec) -> Image {
    let texture = gpu
        .text(|t| t.render_text(spec, true, WIDTH, HEIGHT, None))
        .expect("draw the text");
    read(gpu, &texture)
}

fn orange(r: i32, g: i32, b: i32) -> bool {
    r > 200 && (60..=140).contains(&g) && b < 110
}

fn yellow(r: i32, g: i32, b: i32) -> bool {
    r > 230 && g > 180 && b < 120
}

fn gold(r: i32, g: i32, b: i32) -> bool {
    (110..=215).contains(&r) && (80..=170).contains(&g) && b < 40
}

fn cyan(r: i32, g: i32, b: i32) -> bool {
    r < 90 && g > 180 && b > 200
}

fn red(r: i32, g: i32, b: i32) -> bool {
    r > 200 && g < 100 && (40..=140).contains(&b)
}

fn blue(r: i32, g: i32, b: i32) -> bool {
    r < 110 && (60..=140).contains(&g) && b > 200
}

fn magenta(r: i32, g: i32, b: i32) -> bool {
    r > 140 && b > 140 && g < 110
}

fn warm_glow(r: i32, g: i32, b: i32) -> bool {
    r > 150 && g > 120 && b < r - 40
}

/// Darker than the card (a shadow).
fn dark(r: i32, g: i32, b: i32) -> bool {
    r + g + b < 3 * 0x6E - 90
}

fn white(r: i32, g: i32, b: i32) -> bool {
    r > 230 && g > 230 && b > 230
}

#[test]
fn each_effect_draws_what_its_tile_shows() {
    let Some(gpu) = gpu() else { return };
    let drawn: Vec<(Option<&str>, Image)> = effects()
        .into_iter()
        .map(|e| (e, render(gpu, &spec(e))))
        .collect();
    let get = |name: &str| {
        &drawn
            .iter()
            .find(|(e, _)| e.unwrap_or("none") == name)
            .expect("drawn")
            .1
    };
    let mut failures = Vec::new();
    let mut check = |effect: &str, what: &str, ok: bool| {
        if !ok {
            failures.push(format!("{effect}: {what}"));
        }
    };
    let none = get("none");
    let whites = none.count(0.0, 1.0, white);
    check("none", "white letters", whites > 500);
    check("none", "nothing orange", none.count(0.0, 1.0, orange) == 0);

    check(
        "outline",
        "an orange outline",
        get("outline").count(0.0, 1.0, orange) > 300,
    );
    check(
        "shadow",
        "a dark shadow",
        get("shadow").count(0.0, 1.0, dark) > 500,
    );
    check(
        "glow",
        "a yellow glow",
        get("glow").count(0.0, 1.0, warm_glow) > 500,
    );
    check(
        "neon",
        "a magenta glow",
        get("neon").count(0.0, 1.0, magenta) > 500,
    );
    let boxed = get("box");
    check("box", "a yellow box", boxed.count(0.0, 1.0, yellow) > 3000);
    check(
        "box",
        "dark letters",
        boxed.count(0.0, 1.0, |r, g, b| r < 60 && g < 60 && b < 60) > 500,
    );
    let gradient = get("gradient");
    check(
        "gradient",
        "yellow on the left",
        gradient.count(0.0, 0.4, yellow) > 100,
    );
    check(
        "gradient",
        "orange on the right",
        gradient.count(0.6, 1.0, orange) > 100,
    );
    check(
        "gradient",
        "no yellow on the right",
        gradient.count(0.75, 1.0, yellow) == 0,
    );
    let extrude = get("extrude");
    check(
        "extrude",
        "yellow letters",
        extrude.count(0.0, 1.0, yellow) > 500,
    );
    check(
        "extrude",
        "darker gold sides",
        extrude.count(0.0, 1.0, gold) > 200,
    );
    let glitch = get("glitch");
    check("glitch", "a cyan edge", glitch.count(0.0, 1.0, cyan) > 100);
    check("glitch", "a red edge", glitch.count(0.0, 1.0, red) > 100);
    // Where the plain letters are white, the hollow ones show the card.
    let hollow = get("hollow");
    let mut inside = 0;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            if none.rgb(x, y)[0] > 230 && (100..=120).contains(&hollow.rgb(x, y)[0]) {
                inside += 1;
            }
        }
    }
    check("hollow", "an empty inside", inside > whites / 3);
    check("hollow", "an outline", hollow.count(0.0, 1.0, white) > 300);
    let retro = get("retro");
    check(
        "retro",
        "yellow letters",
        retro.count(0.0, 1.0, yellow) > 500,
    );
    check(
        "retro",
        "an orange copy",
        retro.count(0.0, 1.0, orange) > 200,
    );
    check("retro", "a blue copy", retro.count(0.0, 1.0, blue) > 200);
    check(
        "marker",
        "an orange band",
        get("marker").count(0.0, 1.0, orange) > 2000,
    );
    assert!(
        failures.is_empty(),
        "effects not drawn as designed: {failures:?}"
    );
}

/// Effects whose letters are stroked. Skia's stroke of a glyph ends about 0.3 px inside
/// vello's (which is the stroke's exact width) at its outer edge, and that ring of pixels is
/// more than the per-pixel comparison allows; these compare by likeness, as the mobile tests
/// compare effects that differ at their edges, over a slightly lower per-pixel floor.
const STROKED: [&str; 2] = ["outline", "hollow"];

#[test]
fn effects_match_their_goldens() {
    let Some(gpu) = gpu() else { return };
    let mut failures = Vec::new();
    for effect in effects() {
        let name = effect.unwrap_or("none");
        let rendered = render(gpu, &spec(effect));
        let path = common::save(name, &rendered);
        let golden = common::golden(&format!("text/{name}.png")).expect("a golden");
        let matched = common::matched(&golden, &rendered, 8);
        let likeness = common::likeness(&golden, &rendered);
        println!(
            "{name}: {matched:.4} of pixels match, {likeness} ({})",
            path.display()
        );
        // As on mobile: 99% of pixels within 8 levels. Every effect also has to look alike
        // region by region (its glow, shadow or box neither missing nor misplaced).
        let floor = if STROKED.contains(&name) { 0.985 } else { 0.99 };
        if matched < floor || !likeness.within(common::Likeness::FINE) {
            failures.push(format!("{name} ({matched:.4}, {likeness})"));
        }
    }
    assert!(
        failures.is_empty(),
        "text effects off their goldens: {failures:?}"
    );
}

#[test]
fn a_box_on_a_yellow_card_is_white() {
    let Some(gpu) = gpu() else { return };
    let boxed = render(
        gpu,
        &TextSpec {
            background: Some(TextColors::YELLOW),
            color: TextColors::WHITE,
            ..spec(Some("box"))
        },
    );
    assert!(boxed.count(0.0, 1.0, |r, g, b| r > 240 && g > 240 && b > 240) > 3000);
}
