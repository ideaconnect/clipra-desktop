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

/// Scales a frame in memory (not a GPU frame) to `width` x `height` RGBA.
pub fn to_rgba(frame: &Frame, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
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
}
