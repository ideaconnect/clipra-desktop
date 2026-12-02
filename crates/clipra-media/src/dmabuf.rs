//! Vulkan images of the shared device handed to VA-API as dma-bufs (#53).
//!
//! A VA-API encoder's input frames are NV12 images with a DRM format modifier whose memory FFmpeg
//! makes exportable (`crate::encode`). The engine fills each on the GPU and releases it to the
//! external queue family (`clipra-engine`'s bridge, which waits for that on the CPU). Here each is
//! exported as a DRM PRIME frame: its memory as a dma-buf, the modifier the driver chose, and each
//! plane's offset and row pitch, as FFmpeg exports its own Vulkan frames (a layer per plane, R8
//! and GR88). FFmpeg's VA-API code then creates a surface on it (`av_hwframe_map`).
//!
//! FFmpeg can map a Vulkan frame to VA-API by itself, but its export leaves the frame in a
//! submission's dependencies once the mapping goes, and FFmpeg frees those dependencies when it
//! next allocates a frame, inside the pool's lock that the freed frame goes back through: the
//! thread deadlocks (FFmpeg 9.1, `vulkan_pool_alloc` called under `av_buffer_pool_get`), and
//! after the last frame the dependencies keep the frames context alive. Exported here, the frames
//! go through no FFmpeg submission at all.

use std::ffi::c_void;

use ash::vk;
use ash::vk::Handle;
use clipra_gpu::SharedDevice;
use clipra_platform::Dmabuf;

use crate::error::MediaError;
use crate::frame::Frame;
use crate::sys;

/// A DRM fourcc code (`fourcc_code` of drm_fourcc.h).
const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

/// `DRM_FORMAT_R8` and `DRM_FORMAT_GR88`: NV12's luma and interleaved chroma planes, each a layer
/// of its own, as FFmpeg's Vulkan code exports NV12 (`vulkan_fmt_to_drm`), which FFmpeg's VA-API
/// code takes as NV12.
const DRM_FORMAT_R8: u32 = fourcc(b"R8  ");
const DRM_FORMAT_GR88: u32 = fourcc(b"GR88");

/// Exports Vulkan frames of the shared device as DRM PRIME frames.
pub(crate) struct DmabufExport {
    device: ash::Device,
    memory_fd: ash::khr::external_memory_fd::Device,
    modifier: ash::ext::image_drm_format_modifier::Device,
}

impl DmabufExport {
    /// The functions of `gpu`'s device it needs. Only for a device whose
    /// [`clipra_gpu::GpuCaps::nv12_dmabuf_modifiers`] are not empty: then it has
    /// `VK_KHR_external_memory_fd` and `VK_EXT_image_drm_format_modifier` enabled.
    pub fn new(gpu: &SharedDevice) -> Self {
        let handles = &gpu.vulkan;
        // SAFETY: the handles are `gpu`'s live instance and device. The functions are called only
        // while the encoder that holds them lives, which takes the device to be alive, as its
        // FFmpeg frames on it do.
        unsafe {
            let entry = ash::StaticFn {
                get_instance_proc_addr: handles.get_instance_proc_addr,
            };
            let instance = ash::Instance::load(&entry, handles.instance);
            let device = ash::Device::load(instance.fp_v1_0(), handles.device);
            Self {
                memory_fd: ash::khr::external_memory_fd::Device::new(&instance, &device),
                modifier: ash::ext::image_drm_format_modifier::Device::new(&instance, &device),
                device,
            }
        }
    }

    /// The DRM format modifier the driver chose for `frame`'s image.
    ///
    /// # Safety
    /// As for [`DmabufExport::export`].
    pub unsafe fn modifier(&self, frame: &Frame) -> Result<u64, MediaError> {
        // SAFETY: the caller's promise: `data[0]` is the frame's `AVVkFrame`.
        let image = unsafe {
            let vkf = (*frame.ptr).data[0] as *const sys::AVVkFrame;
            vk::Image::from_raw((*vkf).img[0] as u64)
        };
        let mut props = vk::ImageDrmFormatModifierPropertiesEXT::default();
        // SAFETY: an image with DRM format modifier tiling.
        unsafe {
            self.modifier
                .get_image_drm_format_modifier_properties(image, &mut props)
        }
        .map_err(|e| MediaError::Unsupported(format!("the image's modifier: {e}")))?;
        Ok(props.drm_format_modifier)
    }

