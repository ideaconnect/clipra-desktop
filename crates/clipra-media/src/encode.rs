//! Video and audio encoding, and MP4 muxing (ADR 0004).
//!
//! Encoders are chosen by name from an allowlist, never by codec id, so a GPL encoder present in
//! a system FFmpeg (libx264, libx265) or a non-free one (libfdk_aac) is never used (ADR 0002).
//! Hardware first: Vulkan Video on the shared device, then VA-API on the same GPU where Vulkan
//! Video can't encode the codec or the size (see [`choose_encoders`]); software only where an
//! allowed encoder exists (OpenH264 for H.264, when the user allows it and it opens, see
//! [`crate::openh264`]; SVT-AV1 for AV1; none for HEVC).
//!
//! A VA-API encoder takes Vulkan images of the shared device where the GPU shares them as
//! dma-bufs (#53): the engine fills them as it fills a Vulkan encoder's, and
//! [`VideoEncoder::send`] makes a VA surface of each (`crate::dmabuf`), so no frame is read back
//! to memory. Elsewhere it takes NV12 frames in memory and uploads them (see [`vaapi_input`]).

use std::ffi::CString;
use std::path::Path;
use std::ptr;

use clipra_gpu::{EncodeExtent, VideoCodecOps, VideoEncodeExtents};

use crate::audio::{CHANNELS, SAMPLE_RATE};
use crate::demux::Packet;
use crate::dmabuf::DmabufExport;
use crate::error::{MediaError, check};
use crate::frame::Frame;
use crate::hw::HwDevice;
use crate::openh264::{self, Library};
use crate::sys;

/// The video codecs Clipra exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodecKind {
    H264,
    Hevc,
    Av1,
}

/// How an encoder runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderBackend {
    /// Vulkan Video on the shared device: input frames are `AVVkFrame`s from [`VideoEncoder::input_frame`].
    Vulkan,
    /// VA-API on the same GPU: input frames are Vulkan images that [`VideoEncoder::send`] makes
    /// the encoder's VA surfaces of, as dma-bufs, where the GPU shares them; else NV12 in memory
    /// that it uploads into its surfaces.
    Vaapi,
    /// Software: input frames are YUV 4:2:0 in memory.
    Software,
}

impl EncoderBackend {
    /// On the GPU (Vulkan Video or VA-API).
    pub fn is_hardware(self) -> bool {
        matches!(self, Self::Vulkan | Self::Vaapi)
    }
}

impl VideoCodecKind {
    /// Allowed encoders, best first.
    fn encoders(self) -> &'static [(&'static str, EncoderBackend)] {
        match self {
            Self::H264 => &[
                ("h264_vulkan", EncoderBackend::Vulkan),
                ("h264_vaapi", EncoderBackend::Vaapi),
                ("libopenh264", EncoderBackend::Software),
            ],
            Self::Hevc => &[
                ("hevc_vulkan", EncoderBackend::Vulkan),
                ("hevc_vaapi", EncoderBackend::Vaapi),
            ],
            Self::Av1 => &[
                ("av1_vulkan", EncoderBackend::Vulkan),
                ("av1_vaapi", EncoderBackend::Vaapi),
                ("libsvtav1", EncoderBackend::Software),
            ],
        }
    }

    /// The GPU's encode operation for the codec ([`VideoCodecOps`]).
    pub fn encode_op(self) -> u32 {
        match self {
            Self::H264 => VideoCodecOps::ENCODE_H264,
            Self::Hevc => VideoCodecOps::ENCODE_H265,
            Self::Av1 => VideoCodecOps::ENCODE_AV1,
        }
    }

    /// The largest frame the codec's allowed software encoder takes; `None` for HEVC, which has
    /// none (ADR 0002).
    pub fn software_limit(self) -> Option<SoftwareLimit> {
        match self {
            // OpenH264's README, Encoder Features: "Constrained Baseline Profile up to Level 5.2
            // (Max frame size is 36864 macro-blocks)". Its `ParamValidationExt`
            // (codec/encoder/core/src/encoder_ext.cpp) rounds the size up to whole 16 x 16
            // macroblocks and refuses a larger area, whatever the width and height are.
            Self::H264 => Some(SoftwareLimit::Macroblocks(36_864)),
            Self::Hevc => None,
            // SVT-AV1's Docs/Parameters.md: SourceWidth [4-16384], SourceHeight [4-8704].
            Self::Av1 => Some(SoftwareLimit::Extent {
                width: 16_384,
                height: 8_704,
            }),
        }
    }
}

/// The largest frame a software encoder takes, from the encoder's own documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftwareLimit {
    /// At most this many 16 x 16 macroblocks, the size rounded up to whole ones (OpenH264).
    Macroblocks(u32),
    /// Up to this width and up to this height (SVT-AV1).
    Extent { width: u32, height: u32 },
}

impl SoftwareLimit {
    /// Whether a `width` x `height` frame is within the limit.
    pub fn takes(self, width: u32, height: u32) -> bool {
        match self {
            Self::Macroblocks(most) => {
                u64::from(width.div_ceil(16)) * u64::from(height.div_ceil(16)) <= u64::from(most)
            }
            Self::Extent {
                width: widest,
                height: tallest,
            } => width <= widest && height <= tallest,
        }
    }
}

/// The largest frame one encoder takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameLimit {
    /// A GPU encoder's: the size rounded up to the granularity, up to the maximum (Vulkan
    /// Video's extent; VA-API's surfaces, see `crate::vaapi`).
    Gpu(EncodeExtent),
    /// A software encoder's documented limit.
    Software(SoftwareLimit),
    /// Not known: a Vulkan driver that gave no extent. Every size is tried, as before #21.
    Unknown,
}

impl FrameLimit {
    /// Whether a `width` x `height` frame is within the limit.
    pub fn takes(self, width: u32, height: u32) -> bool {
        match self {
            Self::Gpu(extent) => extent.takes(width, height),
            Self::Software(limit) => limit.takes(width, height),
            Self::Unknown => true,
        }
    }
}

/// What the GPU encodes, as [`choose_encoders`] reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncodeSupport {
    /// Vulkan Video's encode operations (`GpuCaps::video`, without what the developer switch
    /// `CLIPRA_HIDE_VULKAN_VIDEO` hides)...
    pub vulkan: VideoCodecOps,
    /// ...and the largest pictures it takes (`GpuCaps::encode_extents`).
    pub vulkan_extents: VideoEncodeExtents,
    /// The codecs VA-API encodes on the same GPU, with the largest pictures
    /// ([`crate::VaapiDevice::encode`]).
    pub vaapi: VideoEncodeExtents,
}

/// One encoder that a machine may use for a codec, and the largest frame it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderChoice {
    pub name: &'static str,
    pub backend: EncoderBackend,
    pub limit: FrameLimit,
}

/// The encoders of `codec` that a machine with `support` may use, in the order
/// [`VideoEncoder::open`] tries them (hardware first, ADR 0004): Vulkan Video when the GPU
/// encodes that very codec, then VA-API when it encodes the codec, then the codec's allowed
/// software encoder when `software` says it is there (FFmpeg has it, and OpenH264 is allowed and
/// opens). HEVC has no software encoder. The export screen shows what this list encodes.
pub fn choose_encoders(
    codec: VideoCodecKind,
    support: &EncodeSupport,
    software: bool,
) -> Vec<EncoderChoice> {
    let op = codec.encode_op();
    codec
        .encoders()
        .iter()
        .filter_map(|&(name, backend)| {
            let limit = match backend {
                EncoderBackend::Vulkan if support.vulkan.has(op) => support
                    .vulkan_extents
                    .of(op)
                    .map_or(FrameLimit::Unknown, FrameLimit::Gpu),
                EncoderBackend::Vaapi => FrameLimit::Gpu(support.vaapi.of(op)?),
                EncoderBackend::Software if software => {
                    FrameLimit::Software(codec.software_limit()?)
                }
                _ => return None,
            };
            Some(EncoderChoice {
                name,
                backend,
                limit,
            })
        })
        .collect()
}

