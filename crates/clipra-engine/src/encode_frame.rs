//! From a rendered frame to an encoder's input (ADR 0004): a compute pass converts the RGBA
//! picture to NV12 (BT.709, limited range, the format every export encoder takes) in a buffer,
//! then, for a frame on the GPU (a Vulkan encoder's, or a VA-API encoder's that it maps as a
//! dma-buf, #53), a raw copy puts the planes into the frame's image on the same device, at its
//! top left (a VA-API encoder's image may be larger than the picture); for a frame in memory (a
//! software encoder's, or a VA-API encoder's where the GPU shares no dma-bufs) the NV12 is read
//! back into it (as it is for VA-API, which uploads it; planar 4:2:0 for software encoders).
//!
//! As for decoding (docs/spikes/m1-shared-device.md), no semaphore goes to the shared queue:
//! the copy is waited for on the CPU before FFmpeg encodes the frame. A VA-API encoder's image is
//! shared with the VA driver as a dma-buf, so the copy also takes it from the external queue
//! family and releases it back afterwards (`VkFrameRef::is_dmabuf`); the wait on the CPU is what
//! the VA driver needs before it reads, and FFmpeg's encoder lets a surface go only once it has
//! encoded it, so the image is not written while it is read.

use std::sync::Arc;

use ash::vk;
use ash::vk::Handle;
use clipra_gpu::SharedDevice;
use clipra_media::{Frame, sys};
use wgpu_hal::vulkan as hal_vk;

const SHADER: &str = r#"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> out: array<u32>;

struct Size { width: u32, height: u32 };
@group(0) @binding(2) var<uniform> size: Size;

fn luma(c: vec3f) -> f32 {
    return 16.0 + 219.0 * dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn rgb(x: u32, y: u32) -> vec3f {
    let p = vec2i(i32(min(x, size.width - 1u)), i32(min(y, size.height - 1u)));
    return clamp(textureLoad(picture, p, 0).rgb, vec3f(0.0), vec3f(1.0));
}

// One invocation writes four luma bytes (one u32) of row y; the second half of the grid
// writes four chroma bytes (two Cb/Cr pairs) of chroma row y.
@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let words_per_row = size.width / 4u;
    let x4 = id.x;
    if (x4 >= words_per_row) { return; }
    let y = id.y;
    if (y < size.height) {
        var word = 0u;
        for (var i = 0u; i < 4u; i++) {
            let v = u32(round(luma(rgb(x4 * 4u + i, y))));
            word |= (v & 0xffu) << (8u * i);
        }
        out[y * words_per_row + x4] = word;
    } else {
        let cy = y - size.height;
        if (cy >= size.height / 2u) { return; }
        var word = 0u;
        for (var i = 0u; i < 2u; i++) {
            let x = x4 * 4u + i * 2u;
            let avg = (rgb(x, cy * 2u) + rgb(x + 1u, cy * 2u) + rgb(x, cy * 2u + 1u) + rgb(x + 1u, cy * 2u + 1u)) * 0.25;
            let yy = dot(avg, vec3f(0.2126, 0.7152, 0.0722));
            let cb = 128.0 + 224.0 * (avg.b - yy) / 1.8556;
            let cr = 128.0 + 224.0 * (avg.r - yy) / 1.5748;
            let pair = (u32(round(cb)) & 0xffu) | ((u32(round(cr)) & 0xffu) << 8u);
            word |= pair << (16u * i);
        }
        out[size.height * words_per_row + cy * words_per_row + x4] = word;
    }
}
"#;

/// Fills encoder input frames from rendered pictures.
pub struct EncodeBridge {
    gpu: Arc<SharedDevice>,
    raw: ash::Device,
    /// The queue family that owns FFmpeg's images when no other driver has them
    /// ([`home_queue_family`]).
    home: u32,
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    buffer: Option<(u32, u32, wgpu::Buffer, wgpu::Buffer)>,
}

#[derive(Debug, thiserror::Error)]
pub enum EncodeBridgeError {
    #[error("the width {0} is not a multiple of 4")]
    Width(u32),
    #[error("the GPU device is not Vulkan")]
    NotVulkan,
    #[error("GPU: {0}")]
    Gpu(String),
}

impl EncodeBridge {
    pub fn new(gpu: Arc<SharedDevice>) -> Result<Self, EncodeBridgeError> {
        let raw = unsafe { gpu.device.as_hal::<hal_vk::Api>() }
            .ok_or(EncodeBridgeError::NotVulkan)?
            .raw_device()
            .clone();
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rgba_to_nv12"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
        let layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rgba_to_nv12"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let pipeline_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("rgba_to_nv12"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("rgba_to_nv12"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
        let home = home_queue_family(&gpu);
        Ok(Self {
            gpu,
            raw,
            home,
            pipeline,
            layout,
            buffer: None,
        })
    }

