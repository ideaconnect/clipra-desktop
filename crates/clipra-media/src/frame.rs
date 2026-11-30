//! Decoded frames: on the GPU (`AVVkFrame` on the shared device) or in memory.

use crate::sys;

/// A stream's colour description, as FFmpeg numbers it (`AVColorSpace`, `AVColorRange`,
/// `AVColorTransferCharacteristic`, `AVColorPrimaries`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorInfo {
    pub matrix: u32,
    pub range: u32,
    pub transfer: u32,
    pub primaries: u32,
}

impl ColorInfo {
    /// Full ("JPEG") range rather than limited.
    pub fn is_full_range(&self) -> bool {
        self.range == sys::AVColorRange::AVCOL_RANGE_JPEG.0
    }

    /// HLG or PQ: an HDR source that the SDR pipeline tone-maps (ADR 0004).
    pub fn is_hdr(&self) -> bool {
        self.transfer == sys::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084.0
            || self.transfer == sys::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67.0
    }
}

/// A decoded video frame. Cloning takes another reference to the same picture.
pub struct Frame {
    pub(crate) ptr: *mut sys::AVFrame,
    pub(crate) time_base: sys::AVRational,
}

// FFmpeg frames are reference counted and may be moved between threads.
unsafe impl Send for Frame {}

impl Clone for Frame {
    fn clone(&self) -> Self {
        let ptr = unsafe { sys::av_frame_clone(self.ptr) };
        assert!(!ptr.is_null(), "out of memory");
        Self {
            ptr,
            time_base: self.time_base,
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { sys::av_frame_free(&mut self.ptr) };
    }
}

impl Frame {
    pub fn width(&self) -> i32 {
        unsafe { (*self.ptr).width }
    }

    pub fn height(&self) -> i32 {
        unsafe { (*self.ptr).height }
    }

    /// The presentation time in microseconds of the stream, or `None` without one.
    pub fn pts_us(&self) -> Option<i64> {
        let pts = unsafe { (*self.ptr).best_effort_timestamp };
        (pts != sys::AV_NOPTS_VALUE)
            .then(|| unsafe { sys::av_rescale_q(pts, self.time_base, sys::AV_TIME_BASE_Q) })
    }

    pub fn format(&self) -> sys::AVPixelFormat {
        sys::AVPixelFormat(unsafe { (*self.ptr).format })
    }

    pub fn is_vulkan(&self) -> bool {
        self.format() == sys::AVPixelFormat::AV_PIX_FMT_VULKAN
    }

    /// The pixel format of the picture itself: the frame format in memory, or the frames
    /// context's `sw_format` (NV12, P010) on the GPU.
    pub fn picture_format(&self) -> sys::AVPixelFormat {
        unsafe {
            if self.is_vulkan() && !(*self.ptr).hw_frames_ctx.is_null() {
                let fc = (*(*self.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
                (*fc).sw_format
            } else {
                self.format()
            }
        }
    }

    pub fn color(&self) -> ColorInfo {
        unsafe {
            ColorInfo {
                matrix: (*self.ptr).colorspace.0,
                range: (*self.ptr).color_range.0,
                transfer: (*self.ptr).color_trc.0,
                primaries: (*self.ptr).color_primaries.0,
            }
        }
    }

    /// The frame on the GPU, if it was decoded there.
    pub fn vk(&self) -> Option<VkFrameRef<'_>> {
        self.is_vulkan().then_some(VkFrameRef { frame: self })
    }

    /// Plane `i` of a frame in memory: its bytes and its stride.
    pub fn plane(&self, i: usize) -> Option<(&[u8], usize)> {
        if self.is_vulkan() || i >= 8 {
            return None;
        }
        unsafe {
            let data = (*self.ptr).data[i];
            let stride = (*self.ptr).linesize[i];
            if data.is_null() || stride <= 0 {
                return None;
            }
            let desc = sys::av_pix_fmt_desc_get(self.format());
            let shift = if i == 0 || desc.is_null() {
                0
            } else {
                (*desc).log2_chroma_h
            };
            let rows = (self.height() + (1 << shift) - 1) >> shift;
            Some((
                std::slice::from_raw_parts(data, stride as usize * rows as usize),
                stride as usize,
            ))
        }
    }

    pub fn raw(&self) -> *mut sys::AVFrame {
        self.ptr
    }
}

/// A frame on the shared Vulkan device. Access to its `AVVkFrame` goes through
/// [`VkFrameRef::with_locked`], which holds FFmpeg's frame lock.
pub struct VkFrameRef<'a> {
    frame: &'a Frame,
}

impl VkFrameRef<'_> {
    /// Runs `f` with the frame's `AVVkFrame` locked. The caller must keep `layout`, `access`
    /// and the semaphore value up to date when it changes them (FFmpeg's contract).
    pub fn with_locked<R>(&self, f: impl FnOnce(&mut sys::AVVkFrame) -> R) -> R {
        unsafe {
            let raw = self.frame.ptr;
            let vkf = (*raw).data[0] as *mut sys::AVVkFrame;
            let fc = (*(*raw).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            let vkfc = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
            if let Some(lock) = (*vkfc).lock_frame {
                lock(fc, vkf);
            }
            let r = f(&mut *vkf);
            if let Some(unlock) = (*vkfc).unlock_frame {
                unlock(fc, vkf);
            }
            r
        }
    }

    /// The Vulkan formats of the frames context, one per image (`VK_FORMAT_UNDEFINED` after
    /// the last).
    pub fn vk_formats(&self) -> [u32; 8] {
        unsafe {
            let fc = (*(*self.frame.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            let vkfc = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
            (*vkfc).format.map(|f| f.0 as u32)
        }
    }

    /// The image usage flags the frames were created with.
    pub fn usage(&self) -> u32 {
        unsafe {
            let fc = (*(*self.frame.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            let vkfc = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
            (*vkfc).usage.0
        }
    }
}
