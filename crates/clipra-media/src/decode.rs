//! Video decoding: Vulkan Video on the shared device for the codecs its video queues decode, else
//! VA-API on the same GPU (#33), else in software ([`choose_decoder`], ADR 0004).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;

use clipra_gpu::VideoCodecOps;

use crate::demux::{Demuxer, Packet};
use crate::error::{MediaError, check};
use crate::frame::Frame;
use crate::h264;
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
/// Vulkan Video is taken by codec, as `GpuCaps::video` lists it ([`vulkan_decodes`]): a profile
/// its driver refuses (10 bits on a GPU that decodes 8) decodes in software, as FFmpeg falls
/// back, and for AV1 as [`VideoDecoder`] opens the stream again with dav1d (#73).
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

/// How many packets in a row are passed over, without a picture ever, before a stream is given
/// up: a broken file is not read to its end for each thumbnail.
const GIVE_UP_AFTER: u32 = 600;

/// How many bytes of H.264 or HEVC are kept for the software decoder at most
/// ([`Fallback::sent`]): five seconds at 100 Mbit/s. A stream can go on without another start to
/// its end.
const KEPT_AT_MOST: usize = 64 << 20;

/// Whether FFmpeg's error `code` from a video decoder means a damaged packet, which is passed
/// over (#325). In software every error does: dav1d reports damaged data as "out of memory".
/// While a hwaccel is in use only invalid data does: anything else is a failure of the GPU,
/// which must not leave a proxy or a reversed copy as half a file.
fn is_damage(code: i32, hwaccel: bool) -> bool {
    !hwaccel || code == sys::AVERROR_INVALIDDATA
}

/// Whether after FFmpeg's error `code` from a decoder of `codec` the packets up to the next key
/// packet are left out: AV1 or VP9 with a hwaccel, on a damaged packet. FFmpeg goes on with the
/// references it had before a lost picture, and the GPU would read the next ones with the wrong
/// ones, which can hang its video decoder. H.264 and HEVC leave nothing out: the software decoder
/// takes over ([`Fallback`]).
fn waits_for_key(codec: sys::AVCodecID, hwaccel: bool, code: i32) -> bool {
    use sys::AVCodecID as C;
    hwaccel
        && code == sys::AVERROR_INVALIDDATA
        && matches!(codec, C::AV_CODEC_ID_AV1 | C::AV_CODEC_ID_VP9)
}

/// libavcodec of FFmpeg 9.1 (63.24.100), the one the app ships.
const AVCODEC_9_1: u32 = (63 << 16) | (24 << 8) | 100;

/// A thread for every core, for [`open_codec`]: FFmpeg counts them.
const EVERY_CORE: i32 = 0;

/// What Vulkan Video decodes through the FFmpeg the app runs on, of the GPU's decode operations
/// `video` (`GpuCaps::video`): all of them, but AV1 only from FFmpeg 9.1. Before it, FFmpeg's
/// Vulkan AV1 decoder keeps its session through a sequence header that changes the pictures'
/// format (4:2:0 to 4:4:4, 8 bits to 10) and the GPU decodes them as the old ones until it
/// faults; VA-API's asks again and refuses what it doesn't decode, so AV1 takes VA-API or dav1d
/// there (#73).
pub(crate) fn vulkan_decodes(video: VideoCodecOps) -> VideoCodecOps {
    // SAFETY: reads a constant.
    vulkan_decodes_on(video, unsafe { sys::avcodec_version() })
}

/// [`vulkan_decodes`] on libavcodec `avcodec` (`avcodec_version`).
fn vulkan_decodes_on(video: VideoCodecOps, avcodec: u32) -> VideoCodecOps {
    if avcodec < AVCODEC_9_1 {
        VideoCodecOps(video.0 & !VideoCodecOps::DECODE_AV1)
    } else {
        video
    }
}

/// Which packets on the way to a jump's target are left undecoded: those of the pictures that
/// show before it.
///
/// A camera that records interlaced video (AVCHD) can store a picture as two fields, each in a
/// packet of its own (#328). Both are decoded or both are left out: a field decoded alone is shown
/// as a whole picture, or paired with a field of the next one. The packets' times say which belong
/// together, as not every container says that its pictures are stored so.
#[derive(Debug, Default)]
struct BeforeTarget {
    /// The packet before, when its times are known.
    last: Option<Sent>,
}

/// A packet that [`BeforeTarget`] decided on.
#[derive(Clone, Copy, Debug)]
struct Sent {
    end_us: i64,
    length_us: i64,
    /// Whether it is the second field of a picture.
    second: bool,
    left_out: bool,
}

impl BeforeTarget {
    /// Whether the next packet, which shows from and until `span_us` (`None` when the container
    /// doesn't say), is left out on the way to `target_us` (`None` when on the way to nothing).
    /// Asked for every packet sent, as the next one can be the second field of its picture.
    fn leaves_out(&mut self, span_us: Option<(i64, i64)>, target_us: Option<i64>) -> bool {
        let Some((start_us, end_us)) = span_us else {
            self.last = None;
            return false;
        };
        let length_us = end_us.saturating_sub(start_us);
        // Times are rounded: at 29.97 pictures a second, and to whole milliseconds in Matroska.
        let near = |a: i64, b: i64| a.saturating_sub(b).saturating_abs() <= length_us / 8;
        // A second field starts where the first ends and is as long.
        let first = self.last.filter(|last| {
            !last.second && near(start_us, last.end_us) && near(length_us, last.length_us)
        });
        let left_out = match first {
            Some(first) => first.left_out,
            // A second field may follow, which has to end by the target too, and half a length
            // more is for the rounding.
            None => target_us.is_some_and(|target_us| {
                end_us.saturating_add(length_us + length_us / 2) <= target_us
            }),
        };
        self.last = Some(Sent {
            end_us,
            length_us,
            second: first.is_some(),
            left_out,
        });
        left_out
    }
}

pub struct VideoDecoder {
    ctx: Context,
    codec: sys::AVCodecID,
    time_base: sys::AVRational,
    path: DecodePath,
    /// For a decoder on the GPU: what the software decoder needs to take over from it
    /// ([`Self::fall_back`]). `None` once it has, and for one in software.
    fallback: Option<Fallback>,
    /// The packets that wait for the decoder to take them (`None`: the end of the stream): one
    /// sent while it was full and, after a fallback, those kept and those sent since...
    replay: VecDeque<Option<Packet>>,
    /// ...and the time of the last frame the GPU put out (the stream's time base): the software
    /// decoder's frames up to it came out already, so they are left out.
    skip_through: Option<i64>,
    /// When the last frame put out ends (the stream's time base), when known: a program stream
    /// gives a time only to the first picture that starts in a packet, and the next ones follow
    /// it (#306). Until a frame is out, after opening or a flush, the decoding time of the
    /// first packet sent (#323), or where packets were left out before it the end of the last of
    /// them (#426).
    next_pts: Option<i64>,
    /// How long the file says it is (the stream's time base). 0 when it doesn't: all the times
    /// of its pictures are taken then ([`Self::shows_at`]).
    length: i64,
    /// How late the last time was that was not believed ([`Self::shows_at`]). `None` until there
    /// is one, after opening or a flush.
    late: Option<i64>,
    /// The file's name, for the log.
    file: String,
    /// Whether the stream has started since opening or a flush: a key packet was sent, or one of
    /// H.264 whose picture needs no earlier ones. Until then the H.264 packets whose pictures do
    /// are left out ([`Self::send`]).
    started: bool,
    /// The damaged packets passed over since opening or a flush...
    refused: u32,
    /// ...whether one was logged...
    logged: bool,
    /// ...and whether a picture ever came out.
    gave_picture: bool,
    /// Whether packets are left out until a key packet comes ([`waits_for_key`]).
    until_key: bool,
    /// How many packets FFmpeg took whose pictures are still to come ([`Self::picture_lost`]).
    owed: u32,
    /// Whether the end of the stream was sent: a flush in [`Self::failed`] forgets it.
    ended: bool,
    /// Set by a test, which decodes in software: leave packets out as on the GPU.
    #[cfg(test)]
    as_on_gpu: bool,
    /// Which packets are left out on the way to a jump's target ([`Self::skip_before`]).
    before_target: BeforeTarget,
}

unsafe impl Send for VideoDecoder {}

/// An FFmpeg decoder, freed when dropped.
struct Context(*mut sys::AVCodecContext);

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { sys::avcodec_free_context(&mut self.0) };
    }
}

/// What the default decoder of a codec (dav1d for AV1) needs to take over from one on the GPU:
///
/// - Where the GPU can't start, after opening or a flush (#415): at a key packet of H.264 whose
///   picture needs earlier ones, or because it refuses a packet before the first frame is out.
///   After that frame a refusal is a failure of the GPU, and ends the decoder, but for H.264 and
///   HEVC.
/// - From H.264 (#431) and HEVC (#441) also after a damaged packet, and wherever else the GPU
///   fails. The GPU would decode what is left of a damaged picture, and what refers to it, wrong,
///   refuse it or hang on it. The packets are kept from the last start whose picture is out, so
///   the change itself loses no picture.
/// - From FFmpeg's `av1`, which decodes only on the GPU, also where its hwaccel refuses the stream
///   (a profile the GPU doesn't decode) when it sees the first frame, or a later key frame that
///   changes the profile (#73).
struct Fallback {
    /// The default decoder.
    software: *const sys::AVCodec,
    /// Whether the one on the GPU is another one, which decodes nothing in software (`av1`).
    gpu_only: bool,
    /// The stream's parameters, to open it with.
    params: *mut sys::AVCodecParameters,
    /// The packets sent (`None`: the end of the stream) since the stream started
    /// ([`VideoDecoder::started`]), or with `gpu_only` since the last key packet, kept until the
    /// GPU puts out a frame of them, or with `all_the_way` from the last start whose picture is
    /// out: what the software decoder decodes again.
    sent: Vec<Option<Packet>>,
    /// Whether packets are kept all the way, also once a frame of them is out: of H.264 and HEVC.
    all_the_way: bool,
    /// With `all_the_way`: the starts in `sent`, each with its place there and when its packet
    /// says that it shows. A start is a key packet that needs no earlier pictures and has a
    /// time...
    starts: VecDeque<(usize, i64)>,
    /// ...what the time of the first picture of `sent` went by, once it is out...
    place: Option<Place>,
    /// ...how many bytes `sent` holds...
    bytes: usize,
    /// ...and how many it may ([`KEPT_AT_MOST`]).
    at_most: usize,
    /// Whether packets are kept: from the start or a flush, and with `gpu_only` from each key
    /// packet, until a frame of them comes out. With `all_the_way` always, but from where they
    /// were too many up to the next start.
    keeping: bool,
    /// Whether a frame came out since the start or a flush.
    has_frame: bool,
    /// The time of the last key packet (the stream's time base), when known.
    key_pts: Option<i64>,
    /// The time of the last frame put out, when known.
    shown: Option<i64>,
}

/// What the time of the next picture goes by ([`VideoDecoder::shows_at`]): the decoder's
/// `next_pts` and `late`.
#[derive(Clone, Copy, Debug)]
struct Place {
    next_pts: Option<i64>,
    late: Option<i64>,
}

impl Fallback {
    /// # Safety
    /// `software` is one of FFmpeg's decoders and `par` valid parameters.
    unsafe fn new(
        software: *const sys::AVCodec,
        gpu_only: bool,
        par: *const sys::AVCodecParameters,
    ) -> Result<Self, MediaError> {
        let params = unsafe { sys::avcodec_parameters_alloc() };
        if params.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        // Owns the copy from here on, so an early return frees it.
        let fallback = Self {
            software,
            gpu_only,
            params,
            sent: Vec::new(),
            all_the_way: matches!(
                unsafe { (*par).codec_id },
                sys::AVCodecID::AV_CODEC_ID_H264 | sys::AVCodecID::AV_CODEC_ID_HEVC
            ),
            starts: VecDeque::new(),
            place: None,
            bytes: 0,
            at_most: KEPT_AT_MOST,
            keeping: true,
            has_frame: false,
            key_pts: None,
            shown: None,
        };
        check("decoder parameters", unsafe {
            sys::avcodec_parameters_copy(params, par)
        })?;
        Ok(fallback)
    }

    /// Keeps `packet`, about to be sent, while the GPU hasn't put out a frame since the last key
    /// packet, or without `gpu_only` since the start or a flush. With `all_the_way` it is kept
    /// after that too. `started` says whether the stream had started before this packet
    /// ([`VideoDecoder::started`]), and `starts` whether it is a start itself ([`Self::starts`]).
    fn keep(
        &mut self,
        packet: Option<&Packet>,
        started: bool,
        starts: bool,
    ) -> Result<(), MediaError> {
        if self.all_the_way {
            return self.keep_on(packet, started, starts);
        }
        let key = packet.filter(|p| p.is_key());
        // Without `gpu_only` a frame can still be on its way when the next key packet comes, so
        // those from the start on are kept. The start can be long in coming: before it only the
        // packet that the GPU may refuse now is kept.
        let anew = if self.gpu_only {
            key.is_some()
        } else {
            !started
        };
        if anew {
            self.sent.clear();
        }
        if let Some(p) = key {
            self.keeping |= self.gpu_only;
            self.key_pts = (p.pts() != sys::AV_NOPTS_VALUE).then_some(p.pts());
        }
        if self.keeping {
            self.sent.push(packet.map(Packet::share).transpose()?);
        }
        Ok(())
    }

