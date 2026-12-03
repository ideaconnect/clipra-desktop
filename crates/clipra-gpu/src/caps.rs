//! What the GPU can do, queried at run time. Behaviour never depends on a vendor name
//! (CLAUDE.md, coding rules): code asks [`GpuCaps`].

/// Video codec operations of the device's video queues (`VkVideoCodecOperationFlagsKHR`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoCodecOps(pub u32);

impl VideoCodecOps {
    pub const DECODE_H264: u32 = 0x0000_0001;
    pub const DECODE_H265: u32 = 0x0000_0002;
    pub const DECODE_AV1: u32 = 0x0000_0004;
    pub const DECODE_VP9: u32 = 0x0000_0008;
    pub const ENCODE_H264: u32 = 0x0001_0000;
    pub const ENCODE_H265: u32 = 0x0002_0000;
    pub const ENCODE_AV1: u32 = 0x0004_0000;
    /// Every decode operation.
    pub const DECODE: u32 = 0x0000_FFFF;
    /// Every encode operation.
    pub const ENCODE: u32 = 0xFFFF_0000;

    pub fn has(self, op: u32) -> bool {
        self.0 & op != 0
    }

    /// The operations a value of [`HIDE_VULKAN_VIDEO`] hides: a comma-separated list of what to
    /// hide, where `decode` is every decode operation and `encode` every encode operation. Other
    /// words hide nothing.
    pub fn hidden_by(value: &str) -> u32 {
        value
            .split(',')
            .map(str::trim)
            .fold(0, |hidden, word| match word {
                "decode" => hidden | Self::DECODE,
                "encode" => hidden | Self::ENCODE,
                _ => hidden,
            })
    }

    /// Codec names, for logs and the first-run notice.
    pub fn names(self) -> Vec<&'static str> {
        [
            (Self::DECODE_H264, "decode H.264"),
            (Self::DECODE_H265, "decode HEVC"),
            (Self::DECODE_AV1, "decode AV1"),
            (Self::DECODE_VP9, "decode VP9"),
            (Self::ENCODE_H264, "encode H.264"),
            (Self::ENCODE_H265, "encode HEVC"),
            (Self::ENCODE_AV1, "encode AV1"),
        ]
        .into_iter()
        .filter(|(op, _)| self.has(*op))
        .map(|(_, name)| name)
        .collect()
    }
}

/// The pictures a Vulkan Video encoder takes for one codec, from `VkVideoCapabilitiesKHR` and
/// `VkVideoEncodeCapabilitiesKHR` of the 8-bit 4:2:0 profile FFmpeg encodes NV12 with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeExtent {
    /// `maxCodedExtent`: the widest and the tallest coded picture.
    pub max_width: u32,
    pub max_height: u32,
    /// `encodeInputPictureGranularity`: what a picture's width and height are rounded up to
    /// before they are coded.
    pub granularity_width: u32,
    pub granularity_height: u32,
}

impl EncodeExtent {
    /// Whether a `width` x `height` picture fits. FFmpeg's Vulkan encoders round the size up to
    /// the granularity and refuse a coded size wider or taller than the maximum
    /// (`ff_vulkan_encode_init`, libavcodec/vulkan_encode.c), so this does the same.
    pub fn takes(&self, width: u32, height: u32) -> bool {
        let coded =
            |size: u32, granularity: u32| size.div_ceil(granularity.max(1)) * granularity.max(1);
        coded(width, self.granularity_width) <= self.max_width
            && coded(height, self.granularity_height) <= self.max_height
    }
}

/// The [`EncodeExtent`] of each codec the GPU encodes; `None` for one it doesn't encode, or
/// whose capabilities the driver did not give.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoEncodeExtents {
    pub h264: Option<EncodeExtent>,
    pub h265: Option<EncodeExtent>,
    pub av1: Option<EncodeExtent>,
}

impl VideoEncodeExtents {
    /// The extent for one encode operation of [`VideoCodecOps`] (`ENCODE_H264`, `ENCODE_H265`,
    /// `ENCODE_AV1`); `None` for any other value.
    pub fn of(&self, op: u32) -> Option<EncodeExtent> {
        match op {
            VideoCodecOps::ENCODE_H264 => self.h264,
            VideoCodecOps::ENCODE_H265 => self.h265,
            VideoCodecOps::ENCODE_AV1 => self.av1,
            _ => None,
        }
    }

