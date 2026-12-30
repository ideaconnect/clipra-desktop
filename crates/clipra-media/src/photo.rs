//! Still pictures in memory, whole and upright, decoded with FFmpeg: the photos the `image`
//! crate does not read (WebP, BMP, TIFF, GIF, AVIF, HEIC and HEIF, #84), for drawing, thumbnails
//! and stills, and the size every photo is shown at, for import (#110).

use crate::decode::VideoDecoder;
use crate::demux::{Demuxer, StreamKind, TileGrid};
use crate::error::MediaError;
use crate::frame::Frame;
use crate::scale::{RgbaImage, to_rgba_as_tagged};
use crate::srgb::{icc_to_srgb, primaries_to_srgb};
use clipra_media_sys as sys;

/// The most pixels a tile grid's canvas may have (a 16384 x 16384 picture): a larger one is
/// refused rather than allocated.
const MAX_CANVAS_PIXELS: i64 = 16_384 * 16_384;

/// The picture of an open still image file, whole and upright, as RGBA with its alpha. A tile
/// grid that is the file's main picture (a phone's HEIC) is put together from its tiles, cut to
/// the picture and turned by the grid's rotation (`irot` in HEIF). Anything else is the first
/// frame of its main stream, turned and mirrored as the decoded frame's display matrix says
/// (where FFmpeg puts the EXIF orientation of a JPEG, PNG, WebP or TIFF, and a HEIC's `irot`),
/// else turned by its stream's rotation. Decoded in software, from where the demuxer is (a
/// demuxer just opened reads from the start).
///
/// The colours are sRGB's (#383): converted when the file has an ICC profile that says other
/// ones, or, in a HEIC or AVIF without a profile, the number of other primaries.
pub fn read_photo(demuxer: &mut Demuxer) -> Result<RgbaImage, MediaError> {
    if let Some(grid) = demuxer.tile_grid() {
        let picture = grid_picture(demuxer, &grid)?;
        return Ok(Upright::turned(grid.rotation).apply(picture));
    }
    let (stream, rotation) = main_picture(demuxer)?;
    // HEIF, HEIC and AVIF come through the MP4 demuxer.
    let heif = demuxer.format_name().split(',').any(|f| f == "mp4");
    let mut picture = None;
    first_frames(demuxer, &[stream], |_, frame| {
        let mut rgba = to_rgba_as_tagged(&frame)?;
        if let Some(colours) = Colours::of(&frame, None, heif) {
            colours.convert(&mut rgba.pixels);
        }
        picture = Some((rgba, upright_of(&frame, rotation)));
        Ok(())
    })?;
    let (picture, upright) = picture.ok_or_else(|| MediaError::Unsupported("no frame".into()))?;
    Ok(upright.apply(picture))
}

/// The width and height of an open still image file's picture upright, as [`read_photo`] gives
/// it, without converting or turning its pixels: a tile grid's picture turned by the grid's
/// rotation, else the first frame of the main stream, its sides swapped when its orientation
/// turns it a quarter. A single picture's first frame is decoded (its orientation is on the
/// frame), from where the demuxer is.
pub fn photo_size(demuxer: &mut Demuxer) -> Result<(i32, i32), MediaError> {
    let (width, height, upright) = match demuxer.tile_grid() {
        Some(grid) => (grid.width, grid.height, Upright::turned(grid.rotation)),
        None => {
            let (stream, rotation) = main_picture(demuxer)?;
            let mut size = None;
            first_frames(demuxer, &[stream], |_, frame| {
                size = Some((frame.width(), frame.height(), upright_of(&frame, rotation)));
                Ok(())
            })?;
            size.ok_or_else(|| MediaError::Unsupported("no frame".into()))?
        }
    };
    Ok(if upright.swaps_sides() {
        (height, width)
    } else {
        (width, height)
    })
}

/// The main picture stream of a file that is not a tile grid, and its stream's rotation.
fn main_picture(demuxer: &Demuxer) -> Result<(usize, i32), MediaError> {
    let stream = demuxer
        .best_stream(StreamKind::Video)
        .ok_or_else(|| MediaError::Unsupported("no picture".into()))?;
    Ok((stream, demuxer.stream_info(stream).rotation))
}

