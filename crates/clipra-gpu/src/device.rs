//! The one Vulkan device of the app, created through `wgpu-hal` so that wgpu, FFmpeg and Slint
//! all use it (ADR 0001, ADR 0004).
//!
//! wgpu takes queue 0 of family 0 (graphics). The device also gets every queue of the other
//! families (compute, transfer, video decode, video encode); those are FFmpeg's. FFmpeg never
//! submits to wgpu's queue: family 0 is listed for FFmpeg with the graphics flag only, so its
//! images are shared with wgpu's family (concurrent sharing) but FFmpeg finds no work for it.

use std::ffi::{CStr, CString, c_char};

use ash::vk;
use wgpu_hal::vulkan as hal_vk;

use crate::caps::{
    EncodeExtent, GpuCaps, HIDE_VULKAN_VIDEO, VideoCodecOps, VideoEncodeExtents, hides_dmabufs,
};

#[derive(Debug, thiserror::Error)]
pub enum SharedDeviceError {
    #[error("no Vulkan GPU found: Clipra needs a GPU with Vulkan 1.3")]
    NoAdapter,
    #[error("the GPU {name} supports Vulkan {major}.{minor}; Clipra needs Vulkan 1.3")]
    TooOld {
        name: String,
        major: u32,
        minor: u32,
    },
    #[error("only a software renderer ({0}) is available; Clipra needs a GPU")]
    SoftwareOnly(String),
    #[error("could not open the GPU: {0}")]
    Open(String),
}

/// How FFmpeg may use one queue family of the device (`AVVulkanDeviceQueueFamily`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueFamilyUse {
    pub index: u32,
    pub count: u32,
    pub flags: vk::QueueFlags,
    pub video_ops: u32,
}

/// The raw Vulkan handles FFmpeg's hardware context is built from (`AVVulkanDeviceContext`).
/// They stay valid as long as the [`SharedDevice`] lives.
#[derive(Debug)]
pub struct VulkanHandles {
    pub get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    pub instance: vk::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub device: vk::Device,
    pub instance_extensions: Vec<CString>,
    pub device_extensions: Vec<CString>,
    /// Families for FFmpeg, preferred first; the graphics family comes last, graphics flag only.
    pub queue_families: Vec<QueueFamilyUse>,
    /// The family and queue index wgpu submits to.
    pub wgpu_queue_family: u32,
    /// Features enabled on the device, as a `VkPhysicalDeviceFeatures2` chain (Vulkan 1.1, 1.2
    /// and 1.3 structs) for FFmpeg's `device_features`. Points into `features_storage`.
    pub features2: *mut vk::PhysicalDeviceFeatures2<'static>,
    features_storage: Box<FeatureChain>,
}

// The raw pointers point into memory owned by this struct; the handles are plain values.
unsafe impl Send for VulkanHandles {}
unsafe impl Sync for VulkanHandles {}

#[derive(Debug)]
struct FeatureChain {
    f2: vk::PhysicalDeviceFeatures2<'static>,
    v11: vk::PhysicalDeviceVulkan11Features<'static>,
    v12: vk::PhysicalDeviceVulkan12Features<'static>,
    v13: vk::PhysicalDeviceVulkan13Features<'static>,
}

/// The app's GPU: a wgpu device and queue on Vulkan, the raw handles for FFmpeg, and what the
/// device can do.
pub struct SharedDevice {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub caps: GpuCaps,
    pub vulkan: VulkanHandles,
}

impl std::fmt::Debug for SharedDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedDevice")
            .field("caps", &self.caps)
            .finish_non_exhaustive()
    }
}

