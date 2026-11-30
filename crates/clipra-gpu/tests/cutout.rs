//! Chroma key (#51) and the person cutout (#50) in the compositor, ported from the mobile
//! `ChromaKeyRenderTest` and `CutoutRenderTest`.

mod common;

use clipra_gpu::compositor::{CutoutDraw, Draw};
use clipra_gpu::passes::PersonMask;
use clipra_model::{Behind, ChromaKey, Cutout, Transform};
use common::*;

/// Kotlin's `Random(seed)` (XorWow), so the studio pictures hold the mobile test's noise.
struct KotlinRandom {
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    v: i32,
    addend: i32,
}

impl KotlinRandom {
    fn new(seed: i32) -> Self {
        let (seed1, seed2) = (seed, seed >> 31);
        let mut random = Self {
            x: seed1,
            y: seed2,
            z: 0,
            w: 0,
            v: !seed1,
            addend: (seed1 << 10) ^ ((seed2 as u32) >> 4) as i32,
        };
        // Some trivial seeds start with zeros in the upper bits, so the first 64 go.
        for _ in 0..64 {
            random.next_int();
        }
        random
    }

    fn next_int(&mut self) -> i32 {
        let mut t = self.x;
        t ^= ((t as u32) >> 2) as i32;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362437);
        t.wrapping_add(self.addend)
    }

    /// `nextInt(from, until)` for a range that isn't a power of two.
    fn next_in(&mut self, from: i32, until: i32) -> i32 {
        let n = until - from;
        assert!(n > 0 && n & -n != n);
        loop {
            let bits = ((self.next_int() as u32) >> 1) as i32;
            let v = bits % n;
            if bits.wrapping_sub(v).wrapping_add(n - 1) >= 0 {
                return from + v;
            }
        }
    }
}

const SIDE: u32 = 64;
const SUBJECT: std::ops::RangeInclusive<u32> = 22..=41;
const SUBJECT_ROWS: std::ops::RangeInclusive<u32> = 12..=63;
const GREEN: [u8; 3] = [59, 179, 74];
const BLUE: [u8; 3] = [30, 70, 220];
const SKIN: [u8; 3] = [200, 140, 105];
const WHITE: [u8; 3] = [235, 235, 230];
const MAGENTA: [u8; 3] = [255, 0, 255];

fn argb(c: [u8; 3]) -> i64 {
    0xFF00_0000 | (c[0] as i64) << 16 | (c[1] as i64) << 8 | c[2] as i64
}

/// A `screen` colour with noise, darker at the bottom and lighter at the top, and a subject in
/// the middle: skin on top, a white shirt below, and a `rim` on its left edge.
fn studio(screen: [u8; 3], rim: [u8; 3]) -> Image {
    let mut random = KotlinRandom::new(51);
    let mut image = Image::new(SIDE, SIDE);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let c = if x == *SUBJECT.start() && SUBJECT_ROWS.contains(&y) {
                rim
            } else if SUBJECT.contains(&x) && SUBJECT_ROWS.contains(&y) {
                if y < SIDE / 2 { SKIN } else { WHITE }
            } else {
                let light = 1.15f32 - 0.35f32 * y as f32 / SIDE as f32;
                screen.map(|c| {
                    ((c as f32 * light + random.next_in(-12, 13) as f32) as i32).clamp(0, 255) as u8
                })
            };
            image.set(x, y, [c[0], c[1], c[2], 255]);
        }
    }
    image
}

fn keyed(gpu: &Gpu, picture: &Image, cutout: &Cutout) -> Image {
    let texture = upload(gpu, picture);
    let mut clip = placed(&texture, [SIDE, SIDE], &Transform::default());
    clip.look.cutout = Some(CutoutDraw {
        settings: cutout,
        mask: None,
    });
    render(gpu, SIDE, SIDE, &frame(0.5, vec![layer(Draw::Clip(clip))]))
}

/// Keyed with `key`, magenta behind, so what went shows.
fn on_magenta(key: ChromaKey) -> Cutout {
    Cutout {
        behind: Behind::Color,
        color: argb(MAGENTA),
        key: Some(key),
        ..Default::default()
    }
}

fn near(expected: [i32; 3], actual: [i32; 3], tolerance: i32) -> bool {
    (0..3).all(|c| (expected[c] - actual[c]).abs() <= tolerance)
}

fn rgb(c: [u8; 3]) -> [i32; 3] {
    c.map(|v| v as i32)
}

