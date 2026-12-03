//! Video decoding: Vulkan Video on the shared device for the codecs its video queues decode, else
//! VA-API on the same GPU (#33), else in software ([`choose_decoder`], ADR 0004).

use std::ffi::c_void;
use std::ptr;

use clipra_gpu::VideoCodecOps;

use crate::demux::{Demuxer, Packet};
use crate::error::{MediaError, check};
use crate::frame::Frame;
use crate::hw::HwDevice;
use crate::sys;

/// Where frames are decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodePath {
    /// Vulkan Video on the shared device; frames stay on the GPU.
    Vulkan,
    /// VA-API on the same GPU; frames are VA surfaces, which the engine imports into the shared
    /// device as dma-bufs ([`Frame::map_drm`]), so they stay on the GPU too.
    Vaapi,
    /// FFmpeg's software decoder; frames are in memory.
    Software,
}

impl DecodePath {
    /// On the GPU (Vulkan Video or VA-API).
    pub fn is_hardware(self) -> bool {
        matches!(self, Self::Vulkan | Self::Vaapi)
    }
}

/// A stream's pictures, as decoders on the GPU take them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    /// 4:2:0 at 8 bits, or not known (then tried).
    Yuv420,
    /// 4:2:0 at 10 bits.
    Yuv420TenBit,
    /// Anything else (4:2:2, 4:4:4, 12 bits, RGB): decoded in software.
    Other,
}

impl Picture {
    /// The pictures of a stream by FFmpeg's name of its pixel format (`StreamInfo::pixel_format`,
    /// empty when the demuxer doesn't say).
    pub fn of(pixel_format: &str) -> Self {
        match pixel_format {
            "" | "yuv420p" | "yuvj420p" | "nv12" => Self::Yuv420,
            "yuv420p10le" | "p010le" => Self::Yuv420TenBit,
            _ => Self::Other,
        }
    }
}

/// The decode operation ([`VideoCodecOps`]) of a codec, by FFmpeg's name of it
/// (`StreamInfo::codec`); `None` for a codec that video decoders on the GPU don't take.
pub fn decode_op(codec: &str) -> Option<u32> {
    match codec {
        "h264" => Some(VideoCodecOps::DECODE_H264),
        "hevc" => Some(VideoCodecOps::DECODE_H265),
        "av1" => Some(VideoCodecOps::DECODE_AV1),
        "vp9" => Some(VideoCodecOps::DECODE_VP9),
        _ => None,
    }
}

/// The codecs VA-API decodes on the GPU, 4:2:0, as decode operations of [`VideoCodecOps`]
/// ([`crate::VaapiDevice::decode`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaapiDecode {
    /// At 8 bits...
    pub eight_bit: VideoCodecOps,
    /// ...and at 10 bits.
    pub ten_bit: VideoCodecOps,
}

impl VaapiDecode {
    /// Whether VA-API decodes the codec with decode operation `op` at 8 bits, or at 10 when
    /// `ten_bit`.
    pub fn decodes(&self, op: u32, ten_bit: bool) -> bool {
        if ten_bit {
            self.ten_bit.has(op)
        } else {
            self.eight_bit.has(op)
        }
    }
}

/// What the GPU decodes, as [`choose_decoder`] reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeSupport {
    /// Vulkan Video's decode operations (`GpuCaps::video`, without what the developer switch
    /// `CLIPRA_HIDE_VULKAN_VIDEO` hides)...
    pub vulkan: VideoCodecOps,
    /// ...and what VA-API decodes on the same GPU ([`crate::VaapiDevice::decode`]).
    pub vaapi: VaapiDecode,
}

/// Where a stream of the codec with decode operation `op` ([`decode_op`]) and pictures `picture`
/// is decoded on a machine with `support` (hardware first, ADR 0004): Vulkan Video when the GPU's
/// video queues decode that codec, else VA-API when it decodes the codec at the pictures' depth,
/// else software. A codec without a decode operation, and pictures other than 4:2:0 at 8 or 10
/// bits, decode in software. [`VideoDecoder::new`] opens what this says; proxies (Auto) and the
/// first-run notice read it too.
///
/// Vulkan Video is taken by codec, as `GpuCaps::video` lists it: a profile its driver refuses
/// (10 bits on a GPU that decodes 8) decodes in software, as FFmpeg falls back.
pub fn choose_decoder(op: Option<u32>, picture: Picture, support: &DecodeSupport) -> DecodePath {
    let ten_bit = match picture {
        Picture::Yuv420 => false,
        Picture::Yuv420TenBit => true,
        Picture::Other => return DecodePath::Software,
    };
    match op {
        Some(op) if support.vulkan.has(op) => DecodePath::Vulkan,
        Some(op) if support.vaapi.decodes(op, ten_bit) => DecodePath::Vaapi,
        _ => DecodePath::Software,
    }
}

