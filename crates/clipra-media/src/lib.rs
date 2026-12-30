//! FFmpeg wrapper: demux, decode, encode, mux, probing and fingerprints
//! (docs/architecture.md, section 4).
//!
//! Video is decoded on the app's shared Vulkan device ([`HwDevice::vulkan`]) when its video
//! queues decode the codec, else with VA-API on the same GPU ([`HwDevice::vaapi`]), whose frames
//! the engine imports into the shared device as dma-bufs, else in software ([`choose_decoder`],
//! ADR 0004). It is encoded with Vulkan Video, else VA-API, else in software.

mod audio;
pub mod av1;
mod decode;
mod demux;
mod dmabuf;
mod encode;
mod error;
mod fingerprint;
mod frame;
mod h264;
mod hw;
pub mod openh264;
mod photo;
mod scale;
mod srgb;
mod vaapi;

pub use audio::{AudioChunk, AudioDecoder, CHANNELS, Resampler, SAMPLE_RATE};
pub use decode::{
    DecodePath, DecodeSupport, Picture, VaapiDecode, VideoDecoder, choose_decoder, decode_op,
};
pub use demux::{Demuxer, GridTile, Packet, StreamInfo, StreamKind, TileGrid};
pub use encode::{
    AudioEncoder, EncodeSupport, EncoderBackend, EncoderChoice, FrameLimit, Muxer, SoftwareLimit,
    VideoCodecKind, VideoEncoder, VideoEncoderConfig, choose_encoders, copy_sound,
};
pub use error::MediaError;
pub use fingerprint::{fingerprint, fingerprint_reader};
pub use frame::{ColorInfo, Frame, VkFrameRef};
pub use hw::HwDevice;
pub use photo::{photo_size, read_photo};
pub use scale::{Rgba64Image, RgbaImage, fit, hdr_to_rgba64, to_nv12, to_rgba};
pub use srgb::icc_to_srgb;
pub use vaapi::VaapiDevice;

/// Raw bindings, for the few places (GPU import) that need FFmpeg's structs directly.
pub use clipra_media_sys as sys;

/// Quiets FFmpeg's own logging down to errors (call once at start).
pub fn init_logging(verbose: bool) {
    let level = if verbose {
        sys::AV_LOG_VERBOSE
    } else {
        sys::AV_LOG_ERROR
    };
    // SAFETY: plain setter of a global level.
    unsafe { sys::av_log_set_level(level as i32) };
}
