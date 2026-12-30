//! Decoded frames: on the GPU (`AVVkFrame` on the shared device, or a VA surface) or in memory.

use crate::MediaError;
use crate::sys;

/// A stream's colour description, as FFmpeg numbers it (`AVColorSpace`, `AVColorRange`,
/// `AVColorTransferCharacteristic`, `AVColorPrimaries`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorInfo {
    pub matrix: i64,
    pub range: i64,
    pub transfer: i64,
    pub primaries: i64,
}

impl ColorInfo {
    /// Full ("JPEG") range rather than limited.
    pub fn is_full_range(&self) -> bool {
        self.range == sys::enum_value(sys::AVColorRange::AVCOL_RANGE_JPEG.0)
    }

    /// PQ (SMPTE ST 2084), the transfer of HDR10 and HDR10+.
    pub fn is_pq(&self) -> bool {
        self.transfer == sys::enum_value(sys::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084.0)
    }

    /// HLG (ARIB STD-B67).
    pub fn is_hlg(&self) -> bool {
        self.transfer
            == sys::enum_value(sys::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67.0)
    }

    /// HLG or PQ: an HDR source that the SDR pipeline tone-maps (ADR 0004).
    pub fn is_hdr(&self) -> bool {
        self.is_pq() || self.is_hlg()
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
    /// A blank frame of `format` in memory, `width` x `height` (FFmpeg pads its rows).
    pub fn in_memory(
        format: sys::AVPixelFormat,
        width: i32,
        height: i32,
    ) -> Result<Self, crate::MediaError> {
        unsafe {
            let mut f = sys::av_frame_alloc();
            if f.is_null() {
                return Err(crate::MediaError::Unsupported("out of memory".into()));
            }
            (*f).format = format.0;
            (*f).width = width;
            (*f).height = height;
            let r = sys::av_frame_get_buffer(f, 0);
            if r < 0 {
                sys::av_frame_free(&mut f);
                return Err(crate::MediaError::ffmpeg("frame", r));
            }
            Ok(Self {
                ptr: f,
                time_base: sys::AVRational { num: 0, den: 1 },
            })
        }
    }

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

    /// A VA surface of VA-API on the app's GPU (#33).
    pub fn is_vaapi(&self) -> bool {
        self.format() == sys::AVPixelFormat::AV_PIX_FMT_VAAPI
    }

    /// Decoded on the GPU (Vulkan Video or VA-API): the picture is not in memory.
    pub fn is_hardware(&self) -> bool {
        self.is_vulkan() || self.is_vaapi()
    }

    /// The pixel format of the picture itself: the frame format in memory, or the frames
    /// context's `sw_format` (NV12, P010) on the GPU.
    pub fn picture_format(&self) -> sys::AVPixelFormat {
        unsafe {
            if self.is_hardware() && !(*self.ptr).hw_frames_ctx.is_null() {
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
                matrix: sys::enum_value((*self.ptr).colorspace.0),
                range: sys::enum_value((*self.ptr).color_range.0),
                transfer: sys::enum_value((*self.ptr).color_trc.0),
                primaries: sys::enum_value((*self.ptr).color_primaries.0),
            }
        }
    }

    /// The frame on the GPU, if it was decoded there.
    pub fn vk(&self) -> Option<VkFrameRef<'_>> {
        self.is_vulkan().then_some(VkFrameRef { frame: self })
    }

