//! Video decoding, on the GPU when it can, in software otherwise.

use std::ffi::c_void;
use std::ptr;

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
    /// FFmpeg's software decoder; frames are in memory.
    Software,
}

pub struct VideoDecoder {
    ctx: *mut sys::AVCodecContext,
    time_base: sys::AVRational,
    wants_vulkan: bool,
}

unsafe impl Send for VideoDecoder {}

/// Picks Vulkan when FFmpeg offers it (it offers it only with a working hwaccel) and the
/// decoder asked for it; otherwise FFmpeg's default software format.
unsafe extern "C" fn get_format(
    ctx: *mut sys::AVCodecContext,
    formats: *const sys::AVPixelFormat,
) -> sys::AVPixelFormat {
    unsafe {
        let wants_vulkan = !(*ctx).opaque.is_null();
        let mut p = formats;
        while *p != sys::AVPixelFormat::AV_PIX_FMT_NONE {
            if wants_vulkan && *p == sys::AVPixelFormat::AV_PIX_FMT_VULKAN {
                return *p;
            }
            p = p.add(1);
        }
        sys::avcodec_default_get_format(ctx, formats)
    }
}

impl VideoDecoder {
    /// A decoder for `stream`. With `hw`, frames are decoded on the GPU when its video queues
    /// support the stream; otherwise, and without `hw`, in software.
    pub fn new(
        demuxer: &Demuxer,
        stream: usize,
        hw: Option<&HwDevice>,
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
                wants_vulkan: false,
            };
            check(
                "decoder parameters",
                sys::avcodec_parameters_to_context(ctx, par),
            )?;
            (*ctx).pkt_timebase = (*st).time_base;
            let mut wants_vulkan = false;
            // Video decoders on the GPU take 4:2:0 at 8 or 10 bits; anything else (4:2:2,
            // 4:4:4, 12 bits) decodes in software without asking.
            let hw = hw.filter(|_| gpu_decodable(sys::AVPixelFormat((*par).format)));
            if let Some(hw) = hw {
                let mut i = 0;
                loop {
                    let config = sys::avcodec_get_hw_config(codec, i);
                    if config.is_null() {
                        break;
                    }
                    if (*config).device_type == sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN
                        && (*config).methods & sys::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX.0 as i32
                            != 0
                    {
                        wants_vulkan = true;
                        break;
                    }
                    i += 1;
                }
                if wants_vulkan {
                    (*ctx).hw_device_ctx = sys::av_buffer_ref(hw.buf);
                    // Room for the frames ahead and on screen (docs/architecture.md, section 6).
                    (*ctx).extra_hw_frames = 8;
                    (*ctx).opaque = std::ptr::dangling_mut::<c_void>();
                    (*ctx).get_format = Some(get_format);
                }
            }
            if !wants_vulkan {
                (*ctx).thread_count = 0;
            }
            check(
                "open the decoder",
                sys::avcodec_open2(ctx, codec, ptr::null_mut()),
            )?;
            decoder.wants_vulkan = wants_vulkan;
            Ok(decoder)
        }
    }

    /// Whether this decoder asked for GPU decoding; frames say where they were decoded.
    pub fn wants_vulkan(&self) -> bool {
        self.wants_vulkan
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

/// Whether a stream in `format` can be decoded by video queues: 4:2:0 at 8 or 10 bits. An
/// unknown format (not set by the demuxer) is tried.
fn gpu_decodable(format: sys::AVPixelFormat) -> bool {
    use sys::AVPixelFormat as F;
    matches!(
        format,
        F::AV_PIX_FMT_NONE
            | F::AV_PIX_FMT_YUV420P
            | F::AV_PIX_FMT_YUVJ420P
            | F::AV_PIX_FMT_YUV420P10LE
            | F::AV_PIX_FMT_NV12
            | F::AV_PIX_FMT_P010LE
    )
}