    /// [`Self::keep`] with `all_the_way`. Above the limit all before the newest start is let go,
    /// and where that isn't enough everything up to the next one.
    fn keep_on(
        &mut self,
        packet: Option<&Packet>,
        started: bool,
        starts: bool,
    ) -> Result<(), MediaError> {
        if !started {
            self.let_go(self.sent.len());
            self.keeping = true;
        }
        if starts && let Some(packet) = packet {
            self.starts.push_back((self.sent.len(), packet.pts()));
            self.keeping = true;
        }
        if !self.keeping {
            return Ok(());
        }
        self.bytes += packet.map_or(0, Packet::size);
        self.sent.push(packet.map(Packet::share).transpose()?);
        if self.bytes > self.at_most {
            self.let_go(self.starts.back().map_or(0, |&(at, _)| at));
        }
        if self.bytes > self.at_most {
            self.let_go(self.sent.len());
            self.keeping = false;
        }
        Ok(())
    }

    /// Lets go of the first `count` packets kept.
    fn let_go(&mut self, count: usize) {
        if count > 0 {
            self.place = None;
        }
        for packet in self.sent.drain(..count).flatten() {
            self.bytes -= packet.size();
        }
        self.starts.retain(|&(at, _)| at >= count);
        for (at, _) in &mut self.starts {
            *at -= count;
        }
    }

    /// The GPU put out a frame that shows at `pts` and whose packet said `own`: it decodes the
    /// stream, and the packets kept are let go. With `gpu_only` only once the frame is one of the
    /// last key packet's or after. That goes by what the packets say, as the key packet's time can
    /// be a wrong one, hours after any that shows (#355). Without both times any frame counts:
    /// callers take every frame out (until `Ok(None)`) before they send again, and `av1` puts a
    /// packet's frame out as it takes the packet, so a frame that comes out after the key packet was
    /// sent is its own or a later one.
    ///
    /// With `all_the_way` what came before a start is let go once the start's own picture is out,
    /// as all that shows before it came out before. A picture of another time doesn't count, also
    /// a later one: it can be one before the start whose time is wrong. `before` is what the
    /// frame's time went by.
    fn put_out(&mut self, pts: Option<i64>, own: Option<i64>, before: Place) {
        if self.all_the_way {
            if !self.has_frame {
                self.place = Some(before);
            }
            let is_out = |&&(_, start): &&(usize, i64)| own == Some(start);
            if let Some(&(at, _)) = self.starts.iter().rfind(is_out) {
                self.let_go(at);
                self.place = Some(before);
            }
        }
        self.has_frame = true;
        if pts.is_some() {
            self.shown = pts;
        }
        if self.all_the_way {
            return;
        }
        let since_key = match (own, self.key_pts) {
            (Some(own), Some(key)) if self.gpu_only => own >= key,
            _ => true,
        };
        if self.keeping && since_key {
            self.keeping = false;
            self.sent.clear();
        }
    }

    /// After a flush: what is sent next starts anew.
    fn restart(&mut self) {
        self.sent.clear();
        self.starts.clear();
        self.place = None;
        self.bytes = 0;
        self.keeping = true;
        self.has_frame = false;
        self.key_pts = None;
        self.shown = None;
    }
}

impl Drop for Fallback {
    fn drop(&mut self) {
        unsafe { sys::avcodec_parameters_free(&mut self.params) };
    }
}

