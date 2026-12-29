//! Audio decoding to the engine's format: 32-bit float, interleaved stereo, 48 kHz
//! (docs/architecture.md, section 7).

use std::ptr;

use crate::demux::{Demuxer, Packet};
use crate::error::{MediaError, check};
use crate::sys;

/// The engine's sample rate.
pub const SAMPLE_RATE: u32 = 48_000;
/// The engine's channel count (stereo, interleaved).
pub const CHANNELS: usize = 2;

/// Decoded audio: `samples` holds `frames() * CHANNELS` interleaved values starting at
/// `pts_us`, counted from the start of the file as a packet's times are.
#[derive(Clone, Debug, Default)]
pub struct AudioChunk {
    pub pts_us: i64,
    pub samples: Vec<f32>,
}

impl AudioChunk {
    pub fn frames(&self) -> usize {
        self.samples.len() / CHANNELS
    }

    pub fn duration_us(&self) -> i64 {
        self.frames() as i64 * 1_000_000 / SAMPLE_RATE as i64
    }
}

/// Decodes one audio stream and converts it to the engine's format.
pub struct AudioDecoder {
    ctx: *mut sys::AVCodecContext,
    swr: *mut sys::SwrContext,
    frame: *mut sys::AVFrame,
    time_base: sys::AVRational,
    /// How long the file says it is; 0 when it doesn't.
    length_us: i64,
    /// The sound given so far ends `given` frames after `from_us`; counted in frames, as lengths
    /// in microseconds are cut off. The next chunk goes there when its frame has no time or no
    /// new one (#334), or one that is not believed ([`Self::placed`]). `from_us` is `None` after
    /// a flush: not known.
    from_us: Option<i64>,
    given: i64,
    /// The last time a frame had, in `time_base`. `None` after a flush.
    last_pts: Option<i64>,
    /// A mono source: resampled as mono, then copied to both sides at full level, as on mobile
    /// (swresample's mono-to-stereo puts each side 3 dB down).
    mono: bool,
}

unsafe impl Send for AudioDecoder {}

