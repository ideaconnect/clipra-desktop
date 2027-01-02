//! Proxies (ADR 0004, point 8): a smaller H.264 copy of a source the GPU cannot decode in real
//! time, 1080p on the short side with a key frame for every second's worth of pictures, sound
//! included (the preview reads a clip's sound from the same file as its picture). Each picture
//! shows exactly when it does in the source (#452), so the proxy can stand in for it at any time:
//! the preview plays it, and masks, camera motion and faces are found in it and looked up by the
//! source's times. Export always reads originals.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::YuvToRgb;
use clipra_media::{
    AudioDecoder, AudioEncoder, DecodeSupport, Demuxer, HwDevice, MediaError, Muxer, Packet,
    Picture, StreamInfo, StreamKind, VideoCodecKind, VideoDecoder, VideoEncoder,
    VideoEncoderConfig, choose_decoder, decode_op,
};

use crate::encode_frame::EncodeBridge;
use crate::partial_file::PartialFile;
use crate::sound_reader::{Damage, Gaps};
use crate::video_import::FrameImporter;

/// The Proxies setting (spec section 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProxyMode {
    /// Only for sources the GPU cannot decode in real time.
    #[default]
    Auto,
    Always,
    Off,
}

/// Proxies are 1080 pixels on the short side.
pub const PROXY_SHORT_SIDE: u32 = 1080;

/// The rate a proxy's encoder is told when the file doesn't say, and the most it is told.
const DEFAULT_FPS: i32 = 30;
const MAX_FPS: i32 = 240;

/// Whether a source with `video` needs a proxy under `mode` on a GPU that decodes what `support`
/// says (`HwDevice::decode_support`: Vulkan Video, and VA-API on the same GPU).
pub fn needs_proxy(mode: ProxyMode, video: &StreamInfo, support: &DecodeSupport) -> bool {
    match mode {
        ProxyMode::Off => false,
        ProxyMode::Always => short_side(video) > PROXY_SHORT_SIDE,
        ProxyMode::Auto => {
            // Decoded on the GPU as the decoder chooses (Vulkan Video, else VA-API): 4:2:0 at 8
            // or 10 bits of a codec either decodes. 4:2:2, 4:4:4 and the rest decode in software.
            let picture = Picture::of(&video.pixel_format);
            let hardware = choose_decoder(decode_op(&video.codec), picture, support).is_hardware();
            let above_4k = video.width.max(video.height) > 4096;
            !hardware || above_4k
        }
    }
}

fn short_side(video: &StreamInfo) -> u32 {
    video.width.min(video.height).max(0) as u32
}

/// The proxy size for a `width` x `height` picture: `short` on the short side (never larger than
/// the source), even, and the width a multiple of 4 (the encoder bridge's layout).
pub fn proxy_size(width: u32, height: u32, short: u32) -> (u32, u32) {
    let scale = (short as f64 / width.min(height).max(1) as f64).min(1.0);
    let w = ((width as f64 * scale / 4.0).round() as u32 * 4).max(4);
    let h = ((height as f64 * scale / 2.0).round() as u32 * 2).max(2);
    (w, h)
}

/// The steady rate that the encoder of a proxy is told, for a file that names `frame_rate`. The
/// encoder shares out its bits by it and makes each `encoder_fps`-th picture a key frame; when a
/// picture shows, it doesn't say. A rate above [`MAX_FPS`] is none, but how fine the file's times
/// are: Matroska and WebM count in milliseconds, and some files name 1000 for that (#452).
fn encoder_fps((num, den): (i32, i32)) -> i32 {
    let fps = (f64::from(num) / f64::from(den.max(1))).round() as i32;
    if num <= 0 || fps > MAX_FPS {
        return DEFAULT_FPS;
    }
    fps.max(1)
}