    /// The extents of the encode operations in `ops` only.
    pub fn only(self, ops: VideoCodecOps) -> Self {
        Self {
            h264: self.h264.filter(|_| ops.has(VideoCodecOps::ENCODE_H264)),
            h265: self.h265.filter(|_| ops.has(VideoCodecOps::ENCODE_H265)),
            av1: self.av1.filter(|_| ops.has(VideoCodecOps::ENCODE_AV1)),
        }
    }
}

/// The developer switch that hides Vulkan Video from the app, so that the fallbacks can be tried
/// on a machine that has it (CLAUDE.md, Build): `encode` hides the encode operations and their
/// extents from [`GpuCaps`], so the export screen and the encoders both see a GPU without Vulkan
/// Video encode; `decode` hides the decode operations, so the decoders, proxies and the first-run
/// notice see a GPU without Vulkan Video decode and take VA-API where it decodes (#33). FFmpeg's
/// device keeps its queues. `dmabuf` hides [`GpuCaps::nv12_dmabuf_modifiers`], so VA-API
/// encoders take their frames in memory (#22) rather than as Vulkan images (#53), and
/// [`GpuCaps::dmabuf_import`], so VA-API's decoded frames are read back to memory and uploaded
/// rather than imported.
pub const HIDE_VULKAN_VIDEO: &str = "CLIPRA_HIDE_VULKAN_VIDEO";

/// Whether a value of [`HIDE_VULKAN_VIDEO`] hides the NV12 images shared as dma-bufs: it lists
/// `dmabuf`.
pub fn hides_dmabufs(value: &str) -> bool {
    value.split(',').any(|word| word.trim() == "dmabuf")
}

/// The device as the app sees it.
#[derive(Clone, Debug)]
pub struct GpuCaps {
    pub adapter_name: String,
    pub driver: String,
    pub driver_info: String,
    /// A software rasterizer (lavapipe, llvmpipe), allowed only in tests.
    pub is_software: bool,
    /// The Vulkan API version the device supports, as `(major, minor)`.
    pub api_version: (u32, u32),
    /// Codec operations of the video queues; empty without Vulkan Video. Without what
    /// [`HIDE_VULKAN_VIDEO`] hides.
    pub video: VideoCodecOps,
    /// The largest pictures the video encoders take, per codec, read at start-up.
    pub encode_extents: VideoEncodeExtents,
    /// The device numbers (major, minor) of the GPU's DRM render node, from
    /// `VK_EXT_physical_device_drm`; `None` without the extension or a render node (lavapipe).
    /// VA-API is opened on it (ADR 0004).
    pub render_node: Option<(u32, u32)>,
    /// The DRM format modifiers (`VK_EXT_image_drm_format_modifier`) an NV12 image can be
    /// created with and exported as a dma-buf (`VK_KHR_external_memory_fd`,
    /// `VK_EXT_external_memory_dma_buf`) for copying into and handing to another API: VA-API's
    /// encoders take the export's frames this way (#53). Only modifiers whose memory planes are
    /// the format's two (no compression metadata), in the driver's order. Empty without the
    /// extensions.
    pub nv12_dmabuf_modifiers: Vec<u64>,
    /// Dma-bufs can be imported as images with their DRM format modifier
    /// (`VK_EXT_image_drm_format_modifier`, `VK_KHR_external_memory_fd`,
    /// `VK_EXT_external_memory_dma_buf`): VA-API's decoded frames reach the compositor this way,
    /// without a copy (#33). Which modifiers a plane's format takes is asked per frame.
    pub dmabuf_import: bool,
    /// NV12 and P010 textures can be sampled plane by plane.
    pub nv12: bool,
    pub p010: bool,
}

impl GpuCaps {
    pub fn has_video_decode(&self) -> bool {
        self.video.0 & VideoCodecOps::DECODE != 0
    }