/// How the single picture decoded into `frame` is shown upright, for [`read_photo`] and
/// [`photo_size`] alike: as the frame's display matrix says when it has one (FFmpeg puts the
/// EXIF orientation of a JPEG, PNG, WebP or TIFF there, never on the stream, and a copy of a
/// HEIC's `irot`), else turned by `stream_rotation`. Never both: a HEIC's frame matrix is its
/// stream's turn again.
fn upright_of(frame: &Frame, stream_rotation: i32) -> Upright {
    // SAFETY: the frame is valid, and its side data lives as long as it; the 36 bytes of the
    // matrix are copied out at once.
    let matrix = unsafe {
        let side = sys::av_frame_get_side_data(
            frame.raw(),
            sys::AVFrameSideDataType::AV_FRAME_DATA_DISPLAYMATRIX,
        );
        if side.is_null() || (*side).size < 36 {
            None
        } else {
            let bytes = std::slice::from_raw_parts((*side).data, 36);
            let mut matrix = [0i32; 9];
            for (value, b) in matrix.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *value = i32::from_ne_bytes(*b);
            }
            Some(matrix)
        }
    };
    match matrix {
        Some(matrix) => Upright::exif(exif_orientation(&matrix)),
        None => Upright::turned(stream_rotation),
    }
}

/// The EXIF orientation (1 to 8) a display matrix stands for, read as FFmpeg's
/// `av_exif_matrix_to_orientation` reads it (FFmpeg 9.1, `libavcodec/exif.c`): its turn in
/// quarters, and a mirror when its determinant is negative. 0 when it has no turn (a singular
/// matrix).
fn exif_orientation(matrix: &[i32; 9]) -> i32 {
    // By [mirrored][quarters of the turn FFmpeg reads, anticlockwise].
    const ORIENTATIONS: [[i32; 4]; 2] = [[1, 8, 3, 6], [4, 7, 2, 5]];
    // SAFETY: a matrix of nine values.
    let rotation = unsafe { sys::av_display_rotation_get(matrix.as_ptr()) };
    if !rotation.is_finite() {
        return 0;
    }
    let mirrored = (matrix[0] as i64 * matrix[4] as i64 - matrix[1] as i64 * matrix[3] as i64) < 0;
    let quarters = ((rotation + 0.5) as i32).rem_euclid(360) / 90;
    ORIENTATIONS[mirrored as usize][quarters as usize]
}

/// What a decoded picture says its numbers stand for, to convert them to sRGB from.
#[derive(Debug, PartialEq, Eq)]
enum Colours {
    /// The colours of an ICC profile.
    Profile(Vec<u8>),
    /// The primaries with this number.
    Primaries(u8),
}

impl Colours {
    /// What `frame` says: `grid_profile` (a tile grid's own) before the frame's ICC profile,
    /// and without either the number of its primaries, when `by_number`. That is for HEIF and
    /// AVIF only: `image`, which draws JPEG and PNG, doesn't pass a PNG's number on. `None` for
    /// PQ and HLG, which stay as they are.
    fn of(frame: &Frame, grid_profile: Option<&[u8]>, by_number: bool) -> Option<Self> {
        if frame.color().is_hdr() {
            return None;
        }
        // SAFETY: the frame is valid, and its side data lives as long as it; the profile is
        // copied out at once.
        let profile = grid_profile.map(<[u8]>::to_vec).or_else(|| unsafe {
            let side = sys::av_frame_get_side_data(
                frame.raw(),
                sys::AVFrameSideDataType::AV_FRAME_DATA_ICC_PROFILE,
            );
            (!side.is_null() && !(*side).data.is_null())
                .then(|| std::slice::from_raw_parts((*side).data, (*side).size).to_vec())
        });
        match profile {
            Some(profile) => Some(Self::Profile(profile)),
            None if by_number => u8::try_from(frame.color().primaries)
                .ok()
                .map(Self::Primaries),
            None => None,
        }
    }

    /// Converts `pixels` (RGBA) to sRGB.
    fn convert(&self, pixels: &mut [u8]) {
        match self {
            Self::Profile(profile) => icc_to_srgb(pixels, profile),
            Self::Primaries(primaries) => primaries_to_srgb(pixels, *primaries),
        }
    }
}