    /// `frame` as a DRM PRIME frame (`AV_PIX_FMT_DRM_PRIME`), the same size, which holds the
    /// dma-buf and a reference to `frame` until it is freed, so the image isn't filled again
    /// while VA-API may read it.
    ///
    /// # Safety
    /// `frame` must be an NV12 frame of a Vulkan frames context with DRM format modifier tiling
    /// and dma-buf export, in one image (not disjoint), on this device.
    pub unsafe fn export(&self, frame: &Frame) -> Result<*mut sys::AVFrame, MediaError> {
        let gpu_error = |what: &str, e: vk::Result| MediaError::Unsupported(format!("{what}: {e}"));
        // SAFETY: the caller's promise: `data[0]` is the frame's `AVVkFrame`, whose image and
        // memory stay as they are while the frame lives.
        let (image, memory, size) = unsafe {
            let vkf = (*frame.ptr).data[0] as *const sys::AVVkFrame;
            (
                vk::Image::from_raw((*vkf).img[0] as u64),
                vk::DeviceMemory::from_raw((*vkf).mem[0] as u64),
                (*vkf).size[0],
            )
        };
        let info = vk::MemoryGetFdInfoKHR::default()
            .memory(memory)
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        // SAFETY: memory allocated for dma-buf export (the caller's promise); the new descriptor
        // is ours to close.
        let dmabuf = unsafe { self.memory_fd.get_memory_fd(&info) }
            .map(|fd| unsafe { Dmabuf::from_raw(fd) })
            .map_err(|e| gpu_error("export the image as a dma-buf", e))?;
        // SAFETY: the caller's promise.
        let modifier = unsafe { self.modifier(frame)? };
        // The planes of an image with a modifier are asked by memory plane.
        let plane = |aspect_mask| {
            let subresource = vk::ImageSubresource {
                aspect_mask,
                mip_level: 0,
                array_layer: 0,
            };
            // SAFETY: the image has as many memory planes as NV12 has planes
            // (`GpuCaps::nv12_dmabuf_modifiers` holds only such modifiers).
            unsafe { self.device.get_image_subresource_layout(image, subresource) }
        };
        let planes = [
            (
                DRM_FORMAT_R8,
                plane(vk::ImageAspectFlags::MEMORY_PLANE_0_EXT),
            ),
            (
                DRM_FORMAT_GR88,
                plane(vk::ImageAspectFlags::MEMORY_PLANE_1_EXT),
            ),
        ];

        let mut desc = Box::new(sys::AVDRMFrameDescriptor::default());
        desc.nb_objects = 1;
        desc.objects[0] = sys::AVDRMObjectDescriptor {
            fd: dmabuf.raw(),
            size,
            format_modifier: modifier,
        };
        desc.nb_layers = planes.len() as i32;
        for (layer, (format, layout)) in desc.layers.iter_mut().zip(planes) {
            layer.format = format;
            layer.nb_planes = 1;
            layer.planes[0] = sys::AVDRMPlaneDescriptor {
                object_index: 0,
                offset: layout.offset as _,
                pitch: layout.row_pitch as _,
            };
        }
        let export = Box::into_raw(Box::new(Export {
            desc,
            _dmabuf: dmabuf,
            _frame: frame.clone(),
        }));
        // SAFETY: a new frame whose one buffer owns `export` (freed by `free_export`) and whose
        // data is the descriptor inside it, as FFmpeg's DRM PRIME frames are.
        unsafe {
            let data = (&raw mut *(*export).desc).cast::<u8>();
            let buf = sys::av_buffer_create(
                data,
                std::mem::size_of::<sys::AVDRMFrameDescriptor>(),
                Some(free_export),
                export.cast(),
                0,
            );
            if buf.is_null() {
                drop(Box::from_raw(export));
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            let mut drm = sys::av_frame_alloc();
            if drm.is_null() {
                let mut buf = buf;
                sys::av_buffer_unref(&mut buf);
                return Err(MediaError::Unsupported("out of memory".into()));
            }
            (*drm).format = sys::AVPixelFormat::AV_PIX_FMT_DRM_PRIME.0;
            (*drm).width = frame.width();
            (*drm).height = frame.height();
            (*drm).data[0] = data;
            (*drm).buf[0] = buf;
            let r = sys::av_frame_copy_props(drm, frame.ptr);
            if r < 0 {
                sys::av_frame_free(&mut drm);
                return Err(MediaError::ffmpeg("DRM frame", r));
            }
            Ok(drm)
        }
    }
}

/// What a DRM PRIME frame of [`DmabufExport::export`] holds.
struct Export {
    desc: Box<sys::AVDRMFrameDescriptor>,
    _dmabuf: Dmabuf,
    _frame: Frame,
}

/// The free function of a DRM PRIME frame's buffer: closes the dma-buf and lets the Vulkan frame
/// go back to its pool.
unsafe extern "C" fn free_export(opaque: *mut c_void, _data: *mut u8) {
    // SAFETY: `opaque` is the `Export` given to `av_buffer_create`, freed once, here.
    drop(unsafe { Box::from_raw(opaque.cast::<Export>()) });
}
