//! The mobile `CutoutMathTest`: person cutout (#50) and chroma key (#51), how much of a pixel
//! stays, how masks are steadied, the key's guess, and `SetCutout`.

use std::sync::Arc;

use clipra_model::cutout_math::CutoutMath;
use clipra_model::{
    Behind, ChromaKey, Clip, ClipType, Cutout, EditCommand, EditHistory, Layer, MediaRef, Project,
    SetCutout, TextSpec,
};

fn assert_close(expected: f32, actual: f32, delta: f32) {
    assert!(
        (expected - actual).abs() <= delta,
        "expected {expected}, got {actual} (delta {delta})"
    );
}

fn alpha(m: f32) -> f32 {
    alpha_with(m, &Cutout::default())
}

fn alpha_with(m: f32, cutout: &Cutout) -> f32 {
    CutoutMath::alpha(m, cutout.edge_refine, cutout.hair_detail)
}

fn cutout(edge_refine: f32, hair_detail: f32) -> Cutout {
    Cutout {
        edge_refine,
        hair_detail,
        ..Cutout::default()
    }
}

#[test]
fn sure_pixels_stay_or_go_and_the_edge_is_in_between() {
    assert_close(1.0, alpha(1.0), 0.0);
    assert_close(0.0, alpha(0.0), 0.0);
    assert_close(0.0, alpha(0.05), 0.0);
    // Never less as the model gets surer.
    let steps: Vec<f32> = (0..=100).map(|i| alpha(i as f32 / 100.0)).collect();
    assert!(steps.windows(2).all(|w| w[1] >= w[0]));
    // At the Cutout board's defaults (40 and 70), the model's 50 % line is kept by the hair
    // detail more than by the firm edge.
    assert_close(0.632, alpha(0.5), 0.01);
    let firm_only = Cutout {
        hair_detail: 0.0,
        ..Cutout::default()
    };
    assert_close(0.293, alpha_with(0.5, &firm_only), 0.01);
}

#[test]
fn edge_refine_firms_the_edge_and_hair_detail_keeps_the_fringe() {
    let soft = cutout(0.0, 0.0);
    let crisp = cutout(1.0, 0.0);
    // The firm edge is narrower when refined: it goes from 0 to 1 over less confidence.
    let width = |c: &Cutout| {
        let from = (0..=1000)
            .find(|i| alpha_with(*i as f32 / 1000.0, c) > 0.05)
            .unwrap();
        let to = (0..=1000)
            .find(|i| alpha_with(*i as f32 / 1000.0, c) > 0.95)
            .unwrap();
        to - from
    };
    assert!(width(&crisp) < width(&soft) / 3);
    // Hair detail keeps the faint fringe partly: none at 0, most of it at 1.
    let fringe = 0.3;
    assert_close(0.0, alpha_with(fringe, &crisp), 0.001);
    assert_close(0.385, alpha_with(fringe, &cutout(1.0, 1.0)), 0.01);
    assert_close(0.27, alpha_with(fringe, &cutout(1.0, 0.7)), 0.01);
}

#[test]
fn smoothing_steadies_wavering_and_follows_motion() {
    let mut previous = [0.5f32, 0.0, 1.0, 0.2];
    let current = [0.55f32, 1.0, 0.0, 0.2];
    let mut out = [0.0f32; 4];
    CutoutMath::smooth(&previous, &current, &mut out);
    // A small waver mostly keeps the last value.
    assert!((0.51..=0.52).contains(&out[0]));
    // Someone moving in or out is taken at once.
    assert_close(1.0, out[1], 0.0);
    assert_close(0.0, out[2], 0.0);
    assert_close(0.2, out[3], 0.0);
    // In place, as the mask cache uses it.
    CutoutMath::smooth_in_place(&mut previous, &current);
    assert_eq!(out, previous);
}

// Chroma key (#51).

fn chroma_of(argb: i64) -> [f32; 2] {
    let c = argb as i32;
    CutoutMath::chroma(
        ((c >> 16) & 255) as f32 / 255.0,
        ((c >> 8) & 255) as f32 / 255.0,
        (c & 255) as f32 / 255.0,
    )
}

fn keyed(r: i32, g: i32, b: i32) -> f32 {
    keyed_with(r, g, b, &ChromaKey::default())
}

fn keyed_with(r: i32, g: i32, b: i32, key: &ChromaKey) -> f32 {
    let d = CutoutMath::chroma_distance(
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        chroma_of(key.color),
    );
    CutoutMath::key_alpha(d, key.similarity, key.smoothness)
}