/// How a stored picture is shown upright: turned clockwise first, then mirrored left to right
/// (mobile `Thumbnails.readPhoto`: `setRotate`, then `postScale(-1, 1)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Upright {
    /// 0, 90, 180 or 270 degrees.
    clockwise: i32,
    mirror: bool,
}

impl Upright {
    /// As EXIF orientation `orientation` (1 to 8) asks; anything else leaves the picture as it
    /// is stored.
    fn exif(orientation: i32) -> Self {
        let (clockwise, mirror) = match orientation {
            2 => (0, true),
            3 => (180, false),
            4 => (180, true),
            5 => (90, true),
            6 => (90, false),
            7 => (270, true),
            8 => (270, false),
            _ => (0, false),
        };
        Self { clockwise, mirror }
    }

    /// Turned `clockwise` degrees (90, 180 or 270; anything else leaves it as it is stored).
    fn turned(clockwise: i32) -> Self {
        let clockwise = clockwise.rem_euclid(360);
        Self {
            clockwise: if matches!(clockwise, 90 | 180 | 270) {
                clockwise
            } else {
                0
            },
            mirror: false,
        }
    }

    /// Whether the upright picture's width is the stored picture's height.
    fn swaps_sides(self) -> bool {
        self.clockwise % 180 != 0
    }

    fn apply(self, image: RgbaImage) -> RgbaImage {
        let turned = turn(image, self.clockwise);
        if self.mirror { mirror(turned) } else { turned }
    }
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
    // The grid's own profile, else what the first tile decoded says.
    let mut colours = None;
    first_frames(demuxer, &streams, |stream, frame| {
        colours.get_or_insert_with(|| Colours::of(&frame, grid.profile.as_deref(), true));
        let tile = to_rgba_as_tagged(&frame)?;
        for at in grid.tiles.iter().filter(|t| t.stream == stream) {
            place(&mut canvas, &tile, at.x, at.y);
        }
        Ok(())
    })?;
    let mut picture = cut(&canvas, grid.left, grid.top, grid.width, grid.height);
    if let Some(colours) = colours.flatten() {
        colours.convert(&mut picture.pixels);
    }
    Ok(picture)
}

/// Decodes the first frame of each of `streams` and hands it to `each`, reading the file once.
/// A still picture's stream holds it in its first packet (a HEIF item, a JPEG, a GIF's first
/// frame), so each stream's decoder is drained right after its first packet and let go: a grid
/// of many tiles holds one decoder at a time. Each tile is decoded on this thread (#390); a
/// single picture on every core.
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
        let mut decoder = if streams.len() > 1 {
            VideoDecoder::on_one_thread(demuxer, stream)?
        } else {
            VideoDecoder::new(demuxer, stream, None)?
        };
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

