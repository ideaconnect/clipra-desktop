//! Still pictures in memory, whole and upright, decoded with FFmpeg: the photos the `image`
//! crate does not read (WebP, BMP, TIFF, GIF, AVIF, HEIC and HEIF, #84), for drawing, thumbnails
//! and stills.

use crate::decode::VideoDecoder;
use crate::demux::{Demuxer, StreamKind, TileGrid};
use crate::error::MediaError;
use crate::frame::Frame;
use crate::scale::{RgbaImage, to_rgba_as_tagged};

/// The most pixels a tile grid's canvas may have (a 16384 x 16384 picture): a larger one is
/// refused rather than allocated.
const MAX_CANVAS_PIXELS: i64 = 16_384 * 16_384;

/// The picture of an open still image file, whole and upright, as RGBA with its alpha. A tile
/// grid that is the file's main picture (a phone's HEIC) is put together from its tiles and cut
/// to the picture; anything else is the first frame of its main stream. Either is then turned by
/// the rotation the file asks for (`irot` in HEIF). Decoded in software, from where the demuxer
/// is (a demuxer just opened reads from the start).
pub fn read_photo(demuxer: &mut Demuxer) -> Result<RgbaImage, MediaError> {
    let (picture, rotation) = match demuxer.tile_grid() {
        Some(grid) => (grid_picture(demuxer, &grid)?, grid.rotation),
        None => {
            let stream = demuxer
                .best_stream(StreamKind::Video)
                .ok_or_else(|| MediaError::Unsupported("no picture".into()))?;
            let rotation = demuxer.stream_info(stream).rotation;
            let mut picture = None;
            first_frames(demuxer, &[stream], |_, frame| {
                picture = Some(to_rgba_as_tagged(&frame)?);
                Ok(())
            })?;
            (
                picture.ok_or_else(|| MediaError::Unsupported("no frame".into()))?,
                rotation,
            )
        }
    };
    Ok(turn(picture, rotation))
}

/// The tiles of `grid` placed on its canvas, and the picture cut from it.
fn grid_picture(demuxer: &mut Demuxer, grid: &TileGrid) -> Result<RgbaImage, MediaError> {
    let (width, height) = (grid.canvas_width, grid.canvas_height);
    if width <= 0 || height <= 0 || width as i64 * height as i64 > MAX_CANVAS_PIXELS {
        return Err(MediaError::Unsupported(format!(
            "a tile grid of {width} x {height}"
        )));
    }
    let mut canvas = RgbaImage {
        width: width as u32,
        height: height as u32,
        pixels: grid.background.repeat(width as usize * height as usize),
    };
    let mut streams: Vec<usize> = grid.tiles.iter().map(|t| t.stream).collect();
    streams.sort_unstable();
    streams.dedup();
    first_frames(demuxer, &streams, |stream, frame| {
        let tile = to_rgba_as_tagged(&frame)?;
        for at in grid.tiles.iter().filter(|t| t.stream == stream) {
            place(&mut canvas, &tile, at.x, at.y);
        }
        Ok(())
    })?;
    Ok(cut(&canvas, grid.left, grid.top, grid.width, grid.height))
}

/// Decodes the first frame of each of `streams` and hands it to `each`, reading the file once.
/// A still picture's stream holds it in its first packet (a HEIF item, a JPEG, a GIF's first
/// frame), so each stream's decoder is drained right after its first packet and let go: a grid
/// of many tiles holds one decoder at a time.
fn first_frames(
    demuxer: &mut Demuxer,
    streams: &[usize],
    mut each: impl FnMut(usize, Frame) -> Result<(), MediaError>,
) -> Result<(), MediaError> {
    let mut left: Vec<usize> = streams.to_vec();
    while !left.is_empty() {
        let Some(packet) = demuxer.read()? else {
            return Err(MediaError::Unsupported(format!(
                "no picture in streams {left:?}"
            )));
        };
        let stream = packet.stream_index();
        let Some(i) = left.iter().position(|&s| s == stream) else {
            continue;
        };
        left.swap_remove(i);
        let mut decoder = VideoDecoder::new(demuxer, stream, None)?;
        decoder.send(Some(&packet))?;
        decoder.send(None)?;
        let frame = loop {
            match decoder.receive() {
                Ok(Some(frame)) => break frame,
                Ok(None) => continue,
                Err(MediaError::Eof) => {
                    return Err(MediaError::Unsupported(format!(
                        "no picture in stream {stream}"
                    )));
                }
                Err(e) => return Err(e),
            }
        };
        each(stream, frame)?;
    }
    Ok(())
}

/// Copies `tile` onto `canvas` with its top-left pixel at `x`, `y`; what falls outside the
/// canvas is left out.
fn place(canvas: &mut RgbaImage, tile: &RgbaImage, x: i32, y: i32) {
    let (cw, ch) = (canvas.width as i64, canvas.height as i64);
    let (x, y) = (x as i64, y as i64);
    let from_x = (-x).clamp(0, tile.width as i64);
    let to_x = (cw - x).clamp(0, tile.width as i64);
    if from_x >= to_x {
        return;
    }
    for row in 0..tile.height as i64 {
        let cy = y + row;
        if !(0..ch).contains(&cy) {
            continue;
        }
        let src = ((row * tile.width as i64 + from_x) * 4) as usize;
        let dst = ((cy * cw + x + from_x) * 4) as usize;
        let len = ((to_x - from_x) * 4) as usize;
        canvas.pixels[dst..dst + len].copy_from_slice(&tile.pixels[src..src + len]);
    }
}

