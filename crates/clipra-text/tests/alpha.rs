//! Alpha in the compositor (#382), ported from the mobile `AlphaRenderTest`
//! (ideaconnect/clipra#533). A picture from outside has straight alpha; every texture of the
//! compositor's own is premultiplied, so that empty pixels give no black to what is read next to
//! them. There are no goldens: a frame either has to stay one colour or is calculated here. The
//! numbers on the tests are the mobile methods' places in their file; 13 is the desktop's own,
//! as is 14, beside the photo decoder in `clipra-engine`.

mod common;

use std::array::from_fn;

use clipra_gpu::compositor::{
    AdjustmentDraw, ClipDraw, CutoutDraw, Draw, FillDraw, Frame, Grading, Layer, Look,
    TransitionDraw, stabilization_matrix,
};
use clipra_gpu::filter_recipes::FilterRecipes;
use clipra_gpu::passes::PersonMask;
use clipra_gpu::wgpu;
use clipra_model::geometry::ClipGeometry;
use clipra_model::stabilizing::Correction;
use clipra_model::transitions::Transitions;
use clipra_model::{
    Behind, BlendMode, ChromaKey, ColorGrade, Cutout, Effect, Mask, MaskShape, Size, TextColors,
    TextSpec, Transform,
};
use common::{Gpu, Image, gpu, read, render};

const WIDTH: u32 = 360;
const HEIGHT: u32 = 640;

const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];
const GREY: [u8; 3] = [128; 3];
const BACKGROUNDS: [(&str, [u8; 3]); 2] = [("white", WHITE), ("black", BLACK)];

/// Levels a channel may be off where the frame has to stay one colour,
const SOLID_LEVELS: i32 = 1;
/// and where the reference is calculated here.
const CALCULATED_LEVELS: i32 = 3;

/// The progress of the transitions. At a quarter, half and three quarters the frame's 360 pixels
/// move by whole pixels, so two moments between them are here too.
const PROGRESS: [f32; 5] = [0.25, 0.2512, 0.5, 0.7487, 0.75];

/// A picture as large as the frame: its pixels (straight alpha) and its texture.
struct Picture {
    image: Image,
    view: wgpu::TextureView,
}

fn picture(gpu: &Gpu, image: Image) -> Picture {
    let view = common::upload(gpu, &image).create_view(&Default::default());
    Picture { image, view }
}

/// White words as a text clip draws them, over nothing.
fn text(gpu: &Gpu, words: &str, size: f32, effect: Option<&str>) -> Picture {
    let spec = TextSpec {
        size,
        color: TextColors::WHITE,
        effect: effect.map(Into::into),
        ..TextSpec::new(words)
    };
    let texture = gpu
        .text(|t| t.render_text(&spec, false, WIDTH, HEIGHT, None))
        .expect("draw the text");
    let image = read(gpu, &texture);
    // The empty pixels have to be transparent black: with transparent white a mix that forgets
    // the alpha would still come out white.
    assert_eq!(image.get(0, 0), [0; 4]);
    let view = texture.create_view(&Default::default());
    Picture { image, view }
}

/// White letters with hard edges on nothing, as a logo's photo.
fn logo(gpu: &Gpu) -> Picture {
    text(gpu, "CLIPRA", 0.12, None)
}

fn solid_image(rgba: [u8; 4]) -> Image {
    let mut image = Image::new(WIDTH, HEIGHT);
    image
        .data
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| *p = rgba);
    image
}

fn opaque([r, g, b]: [u8; 3]) -> Image {
    solid_image([r, g, b, 255])
}

/// A white photo whose alpha falls off softly from its middle to nothing. Its empty pixels are
/// transparent black, as Android stores them.
fn soft(gpu: &Gpu) -> Picture {
    let mut image = Image::new(WIDTH, HEIGHT);
    let middle = [WIDTH as f32 / 2.0, HEIGHT as f32 / 2.0];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let away = (x as f32 - middle[0]).hypot(y as f32 - middle[1]) / middle[0];
            let alpha = (255.0 * (1.0 - away)).round().clamp(0.0, 255.0) as u8;
            if alpha > 0 {
                image.set(x, y, [255, 255, 255, alpha]);
            }
        }
    }
    picture(gpu, image)
}