    /// The NV12 buffer for `width` x `height` (and a readback twin for software encoders).
    fn buffers(&mut self, width: u32, height: u32) -> (wgpu::Buffer, wgpu::Buffer) {
        if let Some((w, h, b, r)) = &self.buffer
            && (*w, *h) == (width, height)
        {
            return (b.clone(), r.clone());
        }
        let size = width as u64 * height as u64 * 3 / 2;
        let make = |label, usage| {
            self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let nv12 = make(
            "nv12",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let readback = make(
            "nv12 readback",
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        self.buffer = Some((width, height, nv12.clone(), readback.clone()));
        (nv12, readback)
    }

    /// Converts `picture` (any float or unorm RGBA format, at the encoder's size) into `frame`,
    /// an input frame from `VideoEncoder::input_frame`, and waits until it is written.
    pub fn fill(
        &mut self,
        picture: &wgpu::TextureView,
        size: (u32, u32),
        frame: &Frame,
    ) -> Result<(), EncodeBridgeError> {
        let (width, height) = size;
        if width % 4 != 0 {
            return Err(EncodeBridgeError::Width(width));
        }
        let (nv12, readback) = self.buffers(width, height);
        let device = &self.gpu.device;
        let mut uniform = [0u8; 8];
        uniform[..4].copy_from_slice(&width.to_le_bytes());
        uniform[4..].copy_from_slice(&height.to_le_bytes());
        let size_buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("nv12 size"),
                contents: &uniform,
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rgba_to_nv12"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(picture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: nv12.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: size_buffer.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nv12"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups((width / 4).div_ceil(64), height + height / 2, 1);
        }
        let on_gpu = frame.is_vulkan();
        if !on_gpu {
            encoder.copy_buffer_to_buffer(&nv12, 0, &readback, 0, readback.size());
        }
        let mut buffers = vec![encoder.finish()];
        if let Some(vk_frame) = frame.vk() {
            buffers.push(self.copy_into_image(&nv12, width, height, &vk_frame)?);
        }
        let index = self.gpu.queue.submit(buffers);
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| EncodeBridgeError::Gpu(e.to_string()))?;
        if !on_gpu {
            write_into_memory(&readback, device, width, height, frame)?;
        }
        Ok(())
    }

    fn copy_into_image(
        &self,
        nv12: &wgpu::Buffer,
        width: u32,
        height: u32,
        vk_frame: &clipra_media::VkFrameRef<'_>,
    ) -> Result<wgpu::CommandBuffer, EncodeBridgeError> {
        let raw_buffer = unsafe { nv12.as_hal::<hal_vk::Api>() }
            .map(|b| unsafe { b.raw_handle() })
            .ok_or(EncodeBridgeError::NotVulkan)?;
        let shared = vk_frame.is_dmabuf();
        let (image, old_layout, owner) = vk_frame.with_locked(|vkf| {
            let state = (
                vk::Image::from_raw(vkf.img[0] as u64),
                vk::ImageLayout::from_raw(vkf.layout[0].0 as i32),
                vkf.queue_family[0],
            );
            // A shared image is the VA driver's again after the copy, in the general layout.
            let (layout, owner) = if shared {
                (vk::ImageLayout::GENERAL, vk::QUEUE_FAMILY_EXTERNAL)
            } else {
                (vk::ImageLayout::TRANSFER_DST_OPTIMAL, state.2)
            };
            vkf.layout[0] = sys::VkImageLayout(sys::enum_raw(i64::from(layout.as_raw())));
            vkf.queue_family[0] = owner;
            // The copy waits for FFmpeg's last use of the image and signals the frame's
            // semaphore at the next value, which FFmpeg's encode waits for: that wait makes our
            // writes visible to the encode queue. So nothing is left for FFmpeg's barrier to
            // flush; saying TRANSFER_WRITE would make it name a transfer access on the encode
            // queue, which has no transfer stage.
            vkf.access[0] = vk::AccessFlags2::NONE.as_raw();
            let (semaphore, value) = (vk::Semaphore::from_raw(vkf.sem[0] as u64), vkf.sem_value[0]);
            vkf.sem_value[0] = value + 1;
            if let Some(hal) = unsafe { self.gpu.queue.as_hal::<hal_vk::Api>() } {
                hal.add_wait_semaphore(
                    semaphore,
                    Some(value),
                    vk::PipelineStageFlags::ALL_COMMANDS,
                );
                hal.add_signal_semaphore(semaphore, Some(value + 1));
            }
            state
        });
        // Taken from the VA driver, where the last copy left it.
        let (from, to) = if owner == vk::QUEUE_FAMILY_EXTERNAL {
            (vk::QUEUE_FAMILY_EXTERNAL, self.home)
        } else {
            (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED)
        };
        let home = self.home;
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nv12 copy"),
            });
        let raw = &self.raw;
        unsafe {
            encoder.as_hal_mut::<hal_vk::Api, _, _>(|hal| {
                let Some(hal) = hal else { return };
                let cmd = hal.raw_handle();
                let buffer_barrier = vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(raw_buffer)
                    .offset(0)
                    .size(vk::WHOLE_SIZE);
                let image_barrier = vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .old_layout(old_layout)
                    .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .src_queue_family_index(from)
                    .dst_queue_family_index(to)
                    .image(image)
                    .subresource_range(WHOLE_IMAGE);
                let buffers = [buffer_barrier];
                let images = [image_barrier];
                let dep = vk::DependencyInfo::default()
                    .buffer_memory_barriers(&buffers)
                    .image_memory_barriers(&images);
                raw.cmd_pipeline_barrier2(cmd, &dep);
                let plane = |aspect, offset, w, h| {
                    vk::BufferImageCopy::default()
                        .buffer_offset(offset)
                        .buffer_row_length(w)
                        .buffer_image_height(h)
                        .image_subresource(vk::ImageSubresourceLayers {
                            aspect_mask: aspect,
                            mip_level: 0,
                            base_array_layer: 0,
                            layer_count: 1,
                        })
                        .image_extent(vk::Extent3D {
                            width: w,
                            height: h,
                            depth: 1,
                        })
                };
                let regions = [
                    plane(vk::ImageAspectFlags::PLANE_0, 0, width, height),
                    plane(
                        vk::ImageAspectFlags::PLANE_1,
                        width as u64 * height as u64,
                        width / 2,
                        height / 2,
                    ),
                ];
                raw.cmd_copy_buffer_to_image(
                    cmd,
                    raw_buffer,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &regions,
                );
                if shared {
                    // Back to the VA driver: the release makes the copy's writes available to it.
                    let release = [vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::COPY)
                        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                        .dst_stage_mask(vk::PipelineStageFlags2::NONE)
                        .dst_access_mask(vk::AccessFlags2::NONE)
                        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .src_queue_family_index(home)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                        .image(image)
                        .subresource_range(WHOLE_IMAGE)];
                    raw.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().image_memory_barriers(&release),
                    );
                }
            });
        }
        Ok(encoder.finish())
    }
}