/// The share of the screen that went, and of the subject (rim aside) that stayed as it was.
fn check(gpu: &Gpu, name: &str, screen: [u8; 3], rim: [u8; 3]) {
    let picture = studio(screen, rim);
    let frame = keyed(
        gpu,
        &picture,
        &on_magenta(ChromaKey {
            color: argb(screen),
            ..Default::default()
        }),
    );
    let (mut screen_pixels, mut gone, mut subject_pixels, mut kept) = (0, 0, 0, 0);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let in_subject = SUBJECT.contains(&x) && SUBJECT_ROWS.contains(&y);
            // Pixels next to the subject blend with it in sampling; leave them out.
            let next_to =
                (SUBJECT.start() - 2..=SUBJECT.end() + 2).contains(&x) && SUBJECT_ROWS.contains(&y);
            let out = frame.rgb(x, y);
            if in_subject && x != *SUBJECT.start() {
                subject_pixels += 1;
                if near(picture.rgb(x, y), out, 10) {
                    kept += 1;
                }
            } else if !in_subject && !next_to {
                screen_pixels += 1;
                if near(rgb(MAGENTA), out, 10) {
                    gone += 1;
                }
            }
        }
    }
    let gone_share = gone as f64 / screen_pixels as f64;
    let kept_share = kept as f64 / subject_pixels as f64;
    println!("{name}: screen gone {gone_share}, subject kept {kept_share}");
    assert!(gone_share > 0.99, "{name} screen gone {gone_share}");
    assert!(kept_share > 0.99, "{name} subject kept {kept_share}");
}

#[test]
fn a_green_screen_keys_cleanly() {
    let Some(gpu) = gpu() else { return };
    let rim = [190, 200, 160];
    check(gpu, "green", GREEN, rim);
    // The green light on the subject's edge is taken off (against no spill removal), and the
    // edge stays.
    let picture = studio(GREEN, rim);
    let excess = |spill: f32| {
        let frame = keyed(
            gpu,
            &picture,
            &on_magenta(ChromaKey {
                spill,
                ..Default::default()
            }),
        );
        let p = frame.rgb(*SUBJECT.start(), SIDE / 2);
        println!("spill {spill}: rim {p:?}");
        assert!(!near(rgb(MAGENTA), p, 40), "rim kept");
        p[1] - p[0].max(p[2])
    };
    let left = excess(0.0);
    let removed = excess(ChromaKey::DEFAULT_SPILL);
    assert!(left >= 4, "green over the rest {left}");
    assert!(
        removed <= left - 3,
        "green over the rest {removed}, was {left}"
    );
}

#[test]
fn a_blue_screen_keys_cleanly() {
    let Some(gpu) = gpu() else { return };
    check(gpu, "blue", BLUE, [190, 150, 160]);
}

/// Layer below: what is under the clip shows where the screen was.
#[test]
fn the_layer_below_shows_through() {
    let Some(gpu) = gpu() else { return };
    let red = [229, 72, 46];
    let below = upload(gpu, &Image::solid(SIDE, SIDE, red));
    let studio = upload(gpu, &studio(GREEN, SKIN));
    let cutout = Cutout {
        key: Some(ChromaKey::default()),
        ..Default::default()
    };
    let mut clip = placed(&studio, [SIDE, SIDE], &Transform::default());
    clip.look.cutout = Some(CutoutDraw {
        settings: &cutout,
        mask: None,
    });
    let frame = render(
        gpu,
        SIDE,
        SIDE,
        &frame(
            0.5,
            vec![
                layer(Draw::Clip(placed(
                    &below,
                    [SIDE, SIDE],
                    &Transform::default(),
                ))),
                layer(Draw::Clip(clip)),
            ],
        ),
    );
    assert!(near(rgb(red), frame.rgb(4, 4), 10));
    assert!(near(rgb(SKIN), frame.rgb(SIDE / 2, SIDE / 3), 10));
}

// The person cutout (#50): with a mask that says the top half is a person, the top shows the
// clip and the bottom what Behind says. The same at preview and export sizes.

const RED: [u8; 3] = [229, 72, 46];
// The colours #238 measured: skin, and a dark room behind.
const PERSON_SKIN: [u8; 3] = [236, 188, 160];
const DARK: [u8; 3] = [32, 12, 1];
const STRIPE: [u8; 3] = [70, 30, 90];

/// One frame of masks: a person in the top half of the picture.
fn top_half_mask(gpu: &Gpu) -> PersonMask {
    let size = PersonMask::SIZE;
    let bytes: Vec<u8> = (0..size * size)
        .map(|i| if i / size < size / 2 { 255 } else { 0 })
        .collect();
    let mask = PersonMask::new(gpu.device());
    mask.write(gpu.queue(), &bytes);
    mask
}

/// The clip: white on the left half, black on the right.
fn picture(side: u32) -> Image {
    Image::from_fn(
        side,
        side,
        |x, _| {
            if x < side / 2 { [255; 3] } else { [0; 3] }
        },
    )
}

/// A bright person in the top half, over a dark background with stripes running down.
fn person_over_stripes(side: u32) -> Image {
    let stripe = side / 16;
    Image::from_fn(side, side, |x, y| {
        if y < side / 2 {
            PERSON_SKIN
        } else if (x / stripe).is_multiple_of(2) {
            STRIPE
        } else {
            DARK
        }
    })
}