/// `picture` placed by `transform`, at full opacity, Normal, with no look.
fn placed(picture: &Picture, transform: Transform) -> ClipDraw<'_> {
    let size = Size::new(WIDTH as i32, HEIGHT as i32);
    ClipDraw {
        picture: &picture.view,
        size: [WIDTH, HEIGHT],
        corners: ClipGeometry::corners(&transform, size, size).map(|p| [p.x, p.y]),
        crop: [0.0; 4],
        opacity: 1.0,
        blend: BlendMode::Normal,
        cell: None,
        look: Look::default(),
    }
}

/// `picture` filling the frame.
fn clip(picture: &Picture) -> ClipDraw<'_> {
    placed(picture, Transform::default())
}

fn looked<'a>(picture: &'a Picture, look: Look<'a>) -> ClipDraw<'a> {
    ClipDraw {
        look,
        ..clip(picture)
    }
}

fn filtered<'a>(picture: &'a Picture, effects: &'a [Effect]) -> ClipDraw<'a> {
    looked(
        picture,
        Look {
            effects,
            ..Look::default()
        },
    )
}

fn graded<'a>(picture: &'a Picture, grade: &'a ColorGrade, split: Option<f32>) -> ClipDraw<'a> {
    let grading = Grading {
        grade,
        lut: None,
        split,
    };
    looked(
        picture,
        Look {
            grade: Some(grading),
            ..Look::default()
        },
    )
}

fn cut_out<'a>(
    picture: &'a Picture,
    settings: &'a Cutout,
    mask: Option<&'a wgpu::TextureView>,
) -> ClipDraw<'a> {
    looked(
        picture,
        Look {
            cutout: Some(CutoutDraw { settings, mask }),
            ..Look::default()
        },
    )
}

/// The default chroma key, which takes nothing from a white picture.
fn keyed(behind: Behind) -> Cutout {
    Cutout {
        behind,
        color: TextColors::WHITE,
        key: Some(ChromaKey::default()),
        ..Cutout::default()
    }
}

/// `picture` steadied by a shift and a turn.
fn steadied(picture: &Picture) -> ClipDraw<'_> {
    let correction = Correction::new(0.04, 0.03, 0.1, 1.0);
    let matrix = stabilization_matrix(&correction, 1.25, WIDTH as f32 / HEIGHT as f32);
    looked(
        picture,
        Look {
            stabilization: Some(matrix),
            ..Look::default()
        },
    )
}

/// A contrast that leaves white white and moves every other level.
fn contrast() -> ColorGrade {
    ColorGrade {
        contrast: 40.0,
        ..ColorGrade::default()
    }
}

fn frame(background: [u8; 3], draw: Draw<'_>) -> Frame<'_> {
    Frame {
        background: background.map(|c| c as f32 / 255.0),
        fills: Vec::new(),
        time: 0.5,
        layers: vec![Layer { draws: vec![draw] }],
    }
}

/// The frame of `draw` alone on `background`.
fn shown(gpu: &Gpu, background: [u8; 3], draw: Draw<'_>) -> Image {
    render(gpu, WIDTH, HEIGHT, &frame(background, draw))
}

fn drawn(gpu: &Gpu, background: [u8; 3], clip: ClipDraw<'_>) -> Image {
    shown(gpu, background, Draw::Clip(clip))
}

/// The frame a linear transition from `from` to `to` shows at `progress`, timed as the mobile
/// test's: 800 ms round a cut at 1 s.
fn across<'a>(
    gpu: &Gpu,
    background: [u8; 3],
    r#type: &'a str,
    progress: f32,
    from: ClipDraw<'a>,
    to: ClipDraw<'a>,
) -> Image {
    let transition = TransitionDraw {
        r#type,
        progress,
        region: None,
        from: Some(from),
        to: Some(to),
        from_blend: BlendMode::Normal,
        to_blend: BlendMode::Normal,
    };
    let frame = Frame {
        time: 0.6 + 0.8 * progress,
        ..frame(background, Draw::Transition(Box::new(transition)))
    };
    render(gpu, WIDTH, HEIGHT, &frame)
}