/// The one mip level and layer of an encoder's image, every plane.
const WHOLE_IMAGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// The queue family that owns FFmpeg's images when no other driver has them, for the barriers
/// that take an image from the external queue family and give it back: FFmpeg shares its images
/// between the queue families it is given when they are more than one (`img_qfs` in
/// hwcontext_vulkan.c), and `HwDevice::vulkan` gives it every family of the device, so then the
/// owner is no one family (`VK_QUEUE_FAMILY_IGNORED`); otherwise the one family owns them.
fn home_queue_family(gpu: &SharedDevice) -> u32 {
    let mut families: Vec<u32> = gpu.vulkan.queue_families.iter().map(|q| q.index).collect();
    families.sort_unstable();
    families.dedup();
    match families[..] {
        [one] => one,
        _ => vk::QUEUE_FAMILY_IGNORED,
    }
}

/// Writes NV12 from the readback buffer into a frame in memory: NV12 frames (VA-API encoders)
/// take it as it is, row by row; YUV 4:2:0 frames (software encoders) get the chroma split into
/// its two planes.
fn write_into_memory(
    readback: &wgpu::Buffer,
    device: &wgpu::Device,
    width: u32,
    height: u32,
    frame: &Frame,
) -> Result<(), EncodeBridgeError> {
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| EncodeBridgeError::Gpu(e.to_string()))?;
    {
        let data = readback
            .slice(..)
            .get_mapped_range()
            .map_err(|e| EncodeBridgeError::Gpu(e.to_string()))?;
        let (w, h) = (width as usize, height as usize);
        let nv12 = frame.format() == sys::AVPixelFormat::AV_PIX_FMT_NV12;
        unsafe {
            let f = frame.raw();
            for row in 0..h {
                let dst = (*f).data[0].add(row * (*f).linesize[0] as usize);
                std::ptr::copy_nonoverlapping(data[row * w..].as_ptr(), dst, w);
            }
            let uv = &data[w * h..];
            for row in 0..h / 2 {
                if nv12 {
                    let dst = (*f).data[1].add(row * (*f).linesize[1] as usize);
                    std::ptr::copy_nonoverlapping(uv[row * w..].as_ptr(), dst, w);
                    continue;
                }
                let u = (*f).data[1].add(row * (*f).linesize[1] as usize);
                let v = (*f).data[2].add(row * (*f).linesize[2] as usize);
                for col in 0..w / 2 {
                    *u.add(col) = uv[row * w + col * 2];
                    *v.add(col) = uv[row * w + col * 2 + 1];
                }
            }
        }
    }
    readback.unmap();
    Ok(())
}