#[test]
fn a_green_screen_goes_and_the_subject_stays() {
    // The screen itself, in shadow, lit up and noisy.
    let screen = [(59, 179, 74), (30, 110, 40), (120, 230, 130), (70, 190, 60)];
    for (r, g, b) in screen {
        let a = keyed(r, g, b);
        assert!(a.abs() <= 0.001, "{r} {g} {b}: {a}");
    }
    // Skin, a blue shirt, white, black, grey and dark hair.
    let subject = [
        (200, 140, 105),
        (48, 78, 140),
        (240, 240, 240),
        (20, 20, 20),
        (128, 128, 128),
        (48, 32, 28),
    ];
    for (r, g, b) in subject {
        let a = keyed(r, g, b);
        assert!((1.0 - a).abs() <= 0.001, "{r} {g} {b}: {a}");
    }
    // More similarity takes more away; none takes only the key itself.
    let (r, g, b) = (120, 140, 115);
    assert!(keyed(r, g, b) > 0.5);
    let wide = ChromaKey {
        similarity: 1.0,
        ..ChromaKey::default()
    };
    assert_close(0.0, keyed_with(r, g, b, &wide), 0.001);
}

#[test]
fn spill_removal_takes_the_keys_tint_off_what_stays() {
    let green = ChromaKey::default();
    let key_chroma = chroma_of(ChromaKey::DEFAULT_COLOR);
    // Skin lit green by the screen.
    let tinted = [170.0 / 255.0, 175.0 / 255.0, 110.0 / 255.0];
    let d = CutoutMath::chroma_distance(tinted[0], tinted[1], tinted[2], key_chroma);
    let cleaned = CutoutMath::despill(tinted, d, green.similarity, green.smoothness, green.spill);
    let excess = |c: [f32; 3]| c[1] - c[0].max(c[2]);
    assert!(excess(cleaned) < excess(tinted));
    // Without spill removal, nothing changes; far from the key, nothing changes either.
    assert_eq!(tinted, CutoutMath::despill(tinted, d, 0.42, 0.18, 0.0));
    let skin = [200.0 / 255.0, 140.0 / 255.0, 105.0 / 255.0];
    let far = CutoutMath::chroma_distance(skin[0], skin[1], skin[2], key_chroma);
    let kept = CutoutMath::despill(skin, far, 0.42, 0.18, 1.0);
    for i in 0..3 {
        assert_close(skin[i], kept[i], 0.001);
    }
}

#[test]
fn the_key_is_guessed_from_the_edges() {
    let w = 40;
    let h = 60;
    // A green screen with a person-coloured block in the middle.
    let screen: Vec<i32> = (0..w * h)
        .map(|i| {
            let x = i % w;
            let y = i / w;
            if (12..=27).contains(&x) && (15..=59).contains(&y) {
                0xFFC88C69u32 as i32
            } else {
                0xFF3CB44Au32 as i32
            }
        })
        .collect();
    let guessed = CutoutMath::guess_key(&screen, w, h).unwrap();
    assert_eq!(0x3C, (guessed >> 16) & 255);
    assert_eq!(0xB4, (guessed >> 8) & 255);
    // A blue screen.
    let blue = vec![0xFF1E46DCu32 as i32; (w * h) as usize];
    assert_eq!(Some(0xFF1E46DC), CutoutMath::guess_key(&blue, w, h));
    // No strong colour at the edges: no guess.
    let grey = vec![0xFF808080u32 as i32; (w * h) as usize];
    assert_eq!(None, CutoutMath::guess_key(&grey, w, h));
}

fn video() -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 0, 1_000_000)),
        ..Clip::new("v", ClipType::Video, 0, 1_000_000)
    }
}

#[test]
fn set_cutout_on_picture_clips_only() {
    let text = Clip {
        text: Some(TextSpec::new("Hi")),
        ..Clip::new("t", ClipType::Text, 0, 1_000_000)
    };
    let project = Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(video())],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(text)],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "p")
    };
    let mut history = EditHistory::new(project.clone());
    let cut = history
        .apply(SetCutout::new(
            "v",
            Some(Cutout {
                behind: Behind::Blur,
                edge_refine: 3.0,
                ..Cutout::default()
            }),
        ))
        .unwrap();
    assert_eq!(
        Some(Cutout {
            behind: Behind::Blur,
            edge_refine: 1.0,
            ..Cutout::default()
        }),
        cut.find_clip("v").unwrap().1.cutout
    );
    assert_eq!(project, *history.undo());
    let off = SetCutout::new("v", None).apply(&cut).unwrap();
    assert_eq!(None, off.find_clip("v").unwrap().1.cutout);
    assert!(
        SetCutout::new("t", Some(Cutout::default()))
            .apply(&project)
            .is_err()
    );
}

#[test]
fn set_cutout_keeps_the_key_in_range() {
    let project = Project {
        layers: vec![Layer {
            clips: vec![Arc::new(video())],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "p")
    };
    let key = ChromaKey {
        similarity: 2.0,
        smoothness: -1.0,
        spill: 0.5,
        ..ChromaKey::default()
    };
    let keyed = SetCutout::new(
        "v",
        Some(Cutout {
            key: Some(key),
            ..Cutout::default()
        }),
    )
    .apply(&project)
    .unwrap();
    assert_eq!(
        Some(ChromaKey {
            similarity: 1.0,
            smoothness: 0.0,
            spill: 0.5,
            ..ChromaKey::default()
        }),
        keyed.find_clip("v").unwrap().1.cutout.as_ref().unwrap().key
    );
}