/// Device extensions FFmpeg uses for video, enabled when the device has them.
const VIDEO_EXTENSIONS: &[&CStr] = &[
    c"VK_KHR_video_queue",
    c"VK_KHR_video_decode_queue",
    c"VK_KHR_video_decode_h264",
    c"VK_KHR_video_decode_h265",
    c"VK_KHR_video_decode_av1",
    c"VK_KHR_video_decode_vp9",
    c"VK_KHR_video_encode_queue",
    c"VK_KHR_video_encode_h264",
    c"VK_KHR_video_encode_h265",
    c"VK_KHR_video_encode_av1",
    c"VK_KHR_video_maintenance1",
    c"VK_KHR_video_maintenance2",
    c"VK_KHR_push_descriptor",
    c"VK_EXT_external_memory_host",
    c"VK_KHR_external_memory_fd",
    c"VK_EXT_external_memory_dma_buf",
    c"VK_EXT_image_drm_format_modifier",
    c"VK_KHR_external_semaphore_fd",
    c"VK_KHR_external_memory_win32",
    c"VK_KHR_external_semaphore_win32",
];

impl SharedDevice {
    /// Opens the best GPU. A software rasterizer is accepted only when `allow_software` is set
    /// (tests on lavapipe; `CLIPRA_ALLOW_SOFTWARE_GPU=1`).
    pub fn create(allow_software: bool) -> Result<Self, SharedDeviceError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        adapters.sort_by_key(|a| match a.get_info().device_type {
            wgpu::DeviceType::DiscreteGpu => 0,
            wgpu::DeviceType::IntegratedGpu => 1,
            wgpu::DeviceType::VirtualGpu => 2,
            wgpu::DeviceType::Other => 3,
            wgpu::DeviceType::Cpu => 4,
        });
        let adapter = adapters
            .into_iter()
            .next()
            .ok_or(SharedDeviceError::NoAdapter)?;
        let info = adapter.get_info();
        let is_software = info.device_type == wgpu::DeviceType::Cpu;
        if is_software && !allow_software {
            return Err(SharedDeviceError::SoftwareOnly(info.name));
        }

        // SAFETY: the adapter is a Vulkan adapter (the instance only has the Vulkan backend).
        let hal_adapter = unsafe { adapter.as_hal::<hal_vk::Api>() }
            .ok_or_else(|| SharedDeviceError::Open("not a Vulkan adapter".into()))?;
        let raw_instance = hal_adapter.shared_instance().raw_instance().clone();
        let entry = hal_adapter.shared_instance().entry().clone();
        let get_instance_proc_addr = hal_adapter
            .shared_instance()
            .entry()
            .static_fn()
            .get_instance_proc_addr;
        let instance_extensions: Vec<CString> = hal_adapter
            .shared_instance()
            .extensions()
            .iter()
            .map(|e| (*e).to_owned())
            .collect();
        let pdev = hal_adapter.raw_physical_device();

        // SAFETY: valid instance and physical device for the calls below.
        let props = unsafe { raw_instance.get_physical_device_properties(pdev) };
        let (major, minor) = (
            vk::api_version_major(props.api_version),
            vk::api_version_minor(props.api_version),
        );
        if (major, minor) < (1, 3) {
            return Err(SharedDeviceError::TooOld {
                name: info.name,
                major,
                minor,
            });
        }

        let available: Vec<CString> =
            unsafe { raw_instance.enumerate_device_extension_properties(pdev) }
                .map_err(|e| SharedDeviceError::Open(e.to_string()))?
                .iter()
                .filter_map(|p| p.extension_name_as_c_str().ok().map(CStr::to_owned))
                .collect();
        let has_ext = |name: &CStr| available.iter().any(|a| a.as_c_str() == name);

        // Queue families and their video operations.
        let family_count =
            unsafe { raw_instance.get_physical_device_queue_family_properties2_len(pdev) };
        let mut video_props = vec![vk::QueueFamilyVideoPropertiesKHR::default(); family_count];
        let mut family_props: Vec<vk::QueueFamilyProperties2> = video_props
            .iter_mut()
            .map(|v| vk::QueueFamilyProperties2::default().push_next(v))
            .collect();
        if has_ext(c"VK_KHR_video_queue") {
            unsafe {
                raw_instance.get_physical_device_queue_family_properties2(pdev, &mut family_props)
            };
        } else {
            let plain: Vec<_> =
                unsafe { raw_instance.get_physical_device_queue_family_properties(pdev) };
            for (p, q) in family_props.iter_mut().zip(plain) {
                p.queue_family_properties = q;
            }
        }
        let base: Vec<vk::QueueFamilyProperties> = family_props
            .iter()
            .map(|p| p.queue_family_properties)
            .collect();
        drop(family_props);
        let families: Vec<(vk::QueueFamilyProperties, u32)> = base
            .into_iter()
            .zip(&video_props)
            .map(|(p, v)| (p, v.video_codec_operations.as_raw()))
            .collect();

