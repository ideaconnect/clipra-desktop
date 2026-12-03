//! VA-API's decoded frames into the compositor without a copy (ADR 0004, #33).
//!
//! A VA surface is mapped as a DRM PRIME frame (`Frame::map_drm`, once FFmpeg has waited for its
//! decode): each plane a layer of its own (`R8` and `GR88` for NV12, `R16` and `GR1616` for P010),
//! a dma-buf with the DRM format modifier the VA driver chose, and the plane's offset and pitch in
//! it. [`DmabufImport::import`] makes a Vulkan image of each plane on the shared device with that
//! modifier and layout, imports the dma-buf as its memory, and wraps it as a wgpu texture; wgpu
//! destroys the image and frees the memory when the texture goes, after the GPU work that sampled
//! it. The images start owned by the external queue family in no layout, as FFmpeg's own import
//! makes them; [`acquire`] takes them for wgpu's queue in the sampling layout, which keeps what
//! the VA driver wrote (an acquire from outside Vulkan), ahead of the first work that samples them.
//!
//! The planes are images of their own rather than one NV12 image, as FFmpeg and libplacebo import
//! VA-API's surfaces: drivers import single-plane formats with any modifier they list for them,
//! and the compositor samples the planes as two textures anyway.

use std::collections::HashMap;
use std::sync::Mutex;

use ash::vk;
use clipra_gpu::SharedDevice;
use clipra_media::{Frame, sys};
use clipra_platform::Dmabuf;
use wgpu_hal::vulkan as hal_vk;

use crate::video_import::ImportError;

/// A DRM fourcc code (`fourcc_code` of drm_fourcc.h).
const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

/// The planes of NV12 and P010 as VA-API exports them, a layer each (drm_fourcc.h): luma, then
/// interleaved chroma, U in the low bytes.
const DRM_FORMAT_R8: u32 = fourcc(b"R8  ");
const DRM_FORMAT_GR88: u32 = fourcc(b"GR88");
const DRM_FORMAT_R16: u32 = fourcc(b"R16 ");
const DRM_FORMAT_GR1616: u32 = fourcc(b"GR32");

/// The formats of an imported plane: its Vulkan image's, and the wgpu texture's of the same
/// layout.
type PlaneFormat = (vk::Format, wgpu::TextureFormat);

/// The image formats of a frame's luma and chroma layers (their DRM formats), and whether it is
/// 10-bit; `None` for layers that aren't NV12's or P010's.
fn plane_formats(luma: u32, chroma: u32) -> Option<([PlaneFormat; 2], bool)> {
    use wgpu::TextureFormat as T;
    match (luma, chroma) {
        (DRM_FORMAT_R8, DRM_FORMAT_GR88) => Some((
            [
                (vk::Format::R8_UNORM, T::R8Unorm),
                (vk::Format::R8G8_UNORM, T::Rg8Unorm),
            ],
            false,
        )),
        (DRM_FORMAT_R16, DRM_FORMAT_GR1616) => Some((
            [
                (vk::Format::R16_UNORM, T::R16Unorm),
                (vk::Format::R16G16_UNORM, T::Rg16Unorm),
            ],
            true,
        )),
        _ => None,
    }
}

/// An imported frame's planes, as wgpu textures that own their images and memory.
pub(crate) struct Planes {
    pub y: wgpu::Texture,
    pub uv: wgpu::Texture,
    /// The images, to take from the external queue family before they are sampled ([`acquire`]).
    pub images: [vk::Image; 2],
    pub ten_bit: bool,
    /// The DRM format modifier of the luma plane, for the log.
    pub modifier: u64,
}

/// Imports VA-API's frames on the shared device as dma-bufs.
pub(crate) struct DmabufImport {
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: ash::Device,
    memory_fd: ash::khr::external_memory_fd::Device,
    memory_types: vk::PhysicalDeviceMemoryProperties,
    /// The largest image a plane format takes with a modifier and its number of memory planes,
    /// sampled and imported from a dma-buf (`None`: it doesn't), asked once each.
    takes: Mutex<HashMap<PlaneKind, Option<(u32, u32)>>>,
}

/// A plane's image format, DRM format modifier and number of memory planes.
type PlaneKind = (vk::Format, u64, u32);

