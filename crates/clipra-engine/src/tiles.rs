//! The pictures of the editor's library pickers (spec sections 6, 7 and 10): a clip's picture
//! through every filter and two clips halfway through every transition, drawn in one frame five
//! by five and cut apart (mobile `FiltersViewModel.loadThumbnails` and
//! `TransitionsViewModel.loadThumbnails`), and text looks drawn by the renderer that draws text
//! clips (mobile `TemplateGrid` and `EffectGrid`).
//!
//! Everything here blocks on the GPU: call it on a background thread.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use clipra_gpu::{SharedDevice, wgpu};
use clipra_media::{MediaError, RgbaImage};
use clipra_model::{Easing, Effect, Filters, Fit, TextSpec, Transform, Transitions};
use clipra_text::TextRenderer;

use crate::cache::{MediaCache, decoded_at, replace_jpeg};
use crate::render::timeline::{
    Picture, Region, RenderClip, RenderLayer, RenderSource, RenderTimeline, RenderTransition,
};
use crate::timeline_compositor::{FrameInput, TimelineCompositor};
use crate::video_import::{FrameImporter, read_rgba};

/// Tiles come five by five from one frame (mobile `THUMBNAIL_GRID`).
pub const GRID: usize = 5;

/// One picture of a picker, RGBA.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The picture of `path` (a video or photo) at `time_us`, cut to `width` × `height`'s shape
/// around its centre and scaled to it (mobile `Thumbnails.still` and `centreCrop`), kept as a
/// JPEG in the cache and made once.
pub fn still(
    cache: &MediaCache,
    media_id: &str,
    path: &Path,
    time_us: i64,
    width: u32,
    height: u32,
) -> Result<PathBuf, MediaError> {
    let stills = cache.root().join("stills");
    let name = format!("{media_id}-{time_us}-{width}x{height}");
    // `-2` as in [`MediaCache::thumbnail`]: 1.1.0 and older wrote these without it.
    let out = stills.join(format!("{name}-2.jpg"));
    if out.exists() {
        return Ok(out);
    }
    let picture = decoded_at(path, time_us.max(0))?;
    let (fw, fh) = picture.size();
    let (fw, fh) = (fw.max(1), fh.max(1));
    // Scaled to cover the tile, then its middle kept.
    let scale = (width as f64 / fw as f64).max(height as f64 / fh as f64);
    let (sw, sh) = (
        ((fw as f64 * scale).ceil() as u32).max(width),
        ((fh as f64 * scale).ceil() as u32).max(height),
    );
    let scaled = picture.to_rgba(sw, sh)?;
    let old = stills.join(format!("{name}.jpg"));
    replace_jpeg(&out, &old, &centre_crop(&scaled, width, height))?;
    Ok(out)
}

/// The middle `width` × `height` of `image` (no larger than it).
fn centre_crop(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (w, h) = (width.min(image.width), height.min(image.height));
    let (x0, y0) = ((image.width - w) / 2, (image.height - h) / 2);
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in y0..y0 + h {
        let from = ((y * image.width + x0) * 4) as usize;
        pixels.extend_from_slice(&image.pixels[from..from + (w * 4) as usize]);
    }
    RgbaImage {
        width: w,
        height: h,
        pixels,
    }
}

/// Where cell `index` of the grid is, as a clip's transform: a fifth of the frame.
fn cell(index: usize) -> Transform {
    let (column, row) = ((index % GRID) as f32, (index / GRID) as f32);
    Transform {
        x: (column + 0.5) / GRID as f32 - 0.5,
        y: (row + 0.5) / GRID as f32 - 0.5,
        scale: 1.0 / GRID as f32,
        fit: Fit::Fit,
        ..Transform::default()
    }
}

/// A picture the compositor draws from a file.
fn photo(path: &Path) -> RenderSource {
    RenderSource::Image(Picture::Photo {
        media_id: format!("still:{}", path.display()),
        path: path.to_path_buf(),
    })
}

/// The 25 filter tiles, `width` × `height` each: None, then [`Filters::ALL`], each the picture
/// at `still` (from [`still`], already the tile's shape) through the filter at full strength.
pub fn filter_tiles(
    gpu: &SharedDevice,
    importer: &FrameImporter,
    still: &Path,
    width: u32,
    height: u32,
) -> Vec<Tile> {
    let types: Vec<&str> = std::iter::once("").chain(Filters::ALL).collect();
    let clips = types
        .iter()
        .enumerate()
        .map(|(index, r#type)| {
            let mut clip = RenderClip::new(format!("tile{index}"), 0, 1_000_000, photo(still));
            clip.transform = cell(index);
            if !r#type.is_empty() {
                clip.effects = vec![Effect::new(*r#type, 1.0)];
            }
            clip
        })
        .collect();
    let timeline = grid_timeline(width, height, 1_000_000, vec![RenderLayer::new(clips)]);
    cells(
        &render(gpu, importer, &timeline, 0),
        types.len(),
        width,
        height,
    )
}

/// The 25 transition tiles, `width` × `height` each: None, then [`Transitions::ALL`], each the
/// picture at `from` going to the one at `to` halfway through the transition.
pub fn transition_tiles(
    gpu: &SharedDevice,
    importer: &FrameImporter,
    from: &Path,
    to: &Path,
    width: u32,
    height: u32,
) -> Vec<Tile> {
    let types: Vec<&str> = std::iter::once("").chain(Transitions::ALL).collect();
    let layers = types
        .iter()
        .enumerate()
        .map(|(index, r#type)| {
            // A cut from 0 to 2 s with the transition over the middle second: at 1 s every
            // transition is halfway.
            let length = if r#type.is_empty() {
                2_000_000
            } else {
                1_000_000
            };
            let mut outgoing = RenderClip::new(format!("from{index}"), 0, length, photo(from));
            outgoing.transform = cell(index);
            if r#type.is_empty() {
                return RenderLayer::new(vec![outgoing]);
            }
            let mut incoming =
                RenderClip::new(format!("to{index}"), 1_000_000, 1_000_000, photo(to));
            incoming.transform = cell(index);
            let (column, row) = ((index % GRID) as f32, (index / GRID) as f32);
            let mut transition = RenderTransition::new(
                outgoing.id.clone(),
                incoming.id.clone(),
                500_000,
                1_000_000,
                *r#type,
            );
            transition.easing = Easing::Linear;
            transition.region = Some(Region {
                left: column / GRID as f32,
                top: row / GRID as f32,
                width: 1.0 / GRID as f32,
                height: 1.0 / GRID as f32,
            });
            RenderLayer {
                clips: vec![outgoing, incoming],
                transitions: vec![transition],
                ..RenderLayer::default()
            }
        })
        .collect();
    let timeline = grid_timeline(width, height, 2_000_000, layers);
    cells(
        &render(gpu, importer, &timeline, 1_000_000),
        types.len(),
        width,
        height,
    )
}

