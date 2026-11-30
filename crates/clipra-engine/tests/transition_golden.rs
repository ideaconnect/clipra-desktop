//! Golden images for the 24 transitions (#26) at 25, 50 and 75% through the render timeline,
//! ported from the mobile `TransitionGoldenTest`: from the design's sunset to its tram picture,
//! two clips of one layer with a transition across their cut. Each frame must match the
//! mobile golden in tests/golden/transitions. Transitions with random parts draw another
//! pattern on every GPU, so they must only look like their golden: the same colours in each
//! part of the frame (#200).

mod common;

use clipra_engine::render::{RenderLayer, RenderTimeline, RenderTransition};
use clipra_model::Easing;
use clipra_model::transitions::Transitions;
use common::*;

const WIDTH: u32 = 108;
const HEIGHT: u32 = 192;

// GPUs differ a little in rounding.
const TOLERANCE: i32 = 8;
const SHARE: f64 = 0.98;

/// Shake, Glitch, Film burn and Ink take random offsets and edges, in a pattern that depends on
/// the GPU. Whip pan is not random, but at this width the edges of 4 of its light streaks fall
/// exactly on pixel centres, so rounding draws them or leaves them out.
fn randomness(r#type: &str) -> Option<Likeness> {
    match r#type {
        "whip-pan" => Some(Likeness::FINE),
        "shake" | "glitch" | "film-burn" | "ink" => Some(Likeness::COARSE),
        _ => None,
    }
}

/// The sunset from 0 to 1 s, the tram from 1 to 2 s, and `type` across the cut from 0.5 to
/// 1.5 s, linearly.
fn scene(r#type: Option<&str>) -> RenderTimeline {
    let from = still("from", 0, 1_000_000, &scenes::sunset(WIDTH, HEIGHT));
    let to = still("to", 1_000_000, 1_000_000, &scenes::tram(WIDTH, HEIGHT));
    let layer = RenderLayer {
        transitions: r#type
            .map(|t| RenderTransition {
                easing: Easing::Linear,
                ..RenderTransition::new("from", "to", 500_000, 1_000_000, t)
            })
            .into_iter()
            .collect(),
        ..RenderLayer::new(vec![from, to])
    };
    timeline(WIDTH as i32, HEIGHT as i32, 2_000_000, vec![layer])
}

#[test]
fn every_transition_matches_its_goldens() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    let mut failures = Vec::new();
    for r#type in Transitions::ALL {
        let timeline = scene(Some(r#type));
        for percent in [25, 50, 75] {
            let name = format!("{type}-{percent}");
            // The transition runs from 0.5 s to 1.5 s, linearly.
            let time_us = 500_000 + percent * 10_000;
            let rendered = offscreen.render(&timeline, time_us);
            let golden = golden(&format!("transitions/{name}.png"))
                .unwrap_or_else(|| panic!("no golden for {name}"));
            let failure = match randomness(r#type) {
                Some(limit) => {
                    let l = likeness(&golden, &rendered);
                    println!("{name}: colours {l} levels off");
                    (!l.within(limit)).then(|| format!("{name} ({l})"))
                }
                None => {
                    let m = matched(&golden, &rendered, TOLERANCE);
                    println!("{name}: {m:.4} of pixels match");
                    (m < SHARE).then(|| format!("{name} ({m:.4})"))
                }
            };
            if let Some(failure) = failure {
                save(&format!("timeline-transition-{name}-actual"), &rendered);
                failures.push(failure);
            }
        }
    }
    assert!(
        failures.is_empty(),
        "transitions off their goldens: {failures:?}"
    );
}

#[test]
fn transitions_start_on_the_outgoing_clip_and_end_on_the_incoming() {
    let Some(gpu) = gpu() else { return };
    let mut offscreen = Offscreen::new(gpu);
    let plain = scene(None);
    let plain_from = offscreen.render(&plain, 400_000);
    let plain_to = offscreen.render(&plain, 1_600_000);
    for r#type in ["dissolve", "push", "iris", "cube", "ink"] {
        let timeline = scene(Some(r#type));
        let start = offscreen.render(&timeline, 500_000);
        let end = offscreen.render(&timeline, 1_499_999);
        assert!(matched(&plain_from, &start, 12) > 0.97, "{type} starts");
        assert!(matched(&plain_to, &end, 12) > 0.97, "{type} ends");
    }
}
