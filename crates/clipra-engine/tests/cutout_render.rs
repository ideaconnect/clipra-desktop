//! The person cutout (#50) through the render timeline, as preview and export draw it, ported
//! from the mobile `CutoutRenderTest`: with masks that say the top half is a person, the top
//! shows the clip and the bottom what Behind says, the same at preview and export sizes. And,
//! for a video, the mask that shows is the one of the frame shown.

mod common;

use std::sync::Arc;

use clipra_engine::render::{
    CutoutMasks, MASK_SIZE, RenderClip, RenderCutout, RenderLayer, RenderSource, RenderTimeline,
};
use clipra_model::{Behind, Cutout};
use common::*;

const SIDE: u32 = 64;
const RED: [u8; 3] = [229, 72, 46];
// The colours #238 measured: skin, and a dark room behind.
const SKIN: [u8; 3] = [236, 188, 160];
const DARK: [u8; 3] = [32, 12, 1];
const STRIPE: [u8; 3] = [70, 30, 90];

/// Masks in memory: each frame's media time and its person, by rows.
#[derive(Debug)]
struct Masks {
    times_us: Vec<i64>,
    /// For each frame, whether the person is in the top half (else the bottom half).
    top: Vec<bool>,
}

impl CutoutMasks for Masks {
    fn times_us(&self) -> &[i64] {
        &self.times_us
    }

    fn found(&self) -> bool {
        true
    }

    fn frame(&self, index: usize, out: &mut [u8]) {
        for (i, v) in out.iter_mut().enumerate() {
            let in_top = i / MASK_SIZE < MASK_SIZE / 2;
            *v = if in_top == self.top[index] { 255 } else { 0 };
        }
    }
}

/// One frame: a person in the top half of the picture.
fn top_half() -> Arc<dyn CutoutMasks> {
    Arc::new(Masks {
        times_us: vec![0],
        top: vec![true],
    })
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
            SKIN
        } else if (x / stripe).is_multiple_of(2) {
            STRIPE
        } else {
            DARK
        }
    })
}

/// The red layer below, and the person clip with `cutout` over it.
fn scene(
    side: u32,
    cutout: Cutout,
    clip: RenderSource,
    masks: Arc<dyn CutoutMasks>,
) -> RenderTimeline {
    let below = still("below", 0, 1_000_000, &Image::solid(side, side, RED));
    let person = RenderClip {
        cutout: Some(RenderCutout {
            settings: cutout,
            masks: Some(masks),
        }),
        ..RenderClip::new("person", 0, 1_000_000, clip)
    };
    timeline(
        side as i32,
        side as i32,
        1_000_000,
        vec![
            RenderLayer::new(vec![below]),
            RenderLayer::new(vec![person]),
        ],
    )
}

fn frame(gpu: &'static Gpu, cutout: Cutout, side: u32) -> Image {
    let clip = RenderSource::Image(photo(&picture(side)));
    render_once(gpu, &scene(side, cutout, clip, top_half()), 500_000)
}

fn near(expected: [u8; 3], actual: [i32; 3], tolerance: i32) -> bool {
    (0..3).all(|c| (expected[c] as i32 - actual[c]).abs() <= tolerance)
}

fn assert_color(expected: [u8; 3], actual: [i32; 3], what: &str) {
    assert!(near(expected, actual, 6), "{what} {actual:?}");
}

fn argb(c: [u8; 3]) -> i64 {
    0xFF00_0000 | (c[0] as i64) << 16 | (c[1] as i64) << 8 | c[2] as i64
}

fn crisp(behind: Behind) -> Cutout {
    Cutout {
        behind,
        edge_refine: 1.0,
        hair_detail: 0.0,
        ..Default::default()
    }
}

#[test]
fn the_layer_below_shows_behind_the_person() {
    let Some(gpu) = gpu() else { return };
    for behind in [Behind::LayerBelow, Behind::Clear] {
        let frame = frame(gpu, crisp(behind), SIDE);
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
    let colored = frame(
        gpu,
        Cutout {
            color: argb(green),
            ..crisp(Behind::Color)
        },
        SIDE,
    );
    assert_color([255; 3], colored.rgb(8, 8), "person");
    assert_color(green, colored.rgb(8, SIDE - 8), "behind");

    let blurred = frame(gpu, crisp(Behind::Blur), SIDE);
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
        let clip = RenderSource::Image(photo(&person_over_stripes(side)));
        let cutout = Cutout {
            behind: Behind::Blur,
            ..Default::default()
        };
        let frame = render_once(gpu, &scene(side, cutout, clip, top_half()), 500_000);
        let outline = side / 2;
        assert_color(
            SKIN,
            frame.rgb(side / 4, outline - 1),
            &format!("{side}: the person"),
        );
        // The rows the mask's own edge blends into keep some of the sharp picture.
        let first = outline + side / MASK_SIZE as u32;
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
    let cutout = Cutout {
        behind: Behind::Color,
        color: 0xFF2F4FE0,
        ..Default::default()
    };
    let preview = frame(gpu, cutout.clone(), SIDE);
    let export = frame(gpu, cutout, SIDE * 4).scaled(SIDE, SIDE);
    let m = matched(&preview, &export, 12);
    assert!(m > 0.97, "match {m}");
}

/// A video's mask is the one of the frame shown: masks with the person in the top half for the
/// first half second of the media and in the bottom half after it, on a clip that starts 0.2 s
/// into it.
#[test]
fn the_mask_follows_the_frame_shown() {
    let Some(gpu) = gpu() else { return };
    let masks: Arc<dyn CutoutMasks> = Arc::new(Masks {
        times_us: vec![0, 500_000],
        top: vec![true, false],
    });
    let mut video = RenderSource::video(media("quadrants.mp4"), 200_000);
    if let RenderSource::Video { duration_us, .. } = &mut video {
        *duration_us = 1_000_000;
    }
    let cutout = Cutout {
        behind: Behind::Color,
        color: argb([0, 0, 0]),
        ..crisp(Behind::Color)
    };
    let timeline = scene(160, cutout, video, masks);
    let mut offscreen = Offscreen::new(gpu);
    // The quadrants: red, green on top; blue, white below.
    // At 0.1 s the media is at 0.3 s: the person on top, the bottom black.
    let early = offscreen.render(&timeline, 100_000);
    assert!(
        early.rgb(40, 40)[0] > 200,
        "top at 0.1 s {:?}",
        early.rgb(40, 40)
    );
    assert!(
        early.rgb(120, 120).iter().all(|&c| c < 20),
        "bottom at 0.1 s {:?}",
        early.rgb(120, 120)
    );
    // At 0.5 s the media is at 0.7 s: the person below, the top black.
    let late = offscreen.render(&timeline, 500_000);
    assert!(
        late.rgb(40, 40).iter().all(|&c| c < 20),
        "top at 0.5 s {:?}",
        late.rgb(40, 40)
    );
    assert!(
        late.rgb(120, 120)[2] > 200,
        "bottom at 0.5 s {:?}",
        late.rgb(120, 120)
    );
}