/// Each pixel of `picture` over `background` at `opacity`, its colour (straight, 0 to 1) turned
/// into what `colour` says of it and the background.
fn calculated(
    background: [u8; 3],
    picture: &Image,
    opacity: f32,
    colour: impl Fn([f32; 3], [f32; 3]) -> [f32; 3],
) -> Image {
    let below = background.map(|c| c as f32 / 255.0);
    let mut out = opaque(background);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let [r, g, b, a] = picture.get(x, y).map(|c| c as f32 / 255.0);
            let top = colour([r, g, b], below);
            let [r, g, b] = from_fn(|i| {
                let mixed = below[i] + (top[i].clamp(0.0, 1.0) - below[i]) * a * opacity;
                (mixed * 255.0).round() as u8
            });
            out.set(x, y, [r, g, b, 255]);
        }
    }
    out
}

/// `picture` drawn over `background` at `opacity`.
fn over(background: [u8; 3], picture: &Image, opacity: f32) -> Image {
    calculated(background, picture, opacity, |colour, _| colour)
}

/// The rows of a test that came out further from their reference than they may.
#[derive(Default)]
struct Rows(Vec<String>);

impl Rows {
    /// Notes `name` when a channel of `actual` is more than `levels` off `expected`.
    fn row(&mut self, name: &str, expected: &Image, actual: &Image, levels: i32) {
        let (mut worst, mut far) = (0, 0);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let (a, b) = (expected.rgb(x, y), actual.rgb(x, y));
                let gap = (0..3).map(|c| (a[c] - b[c]).abs()).max().unwrap_or(0);
                worst = worst.max(gap);
                far += usize::from(gap > levels);
            }
        }
        let row = format!("{name}: {worst} levels, {far} pixels over {levels}");
        println!("{row}");
        if far > 0 {
            self.0.push(row);
        }
    }

    /// `clip` over white stays white.
    fn white(&mut self, gpu: &Gpu, name: &str, clip: ClipDraw<'_>) {
        let actual = drawn(gpu, WHITE, clip);
        self.row(name, &opaque(WHITE), &actual, SOLID_LEVELS);
    }

    fn assert_all(self) {
        assert!(self.0.is_empty(), "rows off their reference: {:#?}", self.0);
    }
}

/// 1: plain draws.
#[test]
fn soft_pictures_land_as_calculated() {
    let Some(gpu) = gpu() else { return };
    let glow = text(gpu, "Lisbon", 0.1, Some("glow"));
    let pictures = [
        ("text", &text(gpu, "Lisbon", 0.1, None)),
        ("glow", &glow),
        ("photo", &soft(gpu)),
    ];
    let mut rows = Rows::default();
    for (on, background) in BACKGROUNDS {
        for (name, picture) in pictures {
            rows.row(
                &format!("{name} on {on}"),
                &over(background, &picture.image, 1.0),
                &drawn(gpu, background, clip(picture)),
                CALCULATED_LEVELS,
            );
        }
        let half = ClipDraw {
            opacity: 0.5,
            ..clip(&glow)
        };
        rows.row(
            &format!("glow at half opacity on {on}"),
            &over(background, &glow.image, 0.5),
            &drawn(gpu, background, half),
            CALCULATED_LEVELS,
        );
    }
    rows.assert_all();
}