pub struct VideoDecoder {
    ctx: *mut sys::AVCodecContext,
    time_base: sys::AVRational,
    path: DecodePath,
}

unsafe impl Send for VideoDecoder {}

/// Picks the hardware format the decoder asked for (its value is the context's `opaque`, 0 for
/// none) when FFmpeg offers it, which it does only with a working hwaccel; otherwise FFmpeg's
/// default software format. FFmpeg calls it again without the format when the hwaccel refuses the
/// stream (a profile the driver doesn't decode).
unsafe extern "C" fn get_format(
    ctx: *mut sys::AVCodecContext,
    formats: *const sys::AVPixelFormat,
) -> sys::AVPixelFormat {
    unsafe {
        let wanted = (*ctx).opaque.addr();
        let mut p = formats;
        while *p != sys::AVPixelFormat::AV_PIX_FMT_NONE {
            if wanted != 0 && usize::try_from((*p).0) == Ok(wanted) {
                return *p;
            }
            p = p.add(1);
        }
        sys::avcodec_default_get_format(ctx, formats)
    }
}

impl VideoDecoder {
    /// A decoder for `stream`. With `hw`, frames are decoded on the GPU where [`choose_decoder`]
    /// says (Vulkan Video, else VA-API); otherwise, and without `hw`, in software. VA-API is
    /// opened only for a stream Vulkan Video doesn't decode ([`HwDevice::vaapi`]).
    pub fn new(
        demuxer: &Demuxer,
        stream: usize,
        hw: Option<&HwDevice>,
    ) -> Result<Self, MediaError> {
        let path = match hw {
            Some(hw) => {
                let info = demuxer.stream_info(stream);
                let (op, picture) = (decode_op(&info.codec), Picture::of(&info.pixel_format));
                let vulkan = DecodeSupport {
                    vulkan: hw.gpu.caps.video,
                    ..DecodeSupport::default()
                };
                match choose_decoder(op, picture, &vulkan) {
                    // VA-API may decode it: opened only now.
                    DecodePath::Software if op.is_some() && picture != Picture::Other => {
                        choose_decoder(op, picture, &hw.decode_support())
                    }
                    path => path,
                }
            }
            None => DecodePath::Software,
        };
        Self::open_with(demuxer, stream, hw, path)
    }

