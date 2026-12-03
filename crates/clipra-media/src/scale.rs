//! Scaling and converting frames in memory with swscale (thumbnails, filmstrips, stills).

use std::ptr;

use crate::error::{MediaError, check};
use crate::frame::Frame;
use crate::sys;

/// An RGBA picture in memory.
#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, rows top to bottom.
    pub pixels: Vec<u8>,
}

/// Room after a picture swscale writes, for its SIMD overrun.
const SWS_SLACK: usize = 256;

impl RgbaImage {
    /// The picture scaled to `width` x `height` (bicubic, as [`to_rgba`] scales frames).
    pub fn scaled(&self, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
        if (width, height) == (self.width, self.height) {
            return Ok(self.clone());
        }
        let frame = Frame::in_memory(
            sys::AVPixelFormat::AV_PIX_FMT_RGBA,
            self.width as i32,
            self.height as i32,
        )?;
        let row = self.width as usize * 4;
        // SAFETY: the frame was just allocated, RGBA, at this size: one plane of `height` rows
        // of at least `row` bytes each, `linesize` apart.
        unsafe {
            let f = frame.raw();
            let stride = (*f).linesize[0] as usize;
            for (y, line) in self.pixels.chunks_exact(row).enumerate() {
                std::ptr::copy_nonoverlapping(line.as_ptr(), (*f).data[0].add(y * stride), row);
            }
        }
        to_rgba(&frame, width, height)
    }
}

/// Scales a frame in memory (not a GPU frame) to `width` x `height` RGBA.
pub fn to_rgba(frame: &Frame, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
    convert(frame, width, height, false)
}

/// A frame in memory as RGBA at its own size, its YUV read as it is tagged: full or limited
/// range, and the BT.709, BT.2020 or BT.601 matrix (BT.601 when untagged, as for JPEG). A phone's
/// HEIC is full range; [`to_rgba`] reads every YUV frame as limited range BT.601.
pub(crate) fn to_rgba_as_tagged(frame: &Frame) -> Result<RgbaImage, MediaError> {
    convert(
        frame,
        frame.width().max(0) as u32,
        frame.height().max(0) as u32,
        true,
    )
}

fn convert(frame: &Frame, width: u32, height: u32, tagged: bool) -> Result<RgbaImage, MediaError> {
    if frame.is_hardware() {
        return Err(MediaError::Unsupported(
            "scale a frame on the GPU with the compositor".into(),
        ));
    }
    unsafe {
        let src = frame.raw();
        let ctx = sys::sws_getContext(
            (*src).width,
            (*src).height,
            sys::AVPixelFormat((*src).format),
            width as i32,
            height as i32,
            sys::AVPixelFormat::AV_PIX_FMT_RGBA,
            sys::SwsFlags::SWS_BICUBIC.0 as i32,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
        );
        if ctx.is_null() {
            return Err(MediaError::Unsupported(
                "no conversion for this picture format".into(),
            ));
        }
        let desc = sys::av_pix_fmt_desc_get(sys::AVPixelFormat((*src).format));
        let rgb = (sys::AV_PIX_FMT_FLAG_RGB | sys::AV_PIX_FMT_FLAG_PAL) as u64;
        if tagged && !desc.is_null() && (*desc).flags & rgb == 0 {
            use sys::AVColorSpace as S;
            let matrix = match (*src).colorspace {
                S::AVCOL_SPC_BT709 => sys::SWS_CS_ITU709,
                S::AVCOL_SPC_BT2020_NCL | S::AVCOL_SPC_BT2020_CL => sys::SWS_CS_BT2020,
                S::AVCOL_SPC_SMPTE240M => sys::SWS_CS_SMPTE240M,
                S::AVCOL_SPC_FCC => sys::SWS_CS_FCC,
                _ => sys::SWS_CS_ITU601,
            };
            let full = (*src).color_range == sys::AVColorRange::AVCOL_RANGE_JPEG;
            // Fails only for a conversion it has no tables for; the defaults stay then.
            sys::sws_setColorspaceDetails(
                ctx,
                sys::sws_getCoefficients(matrix as i32),
                full as i32,
                sys::sws_getCoefficients(sys::SWS_CS_DEFAULT as i32),
                1,
                0,
                1 << 16,
                1 << 16,
            );
        }
        // swscale's SIMD paths write a little past the last row (32 bytes for an unscaled
        // 1080 x 1920 yuv420p frame), so the buffer has room for that and is cut after.
        let len = width as usize * height as usize * 4;
        let mut pixels = vec![0u8; len + SWS_SLACK];
        let dst = [
            pixels.as_mut_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        ];
        let stride = [width as i32 * 4, 0, 0, 0];
        let r = sys::sws_scale(
            ctx,
            (*src).data.as_ptr() as *const *const u8,
            (*src).linesize.as_ptr(),
            0,
            (*src).height,
            dst.as_ptr(),
            stride.as_ptr(),
        );
        sys::sws_freeContext(ctx);
        check("scale", r)?;
        pixels.truncate(len);
        Ok(RgbaImage {
            width,
            height,
            pixels,
        })
    }
}

