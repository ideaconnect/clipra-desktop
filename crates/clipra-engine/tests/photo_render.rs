//! Photos of every type the import dialog offers draw through the timeline compositor, as the
//! preview and the export draw them (#84): WebP, BMP, TIFF, GIF, AVIF and HEIC as their picture,
//! and a HEIC tile grid whole. Before, only JPEG and PNG drew; the others left the frame black.

mod common;

use std::path::PathBuf;

use clipra_engine::render::{Picture, RenderClip, RenderLayer, RenderSource};
use common::*;

fn photo_file(name: &str) -> PathBuf {
    workspace().join("tests/media").join(name)
}

/// The photo `name` drawn as a clip over a `width` x `height` frame.
fn drawn(gpu: &'static Gpu, name: &str, width: i32, height: i32) -> Image {
    let photo = Picture::Photo {
        media_id: name.into(),
        path: photo_file(name),
    };
    let clip = RenderClip::new("photo", 0, 1_000_000, RenderSource::Image(photo));
    let layers = vec![RenderLayer::new(vec![clip])];
    render_once(gpu, &timeline(width, height, 1_000_000, layers), 0)
}

#[test]
fn every_photo_type_draws_its_picture() {
    let Some(gpu) = gpu() else { return };
    // All are the same picture as photo.png, encoded with loss (GIF in 256 dithered colours).
    let png = drawn(gpu, "photo.png", 64, 48);
    for (name, tolerance) in [
        ("photo.webp", 24),
        ("photo.bmp", 24),
        ("photo.tif", 24),
        ("photo.gif", 64),
        ("photo.avif", 24),
        ("photo.heic", 24),
    ] {
        assert_similar(name, &png, &drawn(gpu, name, 64, 48), tolerance, 0.9);
    }
    let reference = drawn(gpu, "photo-grid-reference.png", 128, 96);
    let grid = drawn(gpu, "photo-grid.heic", 128, 96);
    assert_similar("photo-grid.heic", &reference, &grid, 24, 0.9);
}