/// What to encode.
#[derive(Clone, Copy, Debug)]
pub struct VideoEncoderConfig {
    pub codec: VideoCodecKind,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    /// Bits per second (the mobile bitrate formula, `ExportSettings::video_bitrate`).
    pub bitrate: i64,
    /// Frames between key frames.
    pub gop: i32,
}

pub struct VideoEncoder {
    ctx: *mut sys::AVCodecContext,
    /// The encoder's frames: Vulkan images for Vulkan encoders, VA surfaces for VA-API ones.
    frames: *mut sys::AVBufferRef,
    /// A VA-API encoder's input frames on the shared Vulkan device, which become its surfaces
    /// ([`vaapi_input`]); `None` when its input comes in memory.
    vulkan_input: Option<VulkanInput>,
    pub backend: EncoderBackend,
    pub name: &'static str,
}

unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    /// The encoders this machine may use for `codec`, in the order [`VideoEncoder::open`] tries
    /// them ([`choose_encoders`], which the export screen uses too), each that FFmpeg has. Only
    /// OpenH264 is opened to find out (once, see [`openh264::library`]): it counts only when the
    /// user allows it and it opens. VA-API is opened on first use ([`HwDevice::vaapi`]).
    pub fn available(codec: VideoCodecKind, hw: Option<&HwDevice>) -> Vec<EncoderChoice> {
        let found = |name: &str| {
            let c = CString::new(name).unwrap();
            unsafe { !sys::avcodec_find_encoder_by_name(c.as_ptr()).is_null() }
        };
        let support = hw.map_or_else(EncodeSupport::default, |h| EncodeSupport {
            vulkan: h.gpu.caps.video,
            vulkan_extents: h.gpu.caps.encode_extents,
            vaapi: h.vaapi().map(|va| va.encode).unwrap_or_default(),
        });
        let software = codec.encoders().iter().any(|&(name, backend)| {
            backend == EncoderBackend::Software
                && found(name)
                && (name != openh264::ENCODER || openh264::library().is_some())
        });
        choose_encoders(codec, &support, software)
            .into_iter()
            .filter(|e| found(e.name))
            .collect()
    }

    /// Opens the best encoder for `config` that works here: the first of
    /// [`VideoEncoder::available`] that takes the frame's size and opens.
    pub fn open(config: VideoEncoderConfig, hw: Option<&HwDevice>) -> Result<Self, MediaError> {
        let (width, height) = (config.width.max(0) as u32, config.height.max(0) as u32);
        let mut last = MediaError::Unsupported(format!("no allowed {:?} encoder", config.codec));
        for encoder in Self::available(config.codec, hw) {
            if !encoder.limit.takes(width, height) {
                log::info!(
                    "encoder {} skipped: {width}x{height} is larger than it takes",
                    encoder.name
                );
                last = MediaError::Unsupported(format!(
                    "{} can't encode {width}x{height}",
                    encoder.name
                ));
                continue;
            }
            match Self::open_with(encoder, config, hw) {
                Ok(e) => return Ok(e),
                Err(e) => {
                    log::warn!("encoder {} did not open: {e}", encoder.name);
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// Opens `encoder`, one of [`VideoEncoder::available`], whatever the size.
    pub fn open_with(
        encoder: EncoderChoice,
        config: VideoEncoderConfig,
        hw: Option<&HwDevice>,
    ) -> Result<Self, MediaError> {
        let library = if encoder.name == openh264::ENCODER {
            openh264::library()
        } else {
            None
        };
        Self::open_one(encoder.name, encoder.backend, config, hw, library.as_ref())
    }

    /// Opens the encoder `name`; `openh264` is the library OpenH264 loads.
    pub(crate) fn open_one(
        name: &'static str,
        backend: EncoderBackend,
        config: VideoEncoderConfig,
        hw: Option<&HwDevice>,
        openh264: Option<&Library>,
    ) -> Result<Self, MediaError> {
        unsafe {
            let c_name = CString::new(name).unwrap();
            let codec = sys::avcodec_find_encoder_by_name(c_name.as_ptr());
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            let mut enc = Self {
                ctx,
                frames: ptr::null_mut(),
                vulkan_input: None,
                backend,
                name,
            };
            (*ctx).width = config.width;
            (*ctx).height = config.height;
            (*ctx).time_base = sys::AVRational {
                num: 1,
                den: config.fps,
            };
            (*ctx).framerate = sys::AVRational {
                num: config.fps,
                den: 1,
            };
            (*ctx).bit_rate = config.bitrate;
            if backend.is_hardware() {
                // A capped variable bitrate; SVT-AV1 and openh264 refuse these settings. FFmpeg's
                // VA-API encoders take it as VBR where the driver has it, else CBR.
                (*ctx).rc_max_rate = config.bitrate * 3 / 2;
                (*ctx).rc_buffer_size = (config.bitrate * 2) as i32;
            }
            (*ctx).gop_size = config.gop;
            (*ctx).color_primaries = sys::AVColorPrimaries::AVCOL_PRI_BT709;
            (*ctx).color_trc = sys::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            (*ctx).colorspace = sys::AVColorSpace::AVCOL_SPC_BT709;
            (*ctx).color_range = sys::AVColorRange::AVCOL_RANGE_MPEG;
            (*ctx).flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            match backend {
                EncoderBackend::Vulkan => {
                    let hw = hw.ok_or_else(|| MediaError::Unsupported("no GPU".into()))?;
                    (*ctx).pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_VULKAN;
                    (*ctx).sw_pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_NV12;
                    (*ctx).hw_device_ctx = sys::av_buffer_ref(hw.buf);
                    let frames = sys::av_hwframe_ctx_alloc(hw.buf);
                    if frames.is_null() {
                        return Err(MediaError::Unsupported("out of memory".into()));
                    }
                    enc.frames = frames;
                    let fc = (*frames).data as *mut sys::AVHWFramesContext;
                    (*fc).format = sys::AVPixelFormat::AV_PIX_FMT_VULKAN;
                    (*fc).sw_format = sys::AVPixelFormat::AV_PIX_FMT_NV12;
                    (*fc).width = config.width;
                    (*fc).height = config.height;
                    let vk = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
                    // Filled by our copy (TRANSFER_DST) and read by the encoder; FFmpeg adds the
                    // rest of what it needs.
                    (*vk).usage = sys::VkImageUsageFlagBits(
                        sys::VkImageUsageFlagBits::VK_IMAGE_USAGE_TRANSFER_DST_BIT.0
                            | sys::VkImageUsageFlagBits::VK_IMAGE_USAGE_TRANSFER_SRC_BIT.0
                            | sys::VkImageUsageFlagBits::VK_IMAGE_USAGE_SAMPLED_BIT.0
                            | sys::VkImageUsageFlagBits::VK_IMAGE_USAGE_VIDEO_ENCODE_SRC_BIT_KHR.0,
                    );
                    check("encoder frames", sys::av_hwframe_ctx_init(frames))?;
                    (*ctx).hw_frames_ctx = sys::av_buffer_ref(frames);
                }
                EncoderBackend::Vaapi => {
                    let hw = hw.ok_or_else(|| MediaError::Unsupported("no GPU".into()))?;
                    let va = hw
                        .vaapi()
                        .ok_or_else(|| MediaError::Unsupported("no VA-API".into()))?;
                    (*ctx).pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_VAAPI;
                    (*ctx).sw_pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_NV12;
                    let input = vaapi_input(hw, va, &config)?;
                    enc.frames = input.surfaces.into_raw();
                    enc.vulkan_input = input.vulkan;
                    (*ctx).hw_frames_ctx = sys::av_buffer_ref(enc.frames);
                }
                EncoderBackend::Software => {
                    (*ctx).pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_YUV420P;
                    (*ctx).thread_count = 0;
                }
            }
            let mut opts = ptr::null_mut();
            for (key, value) in openh264::open_options(name, openh264) {
                sys::av_dict_set(&mut opts, key.as_ptr(), value.as_ptr(), 0);
            }
            let r = sys::avcodec_open2(ctx, codec, &mut opts);
            // What is left was not used: a system FFmpeg has no `openh264_library` (it links
            // OpenH264), which is harmless.
            if !sys::av_dict_get(
                opts,
                c"".as_ptr(),
                ptr::null(),
                sys::AV_DICT_IGNORE_SUFFIX as i32,
            )
            .is_null()
            {
                log::debug!("encoder {name} ignored an option: FFmpeg links OpenH264");
            }
            sys::av_dict_free(&mut opts);
            check("open the encoder", r)?;
            log::info!(
                "video encoder {name} ({backend:?}) {}x{} at {} fps, {} b/s",
                config.width,
                config.height,
                config.fps,
                config.bitrate
            );
            Ok(enc)
        }
    }

    /// An empty frame for the next picture: on the GPU for Vulkan encoders and for VA-API ones
    /// that take Vulkan images (fill it with the engine's NV12 copy; a VA-API encoder's may be
    /// larger than the picture, rounded up to the codec's blocks); in memory for the others, NV12
    /// for VA-API (uploaded by `send`) and YUV 4:2:0 for software ones.
    pub fn input_frame(&self) -> Result<Frame, MediaError> {
        let (width, height) = unsafe { ((*self.ctx).width, (*self.ctx).height) };
        let mut frame = match self.backend {
            // SAFETY: `frames` is the encoder's Vulkan frames context.
            EncoderBackend::Vulkan => unsafe { gpu_frame(self.frames)? },
            // SAFETY: the input's frames are a Vulkan frames context.
            EncoderBackend::Vaapi if let Some(input) = &self.vulkan_input => unsafe {
                gpu_frame(input.frames.0)?
            },
            EncoderBackend::Vaapi => {
                Frame::in_memory(sys::AVPixelFormat::AV_PIX_FMT_NV12, width, height)?
            }
            EncoderBackend::Software => {
                Frame::in_memory(sys::AVPixelFormat::AV_PIX_FMT_YUV420P, width, height)?
            }
        };
        frame.time_base = unsafe { (*self.ctx).time_base };
        Ok(frame)
    }

    /// Sends frame number `index` (its time is `index / fps`), or `None` to drain. A VA-API
    /// encoder's frame becomes one of its surfaces first: made on the Vulkan image's dma-buf, or
    /// uploaded from memory.
    pub fn send(&mut self, frame: Option<(&Frame, i64)>) -> Result<(), MediaError> {
        unsafe {
            let mut surface = ptr::null_mut();
            let ptr = match frame {
                Some((f, index)) => {
                    (*f.ptr).pts = index;
                    if self.backend == EncoderBackend::Vaapi {
                        surface = match &self.vulkan_input {
                            Some(input) if f.is_vulkan() => input.surface(self.frames, f)?,
                            _ => self.upload(f)?,
                        };
                        surface as *const _
                    } else {
                        f.ptr as *const _
                    }
                }
                None => ptr::null(),
            };
            let r = sys::avcodec_send_frame(self.ctx, ptr);
            // The encoder took its own reference.
            sys::av_frame_free(&mut surface);
            if r == sys::AVERROR_EOF {
                return Ok(());
            }
            check("encode", r).map(|_| ())
        }
    }

    /// `frame` (NV12 in memory) copied into a new surface of the encoder's frames, with its
    /// time and properties.
    ///
    /// # Safety
    /// The encoder must be a VA-API one (its `frames` are VA-API frames).
    unsafe fn upload(&self, frame: &Frame) -> Result<*mut sys::AVFrame, MediaError> {
        unsafe {
            let mut surface = sys::av_frame_alloc();
            if surface.is_null() {
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            let mut r = sys::av_hwframe_get_buffer(self.frames, surface, 0);
            if r >= 0 {
                r = sys::av_hwframe_transfer_data(surface, frame.ptr, 0);
            }
            if r >= 0 {
                r = sys::av_frame_copy_props(surface, frame.ptr);
            }
            if r < 0 {
                sys::av_frame_free(&mut surface);
                return Err(MediaError::ffmpeg("upload to VA-API", r));
            }
            Ok(surface)
        }
    }

    /// The next encoded packet; `Ok(None)` when the encoder needs more input, `Err(Eof)` when
    /// drained.
    pub fn receive(&mut self) -> Result<Option<Packet>, MediaError> {
        receive_packet(self.ctx)
    }

    pub(crate) fn ctx(&self) -> *mut sys::AVCodecContext {
        self.ctx
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe {
            sys::avcodec_free_context(&mut self.ctx);
            sys::av_buffer_unref(&mut self.frames);
        }
    }
}

/// A new frame of the hardware frames context `frames`.
///
/// # Safety
/// `frames` must be an initialized hardware frames context.
unsafe fn gpu_frame(frames: *mut sys::AVBufferRef) -> Result<Frame, MediaError> {
    unsafe {
        let mut f = sys::av_frame_alloc();
        if f.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        let r = sys::av_hwframe_get_buffer(frames, f, 0);
        if r < 0 {
            sys::av_frame_free(&mut f);
            return Err(MediaError::ffmpeg("encoder frame", r));
        }
        Ok(Frame {
            ptr: f,
            time_base: sys::AVRational { num: 0, den: 1 },
        })
    }
}

/// A reference to a hardware frames context, unreferenced when dropped.
struct FramesRef(*mut sys::AVBufferRef);

impl FramesRef {
    /// The reference, for the caller to own.
    fn into_raw(self) -> *mut sys::AVBufferRef {
        std::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for FramesRef {
    fn drop(&mut self) {
        // SAFETY: an owned reference, or null.
        unsafe { sys::av_buffer_unref(&mut self.0) };
    }
}

/// A VA-API encoder's frames ([`vaapi_input`]).
struct VaapiInput {
    /// The VA-API frames context the encoder is given (`hw_frames_ctx`).
    surfaces: FramesRef,
    /// Vulkan frames that become its surfaces; `None` for input in memory.
    vulkan: Option<VulkanInput>,
}

/// A VA-API encoder's input frames on the shared Vulkan device: NV12 images with one of the
/// device's dma-buf modifiers, made exportable by FFmpeg, and what exports them.
struct VulkanInput {
    frames: FramesRef,
    export: DmabufExport,
}

impl VulkanInput {
    /// A new surface of the VA-API frames `surfaces` on the image of `frame`, one of this input's
    /// frames, with its time and properties. The surface holds the frame (and its dma-buf) until
    /// the encoder lets it go.
    fn surface(
        &self,
        surfaces: *mut sys::AVBufferRef,
        frame: &Frame,
    ) -> Result<*mut sys::AVFrame, MediaError> {
        // SAFETY: `frame` is a frame of `frames` (DRM format modifier tiling, dma-buf export, one
        // NV12 image), and `surfaces` is a VA-API frames context of the same size.
        unsafe {
            let mut drm = self.export.export(frame)?;
            let surface = map_to_surface(surfaces, drm);
            sys::av_frame_free(&mut drm);
            surface
        }
    }
}

/// A VA-API encoder's frames for `config` (#53). Where the shared device makes NV12 images it can
/// export as dma-bufs ([`clipra_gpu::GpuCaps::nv12_dmabuf_modifiers`]), the input is a Vulkan
/// frames context of them, and each frame becomes a VA surface on its dma-buf
/// ([`VulkanInput::surface`]), so a frame never leaves the GPU. Their size is the picture's
/// rounded up to the codec's blocks (the VA-API limit's granularity, see `crate::vaapi`), the
/// size FFmpeg's encoder codes, so the encoder reads no line past the image. One frame is made a
/// surface here to find out that the driver takes them; where it doesn't, or the GPU makes none,
/// the input is NV12 in memory, which [`VideoEncoder::send`] uploads into surfaces of the
/// picture's size.
fn vaapi_input(
    hw: &HwDevice,
    va: &crate::VaapiDevice,
    config: &VideoEncoderConfig,
) -> Result<VaapiInput, MediaError> {
    let modifiers = &hw.gpu.caps.nv12_dmabuf_modifiers;
    if modifiers.is_empty() {
        log::info!("VA-API input in memory: the GPU shares no NV12 images as dma-bufs");
    } else {
        let (mut width, mut height) = (config.width, config.height);
        if let Some(extent) = va.encode.of(config.codec.encode_op()) {
            let round = |size: i32, block: u32| {
                let block = block.max(1) as i32;
                (size + block - 1) / block * block
            };
            width = round(width, extent.granularity_width);
            height = round(height, extent.granularity_height);
        }
        match vulkan_input(hw, va, modifiers, width, height) {
            Ok((input, modifier)) => {
                log::info!(
                    "VA-API input on the GPU: Vulkan images of {width}x{height} as dma-bufs, \
                     modifier {modifier:#x}"
                );
                return Ok(input);
            }
            Err(e) => log::warn!("VA-API input in memory: no surface on a Vulkan image ({e})"),
        }
    }
    // NV12 surfaces, which `send` fills from an NV12 frame in memory: FFmpeg maps a surface in
    // the source frame's format to upload it (hwcontext_vaapi.c), so planar 4:2:0 would need the
    // driver to convert.
    Ok(VaapiInput {
        surfaces: vaapi_frames(va, config.width, config.height)?,
        vulkan: None,
    })
}

/// A VA-API frames context of NV12 surfaces of `width` x `height` on `va`.
fn vaapi_frames(va: &crate::VaapiDevice, width: i32, height: i32) -> Result<FramesRef, MediaError> {
    // SAFETY: FFmpeg allocates the context on a live device; it is filled, then initialized, and
    // unreferenced on failure.
    unsafe {
        let frames = FramesRef(sys::av_hwframe_ctx_alloc(va.buf));
        if frames.0.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        let fc = (*frames.0).data as *mut sys::AVHWFramesContext;
        (*fc).format = sys::AVPixelFormat::AV_PIX_FMT_VAAPI;
        (*fc).sw_format = sys::AVPixelFormat::AV_PIX_FMT_NV12;
        (*fc).width = width;
        (*fc).height = height;
        check("encoder frames", sys::av_hwframe_ctx_init(frames.0))?;
        Ok(frames)
    }
}

/// The DRM format modifier list of a Vulkan frames context (its `create_pnext`), which FFmpeg
/// reads each time it creates an image; the context owns it and frees it with
/// [`free_modifier_list`].
struct ModifierList {
    info: ash::vk::ImageDrmFormatModifierListCreateInfoEXT<'static>,
    /// What `info` points to.
    modifiers: Vec<u64>,
}

/// `AVHWFramesContext::free` of a context whose `user_opaque` is a boxed [`ModifierList`].
unsafe extern "C" fn free_modifier_list(fc: *mut sys::AVHWFramesContext) {
    // SAFETY: `user_opaque` was set from `Box::into_raw` and FFmpeg calls this once, when the
    // context is freed and creates no more images.
    unsafe {
        let list = (*fc).user_opaque as *mut ModifierList;
        if !list.is_null() {
            drop(Box::from_raw(list));
            (*fc).user_opaque = ptr::null_mut();
        }
    }
}

/// Vulkan frames of NV12 images of `width` x `height` with one of `modifiers`, exportable as
/// dma-bufs, and VA-API surfaces of the same size on `va` to make of them, with the modifier the
/// driver chose; one frame is made a surface to find out that the driver takes them.
fn vulkan_input(
    hw: &HwDevice,
    va: &crate::VaapiDevice,
    modifiers: &[u64],
    width: i32,
    height: i32,
) -> Result<(VaapiInput, u64), MediaError> {
    let surfaces = vaapi_frames(va, width, height)?;
    // SAFETY: as in `vaapi_frames`, on the shared Vulkan device; the modifier list lives as long
    // as the context (`free_modifier_list`).
    let frames = unsafe {
        let frames = FramesRef(sys::av_hwframe_ctx_alloc(hw.buf));
        if frames.0.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        let fc = (*frames.0).data as *mut sys::AVHWFramesContext;
        (*fc).format = sys::AVPixelFormat::AV_PIX_FMT_VULKAN;
        (*fc).sw_format = sys::AVPixelFormat::AV_PIX_FMT_NV12;
        (*fc).width = width;
        (*fc).height = height;
        let mut list = Box::new(ModifierList {
            info: Default::default(),
            modifiers: modifiers.to_vec(),
        });
        list.info.drm_format_modifier_count = list.modifiers.len() as u32;
        list.info.p_drm_format_modifiers = list.modifiers.as_ptr();
        let list = Box::into_raw(list);
        (*fc).user_opaque = list.cast();
        (*fc).free = Some(free_modifier_list);
        let vk = (*fc).hwctx as *mut sys::AVVulkanFramesContext;
        (*vk).tiling = sys::VkImageTiling::VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT;
        (*vk).create_pnext = (&raw mut (*list).info).cast();
        // Filled by the bridge's copy; FFmpeg adds what else the format supports, and the
        // dma-buf export.
        (*vk).usage = sys::VkImageUsageFlagBits::VK_IMAGE_USAGE_TRANSFER_DST_BIT;
        check("Vulkan frames", sys::av_hwframe_ctx_init(frames.0))?;
        frames
    };
    let input = VulkanInput {
        export: DmabufExport::new(&hw.gpu),
        frames,
    };
    // SAFETY: `frames` is an initialized frames context, so `frame` is one of its images.
    let (frame, modifier) = unsafe {
        let frame = gpu_frame(input.frames.0)?;
        let modifier = input.export.modifier(&frame)?;
        (frame, modifier)
    };
    let mut surface = input.surface(surfaces.0, &frame)?;
    // SAFETY: a frame of ours.
    unsafe { sys::av_frame_free(&mut surface) };
    Ok((
        VaapiInput {
            surfaces,
            vulkan: Some(input),
        },
        modifier,
    ))
}

/// A DRM PRIME frame `drm` mapped to a new surface of the VA-API frames context `surfaces`, with
/// its time and properties. The surface holds a reference to `drm` until the encoder lets it go.
///
/// # Safety
/// `drm` must be a DRM PRIME frame and `surfaces` a VA-API frames context of its size.
unsafe fn map_to_surface(
    surfaces: *mut sys::AVBufferRef,
    drm: *const sys::AVFrame,
) -> Result<*mut sys::AVFrame, MediaError> {
    unsafe {
        let mut surface = sys::av_frame_alloc();
        if surface.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        (*surface).format = sys::AVPixelFormat::AV_PIX_FMT_VAAPI.0;
        (*surface).hw_frames_ctx = sys::av_buffer_ref(surfaces);
        let mut r = sys::av_hwframe_map(surface, drm, sys::AV_HWFRAME_MAP_READ.0 as i32);
        if r >= 0 {
            r = sys::av_frame_copy_props(surface, drm);
        }
        if r < 0 {
            sys::av_frame_free(&mut surface);
            return Err(MediaError::ffmpeg("a VA-API surface on the dma-buf", r));
        }
        Ok(surface)
    }
}

fn receive_packet(ctx: *mut sys::AVCodecContext) -> Result<Option<Packet>, MediaError> {
    unsafe {
        let pkt = sys::av_packet_alloc();
        let packet = Packet::new(pkt);
        let r = sys::avcodec_receive_packet(ctx, pkt);
        if r == sys::AVERROR_EAGAIN {
            return Ok(None);
        }
        if r == sys::AVERROR_EOF {
            return Err(MediaError::Eof);
        }
        check("encode", r)?;
        Ok(Some(packet))
    }
}

/// AAC at 48 kHz stereo, from the engine's interleaved float samples.
pub struct AudioEncoder {
    ctx: *mut sys::AVCodecContext,
    frame: *mut sys::AVFrame,
    pending: Vec<f32>,
    next_pts: i64,
    /// Packets taken from the encoder so it never refuses input.
    packets: std::collections::VecDeque<Packet>,
    drained: bool,
}

unsafe impl Send for AudioEncoder {}

impl AudioEncoder {
    pub fn open(bitrate: i64) -> Result<Self, MediaError> {
        unsafe {
            let codec = sys::avcodec_find_encoder_by_name(c"aac".as_ptr());
            if codec.is_null() {
                return Err(MediaError::Unsupported("no AAC encoder".into()));
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            let mut enc = Self {
                ctx,
                frame: sys::av_frame_alloc(),
                pending: Vec::new(),
                next_pts: 0,
                packets: std::collections::VecDeque::new(),
                drained: false,
            };
            (*ctx).sample_rate = SAMPLE_RATE as i32;
            (*ctx).sample_fmt = sys::AVSampleFormat::AV_SAMPLE_FMT_FLTP;
            sys::av_channel_layout_default(&mut (*ctx).ch_layout, CHANNELS as i32);
            (*ctx).bit_rate = bitrate;
            (*ctx).time_base = sys::AVRational {
                num: 1,
                den: SAMPLE_RATE as i32,
            };
            (*ctx).flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            check(
                "open the audio encoder",
                sys::avcodec_open2(ctx, codec, ptr::null_mut()),
            )?;
            let f = enc.frame;
            (*f).nb_samples = (*ctx).frame_size;
            (*f).format = sys::AVSampleFormat::AV_SAMPLE_FMT_FLTP.0;
            (*f).sample_rate = SAMPLE_RATE as i32;
            check(
                "audio frame",
                sys::av_channel_layout_copy(&mut (*f).ch_layout, &(*ctx).ch_layout),
            )?;
            check("audio frame", sys::av_frame_get_buffer(f, 0))?;
            enc.pending.reserve((*ctx).frame_size as usize * CHANNELS);
            Ok(enc)
        }
    }

    /// Queues interleaved stereo samples and sends every full AAC frame.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        self.pending.extend_from_slice(samples);
        let frame_size = unsafe { (*self.ctx).frame_size } as usize;
        while self.pending.len() >= frame_size * CHANNELS {
            self.send_frame(frame_size)?;
        }
        Ok(())
    }

    fn send_frame(&mut self, samples: usize) -> Result<(), MediaError> {
        unsafe {
            check("audio frame", sys::av_frame_make_writable(self.frame))?;
            let f = self.frame;
            let frame_size = (*self.ctx).frame_size as usize;
            let left = std::slice::from_raw_parts_mut((*f).data[0] as *mut f32, frame_size);
            let right = std::slice::from_raw_parts_mut((*f).data[1] as *mut f32, frame_size);
            for i in 0..frame_size {
                let (l, r) = if i < samples {
                    (self.pending[i * 2], self.pending[i * 2 + 1])
                } else {
                    (0.0, 0.0)
                };
                left[i] = l;
                right[i] = r;
            }
            self.pending.drain(..samples * CHANNELS);
            (*f).nb_samples = frame_size as i32;
            (*f).pts = self.next_pts;
            self.next_pts += samples as i64;
            check("encode audio", sys::avcodec_send_frame(self.ctx, f))?;
        }
        self.collect()
    }

    /// Moves every ready packet out of the encoder.
    fn collect(&mut self) -> Result<(), MediaError> {
        loop {
            match receive_packet(self.ctx) {
                Ok(Some(p)) => self.packets.push_back(p),
                Ok(None) => return Ok(()),
                Err(MediaError::Eof) => {
                    self.drained = true;
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Sends what is left (padded with silence) and drains the encoder.
    pub fn finish(&mut self) -> Result<(), MediaError> {
        let rest = self.pending.len() / CHANNELS;
        if rest > 0 {
            self.send_frame(rest)?;
        }
        let r = unsafe { sys::avcodec_send_frame(self.ctx, ptr::null()) };
        if r != sys::AVERROR_EOF {
            check("drain audio", r)?;
        }
        self.collect()
    }

    /// The next encoded packet; `Ok(None)` when none is ready, `Err(Eof)` once drained.
    pub fn receive(&mut self) -> Result<Option<Packet>, MediaError> {
        match self.packets.pop_front() {
            Some(p) => Ok(Some(p)),
            None if self.drained => Err(MediaError::Eof),
            None => Ok(None),
        }
    }

    pub(crate) fn ctx(&self) -> *mut sys::AVCodecContext {
        self.ctx
    }
}

impl Drop for AudioEncoder {
    fn drop(&mut self) {
        unsafe {
            sys::av_frame_free(&mut self.frame);
            sys::avcodec_free_context(&mut self.ctx);
        }
    }
}

/// Writes encoded streams into an MP4 file.
pub struct Muxer {
    ctx: *mut sys::AVFormatContext,
    streams: Vec<MuxStream>,
    started: bool,
}

/// A stream added to a [`Muxer`].
struct MuxStream {
    index: i32,
    /// The encoder's.
    time_base: sys::AVRational,
    /// How long a packet lasts that doesn't say.
    duration: i64,
    /// How long after its decoding time the first picture shows, once it is written at its own
    /// time ([`Muxer::write_at`]).
    first_waits: Option<i64>,
}

unsafe impl Send for Muxer {}

impl Muxer {
    pub fn create(path: &Path) -> Result<Self, MediaError> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| MediaError::Unsupported("a path with a NUL byte".into()))?;
        unsafe {
            let mut ctx = ptr::null_mut();
            check(
                "create the file",
                sys::avformat_alloc_output_context2(
                    &mut ctx,
                    ptr::null(),
                    c"mp4".as_ptr(),
                    c_path.as_ptr(),
                ),
            )?;
            let muxer = Self {
                ctx,
                streams: Vec::new(),
                started: false,
            };
            check(
                "open the file",
                sys::avio_open(&mut (*ctx).pb, c_path.as_ptr(), sys::AVIO_FLAG_WRITE as i32),
            )?;
            Ok(muxer)
        }
    }

    /// Adds a stream of `enc`'s, whose times the file counts in `ticks` or finer.
    fn add(
        &mut self,
        enc: *mut sys::AVCodecContext,
        ticks: sys::AVRational,
        duration: i64,
    ) -> Result<usize, MediaError> {
        unsafe {
            let st = sys::avformat_new_stream(self.ctx, ptr::null());
            if st.is_null() {
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            check(
                "stream parameters",
                sys::avcodec_parameters_from_context((*st).codecpar, enc),
            )?;
            crop_coded_padding((*st).codecpar);
            (*st).time_base = ticks;
            self.streams.push(MuxStream {
                index: (*st).index,
                time_base: (*enc).time_base,
                duration,
                first_waits: None,
            });
            Ok(self.streams.len() - 1)
        }
    }

    /// Adds the encoder's stream. Video packets last one frame (the encoder's time base is
    /// one frame): without durations, the MP4 edit list would end a frame early with B-frames.
    pub fn add_video(&mut self, enc: &VideoEncoder) -> Result<usize, MediaError> {
        // SAFETY: the encoder's context is open as long as the encoder is there.
        let frame = unsafe { (*enc.ctx()).time_base };
        self.add(enc.ctx(), frame, 1)
    }

    /// [`add_video`](Self::add_video) for pictures that [`write_at`](Self::write_at) puts at their
    /// own times: the file counts this stream in microseconds, so each keeps its time exactly
    /// (#452).
    pub fn add_video_in_us(&mut self, enc: &VideoEncoder) -> Result<usize, MediaError> {
        self.add(enc.ctx(), sys::AV_TIME_BASE_Q, 1)
    }

    pub fn add_audio(&mut self, enc: &AudioEncoder) -> Result<usize, MediaError> {
        // SAFETY: as above.
        let sample = unsafe { (*enc.ctx()).time_base };
        self.add(enc.ctx(), sample, 0)
    }

    /// Writes the header; call after adding every stream.
    pub fn start(&mut self) -> Result<(), MediaError> {
        unsafe {
            let mut opts = ptr::null_mut();
            sys::av_dict_set(&mut opts, c"movflags".as_ptr(), c"+faststart".as_ptr(), 0);
            let r = sys::avformat_write_header(self.ctx, &mut opts);
            sys::av_dict_free(&mut opts);
            check("write the header", r)?;
        }
        self.started = true;
        Ok(())
    }

    /// Writes a packet of stream `stream` (as returned by `add_*`), at the encoder's own times.
    pub fn write(&mut self, stream: usize, packet: Packet) -> Result<(), MediaError> {
        self.put(stream, packet, None)
    }

    /// [`write`](Self::write) for pictures that don't come at a steady rate (#446): the encoder
    /// counts them, and picture `n` shows at `times_us[n]`, rounded down to the file's ticks: of a
    /// microsecond in a stream of [`add_video_in_us`](Self::add_video_in_us), else at most 100 us
    /// each. The times start at 0 or later, rise by a tick or more from one to the next, and hold
    /// every picture the encoder was sent. An error where two are further apart than MP4 can say,
    /// 2^31 ticks: 35 minutes in microseconds.
    pub fn write_at(
        &mut self,
        stream: usize,
        packet: Packet,
        times_us: &[i64],
    ) -> Result<(), MediaError> {
        self.put(stream, packet, Some(times_us))
    }

    fn put(
        &mut self,
        stream: usize,
        packet: Packet,
        times_us: Option<&[i64]>,
    ) -> Result<(), MediaError> {
        let stream = &mut self.streams[stream];
        unsafe {
            let pkt = packet.ptr;
            (*pkt).stream_index = stream.index;
            if (*pkt).duration <= 0 && stream.duration > 0 {
                (*pkt).duration = stream.duration;
            }
            let st = *(*self.ctx).streams.add(stream.index as usize);
            let (shown, decoded) = ((*pkt).pts, (*pkt).dts);
            sys::av_packet_rescale_ts(pkt, stream.time_base, (*st).time_base);
            if let Some(times_us) = times_us {
                let own = |us: i64| {
                    let down = sys::AVRounding::AV_ROUND_DOWN;
                    sys::av_rescale_q_rnd(us, sys::AV_TIME_BASE_Q, (*st).time_base, down)
                };
                // Decoding times from before the first picture (B-frames) stay whole frames before
                // it, also where it shows after 0.
                let ticks = |number: i64, whole: i64| -> Result<i64, MediaError> {
                    let us = match usize::try_from(number) {
                        Ok(number) => times_us.get(number),
                        Err(_) => return Ok(whole + times_us.first().map_or(0, |&us| own(us))),
                    };
                    us.map(|&us| own(us))
                        .ok_or_else(|| MediaError::Unsupported("a picture without a time".into()))
                };
                // MP4 has 31 bits for the time from one decoding to the next, and for the time from
                // there until the picture shows. FFmpeg only warns, and puts this picture and all
                // after it right behind the last one.
                let before = ticks(decoded - 1, (*pkt).dts - (*pkt).duration)?;
                (*pkt).pts = ticks(shown, (*pkt).pts)?;
                (*pkt).dts = ticks(decoded, (*pkt).dts)?;
                if (*pkt).pts - before >= i64::from(i32::MAX) {
                    return Err(MediaError::Unsupported(
                        "a picture that stands for too long for an MP4".into(),
                    ));
                }
                // The file says that it ends with what was decoded last. With B-frames the last
                // picture can be decoded long before it shows, and a time after the end isn't
                // believed (`VideoDecoder::shows_at`): a still at the end showed seconds early. So
                // a packet lasts until the last picture there is has shown; of all but the last
                // one, FFmpeg goes by when the next is decoded.
                let waits = *stream.first_waits.get_or_insert((*pkt).pts - (*pkt).dts);
                let last = ticks(times_us.len() as i64 - 1, (*pkt).pts)?;
                let until_shown = last + (*pkt).duration - waits - (*pkt).dts;
                (*pkt).duration = (*pkt).duration.max(until_shown).min(i64::from(i32::MAX));
            }
            check("write", sys::av_interleaved_write_frame(self.ctx, pkt))?;
        }
        Ok(())
    }

    /// Writes the index and closes the file.
    pub fn finish(mut self) -> Result<(), MediaError> {
        let r = unsafe { sys::av_write_trailer(self.ctx) };
        self.started = false;
        check("finish the file", r)?;
        Ok(())
    }
}

impl Drop for Muxer {
    fn drop(&mut self) {
        unsafe {
            if !self.ctx.is_null() {
                if !(*self.ctx).pb.is_null() {
                    sys::avio_closep(&mut (*self.ctx).pb);
                }
                sys::avformat_free_context(self.ctx);
            }
        }
        let _ = self.started;
    }
}

/// Copies the first sound track of `input` into an `.m4a` at `output` without re-encoding it
/// (the export's "audio only" extra). `Ok(false)` when there is no sound.
pub fn copy_sound(input: &Path, output: &Path) -> Result<bool, MediaError> {
    let mut demuxer = crate::demux::Demuxer::open(input)?;
    let Some(stream) = demuxer.best_stream(crate::demux::StreamKind::Audio) else {
        return Ok(false);
    };
    let c_path = CString::new(output.to_string_lossy().as_bytes())
        .map_err(|_| MediaError::Unsupported("a path with a NUL byte".into()))?;
    unsafe {
        let mut ctx = ptr::null_mut();
        check(
            "create the file",
            sys::avformat_alloc_output_context2(
                &mut ctx,
                ptr::null(),
                c"ipod".as_ptr(),
                c_path.as_ptr(),
            ),
        )?;
        let mut muxer = Muxer {
            ctx,
            streams: Vec::new(),
            started: false,
        };
        let in_stream = demuxer.stream(stream);
        let out_stream = sys::avformat_new_stream(ctx, ptr::null());
        check(
            "stream parameters",
            sys::avcodec_parameters_copy((*out_stream).codecpar, (*in_stream).codecpar),
        )?;
        (*(*out_stream).codecpar).codec_tag = 0;
        (*out_stream).time_base = (*in_stream).time_base;
        muxer.streams.push(MuxStream {
            index: (*out_stream).index,
            time_base: (*in_stream).time_base,
            duration: 0,
            first_waits: None,
        });
        check(
            "open the file",
            sys::avio_open(&mut (*ctx).pb, c_path.as_ptr(), sys::AVIO_FLAG_WRITE as i32),
        )?;
        check(
            "write the header",
            sys::avformat_write_header(ctx, ptr::null_mut()),
        )?;
        muxer.started = true;
        while let Some(packet) = demuxer.read()? {
            if packet.stream_index() == stream {
                (*packet.ptr).pos = -1;
                muxer.write(0, packet)?;
            }
        }
        muxer.finish()?;
    }
    Ok(true)
}

/// An AV1 stream whose coded pictures are larger than its pictures (hardware encoders code in
/// blocks of their own size, see `av1`): the file gets the coded size and a crop of the padding,
/// which MP4 writes as a `clap` box and players apply.
///
/// # Safety
/// `par` must be a stream's valid codec parameters.
unsafe fn crop_coded_padding(par: *mut sys::AVCodecParameters) {
    unsafe {
        if (*par).codec_id != sys::AVCodecID::AV_CODEC_ID_AV1 || (*par).extradata.is_null() {
            return;
        }
        let extradata =
            std::slice::from_raw_parts((*par).extradata, (*par).extradata_size.max(0) as usize);
        let Some((coded_w, coded_h)) = crate::av1::coded_size(extradata) else {
            return;
        };
        let (w, h) = ((*par).width.max(0) as u32, (*par).height.max(0) as u32);
        if (coded_w, coded_h) == (w, h) || coded_w < w || coded_h < h {
            return;
        }
        let sd = sys::av_packet_side_data_new(
            &mut (*par).coded_side_data,
            &mut (*par).nb_coded_side_data,
            sys::AVPacketSideDataType::AV_PKT_DATA_FRAME_CROPPING,
            16,
            0,
        );
        if sd.is_null() {
            return;
        }
        // Top, bottom, left, right, little-endian 32-bit.
        let crop = [0u32, coded_h - h, 0, coded_w - w];
        let data = std::slice::from_raw_parts_mut((*sd).data, 16);
        for (i, value) in crop.iter().enumerate() {
            data[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        (*par).width = coded_w as i32;
        (*par).height = coded_h as i32;
        log::info!("AV1 coded at {coded_w}x{coded_h}: cropped to {w}x{h} in the file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Demuxer, StreamKind};

    /// An MP4 of pictures at `times_us`, written at their own times as a GPU's encoder gives them:
    /// with a B-frame between every two others, so decoded from one picture before the first. No
    /// software encoder here makes those, so OpenH264's packets take their numbers. `None`, with a
    /// message, without it.
    fn with_b_frames(name: &str, times_us: &[i64]) -> Option<std::path::PathBuf> {
        let config = VideoEncoderConfig {
            codec: VideoCodecKind::H264,
            width: 64,
            height: 64,
            fps: 30,
            bitrate: 1_000_000,
            gop: 30,
        };
        let mut encoder = match VideoEncoder::open(config, None) {
            Ok(encoder) => encoder,
            Err(e) => {
                eprintln!("no H.264 encoder here: {e}");
                return None;
            }
        };
        let count = times_us.len() as i64;
        let mut packets = Vec::new();
        for number in 0..count {
            let picture = encoder.input_frame().unwrap();
            // Grey, as it comes with whatever was in its memory, and OpenH264 refuses some of that.
            // SAFETY: a picture in memory of three planes, the chroma's of half the height.
            unsafe {
                let frame = &*picture.ptr;
                for (plane, rows) in [(0, 64), (1, 32), (2, 32)] {
                    let bytes = frame.linesize[plane] as usize * rows;
                    ptr::write_bytes(frame.data[plane], 128, bytes);
                }
            }
            encoder.send(Some((&picture, number))).unwrap();
            while let Ok(Some(packet)) = encoder.receive() {
                packets.push(packet);
            }
        }
        encoder.send(None).unwrap();
        while let Ok(Some(packet)) = encoder.receive() {
            packets.push(packet);
        }
        assert_eq!(packets.len() as i64, count);

        let out = std::env::temp_dir().join(format!("clipra-{name}-{}.mp4", std::process::id()));
        let mut muxer = Muxer::create(&out).unwrap();
        let stream = muxer.add_video_in_us(&encoder).unwrap();
        muxer.start().unwrap();
        for (packet, at) in packets.into_iter().zip(0..) {
            // Decoded: 0, 2, 1, 4, 3 and so on.
            let shown = match at {
                0 => 0,
                _ if at % 2 == 1 => (at + 1).min(count - 1),
                _ => at - 1,
            };
            // SAFETY: the packet is ours.
            unsafe {
                (*packet.ptr).pts = shown;
                (*packet.ptr).dts = at - 1;
            }
            // Those that the encoder was sent by then.
            let sent = (at + 2).min(count) as usize;
            muxer.write_at(stream, packet, &times_us[..sent]).unwrap();
        }
        muxer.finish().unwrap();
        Some(out)
    }

    /// The last picture of a recording of a still screen shows long after the one before it, and
    /// with B-frames it can be decoded long before. The file still says that it ends after that
    /// picture (#452): a time after the end isn't believed, so it showed seconds early.
    #[test]
    fn a_file_ends_after_its_last_picture() {
        let steady: Vec<i64> = (0..30).map(|n| n * 1_000_000 / 30).collect();
        let then = |more: &[i64]| [&steady[..], more].concat();
        let later = |by: i64| steady.iter().map(|t| t + by).collect();
        for (name, times_us, end_us) in [
            ("steady", steady.clone(), 1_000_000),
            ("one-still", then(&[9_000_000]), 9_033_333),
            ("two-stills", then(&[5_000_000, 9_000_000]), 9_033_333),
            // The first one shows after 0, as a picture that starts after its sound does: also by
            // more than the 35 minutes that MP4 has from one decoding to the next.
            ("late", later(3_000_000), 4_000_000),
            ("very-late", later(2_400_000_000), 2_401_000_000),
        ] {
            let Some(file) = with_b_frames(name, &times_us) else {
                return;
            };
            let mut demuxer = Demuxer::open(&file).unwrap();
            let stream = demuxer.best_stream(StreamKind::Video).unwrap();
            let long_us = demuxer.stream_info(stream).duration_us;
            let off = long_us.abs_diff(end_us - times_us[0]);
            assert!(off <= 1, "{name}: says {long_us} us");
            let mut shown = Vec::new();
            while let Some(packet) = demuxer.read().unwrap() {
                shown.push(demuxer.packet_time_us(&packet).unwrap() + times_us[0]);
            }
            shown.sort_unstable();
            assert_eq!(shown, times_us, "{name}");
            std::fs::remove_file(file).ok();
        }
    }

    /// The software encoders' limits (#21): OpenH264 counts macroblocks, so 4K in 16:9 and 9:16
    /// fit and 21:9 4K (42525 macroblocks) doesn't; SVT-AV1 takes every export size.
    #[test]
    fn software_encoders_take_frames_up_to_their_documented_limit() {
        let openh264 = VideoCodecKind::H264.software_limit().unwrap();
        assert_eq!(openh264, SoftwareLimit::Macroblocks(36_864));
        assert!(openh264.takes(3840, 2160));
        assert!(openh264.takes(2160, 3840));
        assert!(openh264.takes(4096, 2304));
        assert!(!openh264.takes(5040, 2160));
        // Rounded up to whole macroblocks: 4097 is 257 of them, 257 x 144 > 36864.
        assert!(!openh264.takes(4097, 2304));
        assert!(openh264.takes(9216, 1024));

        let svt_av1 = VideoCodecKind::Av1.software_limit().unwrap();
        assert!(svt_av1.takes(5040, 2160));
        assert!(svt_av1.takes(16_384, 8_704));
        assert!(!svt_av1.takes(16_385, 720));
        assert!(!svt_av1.takes(720, 8_705));

        assert_eq!(VideoCodecKind::Hevc.software_limit(), None);
    }

    fn extent(max_width: u32, max_height: u32, granularity: u32) -> EncodeExtent {
        EncodeExtent {
            max_width,
            max_height,
            granularity_width: granularity,
            granularity_height: granularity,
        }
    }

    /// The encoders' names and backends, in order.
    fn names(encoders: &[EncoderChoice]) -> Vec<(&'static str, EncoderBackend)> {
        encoders.iter().map(|e| (e.name, e.backend)).collect()
    }

    /// #22: per codec, Vulkan Video when the GPU encodes that very codec, then VA-API when it
    /// encodes the codec, then the software encoder; HEVC has none of its own.
    #[test]
    fn encoders_are_chosen_per_codec_hardware_first() {
        use EncoderBackend::{Software, Vaapi, Vulkan};
        use VideoCodecKind::{Av1, H264, Hevc};
        let h264 = VideoCodecOps(VideoCodecOps::ENCODE_H264);
        let vulkan_4096 = extent(4096, 4096, 16);
        let vaapi_4096 = extent(4096, 2304, 16);
        let vulkan_only = EncodeSupport {
            vulkan: h264,
            vulkan_extents: VideoEncodeExtents {
                h264: Some(vulkan_4096),
                ..Default::default()
            },
            vaapi: VideoEncodeExtents::default(),
        };
        // Vulkan only: H.264 on the GPU, then OpenH264; the GPU's H.264 is no HEVC or AV1
        // encoder (before #22 any encode operation let all three Vulkan encoders in).
        assert_eq!(
            choose_encoders(H264, &vulkan_only, true),
            [
                EncoderChoice {
                    name: "h264_vulkan",
                    backend: Vulkan,
                    limit: FrameLimit::Gpu(vulkan_4096),
                },
                EncoderChoice {
                    name: "libopenh264",
                    backend: Software,
                    limit: FrameLimit::Software(SoftwareLimit::Macroblocks(36_864)),
                },
            ]
        );
        assert!(choose_encoders(Hevc, &vulkan_only, true).is_empty());
        assert_eq!(
            names(&choose_encoders(Av1, &vulkan_only, true)),
            [("libsvtav1", Software)]
        );

        // VA-API only: each codec it encodes, with its limit, before software.
        let all = VideoEncodeExtents {
            h264: Some(vaapi_4096),
            h265: Some(vaapi_4096),
            av1: Some(extent(8192, 4352, 64)),
        };
        let vaapi_only = EncodeSupport {
            vaapi: all,
            ..Default::default()
        };
        assert_eq!(
            choose_encoders(Hevc, &vaapi_only, false),
            [EncoderChoice {
                name: "hevc_vaapi",
                backend: Vaapi,
                limit: FrameLimit::Gpu(vaapi_4096),
            }]
        );
        assert_eq!(
            names(&choose_encoders(Av1, &vaapi_only, true)),
            [("av1_vaapi", Vaapi), ("libsvtav1", Software)]
        );

        // Both: Vulkan Video first, VA-API after it (for sizes Vulkan Video refuses).
        let both = EncodeSupport {
            vaapi: all,
            ..vulkan_only
        };
        assert_eq!(
            names(&choose_encoders(H264, &both, true)),
            [
                ("h264_vulkan", Vulkan),
                ("h264_vaapi", Vaapi),
                ("libopenh264", Software)
            ]
        );
        assert_eq!(
            names(&choose_encoders(Hevc, &both, true)),
            [("hevc_vaapi", Vaapi)]
        );

        // Neither: software, and nothing at all for HEVC.
        let neither = EncodeSupport::default();
        assert_eq!(
            names(&choose_encoders(H264, &neither, true)),
            [("libopenh264", Software)]
        );
        assert!(choose_encoders(H264, &neither, false).is_empty());
        assert!(choose_encoders(Hevc, &neither, true).is_empty());

        // A Vulkan driver that gave no extent: every size is tried.
        let no_extent = EncodeSupport {
            vulkan: h264,
            ..Default::default()
        };
        assert_eq!(
            choose_encoders(H264, &no_extent, false)[0].limit,
            FrameLimit::Unknown
        );
        assert!(FrameLimit::Unknown.takes(16_384, 16_384));

        // The developer switch on: Vulkan Video encode is hidden from `GpuCaps`, so VA-API is
        // first.
        let hidden = VideoCodecOps::hidden_by("encode");
        let ops = VideoCodecOps(h264.0 | VideoCodecOps::DECODE_H264);
        let switched = EncodeSupport {
            vulkan: VideoCodecOps(ops.0 & !hidden),
            vulkan_extents: both.vulkan_extents.only(VideoCodecOps(ops.0 & !hidden)),
            vaapi: all,
        };
        assert_eq!(
            names(&choose_encoders(H264, &switched, true)),
            [("h264_vaapi", Vaapi), ("libopenh264", Software)]
        );
    }

    /// `open` skips an encoder whose limit refuses the frame, as the export screen does.
    #[test]
    fn frame_limits_take_what_the_encoder_takes() {
        let vaapi_av1 = FrameLimit::Gpu(extent(4096, 2160, 64));
        assert!(vaapi_av1.takes(3840, 2112));
        assert!(!vaapi_av1.takes(3840, 2160));
        let openh264 = FrameLimit::Software(SoftwareLimit::Macroblocks(36_864));
        assert!(openh264.takes(3840, 2160));
        assert!(!openh264.takes(5040, 2160));
    }
}