/// A frame in memory in any picture format (4:2:2, 4:4:4, RGB, palette) converted to NV12, or
/// to P010 when it has more than 8 bits per component, at the same size: the layouts the GPU
/// import takes. The time and colour description are kept.
pub fn to_nv12(frame: &Frame) -> Result<Frame, MediaError> {
    if frame.is_hardware() {
        return Err(MediaError::Unsupported(
            "convert a frame on the GPU with the compositor".into(),
        ));
    }
    unsafe {
        let src = frame.raw();
        let desc = sys::av_pix_fmt_desc_get(sys::AVPixelFormat((*src).format));
        let deep = !desc.is_null() && (*desc).comp[0].depth > 8;
        let target = if deep {
            sys::AVPixelFormat::AV_PIX_FMT_P010LE
        } else {
            sys::AVPixelFormat::AV_PIX_FMT_NV12
        };
        let dst = sys::av_frame_alloc();
        if dst.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        let out = Frame {
            ptr: dst,
            time_base: frame.time_base,
        };
        (*dst).format = target.0;
        (*dst).width = (*src).width;
        (*dst).height = (*src).height;
        check("allocate a picture", sys::av_frame_get_buffer(dst, 0))?;
        check(
            "copy the frame description",
            sys::av_frame_copy_props(dst, src),
        )?;
        let ctx = sys::sws_getContext(
            (*src).width,
            (*src).height,
            sys::AVPixelFormat((*src).format),
            (*dst).width,
            (*dst).height,
            target,
            sys::SwsFlags::SWS_BICUBIC.0 as i32,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
        );
        if ctx.is_null() {
            return Err(MediaError::Unsupported(
                "no conversion for this picture format".into(),
            ));
        }
        let r = sys::sws_scale(
            ctx,
            (*src).data.as_ptr() as *const *const u8,
            (*src).linesize.as_ptr(),
            0,
            (*src).height,
            (*dst).data.as_ptr(),
            (*dst).linesize.as_ptr(),
        );
        sys::sws_freeContext(ctx);
        check("convert", r)?;
        Ok(out)
    }
}

/// The size that fits `width` x `height` inside a `max` x `max` box, keeping the ratio (even).
pub fn fit(width: u32, height: u32, max: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (max, max);
    }
    let scale = (max as f64 / width.max(height) as f64).min(1.0);
    let even = |v: f64| ((v / 2.0).round() as u32 * 2).max(2);
    (even(width as f64 * scale), even(height as f64 * scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4:2:2 frame filled with one colour: Y, U, V.
    fn yuv422(width: i32, height: i32, [y, u, v]: [u8; 3]) -> Frame {
        unsafe {
            let f = sys::av_frame_alloc();
            (*f).format = sys::AVPixelFormat::AV_PIX_FMT_YUV422P.0;
            (*f).width = width;
            (*f).height = height;
            assert_eq!(sys::av_frame_get_buffer(f, 0), 0);
            for (plane, value, rows) in [(0, y, height), (1, u, height), (2, v, height)] {
                let size = (*f).linesize[plane] as usize * rows as usize;
                std::ptr::write_bytes((*f).data[plane], value, size);
            }
            Frame {
                ptr: f,
                time_base: sys::AVRational { num: 1, den: 30 },
            }
        }
    }

    #[test]
    fn a_422_frame_becomes_nv12_with_its_colour() {
        let frame = yuv422(64, 32, [120, 90, 200]);
        let nv12 = to_nv12(&frame).unwrap();
        assert_eq!(nv12.format(), sys::AVPixelFormat::AV_PIX_FMT_NV12);
        assert_eq!((nv12.width(), nv12.height()), (64, 32));
        let (y, _) = nv12.plane(0).unwrap();
        let (uv, _) = nv12.plane(1).unwrap();
        assert!((y[0] as i32 - 120).abs() <= 1, "Y {}", y[0]);
        assert!((uv[0] as i32 - 90).abs() <= 1, "U {}", uv[0]);
        assert!((uv[1] as i32 - 200).abs() <= 1, "V {}", uv[1]);
    }

    #[test]
    fn a_full_range_frame_keeps_its_levels_as_tagged() {
        // Grey at Y 200: 200 in full range, (200 - 16) * 255 / 219 = 214 read as limited.
        let frame = yuv422(16, 8, [200, 128, 128]);
        unsafe { (*frame.raw()).color_range = sys::AVColorRange::AVCOL_RANGE_JPEG };
        let tagged = to_rgba_as_tagged(&frame).unwrap();
        assert_eq!((tagged.width, tagged.height), (16, 8));
        assert!(
            (tagged.pixels[0] as i32 - 200).abs() <= 1,
            "{:?}",
            &tagged.pixels[..4]
        );
        assert_eq!(tagged.pixels[3], 255);
        let limited = to_rgba(&frame, 16, 8).unwrap();
        assert!(
            (limited.pixels[0] as i32 - 214).abs() <= 1,
            "{:?}",
            &limited.pixels[..4]
        );
        // Untagged range is limited either way.
        let frame = yuv422(16, 8, [200, 128, 128]);
        let untagged = to_rgba_as_tagged(&frame).unwrap();
        assert!((untagged.pixels[0] as i32 - 214).abs() <= 1);
    }

    #[test]
    fn a_picture_scales_with_its_alpha() {
        let image = RgbaImage {
            width: 8,
            height: 4,
            pixels: [10, 20, 30, 128].repeat(32),
        };
        let half = image.scaled(4, 2).unwrap();
        assert_eq!((half.width, half.height, half.pixels.len()), (4, 2, 32));
        for p in half.pixels.as_chunks::<4>().0 {
            assert!(
                p.iter()
                    .zip([10, 20, 30, 128])
                    .all(|(a, b)| (*a as i32 - b).abs() <= 1)
            );
        }
        assert_eq!(image.scaled(8, 4).unwrap().pixels, image.pixels);
    }
}