        let wgpu_family = 0u32;
        if !families
            .first()
            .is_some_and(|(p, _)| p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        {
            return Err(SharedDeviceError::Open("queue family 0 cannot draw".into()));
        }

        // Which features can be turned on for FFmpeg.
        let mut sync2 = vk::PhysicalDeviceSynchronization2Features::default();
        let mut ycbcr = vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default();
        let mut query_reset = vk::PhysicalDeviceHostQueryResetFeatures::default();
        let mut video_m1 = vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default();
        let has_video_m1 = has_ext(c"VK_KHR_video_maintenance1");
        let mut video_m2 = VideoMaintenance2Features::default();
        let has_video_m2 = has_ext(c"VK_KHR_video_maintenance2");
        {
            let mut f2 = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut sync2)
                .push_next(&mut ycbcr)
                .push_next(&mut query_reset);
            if has_video_m1 {
                f2 = f2.push_next(&mut video_m1);
            }
            if has_video_m2 {
                f2 = f2.push_next(&mut video_m2);
            }
            unsafe { raw_instance.get_physical_device_features2(pdev, &mut f2) };
        }
        let want_sync2 = sync2.synchronization2 == vk::TRUE;
        let want_ycbcr = ycbcr.sampler_ycbcr_conversion == vk::TRUE;
        let want_query_reset = query_reset.host_query_reset == vk::TRUE;
        let want_video_m1 = has_video_m1 && video_m1.video_maintenance1 == vk::TRUE;
        let want_video_m2 = has_video_m2 && video_m2.video_maintenance2 == vk::TRUE;

