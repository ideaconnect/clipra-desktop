//! Video and audio encoding, and MP4 muxing (ADR 0004).
//!
//! Encoders are chosen by name from an allowlist, never by codec id, so a GPL encoder present in
//! a system FFmpeg (libx264, libx265) or a non-free one (libfdk_aac) is never used (ADR 0002).
//! Hardware first: Vulkan Video on the shared device; software only where an allowed encoder
//! exists (OpenH264 for H.264, when the user allows it and it opens, see [`crate::openh264`];
//! SVT-AV1 for AV1; none for HEVC).

use std::ffi::CString;
use std::path::Path;
use std::ptr;

use crate::audio::{CHANNELS, SAMPLE_RATE};
use crate::demux::Packet;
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
    /// Software: input frames are NV12 (or YUV 4:2:0) in memory.
    Software,
}

impl VideoCodecKind {
    /// Allowed encoders, best first.
    fn encoders(self) -> &'static [(&'static str, EncoderBackend)] {
        match self {
            Self::H264 => &[
                ("h264_vulkan", EncoderBackend::Vulkan),
                ("libopenh264", EncoderBackend::Software),
            ],
            Self::Hevc => &[("hevc_vulkan", EncoderBackend::Vulkan)],
            Self::Av1 => &[
                ("av1_vulkan", EncoderBackend::Vulkan),
                ("libsvtav1", EncoderBackend::Software),
            ],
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
    frames: *mut sys::AVBufferRef,
    pub backend: EncoderBackend,
    pub name: &'static str,
}

unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    /// The encoders this machine could use for `codec`. Only OpenH264 is opened to find out
    /// (once, see [`openh264::library`]): it counts only when the user allows it and it opens.
    pub fn available(
        codec: VideoCodecKind,
        hw: Option<&HwDevice>,
    ) -> Vec<(&'static str, EncoderBackend)> {
        codec
            .encoders()
            .iter()
            .copied()
            .filter(|(name, backend)| {
                let c = CString::new(*name).unwrap();
                let found = unsafe { !sys::avcodec_find_encoder_by_name(c.as_ptr()).is_null() };
                found
                    && match backend {
                        EncoderBackend::Vulkan => hw.is_some_and(|h| h.gpu.caps.has_video_encode()),
                        EncoderBackend::Software if *name == openh264::ENCODER => {
                            openh264::library().is_some()
                        }
                        EncoderBackend::Software => true,
                    }
            })
            .collect()
    }

    /// Opens the best encoder for `config` that works here.
    pub fn open(config: VideoEncoderConfig, hw: Option<&HwDevice>) -> Result<Self, MediaError> {
        let mut last = MediaError::Unsupported(format!("no allowed {:?} encoder", config.codec));
        for (name, backend) in Self::available(config.codec, hw) {
            let library = if name == openh264::ENCODER {
                openh264::library()
            } else {
                None
            };
            match Self::open_one(name, backend, config, hw, library.as_ref()) {
                Ok(e) => return Ok(e),
                Err(e) => {
                    log::warn!("encoder {name} did not open: {e}");
                    last = e;
                }
            }
        }
        Err(last)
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
            if backend == EncoderBackend::Vulkan {
                // A capped variable bitrate; SVT-AV1 and openh264 refuse these settings.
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

    /// An empty frame for the next picture: on the GPU for Vulkan encoders (fill it with the
    /// engine's NV12 copy), in memory (YUV 4:2:0) for software ones.
    pub fn input_frame(&self) -> Result<Frame, MediaError> {
        unsafe {
            let mut f = sys::av_frame_alloc();
            let r = if self.frames.is_null() {
                (*f).format = sys::AVPixelFormat::AV_PIX_FMT_YUV420P.0;
                (*f).width = (*self.ctx).width;
                (*f).height = (*self.ctx).height;
                sys::av_frame_get_buffer(f, 0)
            } else {
                sys::av_hwframe_get_buffer(self.frames, f, 0)
            };
            if r < 0 {
                sys::av_frame_free(&mut f);
                return Err(MediaError::ffmpeg("encoder frame", r));
            }
            Ok(Frame {
                ptr: f,
                time_base: (*self.ctx).time_base,
            })
        }
    }

    /// Sends frame number `index` (its time is `index / fps`), or `None` to drain.
    pub fn send(&mut self, frame: Option<(&Frame, i64)>) -> Result<(), MediaError> {
        unsafe {
            let ptr = match frame {
                Some((f, index)) => {
                    (*f.ptr).pts = index;
                    f.ptr as *const _
                }
                None => ptr::null(),
            };
            let r = sys::avcodec_send_frame(self.ctx, ptr);
            if r == sys::AVERROR_EOF {
                return Ok(());
            }
            check("encode", r).map(|_| ())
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

fn receive_packet(ctx: *mut sys::AVCodecContext) -> Result<Option<Packet>, MediaError> {
    unsafe {
        let pkt = sys::av_packet_alloc();
        let packet = Packet { ptr: pkt };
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
    /// (stream index, encoder time base, default packet duration) per added stream.
    streams: Vec<(i32, sys::AVRational, i64)>,
    started: bool,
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

    fn add(&mut self, enc: *mut sys::AVCodecContext, duration: i64) -> Result<usize, MediaError> {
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
            (*st).time_base = (*enc).time_base;
            self.streams.push(((*st).index, (*enc).time_base, duration));
            Ok(self.streams.len() - 1)
        }
    }

    /// Adds the encoder's stream. Video packets last one frame (the encoder's time base is
    /// one frame): without durations, the MP4 edit list would end a frame early with B-frames.
    pub fn add_video(&mut self, enc: &VideoEncoder) -> Result<usize, MediaError> {
        self.add(enc.ctx(), 1)
    }

    pub fn add_audio(&mut self, enc: &AudioEncoder) -> Result<usize, MediaError> {
        self.add(enc.ctx(), 0)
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

    /// Writes a packet of stream `stream` (as returned by `add_*`).
    pub fn write(&mut self, stream: usize, packet: Packet) -> Result<(), MediaError> {
        let (index, tb, duration) = self.streams[stream];
        unsafe {
            let pkt = packet.ptr;
            (*pkt).stream_index = index;
            if (*pkt).duration <= 0 && duration > 0 {
                (*pkt).duration = duration;
            }
            let st = *(*self.ctx).streams.add(index as usize);
            sys::av_packet_rescale_ts(pkt, tb, (*st).time_base);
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
        muxer
            .streams
            .push(((*out_stream).index, (*in_stream).time_base, 0));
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
}