/// The `size` bytes at `data`, none where it is null.
///
/// # Safety
/// `data` is null, or valid for `size` bytes as long as what the slice is used for.
unsafe fn bytes<'a>(data: *const u8, size: i32) -> &'a [u8] {
    match usize::try_from(size) {
        Ok(size) if !data.is_null() => unsafe { std::slice::from_raw_parts(data, size) },
        _ => &[],
    }
}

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
                    vulkan: vulkan_decodes(hw.gpu.caps.video),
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

    /// A decoder for `stream` in software that starts no threads: for one of many small pictures,
    /// as the tiles of a HEIC are, where starting one for every core takes longer than decoding
    /// (#390).
    pub(crate) fn on_one_thread(demuxer: &Demuxer, stream: usize) -> Result<Self, MediaError> {
        Self::open(demuxer, stream, None, DecodePath::Software, 1)
    }

    /// A decoder for `stream` on `path`, whatever [`choose_decoder`] says. A hardware path
    /// without its device (no `hw`, or no VA-API on it) or without FFmpeg's hwaccel for the codec
    /// decodes in software.
    ///
    /// The hardware paths take FFmpeg's first decoder of the codec with the hwaccel: its default
    /// decoder, but for AV1 its own `av1`, as the default, libdav1d, has none. `av1` decodes only
    /// on the GPU, so where the GPU refuses the stream dav1d takes over ([`Self::path`]). For every
    /// codec the default decoder does so where the GPU can't start.
    pub fn open_with(
        demuxer: &Demuxer,
        stream: usize,
        hw: Option<&HwDevice>,
        path: DecodePath,
    ) -> Result<Self, MediaError> {
        Self::open(demuxer, stream, hw, path, EVERY_CORE)
    }

    /// [`Self::open_with`], decoding on `threads` threads where it decodes in software.
    fn open(
        demuxer: &Demuxer,
        stream: usize,
        hw: Option<&HwDevice>,
        path: DecodePath,
        threads: i32,
    ) -> Result<Self, MediaError> {
        unsafe {
            let st = demuxer.stream(stream);
            let par = (*st).codecpar;
            let id = (*par).codec_id;
            let software = demuxer.decoder(stream)?;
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
            .and_then(|(buf, kind, format)| {
                let codec = hw_decoder(id, kind);
                (!codec.is_null()).then_some((codec, buf, format))
            });
            let codec = device.map_or(software, |(codec, ..)| codec);
            let ctx = open_codec(
                codec,
                par,
                (*st).time_base,
                device.map(|(_, buf, format)| (buf, format)),
                threads,
            )?;
            let fallback = if device.is_some() {
                Some(Fallback::new(software, codec != software, par)?)
            } else {
                None
            };
            Ok(Self {
                ctx,
                codec: id,
                time_base: (*st).time_base,
                path: if device.is_some() {
                    path
                } else {
                    DecodePath::Software
                },
                fallback,
                replay: VecDeque::new(),
                skip_through: None,
                next_pts: None,
                length: sys::av_rescale_q(
                    demuxer.duration_us(),
                    sys::AV_TIME_BASE_Q,
                    (*st).time_base,
                ),
                late: None,
                file: crate::demux::cstr((*demuxer.ctx).url),
                started: false,
                refused: 0,
                logged: false,
                gave_picture: false,
                until_key: false,
                owed: 0,
                ended: false,
                #[cfg(test)]
                as_on_gpu: false,
                before_target: BeforeTarget::default(),
            })
        }
    }

    /// Where this decoder asked for its frames to be decoded. FFmpeg decodes in software when
    /// the hardware decoder refuses the stream's profile; frames say where they were decoded
    /// ([`Frame::is_hardware`]). For AV1, whose decoder on the GPU decodes nothing in software,
    /// the stream is opened again with dav1d then, and this says `Software` from there on. So it is
    /// for every codec from the first place on where the GPU couldn't start ([`Fallback`]).
    pub fn path(&self) -> DecodePath {
        self.path
    }

    /// Sends a packet, or `None` to drain the decoder at the end of the stream.
    ///
    /// Before the stream has started, an H.264 packet whose picture needs earlier ones is left
    /// out, unless it is a key packet: those pictures are not there, as in a file that starts
    /// inside a group of pictures, and a decoder makes them up or refuses the packet (#426). A
    /// key packet that needs them has the software decoder take over from one on the GPU (#415).
    pub fn send(&mut self, packet: Option<&Packet>) -> Result<(), MediaError> {
        let started = self.started;
        let mut cant_start = false;
        let mut starts = false;
        if let Some(packet) = packet
            && (!started || self.fallback.as_ref().is_some_and(|f| f.all_the_way))
        {
            let needs_earlier = self.needs_earlier(packet);
            // FFmpeg can hold back a picture after an I picture that isn't marked as a key packet.
            // A key packet of HEVC never needs earlier ones.
            let whole =
                needs_earlier == Some(false) || self.codec == sys::AVCodecID::AV_CODEC_ID_HEVC;
            starts = packet.is_key() && whole && packet.pts() != sys::AV_NOPTS_VALUE;
            cant_start = !started && needs_earlier == Some(true);
            if cant_start && !packet.is_key() {
                // Left out. The next picture starts where this one ends.
                // SAFETY: ptr is a valid packet for the packet's life.
                let (dts, duration) = unsafe { ((*packet.ptr).dts, (*packet.ptr).duration) };
                let from = if dts == sys::AV_NOPTS_VALUE {
                    self.next_pts
                } else {
                    Some(dts)
                };
                self.next_pts = from.map(|from| from + duration);
                return Ok(());
            }
            // A key packet of H.264 that says nothing of a picture is damaged, and no start. In a
            // stream that says so of each, none is left out either: FFmpeg reads more than we do.
            let says = needs_earlier.is_some() || self.codec != sys::AVCodecID::AV_CODEC_ID_H264;
            self.started |= (packet.is_key() && says) || needs_earlier == Some(false);
        }
        // Should the first picture from here have no time, as the last one of an AVI, it shows
        // when its packet is decoded (#323).
        if self.next_pts.is_none()
            && let Some(packet) = packet
        {
            // SAFETY: ptr is a valid packet for the packet's life.
            let dts = unsafe { (*packet.ptr).dts };
            self.next_pts = (dts != sys::AV_NOPTS_VALUE).then_some(dts);
        }
        if let Some(fallback) = &mut self.fallback {
            fallback.keep(packet, started, starts)?;
            if cant_start {
                let file = &self.file;
                log::info!("{file}: decoding in software, the picture here needs earlier ones");
                return self.fall_back();
            }
        }
        if !self.replay.is_empty() {
            // Behind the packets the decoder hasn't taken yet.
            self.replay
                .push_back(packet.map(Packet::share).transpose()?);
            return Ok(());
        }
        self.send_now(packet)
    }

    /// Whether the first picture of `packet` needs earlier ones ([`h264::needs_earlier`]);
    /// `None` when that can't be said, as of every codec but H.264.
    fn needs_earlier(&self, packet: &Packet) -> Option<bool> {
        if self.codec != sys::AVCodecID::AV_CODEC_ID_H264 {
            return None;
        }
        // SAFETY: the context is open and the packet valid, and their data as long as they say.
        unsafe {
            let (ctx, packet) = (&*self.ctx.0, &*packet.ptr);
            h264::needs_earlier(
                bytes(packet.data, packet.size),
                h264::length_bytes(bytes(ctx.extradata, ctx.extradata_size)),
            )
        }
    }

    /// Hands `packet` to FFmpeg.
    fn send_now(&mut self, packet: Option<&Packet>) -> Result<(), MediaError> {
        // The end of the stream is no packet to leave out.
        if self.until_key
            && let Some(packet) = packet
        {
            if !packet.is_key() {
                // Counted as refused, or a stream of damage would never be given up.
                self.refused = self.refused.saturating_add(1);
                return Ok(());
            }
            self.until_key = false;
        }
        // The demuxer says that a part of it is missing, or in a transport stream that lost a
        // packet a part of the one after it. On the GPU FFmpeg would hand on what is left, and say
        // nothing (#431, #441).
        if packet.is_some_and(Packet::is_corrupt)
            && self.fallback.as_ref().is_some_and(|f| f.all_the_way)
            && self.goes_to_software(sys::AVERROR_INVALIDDATA)
        {
            return self.failed(sys::AVERROR_INVALIDDATA);
        }
        let pkt = packet.map_or(ptr::null(), |p| p.ptr as *const _);
        let r = unsafe { sys::avcodec_send_packet(self.ctx.0, pkt) };
        if r == sys::AVERROR_EAGAIN {
            // The decoder is full: `receive` sends it once a picture is out.
            self.replay
                .push_front(packet.map(Packet::share).transpose()?);
            return Ok(());
        }
        if r == sys::AVERROR_EOF || r >= 0 {
            // The picture of a packet marked to be discarded never comes: FFmpeg drops it.
            if packet.is_some_and(|packet| !packet.is_discarded()) {
                self.owed = self.owed.saturating_add(1);
            }
            self.ended |= packet.is_none();
            return Ok(());
        }
        self.failed(r)
    }

    /// The next decoded frame, `Ok(None)` when the decoder needs more packets, or
    /// `Err(MediaError::Eof)` when it is drained. Damaged packets are passed over; a decoder that
    /// never put out a picture gives `Err(MediaError::Damaged)` instead once it is drained, or
    /// after [`GIVE_UP_AFTER`] of them.
    pub fn receive(&mut self) -> Result<Option<Frame>, MediaError> {
        loop {
            let mut frame = unsafe { sys::av_frame_alloc() };
            let r = unsafe { sys::avcodec_receive_frame(self.ctx.0, frame) };
            if r < 0 {
                unsafe { sys::av_frame_free(&mut frame) };
                match r {
                    sys::AVERROR_EAGAIN if self.picture_lost() => {
                        self.failed(sys::AVERROR_INVALIDDATA)?;
                    }
                    // The packets that wait go in before the caller's next one.
                    sys::AVERROR_EAGAIN => match self.replay.pop_front() {
                        Some(packet) => self.send_now(packet.as_ref())?,
                        None if !self.gave_picture && self.refused >= GIVE_UP_AFTER => {
                            return Err(MediaError::Damaged);
                        }
                        None => return Ok(None),
                    },
                    sys::AVERROR_EOF if !self.gave_picture && self.refused > 0 => {
                        return Err(MediaError::Damaged);
                    }
                    sys::AVERROR_EOF => return Err(MediaError::Eof),
                    r => self.failed(r)?,
                }
                continue;
            }
            self.gave_picture = true;
            self.owed = self.owed.saturating_sub(1);
            let before = Place {
                next_pts: self.next_pts,
                late: self.late,
            };
            // SAFETY: the frame was just decoded into, and nothing else refers to it yet.
            let pts = unsafe {
                let pts = self.shows_at(&*frame);
                (*frame).best_effort_timestamp = pts.unwrap_or(sys::AV_NOPTS_VALUE);
                pts
            };
            self.next_pts = pts.map(|pts| pts + unsafe { (*frame).duration });
            if let Some(fallback) = &mut self.fallback {
                // SAFETY: as above.
                let own = unsafe { (*frame).pts };
                fallback.put_out(pts, (own != sys::AV_NOPTS_VALUE).then_some(own), before);
            }
            match (pts, self.skip_through) {
                // The GPU put it out before the fallback.
                (Some(pts), Some(through)) if pts <= through => {
                    unsafe { sys::av_frame_free(&mut frame) };
                    continue;
                }
                (Some(_), Some(_)) => self.skip_through = None,
                _ => {}
            }
            return Ok(Some(Frame {
                ptr: frame,
                time_base: self.time_base,
            }));
        }
    }

    /// When `frame`, just decoded, shows (the stream's time base); `None` when nothing says so.
    ///
    /// A time after the end that the file names is not believed, as in a damaged file it would
    /// hold the picture before it for hours: the picture follows that one (#355). Where that one
    /// ends after the end too, the file holds more than it says, and its times are taken. So are
    /// all those of a file that names no end (#448).
    fn shows_at(&mut self, frame: &sys::AVFrame) -> Option<i64> {
        let known = |time: i64| (time != sys::AV_NOPTS_VALUE).then_some(time);
        // After a wrong time FFmpeg's guess goes by the decoding times, and those it works out
        // for Matroska are a picture late from there on.
        let own = self.late.and(known(frame.pts));
        let Some(said) = own.or(known(frame.best_effort_timestamp)) else {
            return self.next_pts;
        };
        let end = self.length;
        let Some(next) = self
            .next_pts
            .filter(|&next| end > 0 && said > end && next <= end)
        else {
            return Some(said);
        };
        // A stretch can be late as a whole (a cluster of Matroska): its pictures keep their
        // distances, which their lengths, rounded to milliseconds, would not.
        let late = self
            .late
            .filter(|late| (next - frame.duration + 1..=end).contains(&(said - late)))
            .unwrap_or(said - next);
        self.late = Some(late);
        Some(said - late)
    }

    /// FFmpeg failed with `r`. A decoder that decodes only on the GPU fails without a hwaccel
    /// when the GPU refuses the stream (`AVERROR(ENOSYS)` from `av1`), or on a packet it can't
    /// read before it has one: the default decoder takes over, and has its own go at the
    /// packets. It does for any codec when the GPU refuses a packet before a picture is out since
    /// the start or a flush: the packet's may need others that were never decoded (#415). And it
    /// does for H.264 and HEVC on any error, a damaged packet's too (#431, #441):
    /// [`Self::goes_to_software`].
    /// Any other damaged packet ([`is_damage`]) is passed over, and the log names the file
    /// once; some leave out the packets after them too ([`waits_for_key`]). Any other failure
    /// is the error. (The error code alone doesn't tell a refusal:
    /// ENOSYS is 38 on Linux and 40 in Windows' C runtime.)
    fn failed(&mut self, r: i32) -> Result<(), MediaError> {
        let error = MediaError::ffmpeg("decode", r);
        let hwaccel = self.has_hwaccel();
        if self.goes_to_software(r) {
            let file = &self.file;
            log::info!("{file}: decoding in software from here on ({error})");
            return self.fall_back();
        }
        if !is_damage(r, hwaccel) {
            return Err(error);
        }
        if !self.logged {
            let file = &self.file;
            log::warn!("{file}: a part of the picture is damaged and left out: {error}");
            self.logged = true;
        }
        self.refused = self.refused.saturating_add(1);
        self.owed = 0;
        if waits_for_key(self.codec, hwaccel, r) {
            self.until_key = true;
            // FFmpeg may still hold a part of the packet: one of VP9 can have a hidden picture and
            // a shown one, which are decoded one after the other (#353).
            // SAFETY: the context is open.
            unsafe {
                sys::avcodec_flush_buffers(self.ctx.0);
                if self.ended {
                    sys::avcodec_send_packet(self.ctx.0, ptr::null());
                }
            }
        }
        Ok(())
    }

    /// Whether a hwaccel is in use. FFmpeg takes one at the first picture, and clears it when it
    /// gives it up and decodes in software itself.
    fn has_hwaccel(&self) -> bool {
        // SAFETY: the context is open.
        let hwaccel = unsafe { !(*self.ctx.0).hwaccel.is_null() };
        #[cfg(test)]
        let hwaccel = hwaccel || self.as_on_gpu;
        hwaccel
    }

    /// Whether the default decoder takes over after FFmpeg's error `r` ([`Fallback`]).
    fn goes_to_software(&self, r: i32) -> bool {
        let hwaccel = self.has_hwaccel();
        self.fallback.as_ref().is_some_and(|fallback| {
            if fallback.all_the_way {
                // With the packets kept this loses no picture. Without them those up to the next
                // start are lost. After damage the GPU would only get them wrong, but where it
                // failed that must not pass for the whole (#325).
                fallback.keeping || (hwaccel && is_damage(r, hwaccel))
            } else if hwaccel {
                !is_damage(r, hwaccel) && !fallback.has_frame
            } else {
                fallback.gpu_only
            }
        })
    }

    /// Asked when FFmpeg wants more input: whether it used up a packet and gave neither its
    /// picture nor an error. Its `av1`, which decodes only on the GPU, puts a packet's picture
    /// out as it takes the packet, and each AV1 packet shows one. Of zeros in its place, as in a
    /// part of a file that was never written, it says nothing (#353). The packets are counted,
    /// as one can be sent before the picture of the one ahead of it is taken.
    ///
    /// Only from FFmpeg 9.1 on. Before it, a good file trimmed without re-encoding can lose a
    /// picture that way: one decoded, hidden, in a packet to be discarded is dropped also when
    /// a later packet shows it.
    fn picture_lost(&self) -> bool {
        // SAFETY: reads a constant.
        let on_gpu = self.fallback.as_ref().is_some_and(|f| f.gpu_only)
            && unsafe { sys::avcodec_version() } >= AVCODEC_9_1;
        #[cfg(test)]
        let on_gpu = on_gpu || (self.as_on_gpu && self.codec == sys::AVCodecID::AV_CODEC_ID_AV1);
        on_gpu && self.owed > 0
    }

    /// The default decoder (dav1d for AV1) takes over from the one on the GPU, for good: it
    /// decodes the packets kept again, and the frames the GPU put out already are left out. Where
    /// none are kept, as they were too many, it waits for the next start of the stream.
    fn fall_back(&mut self) -> Result<(), MediaError> {
        let Some(mut fallback) = self.fallback.take() else {
            return Ok(());
        };
        unsafe {
            let skip = (*self.ctx.0).skip_frame;
            // dav1d reads what to skip only as it opens, so it opens skipping nothing.
            self.ctx = open_codec(
                fallback.software,
                fallback.params,
                self.time_base,
                None,
                EVERY_CORE,
            )?;
            (*self.ctx.0).skip_frame = skip;
        }
        self.path = DecodePath::Software;
        #[cfg(test)]
        {
            self.as_on_gpu = false;
        }
        self.started &= fallback.keeping || !fallback.all_the_way;
        // The end of the stream is kept only with packets before it. A second one does nothing.
        let ended = self.ended || matches!(self.replay.back(), Some(None));
        self.replay = std::mem::take(&mut fallback.sent).into();
        if ended {
            self.replay.push_back(None);
        }
        self.skip_through = fallback.shown;
        // The first picture decoded again shows where it did, also when its packet says a wrong
        // time or none: after the last one it would be shown twice.
        if let Some(place) = fallback.place {
            (self.next_pts, self.late) = (place.next_pts, place.late);
        }
        Ok(())
    }

    /// Has `packet`, about to be sent, left undecoded when its picture shows before `target_us`,
    /// the media time a seek is on its way to, and no other frame refers to it (FFmpeg's
    /// `skip_frame`, read per packet): the frames before the seek's are never seen, and in a
    /// stream with B-frames about half of them need no decoding. Called before every packet sent,
    /// with `None` when there is no such time; the two fields of a picture are decoded or left
    /// out together ([`BeforeTarget`]). `None` too when no later picture is known to show by then
    /// ([`Demuxer::another_shows_by`]): the packet's own length does not say that one does, as
    /// the file can end with it or a pause can follow (#394).
    pub fn skip_before(&mut self, packet: &Packet, target_us: Option<i64>) {
        let span_us = self.packet_span_us(packet);
        let discard = if self.before_target.leaves_out(span_us, target_us) {
            sys::AVDiscard::AVDISCARD_NONREF
        } else {
            sys::AVDiscard::AVDISCARD_DEFAULT
        };
        unsafe { (*self.ctx.0).skip_frame = discard };
    }

    /// The media time `packet` shows from and until, in microseconds, when the container says
    /// both (its presentation time and duration).
    fn packet_span_us(&self, packet: &Packet) -> Option<(i64, i64)> {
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
            sys::avcodec_flush_buffers(self.ctx.0);
            let mut frame = sys::av_frame_alloc();
            while sys::avcodec_receive_frame(self.ctx.0, frame) >= 0 {
                sys::av_frame_unref(frame);
            }
            sys::av_frame_free(&mut frame);
        }
        self.replay.clear();
        self.skip_through = None;
        self.next_pts = None;
        self.late = None;
        self.started = false;
        self.refused = 0;
        self.until_key = false;
        self.owed = 0;
        self.ended = false;
        self.before_target = BeforeTarget::default();
        if let Some(fallback) = &mut self.fallback {
            fallback.restart();
        }
    }
}

/// Opens `codec` for a stream with parameters `par` in time base `time_base`: on a device (its
/// buffer and the format of its frames), or in software on `threads` threads.
///
/// # Safety
/// `codec` is one of FFmpeg's decoders, `par` valid parameters and a device's buffer an FFmpeg
/// device context.
unsafe fn open_codec(
    codec: *const sys::AVCodec,
    par: *const sys::AVCodecParameters,
    time_base: sys::AVRational,
    device: Option<(*mut sys::AVBufferRef, sys::AVPixelFormat)>,
    threads: i32,
) -> Result<Context, MediaError> {
    unsafe {
        let ctx = sys::avcodec_alloc_context3(codec);
        if ctx.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        // Owns the context from here on, so every early return frees it.
        let ctx = Context(ctx);
        check(
            "decoder parameters",
            sys::avcodec_parameters_to_context(ctx.0, par),
        )?;
        (*ctx.0).pkt_timebase = time_base;
        if let Some((buf, format)) = device {
            (*ctx.0).hw_device_ctx = sys::av_buffer_ref(buf);
            // Room for the frames ahead and on screen (docs/architecture.md, section 6).
            (*ctx.0).extra_hw_frames = 8;
            (*ctx.0).opaque = ptr::without_provenance_mut::<c_void>(format.0 as usize);
            (*ctx.0).get_format = Some(get_format);
        } else {
            (*ctx.0).thread_count = threads;
        }
        check(
            "open the decoder",
            sys::avcodec_open2(ctx.0, codec, ptr::null_mut()),
        )?;
        Ok(ctx)
    }
}

