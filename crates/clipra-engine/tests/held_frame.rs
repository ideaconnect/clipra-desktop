//! Video frames a clip holds while another clip plays stay its own, ported from the mobile
//! `HeldFrameRenderTest`. A dissolve between two whole clips holds both on their edge frames:
//! the incoming one on its first frame before the cut, the outgoing one on its last after it.
//! (On mobile, read straight from the decoders' textures, a held frame showed the playing
//! clip's picture, and the dissolve came out as a hard cut.)

mod common;

use clipra_engine::render::{
    RenderClip, RenderLayer, RenderSource, RenderTimeline, RenderTransition,
};
use clipra_model::Easing;
use common::*;

const WIDTH: i32 = 320;
const HEIGHT: i32 = 180;

/// Red (4 s) then blue (3 s), a linear dissolve from 3.5 to 4.5 s.
fn scene() -> RenderTimeline {
    let video = |name: &str, duration_us| RenderSource::Video {
        path: media(&format!("spike/{name}.mp4")),
        in_point_us: 0,
        duration_us,
        has_audio: true,
    };
    let layer = RenderLayer {
        transitions: vec![RenderTransition {
            easing: Easing::Linear,
            ..RenderTransition::new("red", "blue", 3_500_000, 1_000_000, "dissolve")
        }],
        ..RenderLayer::new(vec![
            RenderClip::new("red", 0, 4_000_000, video("red", 4_000_000)),
            RenderClip::new("blue", 4_000_000, 3_000_000, video("blue", 3_000_000)),
        ])
    };
    timeline(WIDTH, HEIGHT, 7_000_000, vec![layer])
}

#[test]
fn a_dissolve_across_whole_clips_mixes_both() {
    let Some(gpu) = gpu() else { return };
    // Drawn frame after frame by one compositor, as playback and export draw them.
    let timeline = scene();
    let mut offscreen = Offscreen::new(gpu);
    let times: Vec<i64> = (0..=30).map(|i| 3_500_000 + i * 1_000_000 / 30).collect();
    let centres: Vec<[i32; 3]> = times
        .iter()
        .map(|&t| {
            offscreen
                .render(&timeline, t)
                .rgb(WIDTH as u32 / 2, HEIGHT as u32 / 2)
        })
        .collect();

    // A quarter of the way in, red plays and blue holds its first frame.
    let before = centres[8];
    assert!(before[0] > 150, "before the cut: {before:?}");
    assert!(
        (40..=110).contains(&before[2]),
        "before the cut: {before:?}"
    );

    // Three quarters of the way, blue plays and red holds its last frame.
    let after = centres[22];
    assert!(after[2] > 150, "after the cut: {after:?}");
    assert!((40..=110).contains(&after[0]), "after the cut: {after:?}");
}
