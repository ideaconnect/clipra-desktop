//! The shared Vulkan device, WGSL shaders and compositor passes (docs/architecture.md, section 5).
//!
//! [`SharedDevice`] is the one Vulkan device of the app (ADR 0001): wgpu renders with it, FFmpeg
//! decodes and encodes video on its video queues, and Slint draws the UI with it, so decoded
//! frames reach the screen without a copy.

mod caps;
mod device;
pub mod nv12;

pub use caps::{GpuCaps, VideoCodecOps};
pub use device::{QueueFamilyUse, SharedDevice, SharedDeviceError, VulkanHandles};
pub use wgpu;
pub use wgpu_hal;