    /// A decoder for `stream` on `path`, whatever [`choose_decoder`] says. A hardware path
    /// without its device (no `hw`, or no VA-API on it) or without FFmpeg's hwaccel for the codec
    /// decodes in software.
    pub fn open_with(
        demuxer: &Demuxer,
        stream: usize,
        hw: Option<&HwDevice>,
        path: DecodePath,
    ) -> Result<Self, MediaError> {
        unsafe {
            let st = demuxer.stream(stream);
            let par = (*st).codecpar;
            let codec = sys::avcodec_find_decoder((*par).codec_id);
            if codec.is_null() {
                return Err(MediaError::Unsupported(format!(
                    "no decoder for {}",
                    crate::demux::cstr(sys::avcodec_get_name((*par).codec_id))
                )));
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            // Owns the context from here on, so every early return frees it.
            let mut decoder = Self {
                ctx,
                time_base: (*st).time_base,
                path: DecodePath::Software,
            };
            check(
                "decoder parameters",
                sys::avcodec_parameters_to_context(ctx, par),
            )?;
            (*ctx).pkt_timebase = (*st).time_base;
            use sys::AVHWDeviceType as D;
            use sys::AVPixelFormat as F;
            let device = match (path, hw) {
                (DecodePath::Vulkan, Some(hw)) => {
                    Some((hw.buf, D::AV_HWDEVICE_TYPE_VULKAN, F::AV_PIX_FMT_VULKAN))
                }
                (DecodePath::Vaapi, Some(hw)) => hw
                    .vaapi()
                    .map(|va| (va.buf, D::AV_HWDEVICE_TYPE_VAAPI, F::AV_PIX_FMT_VAAPI)),
                _ => None,
            }
            .filter(|&(_, kind, _)| has_hw_config(codec, kind));
            if let Some((buf, _, format)) = device {
                (*ctx).hw_device_ctx = sys::av_buffer_ref(buf);
                // Room for the frames ahead and on screen (docs/architecture.md, section 6).
                (*ctx).extra_hw_frames = 8;
                (*ctx).opaque = ptr::without_provenance_mut::<c_void>(format.0 as usize);
                (*ctx).get_format = Some(get_format);
            } else {
                (*ctx).thread_count = 0;
            }
            check(
                "open the decoder",
                sys::avcodec_open2(ctx, codec, ptr::null_mut()),
            )?;
            decoder.path = if device.is_some() {
                path
            } else {
                DecodePath::Software
            };
            Ok(decoder)
        }
    }

    /// Where this decoder asked for its frames to be decoded. FFmpeg decodes in software when
    /// the hardware decoder refuses the stream's profile; frames say where they were decoded
    /// ([`Frame::is_hardware`]).
    pub fn path(&self) -> DecodePath {
        self.path
    }

    /// Sends a packet, or `None` to drain the decoder at the end of the stream.
    pub fn send(&mut self, packet: Option<&Packet>) -> Result<(), MediaError> {
        let pkt = packet.map_or(ptr::null(), |p| p.ptr as *const _);
        let r = unsafe { sys::avcodec_send_packet(self.ctx, pkt) };
        if r == sys::AVERROR_EAGAIN || r == sys::AVERROR_EOF {
            return Ok(());
        }
        check("decode", r).map(|_| ())
    }

    /// The next decoded frame, `Ok(None)` when the decoder needs more packets, or
    /// `Err(MediaError::Eof)` when it is drained.
    pub fn receive(&mut self) -> Result<Option<Frame>, MediaError> {
        unsafe {
            let mut frame = sys::av_frame_alloc();
            let r = sys::avcodec_receive_frame(self.ctx, frame);
            if r == sys::AVERROR_EAGAIN {
                sys::av_frame_free(&mut frame);
                return Ok(None);
            }
            if r == sys::AVERROR_EOF {
                sys::av_frame_free(&mut frame);
                return Err(MediaError::Eof);
            }
            if r < 0 {
                sys::av_frame_free(&mut frame);
                return Err(MediaError::ffmpeg("decode", r));
            }
            Ok(Some(Frame {
                ptr: frame,
                time_base: self.time_base,
            }))
        }
    }

    /// While `skip` is set, the packets sent are not decoded when no other frame refers to
    /// them (FFmpeg's `skip_frame`, read per packet): on the way to a seek's frame, the frames
    /// that show before it are never seen, and in a stream with B-frames about half of them
    /// need no decoding.
    pub fn skip_non_reference(&mut self, skip: bool) {
        let discard = if skip {
            sys::AVDiscard::AVDISCARD_NONREF
        } else {
            sys::AVDiscard::AVDISCARD_DEFAULT
        };
        unsafe { (*self.ctx).skip_frame = discard };
    }

    /// The media time `packet` shows from and until, in microseconds, when the container says
    /// both (its presentation time and duration).
    pub fn packet_span_us(&self, packet: &Packet) -> Option<(i64, i64)> {
        // SAFETY: ptr is a valid packet for the packet's life.
        let (pts, duration) = unsafe { ((*packet.ptr).pts, (*packet.ptr).duration) };
        if pts == sys::AV_NOPTS_VALUE || duration <= 0 {
            return None;
        }
        let us = |t: i64| unsafe { sys::av_rescale_q(t, self.time_base, sys::AV_TIME_BASE_Q) };
        Some((us(pts), us(pts + duration)))
    }

    /// Forgets buffered frames, after a seek. Some decoders (HEVC on Vulkan Video) still hand
    /// out a picture that was ready before the flush; it belongs to the old place, so it goes
    /// too.
    pub fn flush(&mut self) {
        unsafe {
            sys::avcodec_flush_buffers(self.ctx);
            let mut frame = sys::av_frame_alloc();
            while sys::avcodec_receive_frame(self.ctx, frame) >= 0 {
                sys::av_frame_unref(frame);
            }
            sys::av_frame_free(&mut frame);
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe { sys::avcodec_free_context(&mut self.ctx) };
    }
}

/// Whether FFmpeg's `codec` has a hwaccel on a device of type `kind`.
///
/// # Safety
/// `codec` must be one of FFmpeg's decoders.
unsafe fn has_hw_config(codec: *const sys::AVCodec, kind: sys::AVHWDeviceType) -> bool {
    (0..)
        .map(|i| unsafe { sys::avcodec_get_hw_config(codec, i) })
        .take_while(|config| !config.is_null())
        .any(|config| unsafe {
            (*config).device_type == kind
                && (*config).methods & sys::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX.0 as i32 != 0
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const H264: u32 = VideoCodecOps::DECODE_H264;
    const HEVC: u32 = VideoCodecOps::DECODE_H265;
    const AV1: u32 = VideoCodecOps::DECODE_AV1;
    const VP9: u32 = VideoCodecOps::DECODE_VP9;

    fn support(vulkan: u32, eight_bit: u32, ten_bit: u32) -> DecodeSupport {
        DecodeSupport {
            vulkan: VideoCodecOps(vulkan),
            vaapi: VaapiDecode {
                eight_bit: VideoCodecOps(eight_bit),
                ten_bit: VideoCodecOps(ten_bit),
            },
        }
    }

    /// #33: per codec, Vulkan Video where its video queues decode it, else VA-API where it
    /// decodes it at the stream's depth, else software.
    #[test]
    fn decoders_are_chosen_per_codec_hardware_first() {
        use DecodePath::{Software, Vaapi, Vulkan};
        use Picture::{Other, Yuv420, Yuv420TenBit};
        let choose = |codec: &str, picture, support: &DecodeSupport| {
            choose_decoder(decode_op(codec), picture, support)
        };
        // Vulkan Video only.
        let vulkan_only = support(H264 | HEVC, 0, 0);
        assert_eq!(choose("h264", Yuv420, &vulkan_only), Vulkan);
        assert_eq!(choose("hevc", Yuv420TenBit, &vulkan_only), Vulkan);
        assert_eq!(choose("vp9", Yuv420, &vulkan_only), Software);
        // VA-API only.
        let vaapi_only = support(0, H264 | HEVC | VP9 | AV1, HEVC | VP9 | AV1);
        assert_eq!(choose("h264", Yuv420, &vaapi_only), Vaapi);
        assert_eq!(choose("vp9", Yuv420TenBit, &vaapi_only), Vaapi);
        assert_eq!(choose("av1", Yuv420TenBit, &vaapi_only), Vaapi);
        // 10-bit H.264 is a profile VA-API doesn't decode here.
        assert_eq!(choose("h264", Yuv420TenBit, &vaapi_only), Software);
        // Both: Vulkan Video first, VA-API for what it lacks (VP9 on an older Vulkan driver).
        let both = support(H264 | HEVC | AV1, H264 | HEVC | VP9 | AV1, HEVC | VP9);
        assert_eq!(choose("h264", Yuv420, &both), Vulkan);
        assert_eq!(choose("av1", Yuv420TenBit, &both), Vulkan);
        assert_eq!(choose("vp9", Yuv420, &both), Vaapi);
        assert_eq!(choose("vp9", Yuv420TenBit, &both), Vaapi);
        // Neither.
        let neither = DecodeSupport::default();
        for codec in ["h264", "hevc", "av1", "vp9"] {
            assert_eq!(choose(codec, Yuv420, &neither), Software);
        }
        // Codecs video decoders don't take, and pictures they don't take, decode in software.
        for codec in ["prores", "ffv1", "mpeg2video", "mjpeg"] {
            assert_eq!(choose(codec, Yuv420, &both), Software);
        }
        assert_eq!(choose("h264", Other, &both), Software);
        assert_eq!(choose("hevc", Other, &vaapi_only), Software);
        // The developer switch hides Vulkan Video decode: what is left is VA-API's.
        let hidden = VideoCodecOps::hidden_by("decode");
        let switched = DecodeSupport {
            vulkan: VideoCodecOps(both.vulkan.0 & !hidden),
            ..both
        };
        assert_eq!(choose("h264", Yuv420, &switched), Vaapi);
        assert_eq!(choose("av1", Yuv420TenBit, &switched), Software);
    }

    #[test]
    fn pictures_are_read_from_the_pixel_format() {
        assert_eq!(Picture::of("yuv420p"), Picture::Yuv420);
        assert_eq!(Picture::of("yuvj420p"), Picture::Yuv420);
        assert_eq!(Picture::of("nv12"), Picture::Yuv420);
        assert_eq!(Picture::of(""), Picture::Yuv420, "not known: tried");
        assert_eq!(Picture::of("yuv420p10le"), Picture::Yuv420TenBit);
        assert_eq!(Picture::of("p010le"), Picture::Yuv420TenBit);
        for other in [
            "yuv422p",
            "yuv444p",
            "yuv420p12le",
            "yuv422p10le",
            "rgb24",
            "gray",
        ] {
            assert_eq!(Picture::of(other), Picture::Other, "{other}");
        }
    }
}
