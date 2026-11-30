//! Chroma key (#51) through the render timeline, ported from the mobile `ChromaKeyRenderTest`:
//! a green and a blue screen, each with the noise, shadow and light of a real one, key cleanly
//! around a subject, which keeps its colours, and green light on the subject's edge is taken
//! off. A chroma key needs no masks.

mod common;

use clipra_engine::render::{RenderClip, RenderCutout, RenderLayer, RenderTimeline};
use clipra_model::{Behind, ChromaKey, Cutout};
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

fn studio_clip(picture: &Image, cutout: Cutout) -> RenderClip {
    RenderClip {
        cutout: Some(RenderCutout {
            settings: cutout,
            masks: None,
        }),
        ..still("studio", 0, 1_000_000, picture)
    }
}

fn scene(layers: Vec<RenderLayer>) -> RenderTimeline {
    timeline(SIDE as i32, SIDE as i32, 1_000_000, layers)
}

fn keyed(gpu: &'static Gpu, picture: &Image, cutout: Cutout) -> Image {
    let layer = RenderLayer::new(vec![studio_clip(picture, cutout)]);
    render_once(gpu, &scene(vec![layer]), 500_000)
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
fn check(gpu: &'static Gpu, name: &str, screen: [u8; 3], rim: [u8; 3]) {
    let picture = studio(screen, rim);
    let key = ChromaKey {
        color: argb(screen),
        ..Default::default()
    };
    let frame = keyed(gpu, &picture, on_magenta(key));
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
        let key = ChromaKey {
            spill,
            ..Default::default()
        };
        let frame = keyed(gpu, &picture, on_magenta(key));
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
    let below = still("below", 0, 1_000_000, &Image::solid(SIDE, SIDE, red));
    let cutout = Cutout {
        key: Some(ChromaKey::default()),
        ..Default::default()
    };
    let top = studio_clip(&studio(GREEN, SKIN), cutout);
    let frame = render_once(
        gpu,
        &scene(vec![
            RenderLayer::new(vec![below]),
            RenderLayer::new(vec![top]),
        ]),
        500_000,
    );
    assert!(near(rgb(red), frame.rgb(4, 4), 10));
    assert!(near(rgb(SKIN), frame.rgb(SIDE / 2, SIDE / 3), 10));
}
