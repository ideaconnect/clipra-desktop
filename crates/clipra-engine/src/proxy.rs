//! Proxies (ADR 0004, point 8): a smaller H.264 copy of a source the GPU cannot decode in real
//! time, 1080p on the short side with a key frame every second, sound included (the preview
//! reads a clip's sound from the same file as its picture). Export always reads originals.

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

/// Makes the proxy of `source` at `out` (`short` pixels on the short side). Stops early when
/// `cancel` is set. Returns the encoder used. The file appears only when it is complete; a
/// failed or stopped proxy leaves nothing behind.
pub fn make_proxy(
    gpu: &Arc<SharedDevice>,
    hw: Option<&HwDevice>,
    source: &Path,
    out: &Path,
    short: u32,
    cancel: &AtomicBool,
) -> Result<&'static str, MediaError> {
    let made = write_proxy(gpu, hw, source, out, short, cancel);
    if made.is_err() {
        let _ = std::fs::remove_file(out.with_extension("part.mp4"));
    }
    made
}

fn write_proxy(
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
    let fps = if info.frame_rate.0 > 0 {
        (info.frame_rate.0 as f64 / info.frame_rate.1 as f64).round() as i32
    } else {
        30
    };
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
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = out.with_extension("part.mp4");
    let mut muxer = Muxer::create(&tmp)?;
    let v_index = muxer.add_video(&video_out)?;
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
    let mut next_index = 0i64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(muxer);
            std::fs::remove_file(&tmp).ok();
            return Err(MediaError::Unsupported("cancelled".into()));
        }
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
        let frame = match decoder.receive() {
            Ok(Some(f)) => f,
            Ok(None) => continue,
            Err(MediaError::Eof) => break,
            Err(e) => return Err(e),
        };
        // Constant frame rate: the frame's place by its time.
        let index = frame
            .pts_us()
            .map(|p| (p as f64 * fps as f64 / 1e6).round() as i64)
            .unwrap_or(next_index)
            .max(next_index);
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
            &gpu_frame.y,
            &gpu_frame.uv,
            &view,
            &gpu_frame.yuv_color(),
        );
        gpu.queue
            .submit(transition.into_iter().chain([encoder.finish()]));
        gpu_frame.release_after(&gpu.queue);
        let input = video_out.input_frame()?;
        bridge
            .fill(&view, (w, h), &input)
            .map_err(|e| MediaError::Unsupported(e.to_string()))?;
        video_out.send(Some((&input, index)))?;
        next_index = index + 1;
        while let Ok(Some(packet)) = video_out.receive() {
            muxer.write(v_index, packet)?;
        }
    }
    video_out.send(None)?;
    loop {
        match video_out.receive() {
            Ok(Some(p)) => muxer.write(v_index, p)?,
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
    std::fs::rename(&tmp, out)?;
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
}