/// Makes the proxy of `source` at `out` (`short` pixels on the short side). Stops early when
/// `cancel` is set. Returns the encoder used. The file appears only when it is complete; a
/// failed or stopped proxy leaves nothing behind. A source of which no picture comes fails too,
/// with a sound or without one: every reader takes a proxy in place of its source (#479).
pub fn make_proxy(
    gpu: &Arc<SharedDevice>,
    hw: Option<&HwDevice>,
    source: &Path,
    out: &Path,
    short: u32,
    cancel: &AtomicBool,
) -> Result<&'static str, MediaError> {
    let mut demuxer = Demuxer::open(source)?;
    let vs = demuxer
        .best_stream(StreamKind::Video)
        .ok_or_else(|| MediaError::Unsupported("no picture".into()))?;
    let audio_stream = demuxer.best_stream(StreamKind::Audio);
    let info = demuxer.stream_info(vs);
    let fps = encoder_fps(info.frame_rate);
    let (w, h) = proxy_size(info.width as u32, info.height as u32, short);

    let mut decoder = VideoDecoder::new(&demuxer, vs, hw)?;
    let mut audio_in = match audio_stream {
        Some(a) => Some((a, AudioDecoder::new(&demuxer, a)?)),
        None => None,
    };
    let config = VideoEncoderConfig {
        codec: VideoCodecKind::H264,
        width: w as i32,
        height: h as i32,
        fps,
        bitrate: 8_000_000,
        gop: fps,
    };
    let mut video_out = VideoEncoder::open(config, hw)?;
    let mut audio_out = match audio_in {
        Some(_) => Some(AudioEncoder::open(160_000)?),
        None => None,
    };
    // Declared above the muxer, so that the muxer closes the file before it is deleted.
    let partial = PartialFile::beside(out)?;
    let mut muxer = Muxer::create(partial.path())?;
    let v_index = muxer.add_video_in_us(&video_out)?;
    let a_index = match &audio_out {
        Some(a) => Some(muxer.add_audio(a)?),
        None => None,
    };
    muxer.start()?;

    let importer =
        FrameImporter::new(gpu.clone()).map_err(|e| MediaError::Unsupported(e.to_string()))?;
    let mut bridge =
        EncodeBridge::new(gpu.clone()).map_err(|e| MediaError::Unsupported(e.to_string()))?;
    let convert = YuvToRgb::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("proxy frame"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());

    let mut gaps = Gaps::new(0);
    let mut damage = Damage::new(source);
    let mut eof = false;
    // When each picture shows, in the encoder's count.
    let mut times_us: Vec<i64> = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Unsupported("cancelled".into()));
        }
        // A packet is read only once no picture is ready: a full decoder takes none (#325).
        let frame = match decoder.receive() {
            Ok(Some(f)) => f,
            Ok(None) => {
                if !eof {
                    match demuxer.read()? {
                        Some(p) if p.stream_index() == vs => decoder.send(Some(&p))?,
                        Some(p) if Some(p.stream_index()) == audio_stream => {
                            if let (Some((_, dec)), Some(enc)) = (&mut audio_in, &mut audio_out) {
                                encode_sound(dec, Some(&p), enc, &mut gaps, &mut damage)?;
                                while let Ok(Some(packet)) = enc.receive() {
                                    muxer.write(a_index.unwrap(), packet)?;
                                }
                            }
                        }
                        Some(_) => {}
                        None => {
                            decoder.send(None)?;
                            eof = true;
                        }
                    }
                }
                continue;
            }
            Err(MediaError::Eof) => break,
            Err(e) => return Err(e),
        };
        // A picture without a time, or with one that isn't after the last one's, goes just behind
        // that.
        let next_us = times_us.last().map_or(0, |last| last + 1);
        let time_us = frame.pts_us().map_or(next_us, |t| t.max(next_us));
        let mut gpu_frame = importer
            .import(frame)
            .map_err(|e| MediaError::Unsupported(e.to_string()))?;
        let transition = gpu_frame.transition(&importer);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        // As the compositor reads the original, so the proxy shows the same picture: HDR
        // tone-mapped to the proxy's SDR BT.709.
        convert.encode(
            &gpu.device,
            &mut encoder,
            &gpu_frame.planes(),
            &view,
            &gpu_frame.yuv_color(),
        );
        gpu.queue
            .submit(transition.into_iter().chain([encoder.finish()]));
        gpu_frame.release_after(&gpu.queue);
        // A file without sound counts from its first picture. One that starts late, as in an AVI
        // with B-frames, is there from 0 on as well, where the source shows it too: else every
        // picture would be early.
        let from_0 = times_us.is_empty() && audio_out.is_none() && time_us > 0;
        for time_us in from_0.then_some(0).into_iter().chain([time_us]) {
            let input = video_out.input_frame()?;
            bridge
                .fill(&view, (w, h), &input)
                .map_err(|e| MediaError::Unsupported(e.to_string()))?;
            video_out.send(Some((&input, times_us.len() as i64)))?;
            times_us.push(time_us);
            while let Ok(Some(packet)) = video_out.receive() {
                muxer.write_at(v_index, packet, &times_us)?;
            }
        }
    }
    if times_us.is_empty() {
        return Err(MediaError::Damaged);
    }
    video_out.send(None)?;
    loop {
        match video_out.receive() {
            Ok(Some(p)) => muxer.write_at(v_index, p, &times_us)?,
            Ok(None) => continue,
            Err(MediaError::Eof) => break,
            Err(e) => return Err(e),
        }
    }
    if let (Some((_, dec)), Some(enc)) = (&mut audio_in, &mut audio_out) {
        encode_sound(dec, None, enc, &mut gaps, &mut damage)?;
        enc.finish()?;
        loop {
            match enc.receive() {
                Ok(Some(p)) => muxer.write(a_index.unwrap(), p)?,
                Ok(None) | Err(MediaError::Eof) => break,
                Err(e) => return Err(e),
            }
        }
    }
    muxer.finish()?;
    partial.keep()?;
    Ok(video_out.name)
}