impl AudioDecoder {
    pub fn new(demuxer: &Demuxer, stream: usize) -> Result<Self, MediaError> {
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
            let mut decoder = Self {
                ctx,
                swr: ptr::null_mut(),
                frame: sys::av_frame_alloc(),
                time_base: (*st).time_base,
                length_us: demuxer.duration_us(),
                // A file starts at 0.
                from_us: Some(0),
                given: 0,
                last_pts: None,
                mono: false,
            };
            check(
                "decoder parameters",
                sys::avcodec_parameters_to_context(ctx, par),
            )?;
            (*ctx).pkt_timebase = (*st).time_base;
            check(
                "open the decoder",
                sys::avcodec_open2(ctx, codec, ptr::null_mut()),
            )?;

            decoder.mono = (*ctx).ch_layout.nb_channels == 1;
            let out_channels = if decoder.mono { 1 } else { CHANNELS as i32 };
            let mut out_layout = sys::AVChannelLayout::default();
            sys::av_channel_layout_default(&mut out_layout, out_channels);
            let mut in_layout = sys::AVChannelLayout::default();
            if (*ctx).ch_layout.nb_channels > 0 {
                check(
                    "channel layout",
                    sys::av_channel_layout_copy(&mut in_layout, &(*ctx).ch_layout),
                )?;
            } else {
                sys::av_channel_layout_default(&mut in_layout, 2);
            }
            let r = sys::swr_alloc_set_opts2(
                &mut decoder.swr,
                &out_layout,
                sys::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                SAMPLE_RATE as i32,
                &in_layout,
                (*ctx).sample_fmt,
                (*ctx).sample_rate,
                0,
                ptr::null_mut(),
            );
            sys::av_channel_layout_uninit(&mut in_layout);
            sys::av_channel_layout_uninit(&mut out_layout);
            check("resampler", r)?;
            check("resampler", sys::swr_init(decoder.swr))?;
            Ok(decoder)
        }
    }

    /// Sends a packet, or `None` to drain at the end of the stream.
    pub fn send(&mut self, packet: Option<&Packet>) -> Result<(), MediaError> {
        let pkt = packet.map_or(ptr::null(), |p| p.ptr as *const _);
        let r = unsafe { sys::avcodec_send_packet(self.ctx, pkt) };
        if r == sys::AVERROR_EAGAIN || r == sys::AVERROR_EOF {
            return Ok(());
        }
        check("decode audio", r).map(|_| ())
    }

    /// The next converted chunk, `Ok(None)` when more packets are needed, `Err(Eof)` at the end.
    /// The last chunk can be what the resampler held back of the sound.
    pub fn receive(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        unsafe {
            let r = sys::avcodec_receive_frame(self.ctx, self.frame);
            if r == sys::AVERROR_EAGAIN {
                return Ok(None);
            }
            if r == sys::AVERROR_EOF {
                // No input asks swresample for what it still holds.
                let capacity = check("resample", sys::swr_get_out_samples(self.swr, 0))?.max(32);
                let samples = self.convert(ptr::null(), 0, capacity)?;
                if samples.is_empty() {
                    return Err(MediaError::Eof);
                }
                // It is where the sound before it ended: the delay is in that time already.
                let pts_us = self.next_us().unwrap_or(0);
                let chunk = AudioChunk { pts_us, samples };
                self.given += chunk.frames() as i64;
                return Ok(Some(chunk));
            }
            check("decode audio", r)?;
            let in_rate = (*self.frame).sample_rate.max(1) as i64;
            let in_samples = (*self.frame).nb_samples;
            let out_capacity = (sys::swr_get_delay(self.swr, in_rate) + in_samples as i64)
                * SAMPLE_RATE as i64
                / in_rate
                + 32;
            // What the resampler held back of the frames before comes out first (16 samples at
            // 44.1 kHz).
            let held_us = sys::swr_get_delay(self.swr, 1_000_000);
            let converted = self.convert(
                (*self.frame).extended_data as *const *const u8,
                in_samples,
                out_capacity as i32,
            );
            let pts = (*self.frame).best_effort_timestamp;
            sys::av_frame_unref(self.frame);
            let samples = converted?;
            // Some files give every packet the time 0, so a time that stands still says nothing.
            let next_us = self.next_us();
            let pts_us = if pts == sys::AV_NOPTS_VALUE || self.last_pts == Some(pts) {
                next_us.unwrap_or(0)
            } else {
                self.last_pts = Some(pts);
                let said_us = sys::av_rescale_q(pts, self.time_base, sys::AV_TIME_BASE_Q);
                self.placed(said_us - held_us)
            };
            let chunk = AudioChunk { pts_us, samples };
            // Where the chunk goes elsewhere, the count starts over from there.
            if next_us != Some(pts_us) {
                self.from_us = Some(pts_us);
                self.given = 0;
            }
            self.given += chunk.frames() as i64;
            Ok(Some(chunk))
        }
    }

    /// Resamples `frames` frames of `input` to the engine's format, at most `capacity` of them
    /// out. A null `input` of no frames gives what the resampler still holds.
    ///
    /// # Safety
    ///
    /// `input` is null, or holds `frames` frames of the sound that the resampler was set up for.
    unsafe fn convert(
        &mut self,
        input: *const *const u8,
        frames: i32,
        capacity: i32,
    ) -> Result<Vec<f32>, MediaError> {
        let mut samples = vec![0f32; capacity as usize * CHANNELS];
        let out = samples.as_mut_ptr() as *mut u8;
        // SAFETY: `out` has room for `capacity` frames, and `input` is as the caller says.
        let converted = unsafe { sys::swr_convert(self.swr, &out, capacity, input, frames) };
        let n = check("resample", converted)? as usize;
        if self.mono {
            // Mono came out packed at the front: spread it to both sides, last first.
            for i in (0..n).rev() {
                let v = samples[i];
                samples[i * 2] = v;
                samples[i * 2 + 1] = v;
            }
        }
        samples.truncate(n * CHANNELS);
        Ok(samples)
    }

    /// Where the sound given so far ends, when that is known.
    fn next_us(&self) -> Option<i64> {
        self.from_us
            .map(|from_us| from_us + self.given * 1_000_000 / SAMPLE_RATE as i64)
    }

    /// Where a chunk goes whose time is `said_us`. A time after the end that the file names is
    /// not believed, as in a damaged file it makes hours of silence: the chunk follows the one
    /// before it (#333). Where that one ends after the end too, the file holds more than it says
    /// (raw AAC, whose length FFmpeg estimates), and its times are taken.
    fn placed(&self, said_us: i64) -> i64 {
        let end_us = self.length_us;
        match self.next_us() {
            Some(next_us) if end_us > 0 && said_us > end_us && next_us <= end_us => next_us,
            _ => said_us,
        }
    }

    /// Forgets buffered audio, after a seek.
    pub fn flush(&mut self) {
        unsafe {
            sys::avcodec_flush_buffers(self.ctx);
            sys::swr_close(self.swr);
            sys::swr_init(self.swr);
        }
        self.from_us = None;
        self.last_pts = None;
    }
}