impl DmabufImport {
    /// The functions of `gpu`'s device it needs; `None` when the device can't import dma-bufs
    /// (`GpuCaps::dmabuf_import`, which also says the extensions are enabled).
    pub fn new(gpu: &SharedDevice) -> Option<Self> {
        if !gpu.caps.dmabuf_import {
            return None;
        }
        let handles = &gpu.vulkan;
        // SAFETY: the handles are `gpu`'s live instance and device, which the importer that holds
        // this keeps alive (`FrameImporter` holds `gpu`).
        unsafe {
            let entry = ash::StaticFn {
                get_instance_proc_addr: handles.get_instance_proc_addr,
            };
            let instance = ash::Instance::load(&entry, handles.instance);
            let device = ash::Device::load(instance.fp_v1_0(), handles.device);
            let memory_types =
                instance.get_physical_device_memory_properties(handles.physical_device);
            Some(Self {
                memory_fd: ash::khr::external_memory_fd::Device::new(&instance, &device),
                physical_device: handles.physical_device,
                memory_types,
                instance,
                device,
                takes: Mutex::default(),
            })
        }
    }

    /// The planes of `drm`, a DRM PRIME frame of a VA surface (`Frame::map_drm`), as textures on
    /// `gpu`. The caller keeps `drm` until the GPU has finished with them, so the decoder doesn't
    /// decode into the surface meanwhile.
    pub fn import(&self, gpu: &SharedDevice, drm: &Frame) -> Result<Planes, ImportError> {
        let desc = drm.drm().ok_or(ImportError::NotOnGpu)?;
        if desc.nb_layers != 2 {
            return Err(ImportError::Dmabuf(format!(
                "{} layers, not a plane each",
                desc.nb_layers
            )));
        }
        let (formats, ten_bit) = plane_formats(desc.layers[0].format, desc.layers[1].format)
            .ok_or_else(|| {
                ImportError::Dmabuf(format!(
                    "layers {:#x} and {:#x}, not NV12's or P010's",
                    desc.layers[0].format, desc.layers[1].format
                ))
            })?;
        let (width, height) = (drm.width().max(1) as u32, drm.height().max(1) as u32);
        let sizes = [(width, height), (width.div_ceil(2), height.div_ceil(2))];
        let (y, y_image, modifier) = self.plane(gpu, desc, 0, formats[0], sizes[0])?;
        // A failure here drops `y`, and wgpu frees what it imported.
        let (uv, uv_image, _) = self.plane(gpu, desc, 1, formats[1], sizes[1])?;
        Ok(Planes {
            y,
            uv,
            images: [y_image, uv_image],
            ten_bit,
            modifier,
        })
    }