/// Gives `enc` the sound of the next packet (`None`: what is left after the last), with silence
/// where the file's own is late or missing: a proxy's sound starts with it and has no gaps.
fn encode_sound(
    dec: &mut AudioDecoder,
    packet: Option<&Packet>,
    enc: &mut AudioEncoder,
    gaps: &mut Gaps,
    damage: &mut Damage,
) -> Result<(), MediaError> {
    if let Err(e) = dec.send(packet) {
        damage.pass_over(e);
    }
    loop {
        match dec.receive() {
            Ok(Some(chunk)) => {
                for silent in gaps.silence_before(chunk.pts_us, chunk.frames()) {
                    enc.push(&silent.samples)?;
                }
                enc.push(&chunk.samples)?;
            }
            Ok(None) | Err(MediaError::Eof) => return Ok(()),
            Err(e) => damage.pass_over(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_the_ratio_on_the_short_side() {
        assert_eq!(proxy_size(3840, 2160, 1080), (1920, 1080));
        assert_eq!(proxy_size(2160, 3840, 1080), (1080, 1920));
        assert_eq!(proxy_size(1280, 720, 1080), (1280, 720));
        assert_eq!(proxy_size(5040, 2160, 1080), (2520, 1080));
    }

    #[test]
    fn the_encoder_is_told_a_rate_that_pictures_can_have() {
        for (named, told) in [
            // None: what a browser records.
            ((0, 1), 30),
            ((0, 0), 30),
            // Times in milliseconds, not pictures.
            ((1000, 1), 30),
            ((90_000, 1), 30),
            ((241, 1), 30),
            ((240, 1), 240),
            ((60_000, 1001), 60),
            ((30_000, 1001), 30),
            ((24_000, 1001), 24),
            ((5, 1), 5),
            // A picture every 4 s.
            ((1, 4), 1),
        ] {
            assert_eq!(encoder_fps(named), told, "{named:?}");
        }
    }
}