/// `image` mirrored left to right.
fn mirror(mut image: RgbaImage) -> RgbaImage {
    let row = image.width as usize * 4;
    if row > 0 {
        for line in image.pixels.chunks_exact_mut(row) {
            line.as_chunks_mut::<4>().0.reverse();
        }
    }
    image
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

    /// What a frame says of its colours: a tile grid's own profile before the frame's, its
    /// primaries' number only where it counts (HEIF and AVIF), and nothing of PQ's or HLG's.
    #[test]
    fn a_frame_s_colours_are_a_profile_or_where_it_counts_a_number() {
        use sys::AVColorTransferCharacteristic as Transfer;
        let frame = Frame::in_memory(sys::AVPixelFormat::AV_PIX_FMT_RGBA, 2, 2).unwrap();
        // SAFETY: the frame is the test's own.
        unsafe { (*frame.raw()).color_primaries = sys::AVColorPrimaries::AVCOL_PRI_SMPTE432 };
        let profile = |bytes: &[u8]| Some(Colours::Profile(bytes.to_vec()));
        assert_eq!(
            Colours::of(&frame, None, true),
            Some(Colours::Primaries(12))
        );
        assert_eq!(Colours::of(&frame, None, false), None);
        assert_eq!(Colours::of(&frame, Some(b"grid"), false), profile(b"grid"));
        // SAFETY: the side data is made for the frame with room for the three bytes.
        unsafe {
            let side = sys::av_frame_new_side_data(
                frame.raw(),
                sys::AVFrameSideDataType::AV_FRAME_DATA_ICC_PROFILE,
                3,
            );
            std::ptr::copy_nonoverlapping(b"own".as_ptr(), (*side).data, 3);
        }
        assert_eq!(Colours::of(&frame, None, false), profile(b"own"));
        assert_eq!(Colours::of(&frame, Some(b"grid"), true), profile(b"grid"));
        for transfer in [
            Transfer::AVCOL_TRC_SMPTE2084,
            Transfer::AVCOL_TRC_ARIB_STD_B67,
        ] {
            // SAFETY: the frame is the test's own.
            unsafe { (*frame.raw()).color_trc = transfer };
            assert_eq!(Colours::of(&frame, Some(b"grid"), true), None);
        }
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

    /// The eight EXIF orientations on a 3 x 2 picture: the size and the four corners, as [x, y]
    /// of the original, as the EXIF standard shows them (checked against Pillow's
    /// `ImageOps.exif_transpose`; #110). 2, 4, 5 and 7 mirror the picture as well as turn it.
    #[test]
    fn every_exif_orientation_shows_the_picture_upright() {
        // Top-left, top-right, bottom-left, bottom-right.
        type Corners = [[u8; 2]; 4];
        let table: [(i32, (u32, u32), Corners); 8] = [
            (1, (3, 2), [[0, 0], [2, 0], [0, 1], [2, 1]]),
            (2, (3, 2), [[2, 0], [0, 0], [2, 1], [0, 1]]),
            (3, (3, 2), [[2, 1], [0, 1], [2, 0], [0, 0]]),
            (4, (3, 2), [[0, 1], [2, 1], [0, 0], [2, 0]]),
            (5, (2, 3), [[0, 0], [0, 1], [2, 0], [2, 1]]),
            (6, (2, 3), [[0, 1], [0, 0], [2, 1], [2, 0]]),
            (7, (2, 3), [[2, 1], [2, 0], [0, 1], [0, 0]]),
            (8, (2, 3), [[2, 0], [2, 1], [0, 0], [0, 1]]),
        ];
        for (orientation, size, corners) in table {
            let upright = Upright::exif(orientation);
            let shown = upright.apply(numbered(3, 2));
            assert_eq!((shown.width, shown.height), size, "{orientation}");
            assert_eq!(upright.swaps_sides(), size.0 == 2, "{orientation}");
            let (r, b) = (shown.width - 1, shown.height - 1);
            for ((x, y), [ox, oy]) in [(0, 0), (r, 0), (0, b), (r, b)].into_iter().zip(corners) {
                assert_eq!(
                    at(&shown, x, y),
                    [ox, oy, 0, 255],
                    "{orientation} at {x}, {y}"
                );
            }
        }
        // Anything else leaves the picture as it is stored.
        for orientation in [0, 9, -1] {
            assert_eq!(Upright::exif(orientation), Upright::exif(1));
        }
        // A stream's turn (a HEIC's `irot`) is the orientation that only turns.
        for (clockwise, orientation) in [(0, 1), (90, 6), (180, 3), (270, 8), (-90, 8), (45, 1)] {
            assert_eq!(
                Upright::turned(clockwise),
                Upright::exif(orientation),
                "{clockwise}"
            );
        }
    }

    /// A display matrix reads as the EXIF orientation FFmpeg made it from: each value through
    /// the matrix FFmpeg's `av_exif_orientation_to_matrix` builds (FFmpeg 9.1,
    /// `libavcodec/exif.c`: a turn, then a left-right flip for 2, 4, 5 and 7) and back.
    #[test]
    fn a_display_matrix_reads_as_its_exif_orientation() {
        for (orientation, angle, flip) in [
            (1, 0.0, false),
            (2, 0.0, true),
            (3, 180.0, false),
            (4, 180.0, true),
            (5, 90.0, true),
            (6, 90.0, false),
            (7, -90.0, true),
            (8, -90.0, false),
        ] {
            let mut matrix = [0i32; 9];
            // SAFETY: a matrix of nine values.
            unsafe {
                sys::av_display_rotation_set(matrix.as_mut_ptr(), angle);
                sys::av_display_matrix_flip(matrix.as_mut_ptr(), flip as i32, 0);
            }
            assert_eq!(exif_orientation(&matrix), orientation, "{orientation}");
        }
        // A singular matrix has no orientation.
        assert_eq!(exif_orientation(&[0; 9]), 0);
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