    /// Layer `index` of `desc` as a `width` x `height` texture in `formats`, with its image and
    /// modifier.
    fn plane(
        &self,
        gpu: &SharedDevice,
        desc: &sys::AVDRMFrameDescriptor,
        index: usize,
        (vk_format, format): PlaneFormat,
        (width, height): (u32, u32),
    ) -> Result<(wgpu::Texture, vk::Image, u64), ImportError> {
        let layer = &desc.layers[index];
        let planes = &layer.planes[..layer.nb_planes.clamp(0, 4) as usize];
        let object_index = planes
            .first()
            .map(|p| p.object_index)
            .ok_or_else(|| ImportError::Dmabuf(format!("layer {index} has no planes")))?;
        if object_index < 0
            || object_index >= desc.nb_objects
            || planes.iter().any(|p| p.object_index != object_index)
        {
            return Err(ImportError::Dmabuf(format!(
                "layer {index} spans more than one dma-buf"
            )));
        }
        let object = &desc.objects[object_index as usize];
        let modifier = object.format_modifier;
        if !self.takes(vk_format, modifier, planes.len() as u32, (width, height)) {
            return Err(ImportError::Dmabuf(format!(
                "the GPU doesn't sample {vk_format:?} {width}x{height} with modifier {modifier:#x} \
                 ({} planes) from a dma-buf",
                planes.len()
            )));
        }
        let layouts: Vec<vk::SubresourceLayout> = planes
            .iter()
            .map(|p| vk::SubresourceLayout {
                offset: p.offset as u64,
                size: 0,
                row_pitch: p.pitch as u64,
                array_pitch: 0,
                depth_pitch: 0,
            })
            .collect();
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(modifier)
            .plane_layouts(&layouts);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external)
            .push_next(&mut explicit);
        // SAFETY: a valid device with the extensions enabled (`new`), and a format and modifier
        // it takes for this (`takes`).
        let image = unsafe { self.device.create_image(&info, None) }
            .map_err(|e| gpu_error("create an image on the dma-buf", e))?;
        // SAFETY: the image was just created and has no memory yet.
        let memory = match unsafe { self.bind(image, object) } {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: nothing uses the image.
                unsafe { self.device.destroy_image(image, None) };
                return Err(e);
            }
        };
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let Some(hal_device) = (unsafe { gpu.device.as_hal::<hal_vk::Api>() }) else {
            // SAFETY: nothing uses the image or its memory.
            unsafe {
                self.device.destroy_image(image, None);
                self.device.free_memory(memory, None);
            }
            return Err(ImportError::NotVulkan);
        };
        let hal_desc = wgpu_hal::TextureDescriptor {
            label: Some("decoded plane"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUses::RESOURCE,
            memory_flags: wgpu_hal::MemoryFlags::empty(),
            view_formats: Vec::new(),
        };
        // SAFETY: wgpu owns the image and its memory from here: without a drop callback it
        // destroys the image, and it frees dedicated memory, when the texture goes after the GPU
        // work that used it.
        let hal_texture = unsafe {
            hal_device.texture_from_raw(
                image,
                &hal_desc,
                None,
                hal_vk::TextureMemory::Dedicated(memory),
            )
        };
        drop(hal_device);
        // SAFETY: a texture of this device in the format and size given; wgpu is told it starts
        // in the sampling state, which `acquire` puts it in before the first work that samples
        // it.
        let texture = unsafe {
            gpu.device.create_texture_from_hal::<hal_vk::Api>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("decoded plane"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        };
        Ok((texture, image, modifier))
    }

    /// The dma-buf of `object` imported as `image`'s memory and bound to it, as a dedicated
    /// allocation where the driver asks for one.
    ///
    /// # Safety
    /// `image` must be an image of this device created for dma-buf memory, without memory.
    unsafe fn bind(
        &self,
        image: vk::Image,
        object: &sys::AVDRMObjectDescriptor,
    ) -> Result<vk::DeviceMemory, ImportError> {
        let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        // SAFETY: the descriptor is open while the DRM frame lives (the caller holds it). The
        // import takes the descriptor it is given, so it gets one of its own.
        let fd = unsafe { Dmabuf::duplicate(object.fd) }
            .map_err(|e| ImportError::Dmabuf(format!("duplicate the dma-buf: {e}")))?;
        let mut fd_props = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: a dma-buf descriptor and the matching handle type.
        unsafe {
            self.memory_fd
                .get_memory_fd_properties(handle_type, fd.raw(), &mut fd_props)
        }
        .map_err(|e| gpu_error("read the dma-buf's memory types", e))?;
        let mut dedicated_needs = vk::MemoryDedicatedRequirements::default();
        let mut needs = vk::MemoryRequirements2::default().push_next(&mut dedicated_needs);
        // SAFETY: a valid image (the caller's promise).
        unsafe {
            self.device.get_image_memory_requirements2(
                &vk::ImageMemoryRequirementsInfo2::default().image(image),
                &mut needs,
            )
        };
        let requirements = needs.memory_requirements;
        let types = fd_props.memory_type_bits & requirements.memory_type_bits;
        let type_index = memory_type(&self.memory_types, types).ok_or_else(|| {
            ImportError::Dmabuf("no memory type for the image takes the dma-buf".into())
        })?;
        let dedicated = dedicated_needs.prefers_dedicated_allocation == vk::TRUE
            || dedicated_needs.requires_dedicated_allocation == vk::TRUE;
        // The whole buffer, as VA-API gives its size; some drivers refuse an allocation larger
        // than the buffer they import.
        let size = if object.size > 0 {
            object.size as u64
        } else {
            requirements.size
        };
        let raw = fd.into_raw();
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(handle_type)
            .fd(raw);
        let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut info = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(type_index)
            .push_next(&mut import);
        if dedicated {
            info = info.push_next(&mut dedicated_info);
        }
        // SAFETY: an import of a dma-buf into a memory type its properties allow; on success the
        // descriptor is the memory's.
        let memory = match unsafe { self.device.allocate_memory(&info, None) } {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: a failed import leaves the descriptor ours.
                drop(unsafe { Dmabuf::from_raw(raw) });
                return Err(gpu_error("import the dma-buf", e));
            }
        };
        // SAFETY: the image has no memory yet, and this memory was imported for it.
        if let Err(e) = unsafe { self.device.bind_image_memory(image, memory, 0) } {
            // SAFETY: nothing uses the memory.
            unsafe { self.device.free_memory(memory, None) };
            return Err(gpu_error("bind the dma-buf to the image", e));
        }
        Ok(memory)
    }

    /// Whether a `width` x `height` image in `format` with `modifier` and `planes` memory planes
    /// can be sampled and imported from a dma-buf ([`DmabufImport::takes`]).
    fn takes(&self, format: vk::Format, modifier: u64, planes: u32, size: (u32, u32)) -> bool {
        let largest = *self
            .takes
            .lock()
            .unwrap()
            .entry((format, modifier, planes))
            .or_insert_with(|| self.largest(format, modifier, planes));
        largest.is_some_and(|(width, height)| size.0 <= width && size.1 <= height)
    }

    /// The largest such image the driver takes: `format` lists `modifier` with `planes` memory
    /// planes for sampling, and an image of it can be imported from a dma-buf.
    fn largest(&self, format: vk::Format, modifier: u64, planes: u32) -> Option<(u32, u32)> {
        let listed = format_modifiers(&self.instance, self.physical_device, format)
            .iter()
            .any(|m| {
                m.drm_format_modifier == modifier
                    && m.drm_format_modifier_plane_count == planes
                    && m.drm_format_modifier_tiling_features
                        .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
            });
        if !listed {
            return None;
        }
        let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
            .drm_format_modifier(modifier)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .push_next(&mut modifier_info)
            .push_next(&mut external);
        let mut imported = vk::ExternalImageFormatProperties::default();
        let mut props = vk::ImageFormatProperties2::default().push_next(&mut imported);
        // SAFETY: a valid physical device and a well-formed query chain.
        unsafe {
            self.instance.get_physical_device_image_format_properties2(
                self.physical_device,
                &info,
                &mut props,
            )
        }
        .ok()?;
        let extent = props.image_format_properties.max_extent;
        imported
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
            .then_some((extent.width, extent.height))
    }
}