        let mut features = wgpu::Features::empty();
        let adapter_features = adapter.features();
        for f in [
            wgpu::Features::TEXTURE_FORMAT_NV12,
            wgpu::Features::TEXTURE_FORMAT_P010,
        ] {
            if adapter_features.contains(f) {
                features |= f;
            }
        }
        if adapter_features.contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
            features |= wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
        }
        let limits = adapter.limits();

        // Everything the callback adds must outlive device creation; these live on the heap
        // and are leaked once per device (a handful of small structs).
        let extra_families: Vec<(u32, u32)> = families
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, (p, _))| p.queue_count > 0)
            .map(|(i, (p, _))| (i as u32, p.queue_count))
            .collect();
        let priorities: &'static [f32] = Box::leak(vec![0.5f32; 64].into_boxed_slice());
        let ext_wanted: Vec<&'static CStr> = VIDEO_EXTENSIONS
            .iter()
            .copied()
            .filter(|e| has_ext(e))
            .collect();
        let enabled_extensions = std::sync::Arc::new(std::sync::Mutex::new(Vec::<CString>::new()));
        let enabled_for_callback = enabled_extensions.clone();
        let sync2_add: &'static mut _ = Box::leak(Box::new(
            vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true),
        ));
        let ycbcr_add: &'static mut _ = Box::leak(Box::new(
            vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default()
                .sampler_ycbcr_conversion(true),
        ));
        let query_reset_add: &'static mut _ = Box::leak(Box::new(
            vk::PhysicalDeviceHostQueryResetFeatures::default().host_query_reset(true),
        ));
        let video_m1_add: &'static mut _ = Box::leak(Box::new(
            vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default().video_maintenance1(true),
        ));
        let video_m2_add: &'static mut _ = Box::leak(Box::new(VideoMaintenance2Features {
            video_maintenance2: vk::TRUE,
            ..Default::default()
        }));

        let callback: Box<hal_vk::CreateDeviceCallback<'static>> = Box::new(move |args| {
            for ext in &ext_wanted {
                if !args.extensions.contains(ext) {
                    args.extensions.push(ext);
                }
            }
            for &(index, count) in &extra_families {
                args.queue_create_infos.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(index)
                        .queue_priorities(&priorities[..count.min(64) as usize]),
                );
            }
            let mut info = std::mem::take(args.create_info);
            if want_sync2 {
                info = info.push_next(&mut *sync2_add);
            }
            if want_ycbcr {
                info = info.push_next(&mut *ycbcr_add);
            }
            if want_query_reset {
                info = info.push_next(&mut *query_reset_add);
            }
            if want_video_m1 && args.extensions.contains(&c"VK_KHR_video_maintenance1") {
                info = info.push_next(&mut *video_m1_add);
            }
            // FFmpeg resets a decode session without session parameters, which is only valid
            // with this feature on.
            if want_video_m2 && args.extensions.contains(&c"VK_KHR_video_maintenance2") {
                info = info.push_next(&mut *video_m2_add);
            }
            *args.create_info = info;
            *enabled_for_callback.lock().unwrap() =
                args.extensions.iter().map(|e| (*e).to_owned()).collect();
        });

        // SAFETY: the callback only adds extensions, queues and feature structs that the device
        // supports, and never turns wgpu's features off.
        let open = unsafe {
            hal_adapter.open_with_callback(
                features,
                &limits,
                &wgpu::MemoryHints::Performance,
                Some(callback),
            )
        }
        .map_err(|e| SharedDeviceError::Open(e.to_string()))?;
        let raw_device = open.device.raw_device().handle();
        drop(hal_adapter);

        // SAFETY: `open` was created from this adapter.
        let (device, queue) = unsafe {
            adapter.create_device_from_hal::<hal_vk::Api>(
                open,
                &wgpu::DeviceDescriptor {
                    label: Some("clipra"),
                    required_features: features,
                    required_limits: limits,
                    ..Default::default()
                },
            )
        }
        .map_err(|e| SharedDeviceError::Open(e.to_string()))?;

        let device_extensions = enabled_extensions.lock().unwrap().clone();
        let enabled = |name: &CStr| device_extensions.iter().any(|e| e.as_c_str() == name);

        // Queue families for FFmpeg, preferred first.
        let mut queue_families = Vec::new();
        let mut push = |flags_wanted: vk::QueueFlags, video: bool| {
            for &(index, count) in &extra_families_order(&families) {
                let (p, ops) = families[index as usize];
                let is_video = p.queue_flags.intersects(
                    vk::QueueFlags::VIDEO_DECODE_KHR | vk::QueueFlags::VIDEO_ENCODE_KHR,
                );
                if is_video != video || !p.queue_flags.contains(flags_wanted) {
                    continue;
                }
                if queue_families
                    .iter()
                    .any(|q: &QueueFamilyUse| q.index == index)
                {
                    continue;
                }
                let flags = p.queue_flags & !vk::QueueFlags::GRAPHICS;
                queue_families.push(QueueFamilyUse {
                    index,
                    count,
                    flags,
                    video_ops: ops,
                });
            }
        };
        if enabled(c"VK_KHR_video_decode_queue") {
            push(vk::QueueFlags::VIDEO_DECODE_KHR, true);
        }
        if enabled(c"VK_KHR_video_encode_queue") {
            push(vk::QueueFlags::VIDEO_ENCODE_KHR, true);
        }
        push(vk::QueueFlags::COMPUTE, false);
        push(vk::QueueFlags::TRANSFER, false);
        // wgpu's family, so FFmpeg's images can be used by wgpu; nothing for FFmpeg to run on it.
        queue_families.push(QueueFamilyUse {
            index: wgpu_family,
            count: 1,
            flags: vk::QueueFlags::GRAPHICS,
            video_ops: 0,
        });

        let video = VideoCodecOps(
            queue_families
                .iter()
                .filter(|q| q.video_ops != 0)
                .fold(0, |a, q| a | q.video_ops),
        );
        let encode_extents = if enabled(c"VK_KHR_video_encode_queue") {
            encode_extents(&entry, &raw_instance, pdev, video, &enabled)
        } else {
            VideoEncodeExtents::default()
        };
        // The developer switch: the app sees the GPU without what it hides (FFmpeg's queues stay).
        let switch = std::env::var(HIDE_VULKAN_VIDEO).unwrap_or_default();
        let hidden = VideoCodecOps::hidden_by(&switch);
        if video.0 & hidden != 0 {
            log::warn!(
                "{HIDE_VULKAN_VIDEO}: Vulkan Video hidden from the app: {:?}",
                VideoCodecOps(video.0 & hidden).names()
            );
        }
        let video = VideoCodecOps(video.0 & !hidden);
        let encode_extents = encode_extents.only(video);
        let render_node = if has_ext(c"VK_EXT_physical_device_drm") {
            render_node(&raw_instance, pdev)
        } else {
            None
        };
        let mut dmabuf_import = enabled(c"VK_EXT_image_drm_format_modifier")
            && enabled(c"VK_KHR_external_memory_fd")
            && enabled(c"VK_EXT_external_memory_dma_buf");
        let mut nv12_dmabuf_modifiers = if dmabuf_import {
            nv12_dmabuf_modifiers(&raw_instance, pdev)
        } else {
            Vec::new()
        };
        if hides_dmabufs(&switch) && (dmabuf_import || !nv12_dmabuf_modifiers.is_empty()) {
            log::warn!("{HIDE_VULKAN_VIDEO}: dma-buf sharing hidden from the app");
            nv12_dmabuf_modifiers.clear();
            dmabuf_import = false;
        }

        let mut storage = Box::new(FeatureChain {
            f2: vk::PhysicalDeviceFeatures2::default(),
            v11: vk::PhysicalDeviceVulkan11Features::default().sampler_ycbcr_conversion(want_ycbcr),
            v12: vk::PhysicalDeviceVulkan12Features::default()
                .timeline_semaphore(true)
                .host_query_reset(want_query_reset),
            v13: vk::PhysicalDeviceVulkan13Features::default().synchronization2(want_sync2),
        });
        let s = &mut *storage;
        s.v12.p_next = (&mut s.v13 as *mut vk::PhysicalDeviceVulkan13Features).cast();
        s.v11.p_next = (&mut s.v12 as *mut vk::PhysicalDeviceVulkan12Features).cast();
        s.f2.p_next = (&mut s.v11 as *mut vk::PhysicalDeviceVulkan11Features).cast();
        let features2 = &mut s.f2 as *mut vk::PhysicalDeviceFeatures2<'static>;

        let caps = GpuCaps {
            adapter_name: info.name.clone(),
            driver: info.driver.clone(),
            driver_info: info.driver_info.clone(),
            is_software,
            api_version: (major, minor),
            video,
            encode_extents,
            render_node,
            nv12_dmabuf_modifiers,
            dmabuf_import,
            nv12: features.contains(wgpu::Features::TEXTURE_FORMAT_NV12),
            p010: features.contains(wgpu::Features::TEXTURE_FORMAT_P010),
        };
        log::info!(
            "GPU {} ({} {}), Vulkan {}.{}, video: {:?}, encode extents: {:?}, render node: {:?}, \
             NV12 dma-buf modifiers: {:x?}, dma-buf import: {}",
            caps.adapter_name,
            caps.driver,
            caps.driver_info,
            major,
            minor,
            caps.video.names(),
            caps.encode_extents,
            caps.render_node,
            caps.nv12_dmabuf_modifiers,
            caps.dmabuf_import
        );

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            caps,
            vulkan: VulkanHandles {
                get_instance_proc_addr,
                instance: raw_instance.handle(),
                physical_device: pdev,
                device: raw_device,
                instance_extensions,
                device_extensions,
                queue_families,
                wgpu_queue_family: wgpu_family,
                features2,
                features_storage: storage,
            },
        })
    }

    /// Whether `CLIPRA_ALLOW_SOFTWARE_GPU` asks to accept a software rasterizer (tests, CI).
    pub fn software_allowed_by_env() -> bool {
        std::env::var_os("CLIPRA_ALLOW_SOFTWARE_GPU").is_some_and(|v| v == "1")
    }
}