/// The part of `image` `width` x `height` at `left`, `top`, within the image.
fn cut(image: &RgbaImage, left: i32, top: i32, width: i32, height: i32) -> RgbaImage {
    let (iw, ih) = (image.width as i64, image.height as i64);
    let x0 = (left as i64).clamp(0, iw);
    let y0 = (top as i64).clamp(0, ih);
    let x1 = (left as i64 + width.max(0) as i64).clamp(x0, iw);
    let y1 = (top as i64 + height.max(0) as i64).clamp(y0, ih);
    if (x0, y0, x1, y1) == (0, 0, iw, ih) {
        return image.clone();
    }
    let mut pixels = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
    for y in y0..y1 {
        let from = ((y * iw + x0) * 4) as usize;
        pixels.extend_from_slice(&image.pixels[from..from + ((x1 - x0) * 4) as usize]);
    }
    RgbaImage {
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
        pixels,
    }
}

/// `image` turned `clockwise` degrees (90, 180 or 270; anything else leaves it as it is).
fn turn(image: RgbaImage, clockwise: i32) -> RgbaImage {
    let (w, h) = (image.width as usize, image.height as usize);
    let turn = clockwise.rem_euclid(360);
    let (width, height) = match turn {
        90 | 270 => (h, w),
        180 => (w, h),
        _ => return image,
    };
    let mut pixels = vec![0u8; image.pixels.len()];
    for y in 0..h {
        for x in 0..w {
            // Where the pixel at x, y goes.
            let (tx, ty) = match turn {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                _ => (y, w - 1 - x),
            };
            let (src, dst) = ((y * w + x) * 4, (ty * width + tx) * 4);
            pixels[dst..dst + 4].copy_from_slice(&image.pixels[src..src + 4]);
        }
    }
    RgbaImage {
        width: width as u32,
        height: height as u32,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `width` x `height` picture whose pixel at x, y is [x, y, 0, 255].
    fn numbered(width: u32, height: u32) -> RgbaImage {
        let pixels = (0..height)
            .flat_map(|y| (0..width).flat_map(move |x| [x as u8, y as u8, 0, 255]))
            .collect();
        RgbaImage {
            width,
            height,
            pixels,
        }
    }

    fn at(image: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * image.width + x) * 4) as usize;
        image.pixels[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn a_picture_turns_clockwise() {
        // 3 x 2; its corners, as [x, y] of the original.
        let image = numbered(3, 2);
        let quarter = turn(image.clone(), 90);
        assert_eq!((quarter.width, quarter.height), (2, 3));
        // A quarter turn clockwise: the bottom-left comes to the top-left.
        assert_eq!(at(&quarter, 0, 0), [0, 1, 0, 255]);
        assert_eq!(at(&quarter, 1, 0), [0, 0, 0, 255]);
        assert_eq!(at(&quarter, 1, 2), [2, 0, 0, 255]);
        let half = turn(image.clone(), 180);
        assert_eq!((half.width, half.height), (3, 2));
        assert_eq!(at(&half, 0, 0), [2, 1, 0, 255]);
        let three = turn(image.clone(), 270);
        assert_eq!((three.width, three.height), (2, 3));
        // Three quarters clockwise (a quarter anticlockwise): the top-right comes to the
        // top-left, the top-left to the bottom-left.
        assert_eq!(at(&three, 0, 0), [2, 0, 0, 255]);
        assert_eq!(at(&three, 0, 2), [0, 0, 0, 255]);
        assert_eq!(turn(image.clone(), 0).pixels, image.pixels);
    }

    #[test]
    fn tiles_go_on_the_canvas_and_the_picture_is_cut_from_it() {
        let mut canvas = RgbaImage {
            width: 4,
            height: 4,
            pixels: [9, 9, 9, 255].repeat(16),
        };
        // A 2 x 2 tile at 3, -1: only its bottom-left pixel lands, at 3, 0.
        place(&mut canvas, &numbered(2, 2), 3, -1);
        assert_eq!(at(&canvas, 3, 0), [0, 1, 0, 255]);
        assert_eq!(at(&canvas, 3, 1), [9, 9, 9, 255]);
        place(&mut canvas, &numbered(2, 2), 1, 1);
        assert_eq!(at(&canvas, 2, 2), [1, 1, 0, 255]);
        let picture = cut(&canvas, 1, 1, 3, 2);
        assert_eq!((picture.width, picture.height), (3, 2));
        assert_eq!(at(&picture, 0, 0), [0, 0, 0, 255]);
        assert_eq!(at(&picture, 2, 0), [9, 9, 9, 255]);
        // A cut past the edge stops at it.
        assert_eq!(cut(&canvas, 2, 2, 5, 5).width, 2);
    }
}
