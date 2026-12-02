//! The shared Vulkan device, WGSL shaders and compositor passes (docs/architecture.md, section 5).
//!
//! [`SharedDevice`] is the one Vulkan device of the app (ADR 0001): wgpu renders with it, FFmpeg
//! decodes and encodes video on its video queues, and Slint draws the UI with it, so decoded
//! frames reach the screen without a copy.
//!
//! [`passes`] are the compositor's programs, ported from the mobile `Shaders.kt` to WGSL, and
//! [`compositor::Compositor`] chains them for one frame as the mobile `LayerCompositor` does.

mod caps;
pub mod compositor;
mod device;
pub mod filter_recipes;
pub mod nv12;
pub mod passes;

pub use caps::{
    EncodeExtent, GpuCaps, HIDE_VULKAN_VIDEO, VideoCodecOps, VideoEncodeExtents, hides_dmabufs,
};
pub use compositor::Compositor;
pub use device::{QueueFamilyUse, SharedDevice, SharedDeviceError, VulkanHandles};
pub use wgpu;
pub use wgpu_hal;