/// A frame of five by five `width` × `height` cells over black.
fn grid_timeline(
    width: u32,
    height: u32,
    duration_us: i64,
    layers: Vec<RenderLayer>,
) -> RenderTimeline {
    RenderTimeline {
        width: (width as usize * GRID) as i32,
        height: (height as usize * GRID) as i32,
        frame_rate: 30,
        duration_us,
        background: 0xFF000000,
        blurred_fill: false,
        layers,
    }
}

/// The frame of `timeline` at `time_us`, RGBA, from a compositor of its own.
fn render(
    gpu: &SharedDevice,
    importer: &FrameImporter,
    timeline: &RenderTimeline,
    time_us: i64,
) -> Vec<u8> {
    let (width, height) = (timeline.width as u32, timeline.height as u32);
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("picker tiles"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let input = FrameInput {
        gpu,
        importer,
        timeline,
        time_us,
        live: None,
        size: (width, height),
    };
    TimelineCompositor::new(0).render(&input, &mut [], &view);
    read_rgba(gpu, &target)
}

/// The first `count` cells of a five-by-five grid of `width` × `height` cells (mobile
/// `gridCell`).
fn cells(grid: &[u8], count: usize, width: u32, height: u32) -> Vec<Tile> {
    let stride = width as usize * GRID * 4;
    (0..count.min(GRID * GRID))
        .map(|index| {
            let (column, row) = (index % GRID, index / GRID);
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for y in 0..height as usize {
                let from = (row * height as usize + y) * stride + column * width as usize * 4;
                rgba.extend_from_slice(&grid[from..from + width as usize * 4]);
            }
            Tile {
                width,
                height,
                rgba,
            }
        })
        .collect()
}

/// The renderer the text tiles share, made the first time one is drawn.
static TEXT: Mutex<Option<TextRenderer>> = Mutex::new(None);

/// Text `spec` drawn as a card `width` × `height` (mobile `TextRenderer.render(…, card = true,
/// …)`), as the Text library's template and effect tiles show it; `None` when it can't be
/// drawn.
pub fn text_tile(gpu: &SharedDevice, spec: &TextSpec, width: u32, height: u32) -> Option<Tile> {
    let mut renderer = TEXT.lock().unwrap_or_else(|e| e.into_inner());
    if renderer.is_none() {
        match TextRenderer::with_device(&gpu.device, &gpu.queue) {
            Ok(made) => *renderer = Some(made),
            Err(e) => {
                log::warn!("no text tiles: {e}");
                return None;
            }
        }
    }
    let texture = renderer
        .as_mut()?
        .render_text(spec, true, width, height, None)
        .map_err(|e| log::warn!("no text tile: {e}"))
        .ok()?;
    Some(Tile {
        width: texture.width(),
        height: texture.height(),
        rgba: read_rgba(gpu, &texture),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_cut_from_the_grid() {
        // A 10 × 5 grid of 2 × 1 cells, each byte its cell's index.
        let (w, h) = (2u32, 1u32);
        let mut grid = vec![0u8; (w as usize * GRID) * (h as usize * GRID) * 4];
        for row in 0..GRID {
            for x in 0..w as usize * GRID {
                let index = row * GRID + x / w as usize;
                let at = (row * w as usize * GRID + x) * 4;
                grid[at..at + 4].fill(index as u8);
            }
        }
        let tiles = cells(&grid, 25, w, h);
        assert_eq!(tiles.len(), 25);
        assert!(tiles[7].rgba.iter().all(|&b| b == 7));
        assert!(tiles[24].rgba.iter().all(|&b| b == 24));
    }

    #[test]
    fn cells_fill_the_grid() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(near(cell(0).x, -0.4));
        assert!(near(cell(24).y, 0.4));
        assert!(near(cell(12).x, 0.0));
        assert!(near(cell(3).scale, 0.2));
    }

    #[test]
    fn the_middle_is_kept() {
        let image = RgbaImage {
            width: 4,
            height: 2,
            pixels: (0..32).collect(),
        };
        let cropped = centre_crop(&image, 2, 2);
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(cropped.pixels[..8], (4..12).collect::<Vec<u8>>()[..]);
    }
}
