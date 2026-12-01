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

    pub fn has(self, op: u32) -> bool {
        self.0 & op != 0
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
    /// Codec operations of the video queues; empty without Vulkan Video.
    pub video: VideoCodecOps,
    /// NV12 and P010 textures can be sampled plane by plane.
    pub nv12: bool,
    pub p010: bool,
}

impl GpuCaps {
    pub fn has_video_decode(&self) -> bool {
        self.video.0 & 0xFFFF != 0
    }

    pub fn has_video_encode(&self) -> bool {
        self.video.0 & 0xFFFF_0000 != 0
    }
}
