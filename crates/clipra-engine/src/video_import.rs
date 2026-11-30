//! Decoded frames into the compositor without a copy (ADR 0004).
//!
//! A frame decoded by Vulkan Video is an `AVVkFrame` on the shared device. [`import_frame`]
//! waits on the CPU until FFmpeg's decode of it is done, wraps its `VkImage` as a wgpu NV12
//! (8-bit) or P010 (10-bit) texture, and [`GpuFrame::transition`] gives the command buffer that
//! moves the image to the layout for sampling.
//!
//! No semaphore is handed to wgpu's queue: Slint and the export submit to the same queue from
//! other threads, so a pending wait or signal could attach to someone else's submission.
//! Instead the [`GpuFrame`] keeps FFmpeg's frame (and so its image) alive until the GPU work that
//! samples it is done ([`GpuFrame::release_after`]), and FFmpeg only reuses images it gets back.

use std::sync::Arc;

use ash::vk;
use ash::vk::Handle;
use clipra_gpu::SharedDevice;
use clipra_media::{ColorInfo, Frame, sys};
use wgpu_hal::vulkan as hal_vk;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("the frame is not on the GPU")]
    NotOnGpu,
    #[error("unsupported picture format {0}")]
    Format(i32),
    #[error("waiting for the decoder: {0}")]
    Wait(vk::Result),
    #[error("the GPU device is not Vulkan")]
    NotVulkan,
}

/// A decoded picture on the GPU, ready to sample plane by plane.
pub struct GpuFrame {
    pub texture: wgpu::Texture,
    /// The luma plane (`R8Unorm`, or `R16Unorm` for 10 bits).
    pub y: wgpu::TextureView,
    /// The chroma plane (`Rg8Unorm`, or `Rg16Unorm`).
    pub uv: wgpu::TextureView,
    pub ten_bit: bool,
    pub color: ColorInfo,
    pub width: u32,
    pub height: u32,
    pub pts_us: Option<i64>,
    image: vk::Image,
    old_layout: vk::ImageLayout,
    frame: Option<Frame>,
}

impl GpuFrame {
    /// The command buffer that moves the image from the decoder's layout to the sampling
    /// layout, to submit before (or in the same `submit` ahead of) the first work that samples
    /// the frame; `None` once that is done. wgpu does not allow raw commands and its own in one
    /// encoder, so the move has an encoder of its own.
    pub fn transition(&mut self, importer: &FrameImporter) -> Option<wgpu::CommandBuffer> {
        if self.old_layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
            return None;
        }
        let image = self.image;
        let old_layout = self.old_layout;
        let device = &importer.raw;
        let mut encoder =
            importer
                .gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("frame layout"),
                });
        // SAFETY: the image is alive (we hold its frame); the barrier is recorded into wgpu's
        // open command buffer ahead of the passes that sample it, and wgpu was told the
        // texture starts in the sampling state.
        unsafe {
            encoder.as_hal_mut::<hal_vk::Api, _, _>(|hal| {
                let Some(hal) = hal else { return };
                let barrier = vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(
                        vk::PipelineStageFlags2::FRAGMENT_SHADER
                            | vk::PipelineStageFlags2::COMPUTE_SHADER,
                    )
                    .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                    .old_layout(old_layout)
                    .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    });
                let barriers = [barrier];
                let info = vk::DependencyInfo::default().image_memory_barriers(&barriers);
                device.cmd_pipeline_barrier2(hal.raw_handle(), &info);
            });
        }
        self.old_layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        Some(encoder.finish())
    }

    /// Hands the frame back to FFmpeg once the GPU has finished the work submitted so far.
    pub fn release_after(self, queue: &wgpu::Queue) {
        queue.on_submitted_work_done(move || drop(self));
    }
}

/// Imports frames decoded on the shared device.
pub struct FrameImporter {
    gpu: Arc<SharedDevice>,
    raw: ash::Device,
}

