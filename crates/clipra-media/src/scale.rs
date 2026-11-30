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

/// Scales a frame in memory (not a GPU frame) to `width` x `height` RGBA.
pub fn to_rgba(frame: &Frame, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
    if frame.is_vulkan() {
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
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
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
        Ok(RgbaImage {
            width,
            height,
            pixels,
        })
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