impl VulkanHandles {
    /// The enabled device extensions as C strings, for FFmpeg.
    pub fn device_extension_ptrs(&self) -> Vec<*const c_char> {
        self.device_extensions.iter().map(|e| e.as_ptr()).collect()
    }

    /// The enabled instance extensions as C strings, for FFmpeg.
    pub fn instance_extension_ptrs(&self) -> Vec<*const c_char> {
        self.instance_extensions
            .iter()
            .map(|e| e.as_ptr())
            .collect()
    }

    /// Keeps the feature chain storage reachable (it backs `features2`).
    pub fn features_storage_len(&self) -> usize {
        std::mem::size_of_val(&*self.features_storage)
    }
}

/// Families other than wgpu's, in index order, with their queue counts.
fn extra_families_order(families: &[(vk::QueueFamilyProperties, u32)]) -> Vec<(u32, u32)> {
    families
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, (p, _))| p.queue_count > 0)
        .map(|(i, (p, _))| (i as u32, p.queue_count))
        .collect()
}

/// The device numbers of the GPU's DRM render node (`VkPhysicalDeviceDrmPropertiesEXT`); `None`
/// when it has none. A listed extension's properties can be read without enabling it (the Vulkan
/// specification, "Extending Physical Device From Device Extensions"), so only call it when the
/// device lists `VK_EXT_physical_device_drm`, as FFmpeg's Vulkan code checks first.
fn render_node(instance: &ash::Instance, pdev: vk::PhysicalDevice) -> Option<(u32, u32)> {
    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    {
        let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
        // SAFETY: a valid physical device that lists VK_EXT_physical_device_drm, so its
        // properties struct may be chained.
        unsafe { instance.get_physical_device_properties2(pdev, &mut props) };
    }
    if drm.has_render != vk::TRUE {
        return None;
    }
    Some((
        u32::try_from(drm.render_major).ok()?,
        u32::try_from(drm.render_minor).ok()?,
    ))
}