/// The DRM format modifiers the driver lists for `format`.
fn format_modifiers(
    instance: &ash::Instance,
    pdev: vk::PhysicalDevice,
    format: vk::Format,
) -> Vec<vk::DrmFormatModifierPropertiesEXT> {
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: a valid physical device with the extension enabled; the first call only counts.
    unsafe { instance.get_physical_device_format_properties2(pdev, format, &mut props) };
    let mut all = vec![
        vk::DrmFormatModifierPropertiesEXT::default();
        list.drm_format_modifier_count as usize
    ];
    let mut list =
        vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut all);
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: as above, with room for as many as the first call counted.
    unsafe { instance.get_physical_device_format_properties2(pdev, format, &mut props) };
    let count = list.drm_format_modifier_count as usize;
    all.truncate(count);
    all
}

/// The memory type for an import among `types` (a bit per type): device-local where one is,
/// else the first.
fn memory_type(properties: &vk::PhysicalDeviceMemoryProperties, types: u32) -> Option<u32> {
    let allowed = |i: &u32| types & (1 << i) != 0;
    let count = properties.memory_type_count.min(32);
    (0..count)
        .filter(allowed)
        .find(|&i| {
            properties.memory_types[i as usize]
                .property_flags
                .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        })
        .or_else(|| (0..count).find(allowed))
}

fn gpu_error(what: &str, e: vk::Result) -> ImportError {
    ImportError::Dmabuf(format!("{what}: {e}"))
}

