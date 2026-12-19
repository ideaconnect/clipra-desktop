//! Text through the whole render path: a project's text card becomes a picture in the render
//! timeline, and the timeline compositor draws it with the text renderer (clipra-text), as
//! preview and export do.

mod common;

use std::sync::Arc;

use clipra_engine::cache::MediaCache;
use clipra_engine::render::ProjectRender;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_model::{Clip, ClipType, Project, TextColors, TextSpec};
use common::*;

/// The share of `image`'s pixels in the rectangle that are about `rgb`.
fn share(image: &Image, (x0, y0, x1, y1): (u32, u32, u32, u32), rgb: [u8; 3]) -> f64 {
    let mut hits = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = image.get(x, y);
            if (0..3).all(|c| (p[c] as i32 - rgb[c] as i32).abs() <= 24) {
                hits += 1;
            }
        }
    }
    hits as f64 / ((x1 - x0) * (y1 - y0)) as f64
}

#[test]
fn a_text_card_draws_its_words_on_its_colour() {
    let Some(gpu) = gpu() else { return };
    let mut card = Clip::new("card", ClipType::TextCard, 0, 3_000_000);
    let mut spec = TextSpec::new("Day one");
    spec.size = 0.12;
    spec.color = TextColors::WHITE;
    spec.background = Some(TextColors::BLACK);
    card.text = Some(spec);
    let mut project = Project::new("text", "Text");
    project.layers[0].clips.push(Arc::new(card));

    let scratch = std::env::temp_dir().join(format!("clipra-text-render-{}", std::process::id()));
    let resolver = DesktopResolver::new(
        MediaCache::new(scratch.join("cache")),
        scratch.join("luts"),
        Purpose::Export,
    );
    let (w, h) = (640, 360);
    let timeline = ProjectRender::timeline_with(&project, &resolver, w, h, 30);
    let frame = render_once(gpu, &timeline, 1_000_000);

    // The card's colour fills the frame; its words are white, in the middle.
    let corners = share(&frame, (0, 0, 80, 60), [0, 0, 0]);
    assert!(corners > 0.99, "the card is black at the corner: {corners}");
    let middle = (
        w as u32 / 4,
        h as u32 * 2 / 5,
        w as u32 * 3 / 4,
        h as u32 * 3 / 5,
    );
    let letters = share(&frame, middle, [255, 255, 255]);
    assert!(letters > 0.05, "white letters in the middle: {letters}");
    assert!(letters < 0.7, "letters, not a white block: {letters}");
    std::fs::remove_dir_all(&scratch).ok();
}