/// 2: the filters.
#[test]
fn white_stays_white_through_the_filters() {
    let Some(gpu) = gpu() else { return };
    let logo = logo(gpu);
    let blur = [Effect::new("blur", 1.0)];
    let mono = [Effect::new("mono", 1.0)];
    let soft_mask = Mask {
        shape: MaskShape::Oval,
        feather: 0.3,
        x: 0.5,
        y: 0.5,
        width: 0.5,
        height: 0.2,
        effect: Some("blur".into()),
        ..Mask::default()
    };
    let masked = Look {
        effects: &blur,
        mask: Some(&soft_mask),
        ..Look::default()
    };
    let turned = ClipDraw {
        look: Look {
            effects: &mono,
            ..Look::default()
        },
        ..placed(
            &logo,
            Transform {
                rotation: 20.0,
                scale: 1.5,
                ..Transform::default()
            },
        )
    };
    let mut rows = Rows::default();
    rows.white(gpu, "blur", filtered(&logo, &blur));
    rows.white(gpu, "blur in a soft mask", looked(&logo, masked));
    rows.white(gpu, "mono, turned and larger", turned);
    rows.assert_all();
}

/// 3: nobody in the masks.
#[test]
fn white_stays_white_behind_a_cut_out_person() {
    let Some(gpu) = gpu() else { return };
    let logo = logo(gpu);
    let nobody = PersonMask::new(gpu.device());
    nobody.write(
        gpu.queue(),
        &vec![0; (PersonMask::SIZE * PersonMask::SIZE) as usize],
    );
    let cutout = Cutout {
        behind: Behind::Blur,
        ..Cutout::default()
    };
    let mut rows = Rows::default();
    rows.white(
        gpu,
        "blur behind, nobody in the masks",
        cut_out(&logo, &cutout, Some(nobody.view())),
    );
    rows.assert_all();
}

/// 4: the soft photo's look.
#[test]
fn white_stays_white_through_a_soft_photos_look() {
    let Some(gpu) = gpu() else { return };
    let soft = soft(gpu);
    let grade = contrast();
    let key = keyed(Behind::LayerBelow);
    let mut rows = Rows::default();
    rows.white(gpu, "grade", graded(&soft, &grade, None));
    rows.white(gpu, "chroma key", cut_out(&soft, &key, None));
    rows.white(gpu, "steadied", steadied(&soft));
    // Half as large, so the Blur background shows round it.
    let small = placed(
        &soft,
        Transform {
            scale: 0.5,
            ..Transform::default()
        },
    );
    let fill = FillDraw {
        picture: &soft.view,
        size: small.size,
        corners: small.corners,
        crop: small.crop,
        opacity: 1.0,
        cell: None,
        look: Look::default(),
    };
    let filled = Frame {
        fills: vec![fill],
        ..frame(WHITE, Draw::Clip(small))
    };
    rows.row(
        "Blur background",
        &opaque(WHITE),
        &render(gpu, WIDTH, HEIGHT, &filled),
        SOLID_LEVELS,
    );
    rows.assert_all();
}

/// 5: Multiply.
#[test]
fn white_stays_white_under_multiply() {
    let Some(gpu) = gpu() else { return };
    let words = text(gpu, "Lisbon", 0.1, None);
    let multiplied = |opacity| ClipDraw {
        blend: BlendMode::Multiply,
        opacity,
        ..clip(&words)
    };
    let mut rows = Rows::default();
    rows.white(gpu, "multiply", multiplied(1.0));
    rows.white(gpu, "multiply at half opacity", multiplied(0.5));
    rows.assert_all();
}