/// The DRM format modifiers of NV12 (`VK_FORMAT_G8_B8R8_2PLANE_420_UNORM`) that an image can be
/// created with, copied into and exported as a dma-buf ([`GpuCaps::nv12_dmabuf_modifiers`]):
/// those with exactly the format's two memory planes (a third or fourth plane holds compression
/// metadata, which another API may not read), transfer-destination support, and an exportable
/// dma-buf for a copy destination. The device must have `VK_EXT_image_drm_format_modifier`,
/// `VK_KHR_external_memory_fd` and `VK_EXT_external_memory_dma_buf` enabled.
fn nv12_dmabuf_modifiers(instance: &ash::Instance, pdev: vk::PhysicalDevice) -> Vec<u64> {
    let format = vk::Format::G8_B8R8_2PLANE_420_UNORM;
    let modifiers = {
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        // SAFETY: a valid physical device with the extension enabled; the first call only
        // counts.
        unsafe { instance.get_physical_device_format_properties2(pdev, format, &mut props) };
        let mut all = vec![
            vk::DrmFormatModifierPropertiesEXT::default();
            list.drm_format_modifier_count as usize
        ];
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
            .drm_format_modifier_properties(&mut all);
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        // SAFETY: as above, with room for as many as the first call counted.
        unsafe { instance.get_physical_device_format_properties2(pdev, format, &mut props) };
        let count = list.drm_format_modifier_count as usize;
        all.truncate(count);
        all
    };
    modifiers
        .iter()
        .filter(|m| {
            m.drm_format_modifier_plane_count == 2
                && m.drm_format_modifier_tiling_features
                    .contains(vk::FormatFeatureFlags::TRANSFER_DST)
        })
        .map(|m| m.drm_format_modifier)
        .filter(|&modifier| {
            let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                .drm_format_modifier(modifier)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::TRANSFER_DST)
                .push_next(&mut modifier_info)
                .push_next(&mut external);
            let mut exported = vk::ExternalImageFormatProperties::default();
            let mut props = vk::ImageFormatProperties2::default().push_next(&mut exported);
            // SAFETY: a valid physical device and a well-formed query chain.
            let supported = unsafe {
                instance.get_physical_device_image_format_properties2(pdev, &info, &mut props)
            }
            .is_ok();
            supported
                && exported
                    .external_memory_properties
                    .external_memory_features
                    .contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
        })
        .collect()
}