/// FFmpeg's first decoder of codec `id` with a hwaccel on a device of type `kind`, null for
/// none: the codec's default decoder, but for AV1 FFmpeg's own `av1`, listed after libdav1d,
/// which has no hwaccel.
fn hw_decoder(id: sys::AVCodecID, kind: sys::AVHWDeviceType) -> *const sys::AVCodec {
    let mut cursor = ptr::null_mut();
    loop {
        // SAFETY: walks FFmpeg's list of codecs with its own cursor.
        let codec = unsafe { sys::av_codec_iterate(&mut cursor) };
        if codec.is_null() {
            return codec;
        }
        // SAFETY: codec is one of FFmpeg's codecs.
        let found = unsafe {
            sys::av_codec_is_decoder(codec) != 0
                && (*codec).id == id
                && (*codec).capabilities & sys::AV_CODEC_CAP_EXPERIMENTAL as i32 == 0
                && has_hw_config(codec, kind)
        };
        if found {
            return codec;
        }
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
    use std::path::PathBuf;

    use super::*;
    use crate::demux::StreamKind;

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

    /// #73: FFmpeg's Vulkan AV1 decoder before 9.1 decodes a stream that changes its pictures'
    /// format on the way as the old one, so AV1 isn't taken to Vulkan Video on it.
    #[test]
    fn vulkan_video_decodes_av1_from_ffmpeg_9_1() {
        let all = VideoCodecOps(H264 | HEVC | AV1 | VP9 | VideoCodecOps::ENCODE_AV1);
        let ffmpeg_9_0_2 = (63 << 16) | (1 << 8) | 102;
        let without_av1 = VideoCodecOps(all.0 & !AV1);
        assert_eq!(vulkan_decodes_on(all, ffmpeg_9_0_2), without_av1);
        assert_eq!(vulkan_decodes_on(all, AVCODEC_9_1), all);
        assert_eq!(vulkan_decodes_on(all, (64 << 16) | 100), all);
        // Then VA-API decodes it, where it does.
        let support = DecodeSupport {
            vulkan: vulkan_decodes_on(all, ffmpeg_9_0_2),
            vaapi: VaapiDecode {
                eight_bit: VideoCodecOps(AV1),
                ten_bit: VideoCodecOps(0),
            },
        };
        let av1 = |picture| choose_decoder(Some(AV1), picture, &support);
        assert_eq!(av1(Picture::Yuv420), DecodePath::Vaapi);
        assert_eq!(av1(Picture::Yuv420TenBit), DecodePath::Software);
        assert_eq!(
            choose_decoder(Some(HEVC), Picture::Yuv420, &support),
            DecodePath::Vulkan
        );
    }

    /// #325: in software every error is damage, as dav1d says "out of memory" of damaged data;
    /// on the GPU only invalid data is, so that a failure of the GPU stays one.
    #[test]
    fn which_errors_are_damage() {
        let invalid = sys::AVERROR_INVALIDDATA;
        // I/O, out of memory, invalid argument, not implemented.
        let others = [5, 12, 22, 38].map(sys::averror);
        for code in others.into_iter().chain([invalid]) {
            assert!(is_damage(code, false), "{code} in software");
            assert_eq!(is_damage(code, true), code == invalid, "{code} on the GPU");
        }
    }

    /// #325: on the GPU, what follows a refused AV1 or VP9 packet is left out up to the next
    /// key packet. H.264 and HEVC leave nothing out.
    #[test]
    fn only_av1_and_vp9_on_the_gpu_leave_packets_out_after_invalid_data() {
        use sys::AVCodecID as C;
        let invalid = sys::AVERROR_INVALIDDATA;
        for (codec, leaves_out) in [
            (C::AV_CODEC_ID_AV1, true),
            (C::AV_CODEC_ID_VP9, true),
            (C::AV_CODEC_ID_H264, false),
            (C::AV_CODEC_ID_HEVC, false),
        ] {
            let name = codec.0;
            assert_eq!(waits_for_key(codec, true, invalid), leaves_out, "{name}");
            assert!(!waits_for_key(codec, true, sys::averror(12)), "{name}");
            assert!(!waits_for_key(codec, false, invalid), "{name}");
        }
    }

    /// A decoder of `tests/media/{file}` and the file's packets. The decoder runs in one thread,
    /// as FFmpeg's decoders do on the GPU: with more, pictures and errors come some packets later.
    /// It decodes in software and leaves packets out as a decoder on the GPU does.
    fn as_on_the_gpu(file: &str) -> (VideoDecoder, Vec<Packet>) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(file);
        let mut demuxer = Demuxer::open(&path).unwrap();
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
        // SAFETY: the stream is the demuxer's, and its codec's default decoder is opened once.
        unsafe {
            let st = demuxer.stream(stream);
            let codec = sys::avcodec_find_decoder((*(*st).codecpar).codec_id);
            let ctx = Context(sys::avcodec_alloc_context3(codec));
            let parameters = sys::avcodec_parameters_to_context(ctx.0, (*st).codecpar);
            check("decoder parameters", parameters).unwrap();
            (*ctx.0).pkt_timebase = (*st).time_base;
            (*ctx.0).thread_count = 1;
            let opened = sys::avcodec_open2(ctx.0, codec, ptr::null_mut());
            check("open the decoder", opened).unwrap();
            decoder.ctx = ctx;
        }
        decoder.as_on_gpu = true;
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.read().unwrap() {
            packets.push(packet);
        }
        (decoder, packets)
    }

    /// The bytes of `packet`, to damage them. Just read, it shares them with no one.
    fn bytes(packet: &mut Packet) -> &mut [u8] {
        // SAFETY: the packet's data, `size` bytes for as long as the packet lives.
        unsafe { std::slice::from_raw_parts_mut((*packet.ptr).data, (*packet.ptr).size as usize) }
    }

    /// The numbers of the pictures that come out of all of `packets`, at 60 a second.
    fn numbers(decoder: &mut VideoDecoder, packets: &[Packet]) -> Vec<i64> {
        numbers_from(decoder, packets.iter().map(Some).chain([None]))
    }

    /// [`numbers`] of `packets` with more to come: the end of the stream is not sent.
    fn numbers_of(decoder: &mut VideoDecoder, packets: &[Packet]) -> Vec<i64> {
        numbers_from(decoder, packets.iter().map(Some))
    }

    fn numbers_from<'a>(
        decoder: &mut VideoDecoder,
        packets: impl Iterator<Item = Option<&'a Packet>>,
    ) -> Vec<i64> {
        frames_from(decoder, packets).iter().map(number).collect()
    }

    /// The number of the picture that shows when `frame` does, at 60 a second.
    fn number(frame: &Frame) -> i64 {
        (frame.pts_us().unwrap() * 60 + 500_000) / 1_000_000
    }

    fn frames_from<'a>(
        decoder: &mut VideoDecoder,
        packets: impl Iterator<Item = Option<&'a Packet>>,
    ) -> Vec<Frame> {
        let mut frames = Vec::new();
        for packet in packets {
            decoder.send(packet).unwrap();
            loop {
                match decoder.receive() {
                    Ok(Some(frame)) => frames.push(frame),
                    Ok(None) if packet.is_some() => break,
                    Err(MediaError::Eof) if packet.is_none() => break,
                    Ok(None) => panic!("the end of the stream was left out"),
                    Err(e) => panic!("{e}"),
                }
            }
        }
        frames
    }

    /// #325, #353: nothing comes out from a damaged packet to the next key packet, whether FFmpeg
    /// refuses it (`ff`) or says nothing of it (zeros).
    #[test]
    fn av1_on_the_gpu_shows_nothing_from_a_damaged_packet_to_the_next_key_packet() {
        for byte in [0xff, 0] {
            // A key packet, another one, and one of several pictures from its second one on.
            for (damaged, several) in [(60, false), (70, false), (61, true)] {
                let (mut decoder, mut packets) = as_on_the_gpu("frame-numbers-av1.mp4");
                let packet = bytes(&mut packets[damaged]);
                // The first picture's OBU: its header, its size (one byte here) and that much.
                let from = if several {
                    2 + usize::from(packet[1])
                } else {
                    0
                };
                assert!(!several || packet[from] == 0x32, "a second OBU_FRAME");
                packet[from..].fill(byte);
                let expected: Vec<i64> = (0..damaged as i64).chain(120..180).collect();
                assert_eq!(
                    numbers(&mut decoder, &packets),
                    expected,
                    "packet {damaged} from byte {from} with {byte:#x}"
                );
            }
        }
    }

    /// No key packet follows the last one: what follows its damage is left out, and the end of
    /// the stream still goes through.
    #[test]
    fn av1_on_the_gpu_leaves_out_all_from_a_damaged_last_key_packet() {
        for byte in [0xff, 0] {
            let (mut decoder, mut packets) = as_on_the_gpu("frame-numbers-av1.mp4");
            bytes(&mut packets[120]).fill(byte);
            let expected: Vec<i64> = (0..120).collect();
            assert_eq!(numbers(&mut decoder, &packets), expected, "{byte:#x}");
            assert_eq!(decoder.refused, 60, "{byte:#x}");
        }
    }

    /// In software nothing is left out, and a missing picture means nothing: it may come later.
    #[test]
    fn av1_in_software_loses_the_damaged_picture_only() {
        for (byte, refused) in [(0xff, 1), (0, 0)] {
            let (mut decoder, mut packets) = as_on_the_gpu("frame-numbers-av1.mp4");
            decoder.as_on_gpu = false;
            bytes(&mut packets[70]).fill(byte);
            let expected: Vec<i64> = (0..70).chain(71..180).collect();
            assert_eq!(numbers(&mut decoder, &packets), expected, "{byte:#x}");
            assert_eq!(decoder.refused, refused, "{byte:#x}");
        }
    }

    /// #353: a good file loses nothing, and a flush leaves no picture owing.
    #[test]
    fn a_good_av1_file_on_the_gpu_owes_no_picture() {
        let (mut decoder, packets) = as_on_the_gpu("frame-numbers-av1.mp4");
        let all: Vec<i64> = (0..180).collect();
        assert_eq!(numbers(&mut decoder, &packets), all);

        decoder.flush();
        decoder.send(Some(&packets[0])).unwrap();
        decoder.flush();
        assert!(decoder.receive().unwrap().is_none());
        assert_eq!(decoder.refused, 0);
        assert!(!decoder.until_key);
    }

    /// #353: an MP4's edit list marks the packets before its start to be discarded, as after a
    /// trim without re-encoding. FFmpeg drops their pictures, so they owe none.
    #[test]
    fn av1_on_the_gpu_owes_no_picture_of_a_packet_to_be_discarded() {
        let (mut decoder, packets) = as_on_the_gpu("frame-numbers-av1.mp4");
        for packet in &packets[..30] {
            // SAFETY: the packet just read.
            unsafe { (*packet.ptr).flags |= sys::AV_PKT_FLAG_DISCARD as i32 };
        }
        let expected: Vec<i64> = (30..180).collect();
        assert_eq!(numbers(&mut decoder, &packets), expected);
        assert_eq!(decoder.refused, 0);
    }

    /// #353: reversed play sends two packets before it takes a picture out. The first one's
    /// picture doesn't pay for the second one's.
    #[test]
    fn av1_on_the_gpu_notices_a_lost_picture_behind_one_not_taken_yet() {
        let (mut decoder, mut packets) = as_on_the_gpu("frame-numbers-av1.mp4");
        bytes(&mut packets[61]).fill(0);
        decoder.send(Some(&packets[60])).unwrap();
        let expected: Vec<i64> = [60].into_iter().chain(120..180).collect();
        assert_eq!(numbers(&mut decoder, &packets[61..]), expected);
    }

    /// #353: FFmpeg splits a VP9 packet of a hidden and a shown picture, and still holds the
    /// second part when it refuses the first. The test file is `tests/golden/frame-numbers.mp4`
    /// encoded in two passes, as one pass gives no such packet:
    /// `ffmpeg -i frame-numbers.mp4 -c:v libvpx-vp9 -crf 40 -b:v 0 -g 60 -keyint_min 60
    /// -auto-alt-ref 1 -lag-in-frames 25 -pass 1 -f null -`, then the same with `-pass 2
    /// -bitexact frame-numbers-vp9.mp4` in place of `-pass 1 -f null -`.
    #[test]
    fn vp9_on_the_gpu_decodes_nothing_more_of_a_damaged_packet() {
        let damaged = || {
            let (decoder, mut packets) = as_on_the_gpu("frame-numbers-vp9.mp4");
            for after in [60, 120] {
                // Two pictures: the packet ends with their index, marked `110` in its top bits.
                let packet = packets[after + 1..]
                    .iter_mut()
                    .find_map(|packet| (bytes(packet).last()? & 0xe0 == 0xc0).then_some(packet))
                    .expect("a packet of two pictures");
                bytes(packet)[..8].fill(0xff);
            }
            (decoder, packets)
        };
        let (mut decoder, packets) = damaged();
        let expected: Vec<i64> = (0..61).chain([120]).collect();
        assert_eq!(numbers(&mut decoder, &packets), expected);
        // Nothing was decoded and thrown away either.
        // SAFETY: the context is open.
        let decoded = unsafe { (*decoder.ctx.0).frame_num };
        assert_eq!(decoded, expected.len() as i64);
        // The two damaged packets and those left out after each.
        assert_eq!(decoder.refused, 59 + 59);

        // In software the second part of such a packet is decoded.
        let (mut decoder, packets) = damaged();
        decoder.as_on_gpu = false;
        assert_eq!(numbers(&mut decoder, &packets).len(), 180);
    }

    /// What is left out counts as refused, or a file of damage would be read to its end.
    #[test]
    fn a_stream_of_damage_is_given_up_although_its_packets_are_left_out() {
        for byte in [0xff, 0] {
            let (mut decoder, mut packets) = as_on_the_gpu("frame-numbers-av1.mp4");
            for packet in &mut packets {
                bytes(packet).fill(byte);
            }
            let mut sent = 0;
            let error = packets.iter().cycle().take(2000).find_map(|packet| {
                sent += 1;
                decoder
                    .send(Some(packet))
                    .and_then(|()| decoder.receive())
                    .err()
            });
            assert!(matches!(error, Some(MediaError::Damaged)), "{error:?}");
            assert!((600..=800).contains(&sent), "given up after {sent}");
            // A flush ends the leaving out.
            assert!(decoder.until_key);
            decoder.flush();
            assert!(!decoder.until_key);
        }
    }

    /// The end of the stream still comes when the last packet is refused after the end was sent.
    #[test]
    fn a_packet_refused_after_the_end_was_sent_keeps_the_end() {
        for file in ["frame-numbers-av1.mp4", "frame-numbers-vp9.mp4"] {
            let (mut decoder, mut packets) = as_on_the_gpu(file);
            bytes(&mut packets[61])[..8].fill(0xff);
            for packet in [Some(&packets[60]), Some(&packets[61]), None] {
                decoder.send(packet).unwrap();
            }
            assert!(decoder.receive().unwrap().is_some(), "{file}");
            let end = decoder.receive();
            assert!(
                matches!(end, Err(MediaError::Eof)),
                "{file}: {:?}",
                end.map(|frame| frame.is_some())
            );
        }
    }

    /// `decoder` with the default decoder of `tests/media/{file}` to take over from it, as on the
    /// GPU.
    fn with_fallback(mut decoder: VideoDecoder, file: &str) -> VideoDecoder {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(file);
        let demuxer = Demuxer::open(&path).unwrap();
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        // SAFETY: the stream is the demuxer's, and the fallback copies its parameters.
        let fallback = unsafe {
            let parameters = (*demuxer.stream(stream)).codecpar;
            let gpu_only = decoder.codec == sys::AVCodecID::AV_CODEC_ID_AV1;
            Fallback::new(
                sys::avcodec_find_decoder(decoder.codec),
                gpu_only,
                parameters,
            )
        };
        decoder.fallback = Some(fallback.unwrap());
        decoder
    }

    /// Four hours in the time base of `frame-numbers-av1.mp4`, 1/15360 s.
    const HOURS: i64 = 4 * 3600 * 15_360;

    /// #355: a key packet with a wrong time is let go once its picture is out, as any other. All
    /// packets from it to the next key packet were kept.
    #[test]
    fn a_late_key_packet_is_not_kept_after_its_picture() {
        let file = "frame-numbers-av1.mp4";
        let (decoder, mut packets) = as_on_the_gpu(file);
        let mut decoder = with_fallback(decoder, file);
        // SAFETY: the packet just read.
        unsafe { (*packets[60].ptr).pts += HOURS };
        for (n, packet) in packets.iter().enumerate() {
            decoder.send(Some(packet)).unwrap();
            while decoder.receive().unwrap().is_some() {}
            let kept = decoder.fallback.as_ref().unwrap().sent.len();
            assert_eq!(kept, 0, "after packet {n}");
        }
    }

    /// #355: where the software decoder takes over at a key packet, pictures with a wrong time
    /// before and after it keep their places.
    #[test]
    fn late_pictures_keep_their_places_when_the_software_decoder_takes_over() {
        let file = "frame-numbers-av1.mp4";
        for late in [57..64, 60..61, 60..90] {
            let (decoder, mut packets) = as_on_the_gpu(file);
            let mut decoder = with_fallback(decoder, file);
            for packet in &mut packets[late.clone()] {
                // SAFETY: the packet just read.
                unsafe { (*packet.ptr).pts += HOURS };
            }
            let mut shown = numbers_of(&mut decoder, &packets[..60]);
            decoder.send(Some(&packets[60])).unwrap();
            decoder.fall_back().unwrap();
            shown.extend(numbers(&mut decoder, &packets[61..]));
            assert_eq!(shown, (0..180).collect::<Vec<i64>>(), "{late:?} late");
        }
    }

    /// [`as_on_the_gpu`] with the software decoder to take over, as every decoder on the GPU has it.
    fn on_the_gpu(file: &str) -> (VideoDecoder, Vec<Packet>) {
        let (decoder, packets) = as_on_the_gpu(file);
        (with_fallback(decoder, file), packets)
    }

    /// The pictures that come out of `packets`, each with its number and its brightness (luma). Only
    /// what shows of each row: HEVC leaves anything in the bytes after it.
    fn pictures(decoder: &mut VideoDecoder, packets: &[Packet]) -> Vec<(i64, Vec<u8>)> {
        let frames = frames_from(decoder, packets.iter().map(Some).chain([None]));
        let picture = |frame: &Frame| {
            // SAFETY: FFmpeg's description of the frame's format, which is static.
            let bytes = unsafe { (*sys::av_pix_fmt_desc_get(frame.format())).comp[0].step };
            let shows = (frame.width() * bytes) as usize;
            let (luma, stride) = frame.plane(0).unwrap();
            let rows: Vec<&[u8]> = luma.chunks(stride).map(|row| &row[..shows]).collect();
            (number(frame), rows.concat())
        };
        frames.iter().map(picture).collect()
    }

    /// [`pictures`] of the software decoder.
    fn in_software(file: &str, packets: &[Packet]) -> Vec<(i64, Vec<u8>)> {
        let (mut decoder, _) = as_on_the_gpu(file);
        decoder.as_on_gpu = false;
        pictures(&mut decoder, packets)
    }

    /// Whether `decoder` still decodes as on the GPU.
    fn stays(decoder: &VideoDecoder) -> bool {
        decoder.as_on_gpu && decoder.fallback.is_some()
    }

    const REFRESH: &str = "frame-numbers-refresh.mp4";
    const NUMBERS: &str = "../golden/frame-numbers.mp4";
    /// 30 pictures of HEVC, 30 a second. Packets 0 and 12 are key packets, and three pictures show
    /// before that of packet 12 but come after it.
    const HEVC_8: &str = "small-hevc.mp4";
    /// As many at 10 bits. Only packet 0 is a key packet.
    const HEVC_10: &str = "small-hevc10.mp4";
    const VP9_NUMBERS: &str = "frame-numbers-vp9.mp4";

    /// #415: H.264 whose first key packet is a picture that needs earlier ones, as most are with
    /// intra refresh, is decoded in software, also in a file cut out a few packets before it. Its
    /// pictures are those of the software decoder.
    #[test]
    fn h264_that_starts_at_a_picture_that_needs_earlier_ones_is_decoded_in_software() {
        for from in [62, 94, 124, 158, 33, 100, 157] {
            let (mut decoder, packets) = on_the_gpu(REFRESH);
            let got = pictures(&mut decoder, &packets[from..]);
            assert!(!stays(&decoder), "from packet {from}");
            assert!(
                got == in_software(REFRESH, &packets[from..]),
                "from packet {from}"
            );
            assert!(
                got.len() >= 10,
                "from packet {from}: {} pictures",
                got.len()
            );
        }
    }

    /// Any other start stays on the GPU. That is an I picture, also one that is no IDR picture, as
    /// packet 2 here and those of an open group of pictures are, and also in a file cut out a few
    /// packets before it. What comes after it has what it needs, so it is not looked at again.
    #[test]
    fn h264_that_starts_at_an_i_picture_stays_on_the_gpu() {
        for (file, starts) in [
            (REFRESH, &[0, 2, 4, 8, 16, 32, 63, 64, 125, 128][..]),
            (NUMBERS, &[0, 1, 30, 60, 61, 120]),
            ("field-pictures.mp4", &[0, 26]),
            // Only H.264 is looked at.
            (HEVC_10, &[0]),
        ] {
            for &from in starts {
                let (mut decoder, packets) = on_the_gpu(file);
                let got = pictures(&mut decoder, &packets[from..]);
                assert!(stays(&decoder), "{file} from packet {from}");
                assert!(
                    got == in_software(file, &packets[from..]),
                    "{file} from packet {from}"
                );
                // B-frames wait for their turn: none of them is taken for a lost one.
                assert_eq!(decoder.refused, 0, "{file} from packet {from}");
            }
        }
        // Nor is one whose first I pictures nobody marked as key packets.
        let (mut decoder, mut packets) = on_the_gpu(REFRESH);
        for packet in &mut packets[..62] {
            // SAFETY: the packet just read.
            unsafe { (*packet.ptr).flags &= !(sys::AV_PKT_FLAG_KEY as i32) };
        }
        assert_eq!(numbers(&mut decoder, &packets).len(), 180);
        assert!(stays(&decoder));
    }

    /// Each flush is a new start: a decoder that stayed on the GPU decides again.
    #[test]
    fn h264_is_looked_at_again_after_a_flush() {
        let (mut decoder, packets) = on_the_gpu(REFRESH);
        for from in [0, 64, 2] {
            numbers_of(&mut decoder, &packets[from..from + 40]);
            decoder.flush();
            assert!(stays(&decoder), "from packet {from}");
        }
        let got = pictures(&mut decoder, &packets[124..]);
        assert!(!stays(&decoder));
        assert!(got == in_software(REFRESH, &packets[124..]));
        // Then it is in software for good.
        decoder.flush();
        assert_eq!(
            numbers(&mut decoder, &packets),
            (0..180).collect::<Vec<i64>>()
        );
        assert!(!stays(&decoder));
    }

    /// The decoder of [`on_the_gpu`] when `gpu`, else one in software, and the file's packets.
    fn gpu_or_software(file: &str, gpu: bool) -> (VideoDecoder, Vec<Packet>) {
        if gpu {
            return on_the_gpu(file);
        }
        let (mut decoder, packets) = as_on_the_gpu(file);
        decoder.as_on_gpu = false;
        (decoder, packets)
    }

    /// #426: a decoder gets nothing before the first H.264 picture it can start with, on the GPU
    /// as in software, and none of what is left out counts as refused. A flush is a new start.
    #[test]
    fn h264_is_given_nothing_before_a_picture_it_can_start_with() {
        for (file, from, start) in [(NUMBERS, 30, 60), (NUMBERS, 59, 60), (REFRESH, 9, 16)] {
            for gpu in [true, false] {
                let (mut decoder, packets) = gpu_or_software(file, gpu);
                let expected = in_software(file, &packets[start..]);
                for flushed in [false, true] {
                    let what = format!("{file} from {from}, GPU {gpu}, flushed {flushed}");
                    for packet in &packets[from..start] {
                        let came = numbers_of(&mut decoder, std::slice::from_ref(packet));
                        assert!(came.is_empty(), "{what}: {came:?}");
                        assert_eq!(decoder.owed, 0, "{what}: FFmpeg was given a packet");
                    }
                    assert!(
                        pictures(&mut decoder, &packets[start..]) == expected,
                        "{what}"
                    );
                    assert_eq!(decoder.refused, 0, "{what}");
                    let on = (decoder.as_on_gpu, decoder.fallback.is_some());
                    assert_eq!(on, (gpu, gpu), "{what}");
                    decoder.flush();
                }
            }
        }
    }

    /// #426: a packet without a slice is no start, as one of zeros, where a part of a file was
    /// never written.
    #[test]
    fn a_packet_without_a_slice_starts_nothing() {
        let (mut decoder, mut packets) = on_the_gpu(NUMBERS);
        bytes(&mut packets[30]).fill(0);
        numbers_of(&mut decoder, &packets[30..31]);
        let owed = decoder.owed;
        for n in 31..60 {
            numbers_of(&mut decoder, &packets[n..=n]);
            assert_eq!(decoder.owed, owed, "packet {n} was given to FFmpeg");
        }
        let expected = in_software(NUMBERS, &packets[60..]);
        assert!(pictures(&mut decoder, &packets[60..]) == expected);
    }

    /// #426: the pictures after those left out keep their places, also where only packets that
    /// are left out have times, as in a broadcast whose packets mostly have none.
    #[test]
    fn pictures_after_those_left_out_keep_their_places() {
        // The last packet with times, and how much too early the first one is decoded.
        for (timed, early) in [(9, 0), (13, HOURS)] {
            for gpu in [true, false] {
                let (mut decoder, mut packets) = gpu_or_software(REFRESH, gpu);
                for packet in &mut packets[timed + 1..] {
                    // SAFETY: the packet just read.
                    unsafe {
                        (*packet.ptr).pts = sys::AV_NOPTS_VALUE;
                        (*packet.ptr).dts = sys::AV_NOPTS_VALUE;
                    }
                }
                // SAFETY: the packet just read.
                unsafe { (*packets[9].ptr).dts -= early };
                assert_eq!(
                    numbers(&mut decoder, &packets[9..]),
                    (16..180).collect::<Vec<i64>>(),
                    "times up to packet {timed}, GPU {gpu}"
                );
            }
        }
    }

    /// #426: an I picture that isn't marked as a key packet starts the stream too, and what is
    /// sent from it on is kept for the software decoder, as from a key packet.
    #[test]
    fn packets_are_kept_from_an_i_picture_that_is_no_key_packet() {
        let (mut decoder, mut packets) = on_the_gpu(NUMBERS);
        // SAFETY: the packet just read.
        unsafe { (*packets[60].ptr).flags &= !(sys::AV_PKT_FLAG_KEY as i32) };
        let (came, answer) = refused_at_the_last(&mut decoder, &packets[30..=62]);
        assert!(came.is_empty(), "{came:?}");
        answer.unwrap();
        assert!(!stays(&decoder));
        let got = numbers(&mut decoder, &packets[63..]);
        assert_eq!(got, (60..180).collect::<Vec<i64>>());
    }

    /// The error of a GPU that refuses a packet, as VA-API gives it.
    fn refusal() -> i32 {
        sys::averror(5)
    }

    /// Sends `packets` and takes out what comes, but for what comes after the last one, which the
    /// GPU then refuses. The numbers of the pictures that came, and what the decoder says to it.
    fn refused_at_the_last(
        decoder: &mut VideoDecoder,
        packets: &[Packet],
    ) -> (Vec<i64>, Result<(), MediaError>) {
        let (last, before) = packets.split_last().unwrap();
        let came = numbers_of(decoder, before);
        decoder.send(Some(last)).unwrap();
        (came, decoder.failed(refusal()))
    }

    /// #415: a GPU can refuse a packet that is no key packet, and whose picture needs one it could
    /// not decode. The software decoder decodes all from the last start whose picture is out, so none
    /// is missing (#431).
    #[test]
    fn a_refusal_of_h264_has_the_software_decoder_take_over() {
        for from in [0, 60] {
            for last in 0..16 {
                let (mut decoder, packets) = on_the_gpu(NUMBERS);
                if from > 0 {
                    numbers_of(&mut decoder, &packets[..30]);
                    decoder.flush();
                }
                let sent = &packets[from..=from + last];
                let (mut got, answer) = refused_at_the_last(&mut decoder, sent);
                answer.unwrap();
                assert!(!stays(&decoder), "from {from}, refused after {last}");
                got.extend(numbers(&mut decoder, &packets[from + last + 1..]));
                let expected: Vec<i64> = (from as i64..180).collect();
                assert_eq!(got, expected, "from {from}, refused after {last}");
            }
        }
    }

    /// Of VP9 nothing is kept once a picture is out. A refusal then is a failure of the GPU: what was
    /// made so far must not pass for the whole (#325).
    #[test]
    fn a_refusal_of_vp9_after_the_first_picture_is_the_error() {
        let (mut decoder, packets) = on_the_gpu(VP9_NUMBERS);
        let (came, answer) = refused_at_the_last(&mut decoder, &packets[..20]);
        assert!(!came.is_empty());
        assert!(answer.is_err());
        assert!(decoder.fallback.as_ref().unwrap().sent.is_empty());
    }

    /// A picture can still be on its way when the next key packet is sent, and is not lost when the
    /// GPU refuses that one.
    #[test]
    fn a_refused_second_key_packet_takes_no_picture_with_it() {
        let (mut decoder, mut packets) = on_the_gpu(NUMBERS);
        // SAFETY: the packet just read.
        unsafe { (*packets[2].ptr).flags |= sys::AV_PKT_FLAG_KEY as i32 };
        let (came, answer) = refused_at_the_last(&mut decoder, &packets[..3]);
        assert!(came.is_empty(), "{came:?}");
        answer.unwrap();
        let got = numbers(&mut decoder, &packets[3..]);
        assert_eq!(got, (0..180).collect::<Vec<i64>>());
    }

    /// `packets` of `file` on the GPU give the pictures of the software decoder, which has taken over.
    fn as_in_software(file: &str, packets: &[Packet], what: &str) {
        let (mut decoder, _) = on_the_gpu(file);
        let got = pictures(&mut decoder, packets);
        assert!(!stays(&decoder), "{what}");
        let expected = in_software(file, packets);
        let numbers = |of: &[(i64, Vec<u8>)]| of.iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(numbers(&got), numbers(&expected), "{what}");
        assert!(got == expected, "{what}: other pictures");
    }

    /// #431: from a damaged packet of H.264 on the software decoder has all that it needs, so the
    /// pictures are its own, and the GPU gets none that refers to the lost one. In
    /// `frame-numbers-refresh.mp4` starts follow each other faster than pictures come out.
    #[test]
    fn a_damaged_h264_packet_has_the_software_decoder_take_over() {
        for (file, damaged) in [
            (
                NUMBERS,
                vec![0, 1, 2, 30, 58, 59, 60, 61, 62, 63, 90, 119, 120, 179],
            ),
            (
                REFRESH,
                (0..12)
                    .chain([16, 33, 62, 63, 64, 65, 66, 100, 128])
                    .collect(),
            ),
            ("field-pictures.mp4", (0..28).collect()),
        ] {
            for n in damaged {
                let (_, mut packets) = as_on_the_gpu(file);
                bytes(&mut packets[n]).fill(0xff);
                as_in_software(file, &packets, &format!("{file}, packet {n} damaged"));
            }
        }
    }

    /// #355, #431: pictures with a wrong time before the damage keep their places when the software
    /// decoder decodes them again, and none is shown twice or missing. Such a time can be that of the
    /// start the packets are kept from, or of a picture just before a start, which says nothing of
    /// whether the start's own is out.
    #[test]
    fn late_pictures_keep_their_places_after_damage() {
        for (file, late, damaged) in [
            (NUMBERS, 60..61, 63),
            (NUMBERS, 60..61, 90),
            (NUMBERS, 60..90, 119),
            (NUMBERS, 57..64, 121),
            (NUMBERS, 58..59, 61),
            (REFRESH, 2..3, 3),
            (REFRESH, 62..66, 90),
        ] {
            let (_, mut packets) = as_on_the_gpu(file);
            for packet in &mut packets[late.clone()] {
                // SAFETY: the packet just read.
                unsafe { (*packet.ptr).pts += HOURS };
            }
            bytes(&mut packets[damaged]).fill(0xff);
            as_in_software(
                file,
                &packets,
                &format!("{file}, {late:?} late, {damaged} damaged"),
            );
        }
    }

    /// #376, #431: so they do where the pictures after the start are late by less than it is. By how
    /// much they were late says nothing of the start, which is decoded again after them.
    #[test]
    fn a_start_later_than_what_follows_it_keeps_its_place_after_damage() {
        let (_, mut packets) = as_on_the_gpu(NUMBERS);
        // SAFETY: the packets just read.
        unsafe {
            (*packets[60].ptr).pts += HOURS + 15_360;
            for packet in &packets[70..75] {
                (*packet.ptr).pts += HOURS;
            }
        }
        bytes(&mut packets[90]).fill(0xff);
        as_in_software(NUMBERS, &packets, "a start a second later than the others");
    }

    /// #426, #431: so does an I picture that starts the stream and isn't marked as a key packet.
    #[test]
    fn a_late_first_picture_that_is_no_key_packet_keeps_its_place_after_damage() {
        let (_, mut packets) = as_on_the_gpu(NUMBERS);
        // SAFETY: the packet just read.
        unsafe {
            (*packets[60].ptr).flags &= !(sys::AV_PKT_FLAG_KEY as i32);
            (*packets[60].ptr).pts += HOURS;
        }
        bytes(&mut packets[90]).fill(0xff);
        as_in_software(NUMBERS, &packets[60..], "a late first picture");
    }

    /// #431: a packet that the demuxer marks, as after a lost packet of a transport stream, isn't
    /// given to the GPU. FFmpeg says nothing of it there. The software decoder gets it. Marked here is
    /// a whole one, as where two recordings were joined: what is made of half of one can differ from
    /// run to run.
    #[test]
    fn a_packet_marked_as_damaged_is_not_given_to_the_gpu() {
        for n in [0, 1, 61, 90] {
            let (_, mut packets) = as_on_the_gpu(NUMBERS);
            // SAFETY: the packet just read.
            unsafe { (*packets[n].ptr).flags |= sys::AV_PKT_FLAG_CORRUPT as i32 };
            as_in_software(NUMBERS, &packets, &format!("packet {n} marked"));
        }
        // One of VP9 is.
        let (mut decoder, mut packets) = on_the_gpu(VP9_NUMBERS);
        // SAFETY: the packet just read.
        unsafe { (*packets[3].ptr).flags |= sys::AV_PKT_FLAG_CORRUPT as i32 };
        numbers(&mut decoder, &packets);
        assert!(stays(&decoder));
        assert_eq!(decoder.refused, 0);
    }

    /// #441: so it is with HEVC, whichever packet is marked.
    #[test]
    fn a_marked_hevc_packet_has_the_software_decoder_take_over() {
        for file in [HEVC_8, HEVC_10] {
            for n in 0..30 {
                let (_, mut packets) = as_on_the_gpu(file);
                // SAFETY: the packet just read.
                unsafe { (*packets[n].ptr).flags |= sys::AV_PKT_FLAG_CORRUPT as i32 };
                as_in_software(file, &packets, &format!("{file}, packet {n} marked"));
            }
        }
    }

    /// #441: and with one that FFmpeg refuses. It leaves out what refers to the lost picture, in
    /// software as on the GPU. Without the only key packet no picture ever comes.
    #[test]
    fn a_refused_hevc_packet_has_the_software_decoder_take_over() {
        for (file, from) in [(HEVC_8, 0), (HEVC_10, 1)] {
            for n in from..30 {
                let (_, mut packets) = as_on_the_gpu(file);
                bytes(&mut packets[n]).fill(0xff);
                as_in_software(file, &packets, &format!("{file}, packet {n} damaged"));
            }
        }
    }

    /// #441: a transport stream that lost a packet. The mark is on the picture before the damaged one,
    /// so the GPU gets neither. Nothing is marked where no picture comes before it, or nothing after
    /// the lost packet shows that it is missing. The file is the picture of `small-hevc.mp4`:
    /// `ffmpeg -i small-hevc.mp4 -map 0:v:0 -c copy -f mpegts small-hevc.ts`.
    #[test]
    fn hevc_damaged_by_a_lost_packet_is_not_given_to_the_gpu() {
        const FILE: &str = "small-hevc.ts";
        let contents = |packets: &mut [Packet]| -> Vec<Vec<u8>> {
            packets.iter_mut().map(|p| bytes(p).to_vec()).collect()
        };
        let (_, mut packets) = as_on_the_gpu(FILE);
        let whole = contents(&mut packets);
        let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
        let stream = std::fs::read(media.join(FILE)).unwrap();
        let name = format!("clipra-lost-packet-{}.ts", std::process::id());
        let path = std::env::temp_dir().join(name);
        let file = path.to_str().unwrap();
        let mut marks = 0;
        for (n, lost) in stream.chunks(188).enumerate() {
            // The picture's, by their number (PID). The others are the stream's tables.
            if u16::from_be_bytes([lost[1], lost[2]]) & 0x1fff != 0x100 {
                continue;
            }
            let rest = [&stream[..n * 188], &stream[(n + 1) * 188..]].concat();
            std::fs::write(&path, rest).unwrap();
            let (mut decoder, mut packets) = on_the_gpu(file);
            let left = contents(&mut packets);
            let damaged = (whole.iter().zip(&left).position(|(a, b)| a != b)).expect("damage");
            let marked = packets.iter().position(Packet::is_corrupt);
            match marked {
                Some(marked) => assert_eq!(marked + 1, damaged, "without packet {n}"),
                None => assert!([0, 29].contains(&damaged), "without packet {n}: {damaged}"),
            }
            marks += usize::from(marked.is_some());
            let mut got = Vec::new();
            for (at, packet) in packets.iter().enumerate() {
                got.extend(numbers_of(&mut decoder, std::slice::from_ref(packet)));
                let given = stays(&decoder);
                assert_eq!(given, marked.is_none_or(|marked| at < marked), "{n}, {at}");
            }
            got.extend(numbers(&mut decoder, &[]));
            // What FFmpeg makes of a half picture can differ from run to run, but not which come.
            let expected = in_software(file, &packets);
            let expected: Vec<i64> = expected.iter().map(|picture| picture.0).collect();
            assert_eq!(got, expected, "without packet {n}");
        }
        std::fs::remove_file(&path).unwrap();
        assert!(marks > 100, "{marks} marked");
    }

    /// #441: HEVC is kept from the last key packet whose picture is out, and an undamaged file stays on
    /// the GPU.
    #[test]
    fn hevc_is_kept_from_the_last_key_packet_whose_picture_is_out() {
        let (mut decoder, packets) = on_the_gpu(HEVC_8);
        let mut last = -1;
        for n in 0..packets.len() {
            let came = numbers_of(&mut decoder, &packets[n..=n]);
            last = came.into_iter().fold(last, i64::max);
            // The picture of packet 12 is the sixteenth, half a second in.
            let from = if last < 30 { 0 } else { 12 };
            let kept = decoder.fallback.as_ref().unwrap().sent.len();
            assert_eq!(kept, n + 1 - from, "after packet {n}");
        }
        assert!(last >= 30, "up to picture {last}");
        assert_eq!(decoder.fallback.as_ref().unwrap().sent.len(), 18);
        numbers(&mut decoder, &[]);
        assert!(stays(&decoder));
        assert_eq!(decoder.refused, 0);
    }

    /// #441: a GPU that fails in the middle of HEVC doesn't end it, and no picture is missing.
    #[test]
    fn a_refusal_of_hevc_has_the_software_decoder_take_over() {
        for file in [HEVC_8, HEVC_10] {
            for last in 0..30 {
                let (mut decoder, packets) = on_the_gpu(file);
                let (mut got, answer) = refused_at_the_last(&mut decoder, &packets[..=last]);
                answer.unwrap();
                assert!(!stays(&decoder), "{file}, refused at {last}");
                got.extend(numbers(&mut decoder, &packets[last + 1..]));
                let expected: Vec<i64> = (0..30).map(|n| 2 * n).collect();
                assert_eq!(got, expected, "{file}, refused at {last}");
            }
        }
    }

    /// [`on_the_gpu`] of [`NUMBERS`], which keeps no more bytes than `packets` of the file have.
    fn that_keeps(packets: std::ops::Range<usize>) -> (VideoDecoder, Vec<Packet>) {
        let (mut decoder, all) = on_the_gpu(NUMBERS);
        let most = all[packets].iter().map(Packet::size).sum();
        decoder.fallback.as_mut().unwrap().at_most = most;
        (decoder, all)
    }

    /// #431: a stream can go on without another start to its end, and only so much of it is kept. When
    /// more came, the last picture before the damage stands until the next start.
    #[test]
    fn damage_where_too_much_came_to_keep_it_leaves_a_gap() {
        let (mut decoder, mut packets) = that_keeps(60..95);
        bytes(&mut packets[100]).fill(0xff);
        let mut got = Vec::new();
        for packet in &packets[..100] {
            got.extend(numbers_of(&mut decoder, std::slice::from_ref(packet)));
            let kept = decoder.fallback.as_ref().unwrap();
            assert!(kept.bytes <= kept.at_most);
        }
        assert!(stays(&decoder));
        assert!(decoder.fallback.as_ref().unwrap().sent.is_empty());
        let before = got.len() as i64;
        assert!((95..=100).contains(&before), "{before} pictures");
        got.extend(numbers_of(&mut decoder, &packets[100..101]));
        assert!(!stays(&decoder));
        let sent = decoder.owed;
        got.extend(numbers_of(&mut decoder, &packets[101..120]));
        assert_eq!(decoder.owed, sent, "nothing goes in before the next start");
        got.extend(numbers(&mut decoder, &packets[120..]));
        assert_eq!(got, (0..before).chain(120..180).collect::<Vec<i64>>());
    }

    /// #441: so it does with HEVC. What comes after the damage is not looked at there: FFmpeg itself
    /// leaves out the pictures that need some it never had.
    #[test]
    fn hevc_damage_where_too_much_came_to_keep_it_leaves_a_gap() {
        let (mut decoder, mut packets) = on_the_gpu(HEVC_8);
        let most = packets[..3].iter().map(Packet::size).sum();
        decoder.fallback.as_mut().unwrap().at_most = most;
        // SAFETY: the packet just read.
        unsafe { (*packets[8].ptr).flags |= sys::AV_PKT_FLAG_CORRUPT as i32 };
        let mut got = numbers_of(&mut decoder, &packets[..8]);
        assert!(stays(&decoder));
        assert!(decoder.fallback.as_ref().unwrap().sent.is_empty());
        let before = got.len() as i64;
        assert!((1..=8).contains(&before), "{before} pictures");
        got.extend(numbers(&mut decoder, &packets[8..]));
        assert!(!stays(&decoder));
        // The next start is packet 12, whose picture is the sixteenth.
        let expected: Vec<i64> = (0..before).chain(15..30).map(|n| 2 * n).collect();
        assert_eq!(got, expected);
    }

    /// A start with a wrong time after such a gap follows the last picture that is out, not the place
    /// of the packets let go, where it would be taken for one that is out already.
    #[test]
    fn a_late_start_after_a_gap_follows_the_last_picture() {
        let (mut decoder, mut packets) = that_keeps(60..95);
        // SAFETY: the packet just read.
        unsafe { (*packets[120].ptr).pts += HOURS };
        bytes(&mut packets[119]).fill(0xff);
        let mut got = numbers_of(&mut decoder, &packets[..119]);
        let before = got.len() as i64;
        got.extend(numbers(&mut decoder, &packets[119..]));
        assert_eq!(got, (0..=before).chain(121..180).collect::<Vec<i64>>());
    }

    /// Where nothing is kept a failure of the GPU is the error (#325), and what FFmpeg decodes in
    /// software itself, as the GPU doesn't take the profile, goes on over damage and marks.
    #[test]
    fn where_too_much_came_to_keep_it_only_damage_on_the_gpu_has_software_take_over() {
        let (mut decoder, packets) = that_keeps(60..95);
        let (_, answer) = refused_at_the_last(&mut decoder, &packets[..100]);
        assert!(answer.is_err());

        let (mut decoder, mut packets) = that_keeps(60..95);
        decoder.as_on_gpu = false;
        // SAFETY: the packet just read.
        unsafe { (*packets[100].ptr).flags |= sys::AV_PKT_FLAG_CORRUPT as i32 };
        bytes(&mut packets[110]).fill(0xff);
        let got = pictures(&mut decoder, &packets);
        assert!(decoder.fallback.is_some());
        assert!(got == in_software(NUMBERS, &packets));
    }

    /// Too much came once, and from the next start on all is kept again. With two starts kept the
    /// older one goes first.
    #[test]
    fn packets_are_kept_again_from_the_next_start() {
        for (most, damaged) in [(60..95, 130), (0..61, 100)] {
            let (mut decoder, mut packets) = that_keeps(most.clone());
            bytes(&mut packets[damaged]).fill(0xff);
            let got = pictures(&mut decoder, &packets);
            assert!(!stays(&decoder), "{most:?}");
            assert!(got == in_software(NUMBERS, &packets), "{most:?}");
        }
        let (_, packets) = that_keeps(0..0);
        let size = |of: &[Packet]| of.iter().map(Packet::size).sum::<usize>();
        assert!(size(&packets[..60]) > size(&packets[60..95]), "too small");
        assert!(size(&packets[60..=100]) < size(&packets[..61]), "too big");
    }

    /// A flush lets go of all that was kept, and of what was counted and noted of it.
    #[test]
    fn a_flush_lets_go_of_what_was_kept() {
        let (mut decoder, packets) = on_the_gpu(NUMBERS);
        numbers_of(&mut decoder, &packets[..100]);
        let kept = decoder.fallback.as_ref().unwrap();
        assert!(kept.bytes > 0 && !kept.starts.is_empty() && kept.place.is_some());
        decoder.flush();
        let kept = decoder.fallback.as_ref().unwrap();
        assert!(kept.sent.is_empty() && kept.starts.is_empty() && kept.place.is_none());
        assert_eq!(kept.bytes, 0);
    }

    /// The end of the stream isn't lost where the packets before it were too many to keep: a caller
    /// that sent it would ask for ever.
    #[test]
    fn the_end_comes_also_where_too_much_came_to_keep_it() {
        // FFmpeg has the end, or it still waits for its turn.
        for waits in [false, true] {
            let (mut decoder, packets) = that_keeps(60..95);
            numbers_of(&mut decoder, &packets[..100]);
            if waits {
                decoder
                    .replay
                    .push_back(Some(packets[100].share().unwrap()));
            }
            decoder.send(None).unwrap();
            assert_eq!(decoder.ended, !waits);
            decoder.failed(sys::AVERROR_INVALIDDATA).unwrap();
            assert!(!stays(&decoder));
            let end = decoder.receive().map(|frame| frame.is_some());
            assert!(matches!(end, Err(MediaError::Eof)), "{waits}: {end:?}");
        }
    }

    /// #431: a key packet that says nothing of a picture is damaged, and no start: what refers to it is
    /// left out, on the GPU as in software.
    #[test]
    fn a_key_packet_without_a_slice_starts_nothing() {
        for byte in [0, 0xff] {
            for gpu in [true, false] {
                let (mut decoder, mut packets) = gpu_or_software(NUMBERS, gpu);
                bytes(&mut packets[60]).fill(byte);
                assert!(numbers_of(&mut decoder, &packets[60..120]).is_empty());
                // FFmpeg can take the zeros, but nothing after them.
                assert!(
                    decoder.owed <= 1,
                    "{byte:#x}, GPU {gpu}: {} sent",
                    decoder.owed
                );
                let got = pictures(&mut decoder, &packets[120..]);
                let expected = in_software(NUMBERS, &packets[120..]);
                assert!(
                    got == expected,
                    "{byte:#x}, GPU {gpu}: {} pictures",
                    got.len()
                );
            }
        }
    }

    /// FFmpeg reads more than we do, as start codes in a stream that says it has lengths. What we can't
    /// read is decoded all the same.
    #[test]
    fn h264_that_only_ffmpeg_can_read_is_decoded() {
        for gpu in [true, false] {
            let (mut decoder, mut packets) = gpu_or_software(NUMBERS, gpu);
            for packet in &mut packets {
                let mut rest = bytes(packet);
                while let Some((length, after)) = rest.split_first_chunk_mut::<4>() {
                    let size = u32::from_be_bytes(*length) as usize;
                    *length = [0, 0, 0, 1];
                    rest = &mut after[size..];
                }
                assert_eq!(decoder.needs_earlier(packet), None);
            }
            assert_eq!(
                numbers(&mut decoder, &packets),
                (0..180).collect::<Vec<i64>>(),
                "GPU {gpu}"
            );
            assert_eq!(stays(&decoder), gpu);
        }
    }

    /// #426: a transport stream parts the units by start codes, where an MP4 has their lengths.
    #[test]
    fn a_transport_stream_is_given_nothing_before_a_picture_it_can_start_with() {
        let file = "frame-numbers.mts";
        for gpu in [true, false] {
            let (mut decoder, mut packets) = gpu_or_software(file, gpu);
            packets.retain(|packet| packet.stream_index() == 0);
            for packet in &packets[23..60] {
                numbers_of(&mut decoder, std::slice::from_ref(packet));
                assert_eq!(decoder.owed, 0, "GPU {gpu}");
            }
            assert!(
                pictures(&mut decoder, &packets[60..]) == in_software(file, &packets[60..]),
                "GPU {gpu}"
            );
        }
    }

    /// Before the start there is nothing to show, up to a file's end where there is none: H.264
    /// whose pictures need earlier ones is not kept, and of another codec only the packet that the
    /// GPU may refuse now, not all of the file, whether it is kept all the way later (HEVC) or not.
    #[test]
    fn what_comes_before_the_start_is_not_kept() {
        for (file, before, kept) in [
            (REFRESH, 33..62, 0),
            (HEVC_10, 1..30, 1),
            (VP9_NUMBERS, 1..30, 1),
        ] {
            let (mut decoder, packets) = on_the_gpu(file);
            for n in before {
                numbers_of(&mut decoder, &packets[n..=n]);
                let fallback = decoder.fallback.as_ref().unwrap();
                assert_eq!(fallback.sent.len(), kept, "{file}, packet {n}");
            }
        }
        // The key packet that starts the stream is kept without what came before it.
        let (mut decoder, packets) = on_the_gpu(HEVC_10);
        numbers_of(&mut decoder, &packets[1..2]);
        numbers_of(&mut decoder, &packets[..1]);
        assert_eq!(decoder.fallback.as_ref().unwrap().sent.len(), 1);
    }

    /// #431: H.264 is kept from the last start whose picture is out, also where a start has a wrong
    /// time, hours after all others (#355).
    #[test]
    fn h264_is_kept_from_the_last_start_whose_picture_is_out() {
        for late in [0, HOURS] {
            let (mut decoder, mut packets) = on_the_gpu(NUMBERS);
            // SAFETY: the packet just read.
            unsafe { (*packets[60].ptr).pts += late };
            let mut last = -1;
            for (n, packet) in packets.iter().enumerate() {
                let came = numbers_of(&mut decoder, std::slice::from_ref(packet));
                last = came.into_iter().fold(last, i64::max);
                let from = usize::try_from(last).unwrap_or(0) / 60 * 60;
                let kept = decoder.fallback.as_ref().unwrap();
                assert_eq!(
                    kept.sent.len(),
                    n + 1 - from,
                    "{late} late, after packet {n}"
                );
                let bytes: usize = packets[from..=n].iter().map(Packet::size).sum();
                assert_eq!(kept.bytes, bytes, "{late} late, after packet {n}");
            }
            assert!(last > 170, "up to picture {last}");
        }
    }

    /// Damage of VP9 is passed over on the GPU, also before the first picture. FFmpeg's own decoding
    /// in software, after the GPU refused the profile, passes over everything, as before.
    #[test]
    fn neither_damage_nor_ffmpegs_own_fallback_has_the_software_decoder_take_over() {
        for (on_the_gpu_still, code) in [(true, sys::AVERROR_INVALIDDATA), (false, refusal())] {
            let (mut decoder, packets) = on_the_gpu(VP9_NUMBERS);
            decoder.as_on_gpu = on_the_gpu_still;
            decoder.send(Some(&packets[0])).unwrap();
            decoder.failed(code).unwrap();
            assert!(decoder.fallback.is_some(), "{code}");
            assert_eq!(decoder.refused, 1, "{code}");
        }
    }

    /// AV1 on the GPU puts each picture out at once. Refused before its first one dav1d takes over,
    /// and after it the refusal is the error, also at a key packet, whose packets are kept.
    #[test]
    fn av1_refused_by_the_gpu_goes_to_dav1d_only_before_the_first_picture() {
        let (mut decoder, packets) = on_the_gpu("frame-numbers-av1.mp4");
        let (_, answer) = refused_at_the_last(&mut decoder, &packets[..1]);
        answer.unwrap();
        assert!(!stays(&decoder));
        let got = numbers(&mut decoder, &packets[1..]);
        assert_eq!(got, (0..180).collect::<Vec<i64>>());

        for last in [1, 60, 61] {
            let (mut decoder, packets) = on_the_gpu("frame-numbers-av1.mp4");
            let (came, answer) = refused_at_the_last(&mut decoder, &packets[..=last]);
            assert_eq!(came.len(), last);
            assert!(answer.is_err(), "refused at packet {last}");
        }
    }

    /// When each picture of a file that names `end` units as its length (0: none) shows: its
    /// packets say `said` and last `long`, and the first shows at 0.
    fn places(end: i64, long: i64, said: &[i64]) -> Vec<i64> {
        let (mut decoder, _) = as_on_the_gpu("frame-numbers-av1.mp4");
        decoder.length = end;
        let frame = Frame {
            // SAFETY: an empty frame, freed with its `Frame`.
            ptr: unsafe { sys::av_frame_alloc() },
            time_base: decoder.time_base,
        };
        let place = |&said: &i64| {
            // SAFETY: the frame is ours alone.
            let raw = unsafe { &mut *frame.ptr };
            (raw.pts, raw.best_effort_timestamp, raw.duration) = (said, said, long);
            let at = decoder.shows_at(raw).expect("a time");
            decoder.next_pts = Some(at + long);
            at
        };
        said.iter().map(place).collect()
    }

    /// #355: which times are believed, and how far from each other late pictures show.
    #[test]
    fn a_time_after_the_end_is_not_believed() {
        // 60 a second in milliseconds, whose lengths are rounded: 16 or 17.
        let right: Vec<i64> = (0..60).map(|n| (n * 1000 + 30) / 60).collect();
        let late = |by: &dyn Fn(usize) -> i64| -> Vec<i64> {
            (right.iter().enumerate().map(|(n, at)| at + by(n))).collect()
        };
        for long in [16, 17] {
            for (what, said) in [
                ("none", late(&|_| 0)),
                ("a stretch", late(&|n| if n >= 5 { 5_000 } else { 0 })),
                (
                    "a stretch, then a later one",
                    late(&|n| [0, 5_000, 11_000][n / 5 % 3]),
                ),
                (
                    "a stretch, then a less late one",
                    late(&|n| [0, 11_000, 5_000][n / 5 % 3]),
                ),
            ] {
                let got = places(1000, long, &said);
                let off = got.iter().zip(&right).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(off <= Some(1), "{what}, {long} long: {got:?}");
            }
        }
        // A pause inside a late stretch stays.
        assert_eq!(
            places(1000, 40, &[0, 5_040, 5_300, 5_340]),
            [0, 40, 300, 340],
            "a pause"
        );
        // The length can be the last picture's start: one that is late follows on there...
        assert_eq!(places(1000, 500, &[0, 500, 5_000]), [0, 500, 1_000]);
        // ...and one that says the end itself is right, after a pause too.
        assert_eq!(places(1000, 40, &[0, 1_000]), [0, 1_000]);
        // Where the one before ends after the end, the file holds more than it says.
        assert_eq!(places(1000, 501, &[0, 501, 1_500]), [0, 501, 1_500]);
        // A file that names no end has every time taken, also where its pictures say no length,
        // so that the next one is due where the first shows (#448).
        for long in [0, 16] {
            assert_eq!(places(0, long, &[0, 68, 134]), [0, 68, 134], "{long} long");
        }
    }

    fn name(codec: *const sys::AVCodec) -> String {
        // SAFETY: one of FFmpeg's codecs, whose name is a static string.
        unsafe { crate::demux::cstr((*codec).name) }
    }

    /// #73: AV1 decodes on the GPU with FFmpeg's own `av1`, as its default decoder, libdav1d, has
    /// no hwaccel; the other codecs with their default decoder.
    #[test]
    fn decoders_on_the_gpu_are_ffmpegs_first_with_the_hwaccel() {
        use sys::AVCodecID as C;
        use sys::AVHWDeviceType as D;
        for kind in [D::AV_HWDEVICE_TYPE_VULKAN, D::AV_HWDEVICE_TYPE_VAAPI] {
            let av1 = hw_decoder(C::AV_CODEC_ID_AV1, kind);
            if av1.is_null() {
                eprintln!("{kind:?}: skipped, FFmpeg has no AV1 hwaccel on it");
                continue;
            }
            assert_eq!(name(av1), "av1", "{kind:?}");
            // SAFETY: FFmpeg's lookup of its default decoder.
            let default = unsafe { sys::avcodec_find_decoder(C::AV_CODEC_ID_AV1) };
            if name(default) == "libdav1d" {
                assert_ne!(av1, default, "dav1d decodes in software only");
            }
            for id in [C::AV_CODEC_ID_H264, C::AV_CODEC_ID_HEVC, C::AV_CODEC_ID_VP9] {
                let codec = hw_decoder(id, kind);
                // SAFETY: as above.
                let default = unsafe { sys::avcodec_find_decoder(id) };
                assert!(
                    codec.is_null() || codec == default,
                    "{kind:?}: {}",
                    name(codec)
                );
            }
        }
        // No device FFmpeg's decoders take.
        assert!(hw_decoder(C::AV_CODEC_ID_AV1, D::AV_HWDEVICE_TYPE_NONE).is_null());
    }

    /// When a packet shows from and until, in microseconds.
    type Span = (i64, i64);

    /// The packets of ten pictures in decoding order, each with its picture's number and its span
    /// in microseconds as [`VideoDecoder::packet_span_us`] reads it, and when each picture starts.
    /// A picture lasts `picture_us` and is stored in `packets(number)` packets, in a container
    /// that counts in units of `unit` microseconds (both are fractions). The packets' lengths are
    /// rounded down to whole units.
    fn ten_pictures(
        picture_us: (i64, i64),
        unit: (i64, i64),
        packets: impl Fn(i64) -> i64,
    ) -> (Vec<(i64, Span)>, Vec<i64>) {
        // `half` halves of a picture in units (a fraction), and units in microseconds.
        let halves = |half: i64| (half * picture_us.0 * unit.1, 2 * picture_us.1 * unit.0);
        let nearest = |(a, b): (i64, i64)| (2 * a + b) / (2 * b);
        let us = |units: i64| nearest((units * unit.0, unit.1));
        let start = |half: i64| nearest(halves(half));
        let mut sent = Vec::new();
        for number in [0, 3, 1, 2, 6, 4, 5, 9, 7, 8] {
            let count = packets(number);
            let (long, per) = halves(2 / count);
            for k in 0..count {
                let from = start(2 * number + k * (2 / count));
                sent.push((number, (us(from), us(from + long / per))));
            }
        }
        (sent, (0..=10).map(|n| us(start(2 * n))).collect())
    }

    /// #328: a picture stored as two fields, in packets of their own, is decoded whole or left out
    /// whole on the way to a jump's target, and left out only when it shows before the target. So
    /// is one stored whole, also in a file that has both.
    #[test]
    fn a_picture_before_the_target_is_left_out_whole_or_not_at_all() {
        type Packets = fn(i64) -> i64;
        let stored: [(&str, Packets); 3] = [
            ("fields", |_| 2),
            ("whole", |_| 1),
            ("mixed", |number| if number % 3 == 1 { 1 } else { 2 }),
        ];
        let rates = [("25", (40_000, 1)), ("29.97", (1_001_000, 30))];
        let units = [("90 kHz", (100, 9)), ("ms", (1000, 1))];
        for (name, packets) in stored {
            for (rate, picture_us) in rates {
                for (counted, unit) in units {
                    let (sent, starts) = ten_pictures(picture_us, unit, packets);
                    for target_us in (0..330_000).step_by(7) {
                        let mut before = BeforeTarget::default();
                        let mut left_out = [None; 10];
                        for &(number, span_us) in &sent {
                            let now = before.leaves_out(Some(span_us), Some(target_us));
                            let what = || {
                                format!("{name}, {rate} in {counted}: {number} for {target_us} us")
                            };
                            let of_picture = *left_out[number as usize].get_or_insert(now);
                            assert_eq!(now, of_picture, "half of {}", what());
                            if number == 9 {
                                continue;
                            }
                            let next_us = starts[number as usize + 1];
                            assert!(!now || next_us <= target_us, "{} is due", what());
                            let long_past = next_us + 5 * picture_us.0 / (2 * picture_us.1);
                            assert!(now || target_us < long_past, "{} is decoded", what());
                        }
                    }
                }
            }
        }
    }

    /// #328: the target can come, move or go between the two fields of a picture, as the loop
    /// that sends them takes new ones at any time. The second field still goes with the first.
    #[test]
    fn a_second_field_goes_with_its_first_whatever_the_target_is_by_then() {
        let (first, second) = (Some((40_000, 60_000)), Some((60_000, 80_000)));
        let far = Some(1_000_000);
        for (then, now, left_out) in [
            (None, far, false),
            (Some(70_000), far, false),
            (far, None, true),
            (far, Some(0), true),
        ] {
            let mut before = BeforeTarget::default();
            assert_eq!(before.leaves_out(first, then), left_out, "{then:?}");
            assert_eq!(
                before.leaves_out(second, now),
                left_out,
                "{then:?}, {now:?}"
            );
        }
    }

    /// #328: a packet without a time is decoded, and the one after it is no second field.
    #[test]
    fn a_packet_without_a_time_is_decoded_and_pairs_with_nothing() {
        let mut before = BeforeTarget::default();
        assert!(!before.leaves_out(Some((40_000, 60_000)), Some(70_000)));
        assert!(!before.leaves_out(None, Some(1_000_000)));
        assert!(before.leaves_out(Some((60_000, 80_000)), Some(1_000_000)));
    }

    /// #328: after a flush the first packet is no second field of a picture sent before it.
    #[test]
    fn a_flush_forgets_the_packet_before() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/frame-numbers.mp4");
        let mut demuxer = Demuxer::open(&path).unwrap();
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
        // The packet that ends where the key frame at 1 s starts.
        let last = loop {
            let packet = demuxer.read().unwrap().expect("a picture before 1 s");
            if decoder.packet_span_us(&packet).unwrap().1 == 1_000_000 {
                break packet;
            }
        };
        let left_out = |decoder: &VideoDecoder| {
            // SAFETY: the context is open.
            unsafe { (*decoder.ctx.0).skip_frame == sys::AVDiscard::AVDISCARD_NONREF }
        };
        decoder.skip_before(&last, Some(1_100_000));
        assert!(left_out(&decoder));
        demuxer.seek(stream, 1_000_000).unwrap();
        decoder.flush();
        let key = demuxer.read().unwrap().expect("the key frame");
        assert_eq!(decoder.packet_span_us(&key).unwrap().0, 1_000_000);
        decoder.skip_before(&key, Some(1_000_000));
        assert!(!left_out(&decoder), "the picture due");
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