/// 6: transitions.
#[test]
fn white_stays_white_across_transitions() {
    let Some(gpu) = gpu() else { return };
    let lisbon = text(gpu, "Lisbon", 0.1, None);
    let porto = text(gpu, "Porto", 0.14, None);
    // These three darken or colour on purpose.
    let on_purpose = ["fade-black", "cube", "glitch"];
    let mut rows = Rows::default();
    for r#type in Transitions::ALL {
        if on_purpose.contains(&r#type) {
            continue;
        }
        for progress in PROGRESS {
            let actual = across(gpu, WHITE, r#type, progress, clip(&lisbon), clip(&porto));
            rows.row(
                &format!("{type} at {progress}"),
                &opaque(WHITE),
                &actual,
                SOLID_LEVELS,
            );
        }
    }
    rows.assert_all();
}

/// 7: over black, where a picture that comes out too bright shows (white on white can't).
#[test]
fn a_soft_photo_comes_out_no_brighter_than_a_plain_draw() {
    let Some(gpu) = gpu() else { return };
    let soft = soft(gpu);
    let grade = contrast();
    let key = keyed(Behind::LayerBelow);
    let expected = over(BLACK, &soft.image, 1.0);
    let mut rows = Rows::default();
    for (name, clip) in [
        ("grade", graded(&soft, &grade, None)),
        ("before and after split", graded(&soft, &grade, Some(0.5))),
        ("chroma key", cut_out(&soft, &key, None)),
    ] {
        let actual = drawn(gpu, BLACK, clip);
        rows.row(name, &expected, &actual, CALCULATED_LEVELS);
    }
    rows.assert_all();
}

/// 8: a faded adjustment.
#[test]
fn a_half_faded_adjustment_leaves_grey_grey() {
    let Some(gpu) = gpu() else { return };
    let mono = [Effect::new("mono", 1.0)];
    let adjustment = AdjustmentDraw {
        opacity: 0.5,
        grade: None,
        effects: &mono,
        mask: None,
        cell: None,
    };
    let mut rows = Rows::default();
    rows.row(
        "mono",
        &opaque(GREY),
        &shown(gpu, GREY, Draw::Adjustment(adjustment)),
        SOLID_LEVELS,
    );
    rows.assert_all();
}

/// 9: a filter, a blend mode and a dissolve on soft edges, against the calculation.
#[test]
fn filters_blend_modes_and_dissolves_come_out_as_calculated() {
    let Some(gpu) = gpu() else { return };
    let glow = text(gpu, "Lisbon", 0.1, Some("glow"));
    let neon = text(gpu, "Lisbon", 0.1, Some("neon"));
    let matte = FilterRecipes::of("matte").expect("a filter").matrix;
    let through_matte = [Effect::new("matte", 1.0)];
    let hard_light = |top: [f32; 3], below: [f32; 3]| {
        from_fn(|i| {
            let (b, s) = (below[i], top[i]);
            if s <= 0.5 {
                b * 2.0 * s
            } else {
                b + (2.0 * s - 1.0) - b * (2.0 * s - 1.0)
            }
        })
    };
    let mut rows = Rows::default();
    for (on, background) in BACKGROUNDS {
        rows.row(
            &format!("glow through Matte on {on}"),
            &calculated(background, &glow.image, 1.0, |[r, g, b], _| {
                matte.apply(r, g, b)
            }),
            &drawn(gpu, background, filtered(&glow, &through_matte)),
            CALCULATED_LEVELS,
        );
        let lit = ClipDraw {
            blend: BlendMode::HardLight,
            ..clip(&glow)
        };
        rows.row(
            &format!("glow with Hard light on {on}"),
            &calculated(background, &glow.image, 1.0, hard_light),
            &drawn(gpu, background, lit),
            CALCULATED_LEVELS,
        );
        for progress in PROGRESS {
            let actual = across(
                gpu,
                background,
                "dissolve",
                progress,
                clip(&glow),
                clip(&neon),
            );
            rows.row(
                &format!("dissolve at {progress} on {on}"),
                &dissolved(background, &glow.image, &neon.image, progress),
                &actual,
                CALCULATED_LEVELS,
            );
        }
    }
    rows.assert_all();
}