/// The largest pictures the GPU's video encoders take, per codec it encodes (`ops`) with its
/// extension enabled. Each codec is asked for the 8-bit 4:2:0 profile that FFmpeg's Vulkan
/// encoder picks for NV12 input (libavcodec/vulkan_encode_*.c, `init_profile`): H.264 High, else
/// Main, else Baseline; HEVC Main; AV1 Main.
fn encode_extents(
    entry: &ash::Entry,
    instance: &ash::Instance,
    pdev: vk::PhysicalDevice,
    ops: VideoCodecOps,
    enabled: &dyn Fn(&CStr) -> bool,
) -> VideoEncodeExtents {
    let queue = ash::khr::video_queue::Instance::new(entry, instance);
    let wants = |op: u32, extension: &CStr| ops.has(op) && enabled(extension);
    let h264 = if wants(VideoCodecOps::ENCODE_H264, c"VK_KHR_video_encode_h264") {
        [
            vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
            vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN,
            vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_BASELINE,
        ]
        .into_iter()
        .find_map(|idc| {
            encode_extent(
                &queue,
                pdev,
                vk::VideoCodecOperationFlagsKHR::ENCODE_H264,
                &mut vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(idc),
                &mut vk::VideoEncodeH264CapabilitiesKHR::default(),
            )
        })
    } else {
        None
    };
    let h265 = if wants(VideoCodecOps::ENCODE_H265, c"VK_KHR_video_encode_h265") {
        encode_extent(
            &queue,
            pdev,
            vk::VideoCodecOperationFlagsKHR::ENCODE_H265,
            &mut vk::VideoEncodeH265ProfileInfoKHR::default().std_profile_idc(
                vk::native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN,
            ),
            &mut vk::VideoEncodeH265CapabilitiesKHR::default(),
        )
    } else {
        None
    };
    let av1 = if wants(VideoCodecOps::ENCODE_AV1, c"VK_KHR_video_encode_av1") {
        encode_extent(
            &queue,
            pdev,
            vk::VideoCodecOperationFlagsKHR::from_raw(VideoCodecOps::ENCODE_AV1),
            &mut VideoEncodeAv1ProfileInfo::default(),
            &mut VideoEncodeAv1Capabilities::default(),
        )
    } else {
        None
    };
    VideoEncodeExtents { h264, h265, av1 }
}