fn person_frame(gpu: &Gpu, side: u32, cutout: &Cutout, clip: &Image) -> Image {
    let mask = top_half_mask(gpu);
    let below = upload(gpu, &Image::solid(side, side, RED));
    let person = upload(gpu, clip);
    let mut draw = placed(&person, [side, side], &Transform::default());
    draw.look.cutout = Some(CutoutDraw {
        settings: cutout,
        mask: Some(mask.view()),
    });
    render(
        gpu,
        side,
        side,
        &frame(
            0.5,
            vec![
                layer(Draw::Clip(placed(
                    &below,
                    [side, side],
                    &Transform::default(),
                ))),
                layer(Draw::Clip(draw)),
            ],
        ),
    )
}

fn assert_color(expected: [u8; 3], actual: [i32; 3], what: &str) {
    assert!(near(rgb(expected), actual, 6), "{what} {actual:?}");
}

fn cutout(behind: Behind, edge_refine: f32, hair_detail: f32) -> Cutout {
    Cutout {
        behind,
        edge_refine,
        hair_detail,
        ..Default::default()
    }
}

#[test]
fn the_layer_below_shows_behind_the_person() {
    let Some(gpu) = gpu() else { return };
    for behind in [Behind::LayerBelow, Behind::Clear] {
        let frame = person_frame(gpu, SIDE, &cutout(behind, 1.0, 0.0), &picture(SIDE));
        // The person, upright: the top half.
        assert_color([255; 3], frame.rgb(8, 8), "top left");
        assert_color([0; 3], frame.rgb(SIDE - 8, 8), "top right");
        // Below it, the red layer under the clip.
        assert_color(RED, frame.rgb(8, SIDE - 8), "bottom left");
        assert_color(RED, frame.rgb(SIDE - 8, SIDE - 8), "bottom right");
    }
}

#[test]
fn a_color_or_a_blurred_copy_can_go_behind() {
    let Some(gpu) = gpu() else { return };
    let green = [23, 121, 90];
    let colored = person_frame(
        gpu,
        SIDE,
        &Cutout {
            color: argb(green),
            ..cutout(Behind::Color, 1.0, 0.0)
        },
        &picture(SIDE),
    );
    assert_color([255; 3], colored.rgb(8, 8), "person");
    assert_color(green, colored.rgb(8, SIDE - 8), "behind");

    let blurred = person_frame(gpu, SIDE, &cutout(Behind::Blur, 1.0, 0.0), &picture(SIDE));
    // Next to the line between white and black: sharp on the person, blurred behind.
    let edge = SIDE / 2 - 1;
    assert_color([255; 3], blurred.rgb(edge, 8), "person by the line");
    let behind = blurred.rgb(edge, SIDE - 8)[0];
    assert!((60..=230).contains(&behind), "blurred {behind}");
    // Far from the line the blur is the picture itself.
    assert_color([255; 3], blurred.rgb(4, SIDE - 8), "behind, far left");
}

/// The blur behind is a blur of the background alone (#238): a bright person over a dark
/// background leaves no glow of their colours round the outline. The background's stripes run
/// down the picture, so its plain blur is the same on every row: up to three deviations below
/// the outline it matches a row far below. At preview and export sizes.
#[test]
fn the_blur_behind_holds_no_glow_of_the_person() {
    let Some(gpu) = gpu() else { return };
    for side in [SIDE * 2, SIDE * 8] {
        let frame = person_frame(
            gpu,
            side,
            &Cutout {
                behind: Behind::Blur,
                ..Default::default()
            },
            &person_over_stripes(side),
        );
        let outline = side / 2;
        assert_color(
            PERSON_SKIN,
            frame.rgb(side / 4, outline - 1),
            &format!("{side}: the person"),
        );
        // The rows the mask's own edge blends into keep some of the sharp picture.
        let first = outline + side / PersonMask::SIZE;
        // The deviation is 3% of the short side, as the compositor's BEHIND_BLUR.
        let last = outline + (3.0 * 0.03 * side as f64).ceil() as u32;
        let plain_row = side * 7 / 8;
        let mut worst = 0;
        let mut at = String::new();
        for y in first..=last {
            for x in 0..side {
                let (p, q) = (frame.rgb(x, y), frame.rgb(x, plain_row));
                let gap = (0..3).map(|c| (p[c] - q[c]).abs()).max().unwrap();
                if gap > worst {
                    worst = gap;
                    at = format!(
                        "{} px below the outline at x {x}: {p:?}, plain blur {q:?}",
                        y - outline + 1
                    );
                }
            }
        }
        assert!(worst <= 4, "{side}: {worst} levels, {at}");
    }
}

/// Export draws at its own size from the same masks: the same picture, only larger.
#[test]
fn export_matches_preview() {
    let Some(gpu) = gpu() else { return };
    let settings = Cutout {
        behind: Behind::Color,
        color: 0xFF2F4FE0,
        ..Default::default()
    };
    let preview = person_frame(gpu, SIDE, &settings, &picture(SIDE));
    let export = person_frame(gpu, SIDE * 4, &settings, &picture(SIDE * 4)).scaled(SIDE, SIDE);
    let m = matched(&preview, &export, 12);
    assert!(m > 0.97, "match {m}");
}