/// The command buffer that takes `images` (imported by [`DmabufImport::import`]) from the external
/// queue family for wgpu's queue (`family`) in the sampling layout, keeping what the VA driver
/// wrote. Submitted ahead of the first work that samples them; the VA driver had finished writing
/// before they were imported (`Frame::map_drm` waits for the decode).
pub(crate) fn acquire(
    gpu: &SharedDevice,
    device: &ash::Device,
    images: &[vk::Image],
) -> wgpu::CommandBuffer {
    let family = gpu.vulkan.wgpu_queue_family;
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("dma-buf acquire"),
        });
    // SAFETY: the images are alive (the frame's textures hold them); the barriers are recorded
    // into wgpu's open command buffer ahead of the passes that sample them, and wgpu was told the
    // textures start in the sampling state.
    unsafe {
        encoder.as_hal_mut::<hal_vk::Api, _, _>(|hal| {
            let Some(hal) = hal else { return };
            let barriers: Vec<vk::ImageMemoryBarrier2> = images
                .iter()
                .map(|&image| {
                    vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::NONE)
                        .src_access_mask(vk::AccessFlags2::NONE)
                        .dst_stage_mask(
                            vk::PipelineStageFlags2::FRAGMENT_SHADER
                                | vk::PipelineStageFlags2::COMPUTE_SHADER,
                        )
                        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                        .dst_queue_family_index(family)
                        .image(image)
                        .subresource_range(vk::ImageSubresourceRange {
                            aspect_mask: vk::ImageAspectFlags::COLOR,
                            base_mip_level: 0,
                            level_count: 1,
                            base_array_layer: 0,
                            layer_count: 1,
                        })
                })
                .collect();
            let info = vk::DependencyInfo::default().image_memory_barriers(&barriers);
            device.cmd_pipeline_barrier2(hal.raw_handle(), &info);
        });
    }
    encoder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// VA-API exports NV12 as `R8` and `GR88` and P010 as `R16` and `GR1616`; each becomes the
    /// plane texture of the same layout that a Vulkan Video frame's planes are viewed as.
    #[test]
    fn layers_become_the_planes_of_nv12_and_p010() {
        assert_eq!(fourcc(b"R8  "), 0x2020_3852, "drm_fourcc.h");
        let (nv12, ten_bit) = plane_formats(DRM_FORMAT_R8, DRM_FORMAT_GR88).unwrap();
        assert!(!ten_bit);
        assert_eq!(
            nv12[0],
            (vk::Format::R8_UNORM, wgpu::TextureFormat::R8Unorm)
        );
        assert_eq!(
            nv12[1],
            (vk::Format::R8G8_UNORM, wgpu::TextureFormat::Rg8Unorm)
        );
        let (p010, ten_bit) = plane_formats(DRM_FORMAT_R16, DRM_FORMAT_GR1616).unwrap();
        assert!(ten_bit);
        assert_eq!(
            p010[0],
            (vk::Format::R16_UNORM, wgpu::TextureFormat::R16Unorm)
        );
        assert_eq!(
            p010[1],
            (vk::Format::R16G16_UNORM, wgpu::TextureFormat::Rg16Unorm)
        );
        // A depth mix, swapped layers, or one composed NV12 layer are not taken.
        assert!(plane_formats(DRM_FORMAT_R8, DRM_FORMAT_GR1616).is_none());
        assert!(plane_formats(DRM_FORMAT_GR88, DRM_FORMAT_R8).is_none());
        assert!(plane_formats(fourcc(b"NV12"), 0).is_none());
    }

    #[test]
    fn imports_prefer_device_local_memory() {
        let mut properties = vk::PhysicalDeviceMemoryProperties {
            memory_type_count: 3,
            ..Default::default()
        };
        properties.memory_types[0].property_flags = vk::MemoryPropertyFlags::HOST_VISIBLE;
        properties.memory_types[1].property_flags = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        properties.memory_types[2].property_flags =
            vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE;
        assert_eq!(memory_type(&properties, 0b111), Some(1));
        assert_eq!(memory_type(&properties, 0b101), Some(2));
        assert_eq!(memory_type(&properties, 0b001), Some(0));
        assert_eq!(memory_type(&properties, 0b1000), None, "past the count");
        assert_eq!(memory_type(&properties, 0), None);
    }
}