/// One codec's [`EncodeExtent`] for an 8-bit 4:2:0 profile. `codec_profile` and `codec_caps`
/// are the codec's `VkVideoEncode*ProfileInfoKHR` and `VkVideoEncode*CapabilitiesKHR`, which
/// the query needs in its chains. `None` when the driver doesn't take the profile.
fn encode_extent<P, C>(
    queue: &ash::khr::video_queue::Instance,
    pdev: vk::PhysicalDevice,
    op: vk::VideoCodecOperationFlagsKHR,
    codec_profile: &mut P,
    codec_caps: &mut C,
) -> Option<EncodeExtent>
where
    P: vk::ExtendsVideoProfileInfoKHR,
    C: vk::ExtendsVideoCapabilitiesKHR,
{
    let profile = vk::VideoProfileInfoKHR::default()
        .video_codec_operation(op)
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
        .chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
        .push_next(codec_profile);
    let mut encode = vk::VideoEncodeCapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push_next(&mut encode)
        .push_next(codec_caps);
    // SAFETY: a valid physical device with the codec's encode extension; the profile chain has
    // the codec's profile struct and the capabilities chain the encode and codec structs that
    // an encode operation needs.
    let result = unsafe {
        (queue.fp().get_physical_device_video_capabilities_khr)(pdev, &profile, &mut caps)
    };
    let max = caps.max_coded_extent;
    if result != vk::Result::SUCCESS {
        log::debug!("no video encode capabilities for {op:?}: {result}");
        return None;
    }
    let granularity = encode.encode_input_picture_granularity;
    Some(EncodeExtent {
        max_width: max.width,
        max_height: max.height,
        granularity_width: granularity.width,
        granularity_height: granularity.height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_a_device() {
        let allow = SharedDevice::software_allowed_by_env();
        match SharedDevice::create(allow) {
            Ok(gpu) => {
                assert!(gpu.caps.api_version >= (1, 3));
                assert!(gpu.vulkan.queue_families.last().unwrap().index == 0);
                println!("{:?} video {:?}", gpu.caps, gpu.caps.video.names());
            }
            // Machines without a GPU (some CI runners) have nothing to test.
            Err(SharedDeviceError::NoAdapter) | Err(SharedDeviceError::SoftwareOnly(_)) => {}
            Err(e) => panic!("{e}"),
        }
    }
}

/// `VkPhysicalDeviceVideoMaintenance2FeaturesKHR`, which ash 0.38 predates.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct VideoMaintenance2Features {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    video_maintenance2: vk::Bool32,
}

impl Default for VideoMaintenance2Features {
    fn default() -> Self {
        Self {
            // VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VIDEO_MAINTENANCE_2_FEATURES_KHR
            s_type: vk::StructureType::from_raw(1_000_586_000),
            p_next: std::ptr::null_mut(),
            video_maintenance2: vk::FALSE,
        }
    }
}

// SAFETY: the struct starts with `sType` and `pNext` like every Vulkan input structure, and the
// specification allows it in both chains.
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for VideoMaintenance2Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for VideoMaintenance2Features {}

/// `VkVideoEncodeAV1ProfileInfoKHR` (VK_KHR_video_encode_av1), which ash 0.38 predates.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct VideoEncodeAv1ProfileInfo {
    s_type: vk::StructureType,
    p_next: *const std::ffi::c_void,
    /// `StdVideoAV1Profile`.
    std_profile: u32,
}

impl Default for VideoEncodeAv1ProfileInfo {
    fn default() -> Self {
        Self {
            // VK_STRUCTURE_TYPE_VIDEO_ENCODE_AV1_PROFILE_INFO_KHR
            s_type: vk::StructureType::from_raw(1_000_513_005),
            p_next: std::ptr::null(),
            // STD_VIDEO_AV1_PROFILE_MAIN
            std_profile: 0,
        }
    }
}

/// `VkVideoEncodeAV1CapabilitiesKHR`, which ash 0.38 predates. The query fills it and needs it
/// in the chain; nothing here reads it, so its 28 32-bit members after `pNext` (`flags` to
/// `stdSyntaxFlags`) are kept as one block.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct VideoEncodeAv1Capabilities {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    members: [u32; 28],
}

impl Default for VideoEncodeAv1Capabilities {
    fn default() -> Self {
        Self {
            // VK_STRUCTURE_TYPE_VIDEO_ENCODE_AV1_CAPABILITIES_KHR
            s_type: vk::StructureType::from_raw(1_000_513_000),
            p_next: std::ptr::null_mut(),
            members: [0; 28],
        }
    }
}

// The size of `VkVideoEncodeAV1CapabilitiesKHR` in vulkan_core.h on 64-bit targets.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<VideoEncodeAv1Capabilities>() == 128);

// SAFETY: both start with `sType` and `pNext` like every Vulkan structure, and the specification
// allows them in these chains (VK_KHR_video_encode_av1).
unsafe impl vk::ExtendsVideoProfileInfoKHR for VideoEncodeAv1ProfileInfo {}
unsafe impl vk::ExtendsVideoCapabilitiesKHR for VideoEncodeAv1Capabilities {}