    /// A VA surface mapped as a DRM PRIME frame for reading ([`Frame::drm`]): its planes as
    /// dma-bufs with their DRM format modifier, as VA-API exports them (a layer per plane,
    /// `R8` and `GR88` for NV12, `R16` and `GR1616` for P010). FFmpeg waits for the decode of the
    /// surface first (`vaSyncSurface`). The mapping holds the surface, and so the decoder doesn't
    /// decode into it again, until it is dropped.
    pub fn map_drm(&self) -> Result<Frame, MediaError> {
        if !self.is_vaapi() {
            return Err(MediaError::Unsupported("not a VA-API frame".into()));
        }
        // SAFETY: a new frame that FFmpeg's VA-API code fills with the mapping, which holds a
        // reference to the surface; on failure it is freed here.
        unsafe {
            let mut drm = sys::av_frame_alloc();
            if drm.is_null() {
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            (*drm).format = sys::AVPixelFormat::AV_PIX_FMT_DRM_PRIME.0;
            let r = sys::av_hwframe_map(drm, self.ptr, sys::AV_HWFRAME_MAP_READ.0 as i32);
            if r < 0 {
                sys::av_frame_free(&mut drm);
                return Err(MediaError::ffmpeg("map the VA surface as dma-bufs", r));
            }
            Ok(Frame {
                ptr: drm,
                time_base: self.time_base,
            })
        }
    }

    /// The dma-bufs of a DRM PRIME frame ([`Frame::map_drm`]).
    pub fn drm(&self) -> Option<&sys::AVDRMFrameDescriptor> {
        if self.format() != sys::AVPixelFormat::AV_PIX_FMT_DRM_PRIME {
            return None;
        }
        // SAFETY: a DRM PRIME frame's `data[0]` is its descriptor, which lives as long as it.
        unsafe { ((*self.ptr).data[0] as *const sys::AVDRMFrameDescriptor).as_ref() }
    }

    /// A frame decoded on the GPU copied to memory (NV12 or P010), with its time and colour
    /// description: the way a VA surface reaches the compositor where the GPU can't import it.
    pub fn download(&self) -> Result<Frame, MediaError> {
        // SAFETY: a new frame that FFmpeg fills in a format the frames context transfers to;
        // on failure it is freed here.
        unsafe {
            let mut out = sys::av_frame_alloc();
            if out.is_null() {
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            let mut r = sys::av_hwframe_transfer_data(out, self.ptr, 0);
            if r >= 0 {
                r = sys::av_frame_copy_props(out, self.ptr);
            }
            if r < 0 {
                sys::av_frame_free(&mut out);
                return Err(MediaError::ffmpeg("copy the frame to memory", r));
            }
            Ok(Frame {
                ptr: out,
                time_base: self.time_base,
            })
        }
    }

    /// Plane `i` of a frame in memory: its bytes and its stride.
    pub fn plane(&self, i: usize) -> Option<(&[u8], usize)> {
        if self.is_hardware() || self.drm().is_some() || i >= 8 {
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

    /// The size the frames context's images have: the decoder's stored size, at least the
    /// picture's (H.264 stores 1080 rows as 1088).
    pub fn stored_size(&self) -> (u32, u32) {
        unsafe {
            let fc = (*(*self.frame.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            ((*fc).width as u32, (*fc).height as u32)
        }
    }

    /// The Vulkan formats of the frames context, one per image (`VK_FORMAT_UNDEFINED` after
    /// the last).
    pub fn vk_formats(&self) -> [u32; 8] {
        unsafe {
            let fc = (*(*self.frame.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            let vkfc = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
            (*vkfc).format.map(|f| sys::enum_raw(sys::enum_value(f.0)))
        }
    }

    /// The frame's image has a DRM format modifier: it is shared outside Vulkan as a dma-buf (a
    /// VA-API encoder's input, #53). Whoever writes it takes it from the external queue family
    /// (`VK_QUEUE_FAMILY_EXTERNAL`) when the frame's `queue_family` says it is there, and releases
    /// it back to it in the general layout after writing, so the other driver sees the writes.
    pub fn is_dmabuf(&self) -> bool {
        unsafe {
            let fc = (*(*self.frame.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            let vkfc = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
            (*vkfc).tiling == sys::VkImageTiling::VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT
        }
    }

    /// The image usage flags the frames were created with.
    pub fn usage(&self) -> u32 {
        unsafe {
            let fc = (*(*self.frame.ptr).hw_frames_ctx).data as *mut sys::AVHWFramesContext;
            let vkfc = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
            sys::enum_raw(sys::enum_value((*vkfc).usage.0))
        }
    }
}