/// `from` and `to`, each at its share, added up over `background`.
fn dissolved(background: [u8; 3], from: &Image, to: &Image, progress: f32) -> Image {
    let below = background.map(|c| c as f32 / 255.0);
    let mut out = opaque(background);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let a = from.get(x, y).map(|c| c as f32 / 255.0);
            let b = to.get(x, y).map(|c| c as f32 / 255.0);
            let (left, right) = (a[3] * (1.0 - progress), b[3] * progress);
            let [r, g, b] = from_fn(|i| {
                let mixed = a[i] * left + b[i] * right + below[i] * (1.0 - left - right);
                (mixed * 255.0).round() as u8
            });
            out.set(x, y, [r, g, b, 255]);
        }
    }
    out
}

/// 10: every filter on a see-through photo.
#[test]
fn every_filter_leaves_the_alpha_of_a_see_through_photo() {
    let Some(gpu) = gpu() else { return };
    let white = picture(gpu, opaque(WHITE));
    let see_through = picture(gpu, solid_image([255, 255, 255, 128]));
    let mut types: Vec<&str> = FilterRecipes::types().collect();
    types.sort_unstable();
    let mut rows = Rows::default();
    for r#type in types {
        let filter = [Effect::new(r#type, 1.0)];
        let solid = drawn(gpu, BLACK, filtered(&white, &filter));
        rows.row(
            r#type,
            &over(BLACK, &solid, 128.0 / 255.0),
            &drawn(gpu, BLACK, filtered(&see_through, &filter)),
            CALCULATED_LEVELS,
        );
    }
    rows.assert_all();
}

/// 11: what is behind a cutout on a see-through photo.
#[test]
fn what_is_behind_a_cut_out_leaves_the_alpha_of_a_see_through_photo() {
    let Some(gpu) = gpu() else { return };
    let see_through = picture(gpu, solid_image([255, 255, 255, 128]));
    let mut rows = Rows::default();
    for behind in [Behind::Color, Behind::Blur] {
        let cutout = keyed(behind);
        rows.row(
            &format!("behind: {behind:?}"),
            &opaque(GREY),
            &drawn(gpu, BLACK, cut_out(&see_through, &cutout, None)),
            SOLID_LEVELS,
        );
    }
    rows.assert_all();
}

/// 12: faded clips in a transition.
#[test]
fn faded_clips_stay_faded_in_a_transition() {
    let Some(gpu) = gpu() else { return };
    let white = picture(gpu, opaque(WHITE));
    let faded = || ClipDraw {
        opacity: 0.5,
        ..clip(&white)
    };
    let mut rows = Rows::default();
    rows.row(
        "faded",
        &opaque(GREY),
        &across(gpu, BLACK, "wipe-left", 0.5, faded(), faded()),
        SOLID_LEVELS,
    );
    rows.assert_all();
}

/// 13: moved, turned and scaled, with no filter. It sees pictures that are multiplied by their
/// alpha only after the texture filter has mixed them.
#[test]
fn white_stays_white_moved_turned_and_scaled() {
    let Some(gpu) = gpu() else { return };
    let words = text(gpu, "Lisbon", 0.1, None);
    let logo = logo(gpu);
    let half_a_pixel = Transform {
        x: 0.5 / WIDTH as f32,
        y: 0.5 / HEIGHT as f32,
        ..Transform::default()
    };
    let turned = Transform {
        rotation: 20.0,
        scale: 1.5,
        ..Transform::default()
    };
    let half = Transform {
        scale: 0.5,
        ..Transform::default()
    };
    let mut rows = Rows::default();
    rows.white(
        gpu,
        "text moved by half a pixel",
        placed(&words, half_a_pixel),
    );
    rows.white(gpu, "text turned and larger", placed(&words, turned));
    rows.white(gpu, "text half as large", placed(&words, half));
    rows.white(gpu, "logo turned", placed(&logo, turned));
    rows.white(gpu, "logo steadied", steadied(&logo));
    rows.assert_all();
}