impl FrameImporter {
    pub fn new(gpu: Arc<SharedDevice>) -> Result<Self, ImportError> {
        let raw = unsafe { gpu.device.as_hal::<hal_vk::Api>() }
            .ok_or(ImportError::NotVulkan)?
            .raw_device()
            .clone();
        Ok(Self { gpu, raw })
    }

    /// Wraps a frame decoded on the shared device as a wgpu texture. Blocks until the decode
    /// is done.
    pub fn import(&self, frame: Frame) -> Result<GpuFrame, ImportError> {
        import_frame(&self.gpu, &self.raw, frame)
    }
}

fn import_frame(
    gpu: &Arc<SharedDevice>,
    raw: &ash::Device,
    frame: Frame,
) -> Result<GpuFrame, ImportError> {
    let vk_frame = frame.vk().ok_or(ImportError::NotOnGpu)?;
    let picture = frame.picture_format();
    let (format, ten_bit) = match picture {
        sys::AVPixelFormat::AV_PIX_FMT_NV12 => (wgpu::TextureFormat::NV12, false),
        sys::AVPixelFormat::AV_PIX_FMT_P010LE => (wgpu::TextureFormat::P010, true),
        other => return Err(ImportError::Format(other.0)),
    };
    let (image, layout, semaphore, value) = vk_frame.with_locked(|vkf| {
        let state = (
            vkf.img[0] as u64,
            vkf.layout[0].0,
            vkf.sem[0] as u64,
            vkf.sem_value[0],
        );
        // From here on the image is ours to sample: say so to FFmpeg, which transitions it from
        // this layout when it decodes into it again.
        vkf.layout[0] =
            sys::VkImageLayout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL.as_raw() as u32);
        vkf.access[0] = vk::AccessFlags2::SHADER_SAMPLED_READ.as_raw();
        state
    });
    let (image, layout, semaphore) = (
        vk::Image::from_raw(image),
        vk::ImageLayout::from_raw(layout as i32),
        vk::Semaphore::from_raw(semaphore),
    );

    let hal_device = unsafe { gpu.device.as_hal::<hal_vk::Api>() }.ok_or(ImportError::NotVulkan)?;

    // Wait until the decoder has written the picture.
    let semaphores = [semaphore];
    let values = [value];
    let wait = vk::SemaphoreWaitInfo::default()
        .semaphores(&semaphores)
        .values(&values);
    unsafe { raw.wait_semaphores(&wait, 5_000_000_000) }.map_err(ImportError::Wait)?;

    let (width, height) = (frame.width() as u32, frame.height() as u32);
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu_hal::TextureDescriptor {
        label: Some("decoded frame"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu_hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    // SAFETY: FFmpeg owns the image and its memory; the drop callback leaves both alone, and
    // the frame that keeps them alive is held by the returned GpuFrame.
    let hal_texture = unsafe {
        hal_device.texture_from_raw(
            image,
            &hal_desc,
            Some(Box::new(|| {})),
            hal_vk::TextureMemory::External,
        )
    };
    drop(hal_device);
    let texture = unsafe {
        gpu.device.create_texture_from_hal::<hal_vk::Api>(
            hal_texture,
            &wgpu::TextureDescriptor {
                label: Some("decoded frame"),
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
    let (y_format, uv_format) = if ten_bit {
        (
            wgpu::TextureFormat::R16Unorm,
            wgpu::TextureFormat::Rg16Unorm,
        )
    } else {
        (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
    };
    let y = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("luma"),
        format: Some(y_format),
        aspect: wgpu::TextureAspect::Plane0,
        ..Default::default()
    });
    let uv = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("chroma"),
        format: Some(uv_format),
        aspect: wgpu::TextureAspect::Plane1,
        ..Default::default()
    });
    Ok(GpuFrame {
        texture,
        y,
        uv,
        ten_bit,
        color: frame.color(),
        width,
        height,
        pts_us: frame.pts_us(),
        image,
        old_layout: layout,
        frame: Some(frame),
    })
}

impl Drop for GpuFrame {
    fn drop(&mut self) {
        // The texture view and texture go first (fields), then the frame returns to FFmpeg.
        self.frame.take();
    }
}
