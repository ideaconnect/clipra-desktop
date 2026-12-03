//! FFmpeg's hardware contexts on the app's GPU: Vulkan, built from the app's shared device, and
//! VA-API on the same GPU (opened on first use, see [`crate::vaapi`]).

use std::ffi::c_char;
use std::ptr;
use std::sync::{Arc, OnceLock};

use ash::vk::Handle;
use clipra_gpu::SharedDevice;

use crate::decode::DecodeSupport;
use crate::error::{MediaError, check};
use crate::sys;
use crate::vaapi::VaapiDevice;

/// FFmpeg's view of the shared Vulkan device (`AVHWDeviceContext` of type Vulkan).
pub struct HwDevice {
    pub(crate) buf: *mut sys::AVBufferRef,
    pub gpu: Arc<SharedDevice>,
    _instance_extensions: Vec<*const c_char>,
    _device_extensions: Vec<*const c_char>,
    vaapi: OnceLock<Option<VaapiDevice>>,
}

unsafe impl Send for HwDevice {}
unsafe impl Sync for HwDevice {}

impl HwDevice {
    /// Wraps `gpu` for FFmpeg. FFmpeg gets the video, compute and transfer queues; wgpu's queue
    /// is listed for image sharing only (see `clipra_gpu::device`).
    pub fn vulkan(gpu: Arc<SharedDevice>) -> Result<Self, MediaError> {
        let vk = &gpu.vulkan;
        let instance_extensions = vk.instance_extension_ptrs();
        let device_extensions = vk.device_extension_ptrs();
        // SAFETY: we fill FFmpeg's device context with handles of a live device that outlives
        // it (held through `gpu`), then let FFmpeg initialize it.
        unsafe {
            let buf = sys::av_hwdevice_ctx_alloc(sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN);
            if buf.is_null() {
                return Err(MediaError::Unsupported(
                    "FFmpeg has no Vulkan support".into(),
                ));
            }
            let device = (*buf).data as *mut sys::AVHWDeviceContext;
            let ctx = (*device).hwctx as *mut sys::AVVulkanDeviceContext;
            (*ctx).get_proc_addr = std::mem::transmute::<
                ash::vk::PFN_vkGetInstanceProcAddr,
                sys::PFN_vkGetInstanceProcAddr,
            >(vk.get_instance_proc_addr);
            (*ctx).inst = vk.instance.as_raw() as sys::VkInstance;
            (*ctx).phys_dev = vk.physical_device.as_raw() as sys::VkPhysicalDevice;
            (*ctx).act_dev = vk.device.as_raw() as sys::VkDevice;
            (*ctx).device_features =
                ptr::read(vk.features2 as *const sys::VkPhysicalDeviceFeatures2);
            (*ctx).enabled_inst_extensions = instance_extensions.as_ptr();
            (*ctx).nb_enabled_inst_extensions = instance_extensions.len() as i32;
            (*ctx).enabled_dev_extensions = device_extensions.as_ptr();
            (*ctx).nb_enabled_dev_extensions = device_extensions.len() as i32;
            for (i, q) in vk.queue_families.iter().enumerate().take(64) {
                (*ctx).qf[i] = sys::AVVulkanDeviceQueueFamily {
                    idx: q.index as i32,
                    num: q.count as i32,
                    flags: sys::VkQueueFlagBits(sys::enum_raw(i64::from(q.flags.as_raw()))),
                    video_caps: sys::VkVideoCodecOperationFlagBitsKHR(sys::enum_raw(i64::from(
                        q.video_ops,
                    ))),
                };
            }
            (*ctx).nb_qf = vk.queue_families.len().min(64) as i32;
            let mut buf = buf;
            if let Err(e) = check("init the Vulkan device", sys::av_hwdevice_ctx_init(buf)) {
                sys::av_buffer_unref(&mut buf);
                return Err(e);
            }
            Ok(Self {
                buf,
                gpu,
                _instance_extensions: instance_extensions,
                _device_extensions: device_extensions,
                vaapi: OnceLock::new(),
            })
        }
    }

    /// VA-API on the same GPU, opened the first time it is asked for: `None` without a render
    /// node (a device without `VK_EXT_physical_device_drm`, a software rasterizer, off Linux),
    /// or without VA-API on it.
    pub fn vaapi(&self) -> Option<&VaapiDevice> {
        self.vaapi
            .get_or_init(|| {
                let (major, minor) = self.gpu.caps.render_node?;
                let Some(node) = clipra_platform::render_node_path(major, minor) else {
                    log::info!("VA-API: no device file for the render node {major}:{minor}");
                    return None;
                };
                match VaapiDevice::open(&node) {
                    Ok(device) => {
                        log::info!(
                            "VA-API on {}: encodes {:?}, decodes {:?}",
                            node.display(),
                            device.encode,
                            device.decode
                        );
                        Some(device)
                    }
                    Err(e) => {
                        log::info!("VA-API: none on {}: {e}", node.display());
                        None
                    }
                }
            })
            .as_ref()
    }

    /// What this GPU decodes ([`crate::choose_decoder`]): Vulkan Video's decode operations
    /// (without what `CLIPRA_HIDE_VULKAN_VIDEO` hides, and AV1 only from FFmpeg 9.1,
    /// [`crate::decode::vulkan_decodes`]) and what VA-API decodes, which opens it.
    pub fn decode_support(&self) -> DecodeSupport {
        DecodeSupport {
            vulkan: crate::decode::vulkan_decodes(self.gpu.caps.video),
            vaapi: self.vaapi().map(|va| va.decode).unwrap_or_default(),
        }
    }
}

impl Drop for HwDevice {
    fn drop(&mut self) {
        unsafe { sys::av_buffer_unref(&mut self.buf) };
    }
}