/// Brings sound in the engine's format to another sample rate, for a sound file (#326).
pub struct Resampler {
    swr: *mut sys::SwrContext,
}

unsafe impl Send for Resampler {}

impl Resampler {
    /// From the engine's rate to `rate`, stereo as it is.
    pub fn new(rate: u32) -> Result<Self, MediaError> {
        unsafe {
            let mut resampler = Self {
                swr: ptr::null_mut(),
            };
            let mut layout = sys::AVChannelLayout::default();
            sys::av_channel_layout_default(&mut layout, CHANNELS as i32);
            let r = sys::swr_alloc_set_opts2(
                &mut resampler.swr,
                &layout,
                sys::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                rate as i32,
                &layout,
                sys::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                SAMPLE_RATE as i32,
                0,
                ptr::null_mut(),
            );
            sys::av_channel_layout_uninit(&mut layout);
            check("resampler", r)?;
            check("resampler", sys::swr_init(resampler.swr))?;
            Ok(resampler)
        }
    }

    /// The next `samples` (interleaved stereo) at the new rate. The resampler keeps the last few
    /// back until more come, or until [`Self::finish`].
    pub fn convert(&mut self, samples: &[f32]) -> Result<Vec<f32>, MediaError> {
        if samples.is_empty() {
            // No input means the end to swresample.
            return Ok(Vec::new());
        }
        self.run(Some(samples))
    }

    /// The end of the sound: what the resampler still holds (16 samples at 44.1 kHz).
    pub fn finish(mut self) -> Result<Vec<f32>, MediaError> {
        let mut rest = Vec::new();
        loop {
            let more = self.run(None)?;
            if more.is_empty() {
                return Ok(rest);
            }
            rest.extend(more);
        }
    }

    fn run(&mut self, samples: Option<&[f32]>) -> Result<Vec<f32>, MediaError> {
        let frames = samples.map_or(0, |s| s.len() / CHANNELS) as i32;
        let input = samples.map(|s| s.as_ptr() as *const u8);
        // SAFETY: `out` has room for the frames asked for, and `input` holds `frames` frames.
        unsafe {
            let capacity = check("resample", sys::swr_get_out_samples(self.swr, frames))?.max(32);
            let mut out = vec![0f32; capacity as usize * CHANNELS];
            let to = out.as_mut_ptr() as *mut u8;
            let converted = sys::swr_convert(
                self.swr,
                &to,
                capacity,
                input.as_ref().map_or(ptr::null(), |i| i as *const _),
                frames,
            );
            out.truncate(check("resample", converted)? as usize * CHANNELS);
            Ok(out)
        }
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { sys::swr_free(&mut self.swr) }
    }
}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        unsafe {
            sys::swr_free(&mut self.swr);
            sys::av_frame_free(&mut self.frame);
            sys::avcodec_free_context(&mut self.ctx);
        }
    }
}