    pub fn has_video_encode(&self) -> bool {
        self.video.0 & VideoCodecOps::ENCODE != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A limit like 4096 x 2304 takes 16:9 4K and refuses 9:16 4K (#21).
    #[test]
    fn a_picture_fits_by_width_and_height_after_rounding_up() {
        let extent = EncodeExtent {
            max_width: 4096,
            max_height: 2304,
            granularity_width: 16,
            granularity_height: 16,
        };
        assert!(extent.takes(3840, 2160));
        assert!(extent.takes(4096, 2304));
        assert!(!extent.takes(2160, 3840));
        assert!(!extent.takes(4097, 1080));
        // 1080 is coded as 1088: a maximum of 1080 refuses it, as FFmpeg does.
        let tight = EncodeExtent {
            max_width: 1920,
            max_height: 1080,
            granularity_width: 16,
            granularity_height: 16,
        };
        assert!(!tight.takes(1920, 1080));
        assert!(tight.takes(1920, 1072));
        // A granularity the driver leaves at 0 counts as 1.
        let loose = EncodeExtent {
            granularity_width: 0,
            granularity_height: 0,
            ..tight
        };
        assert!(loose.takes(1920, 1080));
    }

    #[test]
    fn extents_are_found_by_encode_operation() {
        let h264 = EncodeExtent {
            max_width: 4096,
            max_height: 4096,
            granularity_width: 16,
            granularity_height: 16,
        };
        let extents = VideoEncodeExtents {
            h264: Some(h264),
            ..VideoEncodeExtents::default()
        };
        assert_eq!(extents.of(VideoCodecOps::ENCODE_H264), Some(h264));
        assert_eq!(extents.of(VideoCodecOps::ENCODE_H265), None);
        assert_eq!(extents.of(VideoCodecOps::ENCODE_AV1), None);
        assert_eq!(extents.of(VideoCodecOps::DECODE_H264), None);
    }

    /// The developer switch (#22): `encode` hides every encode operation and its extent, and
    /// leaves decoding as it is.
    #[test]
    fn the_switch_hides_vulkan_video_encode() {
        assert_eq!(VideoCodecOps::hidden_by("encode"), VideoCodecOps::ENCODE);
        assert_eq!(
            VideoCodecOps::hidden_by(" encode ,later"),
            VideoCodecOps::ENCODE
        );
        assert_eq!(VideoCodecOps::hidden_by(""), 0);
        assert_eq!(VideoCodecOps::hidden_by("1"), 0);
        assert_eq!(VideoCodecOps::hidden_by("Encode"), 0);
        // `dmabuf` (#53) is a word of its own: it hides no codec, and `encode` no dma-bufs.
        assert_eq!(VideoCodecOps::hidden_by("dmabuf"), 0);
        assert_eq!(
            VideoCodecOps::hidden_by("encode,dmabuf"),
            VideoCodecOps::ENCODE
        );
        assert!(hides_dmabufs("encode, dmabuf"));
        assert!(hides_dmabufs("dmabuf"));
        assert!(!hides_dmabufs("encode"));
        assert!(!hides_dmabufs("dmabufs"));

        let all = VideoCodecOps(
            VideoCodecOps::DECODE_H264
                | VideoCodecOps::DECODE_AV1
                | VideoCodecOps::ENCODE_H264
                | VideoCodecOps::ENCODE_H265,
        );
        let left = VideoCodecOps(all.0 & !VideoCodecOps::hidden_by("encode"));
        assert_eq!(left.names(), ["decode H.264", "decode AV1"]);
        let extent = EncodeExtent {
            max_width: 4096,
            max_height: 4096,
            granularity_width: 16,
            granularity_height: 16,
        };
        let extents = VideoEncodeExtents {
            h264: Some(extent),
            h265: Some(extent),
            av1: Some(extent),
        };
        assert_eq!(extents.only(left), VideoEncodeExtents::default());
        assert_eq!(
            extents.only(all),
            VideoEncodeExtents {
                av1: None,
                ..extents
            }
        );
    }

    /// #33: `decode` hides every decode operation and leaves encoding (and its extents) as they
    /// are; with `encode` it hides both.
    #[test]
    fn the_switch_hides_vulkan_video_decode() {
        assert_eq!(VideoCodecOps::hidden_by("decode"), VideoCodecOps::DECODE);
        assert_eq!(
            VideoCodecOps::hidden_by("encode, decode"),
            VideoCodecOps::DECODE | VideoCodecOps::ENCODE
        );
        assert_eq!(VideoCodecOps::hidden_by("Decode"), 0);
        assert_eq!(VideoCodecOps::hidden_by("decodes"), 0);
        assert!(!hides_dmabufs("decode"));

        let all = VideoCodecOps(
            VideoCodecOps::DECODE_H264
                | VideoCodecOps::DECODE_H265
                | VideoCodecOps::DECODE_AV1
                | VideoCodecOps::DECODE_VP9
                | VideoCodecOps::ENCODE_H264,
        );
        let left = VideoCodecOps(all.0 & !VideoCodecOps::hidden_by("decode"));
        assert_eq!(left.names(), ["encode H.264"]);
        let extent = EncodeExtent {
            max_width: 4096,
            max_height: 4096,
            granularity_width: 16,
            granularity_height: 16,
        };
        let extents = VideoEncodeExtents {
            h264: Some(extent),
            ..VideoEncodeExtents::default()
        };
        assert_eq!(extents.only(left), extents);
    }
}
