//! The pictures of the library's pickers (`clipra_engine::tiles`): a clip's picture through
//! every filter and two pictures halfway through every transition, drawn five by five by the
//! timeline compositor and cut apart, and text looks drawn by the text renderer; and the
//! voiceover's `.m4a`.

mod common;

use std::path::{Path, PathBuf};

use clipra_engine::cache::MediaCache;
use clipra_engine::import::inspect;
use clipra_engine::tiles::{Tile, filter_tiles, still, text_tile, transition_tiles};
use clipra_engine::voiceover::Sink;
use clipra_model::{Filters, MediaKind, TextColors, TextSpec, Transitions};
use common::*;

const W: u32 = 86;
const H: u32 = 50;

/// A folder of this test's own under the target folder.
fn scratch(name: &str) -> PathBuf {
    let dir = workspace()
        .join("target/test-scratch/library-tiles")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The mean difference of two tiles' colours, 0 to 255.
fn difference(a: &Tile, b: &Tile) -> f64 {
    let sum: u64 = a
        .rgba
        .chunks(4)
        .zip(b.rgba.chunks(4))
        .map(|(p, q)| (0..3).map(|c| p[c].abs_diff(q[c]) as u64).sum::<u64>())
        .sum();
    sum as f64 / (a.rgba.len() / 4 * 3) as f64
}

/// The mean difference between a tile's channels: 0 for grey.
fn colourfulness(tile: &Tile) -> f64 {
    let sum: u64 = tile
        .rgba
        .chunks(4)
        .map(|p| (p[0].abs_diff(p[1]) as u64) + (p[1].abs_diff(p[2]) as u64))
        .sum();
    sum as f64 / (tile.rgba.len() / 4) as f64
}

fn photo_still(dir: &Path) -> PathBuf {
    let cache = MediaCache::new(dir.join("cache"));
    let photo = workspace().join("tests/media/photo.png");
    let still = still(&cache, "photo", &photo, 0, W, H).unwrap();
    assert!(still.exists());
    // Made once.
    assert_eq!(
        still,
        self::still(&cache, "photo", &photo, 0, W, H).unwrap()
    );
    still
}

#[test]
fn filters_show_the_picture_through_each() {
    let Some(gpu) = gpu() else { return };
    let dir = scratch("filters");
    let still = photo_still(&dir);
    let tiles = filter_tiles(&gpu.shared, &gpu.importer, &still, W, H);
    assert_eq!(tiles.len(), 1 + Filters::ALL.len());
    assert!(tiles.iter().all(|t| t.rgba.len() == (W * H * 4) as usize));
    let none = &tiles[0];
    let at = |name: &str| &tiles[1 + Filters::ALL.iter().position(|f| *f == name).unwrap()];
    assert!(colourfulness(none) > 10.0, "the photo has colour");
    assert!(colourfulness(at("mono")) < 3.0, "Mono is grey");
    assert!(difference(none, at("vivid")) > 2.0, "Vivid changes it");
    assert!(difference(none, at("sepia")) > 5.0, "Sepia changes it");
}

#[test]
fn transitions_show_two_pictures_halfway() {
    let Some(gpu) = gpu() else { return };
    let dir = scratch("transitions");
    let from = photo_still(&dir);
    let cache = MediaCache::new(dir.join("cache"));
    let video = workspace().join("tests/media/small-h264.mp4");
    let to = still(&cache, "video", &video, 0, W, H).unwrap();
    let tiles = transition_tiles(&gpu.shared, &gpu.importer, &from, &to, W, H);
    assert_eq!(tiles.len(), 1 + Transitions::ALL.len());
    let at = |name: &str| &tiles[1 + Transitions::ALL.iter().position(|t| *t == name).unwrap()];
    // None is the outgoing picture; halfway through Fade black and Fade white the frame is
    // black and white.
    let none = &tiles[0];
    let black = Tile {
        width: W,
        height: H,
        rgba: vec![0; (W * H * 4) as usize],
    };
    let white = Tile {
        rgba: vec![255; (W * H * 4) as usize],
        ..black.clone()
    };
    assert!(difference(at("fade-black"), &black) < 8.0);
    assert!(difference(at("fade-white"), &white) < 8.0);
    assert!(
        difference(none, at("dissolve")) > 2.0,
        "Dissolve shows the next picture"
    );
}

#[test]
fn text_looks_are_drawn_on_cards() {
    let Some(gpu) = gpu() else { return };
    let spec = TextSpec {
        size: 0.46,
        color: TextColors::WHITE,
        background: Some(TextColors::BLACK),
        ..TextSpec::new("Aa")
    };
    let tile = text_tile(&gpu.shared, &spec, 124, 84).expect("a tile");
    assert_eq!((tile.width, tile.height), (124, 84));
    let white = tile
        .rgba
        .chunks(4)
        .filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
        .count();
    let black = tile
        .rgba
        .chunks(4)
        .filter(|p| p[0] < 30 && p[1] < 30 && p[2] < 30)
        .count();
    assert!(white > 100, "the letters are white ({white} pixels)");
    assert!(black > 124 * 84 / 2, "on the black card ({black} pixels)");
}

/// The voiceover's file: mono samples as AAC in an `.m4a`, which imports as a sound of their
/// length.
#[test]
fn a_voiceover_is_an_m4a() {
    let dir = scratch("voiceover");
    let file = dir.join("take.m4a");
    let mut sink = Sink::create(&file).unwrap();
    let tone: Vec<f32> = (0..48_000)
        .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
        .collect();
    for chunk in tone.chunks(480) {
        sink.push(chunk).unwrap();
    }
    sink.finish().unwrap();
    let asset = inspect(&file).unwrap();
    assert_eq!(asset.kind, MediaKind::Audio);
    assert!(
        (asset.duration_us - 1_000_000).abs() < 100_000,
        "{} µs",
        asset.duration_us
    );
}
