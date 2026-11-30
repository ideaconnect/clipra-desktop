//! Golden images for the 24 transitions (#26) at 25, 50 and 75%, from the design's sunset to
//! its tram picture, ported from the mobile `TransitionGoldenTest`. Each frame must match the
//! mobile golden in tests/golden/transitions. Transitions with random parts draw another
//! pattern on every GPU, so they must only look like their golden (#200).

mod common;

use clipra_gpu::compositor::{Draw, TransitionDraw};
use clipra_model::transitions::Transitions;
use clipra_model::{BlendMode, Easing, Transform};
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

struct Clips {
    from: Texture,
    to: Texture,
}

fn clips(gpu: &Gpu) -> Clips {
    Clips {
        from: upload(gpu, &scenes::sunset(WIDTH, HEIGHT)),
        to: upload(gpu, &scenes::tram(WIDTH, HEIGHT)),
    }
}

/// The sunset from 0 to 1 s, the tram from 1 to 2 s, and `type` across the cut from 0.5 to
/// 1.5 s, linearly: the frame at `time_us`, as the mobile render timeline lays it out.
fn render_at(gpu: &Gpu, clips: &Clips, r#type: Option<&str>, time_us: i64) -> Image {
    let size = [WIDTH, HEIGHT];
    let from = placed(&clips.from, size, &Transform::default());
    let to = placed(&clips.to, size, &Transform::default());
    let (start, duration) = (500_000i64, 1_000_000i64);
    let draw = match r#type {
        Some(t) if (start..start + duration).contains(&time_us) => {
            let linear = (time_us - start) as f32 / duration as f32;
            Draw::Transition(Box::new(TransitionDraw {
                r#type: t,
                progress: Transitions::ease(Easing::Linear, linear),
                region: None,
                from: Some(from),
                to: Some(to),
                from_blend: BlendMode::Normal,
                to_blend: BlendMode::Normal,
            }))
        }
        _ if time_us < 1_000_000 => Draw::Clip(from),
        _ => Draw::Clip(to),
    };
    render(
        gpu,
        WIDTH,
        HEIGHT,
        &frame(time_us as f32 / 1_000_000.0, vec![layer(draw)]),
    )
}

#[test]
fn every_transition_matches_its_goldens() {
    let Some(gpu) = gpu() else { return };
    let clips = clips(gpu);
    let mut failures = Vec::new();
    for r#type in Transitions::ALL {
        for percent in [25, 50, 75] {
            let name = format!("{type}-{percent}");
            // The transition runs from 0.5 s to 1.5 s, linearly.
            let time_us = 500_000 + percent * 10_000;
            let rendered = render_at(gpu, &clips, Some(r#type), time_us);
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
                save(&format!("transition-{name}-actual"), &rendered);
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
    let clips = clips(gpu);
    let plain_from = render_at(gpu, &clips, None, 400_000);
    let plain_to = render_at(gpu, &clips, None, 1_600_000);
    for r#type in ["dissolve", "push", "iris", "cube", "ink"] {
        let start = render_at(gpu, &clips, Some(r#type), 500_000);
        let end = render_at(gpu, &clips, Some(r#type), 1_499_999);
        assert!(matched(&plain_from, &start, 12) > 0.97, "{type} starts");
        assert!(matched(&plain_to, &end, 12) > 0.97, "{type} ends");
    }
}
