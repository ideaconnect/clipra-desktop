//! Decoded frames into the compositor without a copy (ADR 0004).
//!
//! A frame decoded by Vulkan Video is an `AVVkFrame` on the shared device. [`import_frame`]
//! waits on the CPU until FFmpeg's decode of it is done, wraps its `VkImage` as a wgpu NV12
//! (8-bit) or P010 (10-bit) texture, and [`GpuFrame::transition`] gives the command buffer that
//! moves the image to the layout for sampling. A frame decoded by VA-API (#33) is imported as
//! dma-bufs, a Vulkan image per plane (`crate::dmabuf_import`), which the first
//! [`GpuFrame::transition`] takes from the external queue family; where the GPU can't import it,
//! it is copied through memory and uploaded. [`FrameImporter::import`] takes either, and frames
//! decoded in software, which it uploads ([`upload_frame`]).
//!
//! The [`GpuFrame`] keeps FFmpeg's frame (and so its image) alive until the GPU work that
//! samples it is done ([`GpuFrame::release_after`]), so FFmpeg doesn't decode into it again. It
//! may still read it as a reference picture meanwhile (when the decoder's output images are its
//! references), so every submission that samples the frame follows FFmpeg's `AVVkFrame`
//! contract ([`GpuFrame::transition`]): under the frame's lock it waits for FFmpeg's last use
//! (on the host, and in the submission, which makes the decoder's writes visible to our queue),
//! records the layout it moves the image to, and signals the frame's semaphore at the next value
//! with the submission, which FFmpeg's next use waits for.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ash::vk;
use ash::vk::Handle;
use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::{Planes, Primaries, Transfer, YuvColor, YuvMatrix, YuvRange};
use clipra_media::{ColorInfo, Frame, sys};
use wgpu_hal::vulkan as hal_vk;

use crate::dmabuf_import::{self, DmabufImport};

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
    #[error("sharing a VA-API frame: {0}")]
    Dmabuf(String),
    #[error("copying a VA-API frame to memory: {0}")]
    Download(String),
}

/// A decoded picture on the GPU, ready to sample plane by plane.
pub struct GpuFrame {
    pub texture: wgpu::Texture,
    /// The luma plane (`R8Unorm`, or `R16Unorm` for 10 bits), read through [`GpuFrame::planes`].
    y: wgpu::TextureView,
    /// The chroma plane (`Rg8Unorm`, or `Rg16Unorm`).
    uv: wgpu::TextureView,
    pub ten_bit: bool,
    pub color: ColorInfo,
    /// The picture's size. Vulkan Video's image can hold more than it (`Planes`).
    pub width: u32,
    pub height: u32,
    pub pts_us: Option<i64>,
    /// Clockwise rotation (0, 90, 180, 270) that shows the picture upright, from its stream.
    pub rotation: i32,
    image: vk::Image,
    /// FFmpeg's timeline semaphore for the image.
    semaphore: vk::Semaphore,
    /// The images of a VA-API frame's planes until the first [`GpuFrame::transition`] takes them
    /// from the external queue family.
    foreign: Option<[vk::Image; 2]>,
    /// The decoder's picture, held until the GPU has finished with it: a Vulkan Video frame, or a
    /// VA surface mapped as dma-bufs.
    frame: Option<Frame>,
}

impl GpuFrame {
    /// The planes with the picture's size, for the shaders that sample them.
    pub fn planes(&self) -> Planes<'_> {
        Planes {
            y: &self.y,
            uv: &self.uv,
            picture: [self.width, self.height],
        }
    }

    /// Call right before each submission that samples the frame (on the same thread, so it is
    /// that submission): waits for FFmpeg's last use of the image, tells FFmpeg the image is
    /// sampled until the semaphore's next value, which the next submission signals, and gives
    /// the command buffer that moves the image to the sampling layout when it isn't there,
    /// to submit ahead of the work that samples it. wgpu does not allow raw commands and its
    /// own in one encoder, so the move has an encoder of its own.
    ///
    /// The signal attaches to the queue's next submission; another thread submitting in the
    /// instant between would carry it a little early.
    ///
    /// A VA-API frame's planes are taken from the external queue family the first time, and are
    /// left in the sampling layout after.
    pub fn transition(&mut self, importer: &FrameImporter) -> Option<wgpu::CommandBuffer> {
        if let Some(images) = self.foreign.take() {
            return Some(dmabuf_import::acquire(
                &importer.gpu,
                &importer.raw,
                &images,
            ));
        }
        let vk_frame = self.frame.as_ref()?.vk()?;
        let raw = &importer.raw;
        let semaphore = self.semaphore;
        let queue = &importer.gpu.queue;
        let current = vk_frame.with_locked(|vkf| {
            let value = vkf.sem_value[0];
            let semaphores = [semaphore];
            let values = [value];
            let wait = vk::SemaphoreWaitInfo::default()
                .semaphores(&semaphores)
                .values(&values);
            if let Err(e) = unsafe { raw.wait_semaphores(&wait, 5_000_000_000) } {
                log::warn!("waiting for the decoder's use of a frame: {e}");
            }
            let current = vk::ImageLayout::from_raw(
                i32::try_from(sys::enum_value(vkf.layout[0].0)).unwrap_or(0),
            );
            vkf.layout[0] = sys::VkImageLayout(sys::enum_raw(i64::from(
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL.as_raw(),
            )));
            vkf.access[0] = vk::AccessFlags2::SHADER_SAMPLED_READ.as_raw();
            vkf.sem_value[0] = value + 1;
            if let Some(hal) = unsafe { queue.as_hal::<hal_vk::Api>() } {
                // The wait makes the decoder's writes visible to this queue (a wait on the host
                // only orders the work), and the signal tells FFmpeg when we are done with it.
                hal.add_wait_semaphore(
                    semaphore,
                    Some(value),
                    vk::PipelineStageFlags::ALL_COMMANDS,
                );
                hal.add_signal_semaphore(semaphore, Some(value + 1));
            }
            current
        });
        if current == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
            return None;
        }
        let image = self.image;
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
                    .old_layout(current)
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
        Some(encoder.finish())
    }

    /// How [`YuvToRgb`](clipra_gpu::nv12::YuvToRgb) reads the frame: its matrix, range, depth
    /// and, for HDR, the transfer and primaries its SDR picture is tone-mapped from.
    pub fn yuv_color(&self) -> YuvColor {
        yuv_color(&self.color, self.height, self.ten_bit)
    }

    /// A frame of planes of its own, as an upload has them: `y` and `uv` (half its size) in
    /// any sampleable formats. A copy of a decoded frame that a reader keeps (`backwards`).
    pub(crate) fn of_planes(
        y: wgpu::Texture,
        uv: &wgpu::Texture,
        ten_bit: bool,
        color: ColorInfo,
        pts_us: Option<i64>,
        rotation: i32,
    ) -> Self {
        Self {
            y: y.create_view(&Default::default()),
            uv: uv.create_view(&Default::default()),
            width: y.width(),
            height: y.height(),
            texture: y,
            ten_bit,
            color,
            pts_us,
            rotation,
            image: vk::Image::null(),
            semaphore: vk::Semaphore::null(),
            foreign: None,
            frame: None,
        }
    }

    /// Whether the frame is the decoder's picture on the GPU, sampled where it was decoded
    /// (Vulkan Video's image, or VA-API's surface imported as dma-bufs), which its decoder needs
    /// back; not an upload or a copy of its own.
    pub fn is_decoders(&self) -> bool {
        self.frame.is_some()
    }

    /// Hands the frame back to FFmpeg once the GPU has finished the work submitted so far. wgpu
    /// notices that only at the next submission or poll, so a reader that gives pictures back
    /// while nobody draws has to poll.
    pub fn release_after(self, queue: &wgpu::Queue) {
        queue.on_submitted_work_done(move || drop(self));
    }
}

/// Puts decoded frames on the shared device.
pub struct FrameImporter {
    gpu: Arc<SharedDevice>,
    raw: ash::Device,
    /// VA-API's frames as dma-bufs, where the GPU imports them (`GpuCaps::dmabuf_import`).
    dmabuf: Option<DmabufImport>,
    /// Whether the first VA-API frame's way to the GPU was logged, and the first failure.
    logged_import: AtomicBool,
    logged_refusal: AtomicBool,
}

impl FrameImporter {
    pub fn new(gpu: Arc<SharedDevice>) -> Result<Self, ImportError> {
        let raw = unsafe { gpu.device.as_hal::<hal_vk::Api>() }
            .ok_or(ImportError::NotVulkan)?
            .raw_device()
            .clone();
        let dmabuf = DmabufImport::new(&gpu);
        Ok(Self {
            gpu,
            raw,
            dmabuf,
            logged_import: AtomicBool::new(false),
            logged_refusal: AtomicBool::new(false),
        })
    }

    /// A decoded frame on the GPU, ready to sample plane by plane: a Vulkan Video frame wrapped
    /// as a texture, a VA-API frame imported as dma-bufs (or, where the GPU can't import it,
    /// copied through memory), a frame in memory uploaded. Blocks until the decode is done.
    pub fn import(&self, frame: Frame) -> Result<GpuFrame, ImportError> {
        if frame.is_vulkan() {
            import_frame(&self.gpu, &self.raw, frame)
        } else if frame.is_vaapi() {
            self.import_vaapi(frame)
        } else {
            upload_frame(&self.gpu, &frame)
        }
    }

    /// A VA-API frame's planes imported as dma-bufs, without a copy; else copied to memory and
    /// uploaded, which the log says the first time.
    fn import_vaapi(&self, frame: Frame) -> Result<GpuFrame, ImportError> {
        let shared = match &self.dmabuf {
            Some(dmabuf) => self.import_dmabuf(dmabuf, &frame),
            None => Err(ImportError::Dmabuf(
                "the GPU doesn't import dma-bufs".to_string(),
            )),
        };
        match shared {
            Ok(gpu_frame) => return Ok(gpu_frame),
            Err(e) if !self.logged_refusal.swap(true, Ordering::Relaxed) => {
                log::warn!("VA-API frames are copied through memory: {e}");
            }
            Err(_) => {}
        }
        let in_memory = frame
            .download()
            .map_err(|e| ImportError::Download(e.to_string()))?;
        upload_frame(&self.gpu, &in_memory)
    }

    fn import_dmabuf(&self, dmabuf: &DmabufImport, frame: &Frame) -> Result<GpuFrame, ImportError> {
        let drm = frame
            .map_drm()
            .map_err(|e| ImportError::Dmabuf(e.to_string()))?;
        let planes = dmabuf.import(&self.gpu, &drm)?;
        if !self.logged_import.swap(true, Ordering::Relaxed) {
            log::info!(
                "VA-API frames imported as dma-bufs without a copy (modifier {:#x})",
                planes.modifier
            );
        }
        let (width, height) = (planes.y.width(), planes.y.height());
        Ok(GpuFrame {
            y: planes.y.create_view(&Default::default()),
            uv: planes.uv.create_view(&Default::default()),
            texture: planes.y,
            ten_bit: planes.ten_bit,
            color: frame.color(),
            width,
            height,
            pts_us: frame.pts_us(),
            rotation: 0,
            image: vk::Image::null(),
            semaphore: vk::Semaphore::null(),
            foreign: Some(planes.images),
            frame: Some(drm),
        })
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
    let (image, semaphore, value) =
        vk_frame.with_locked(|vkf| (vkf.img[0] as u64, vkf.sem[0] as u64, vkf.sem_value[0]));
    let (image, semaphore) = (
        vk::Image::from_raw(image),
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
    // The image has the stored size, which is at least the picture's: the planes' size is what
    // the shaders take the picture's share of it from.
    let (stored_width, stored_height) = vk_frame.stored_size();
    let size = wgpu::Extent3d {
        width: stored_width,
        height: stored_height,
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
        rotation: 0,
        image,
        semaphore,
        foreign: None,
        frame: Some(frame),
    })
}

/// Uploads a frame decoded in software (the fallback path, and CI without video queues) as the
/// same two planes a GPU frame has: 8-bit pictures as `R8`/`Rg8`, 10-bit ones as `R16`/`Rg16`.
pub fn upload_frame(gpu: &SharedDevice, frame: &Frame) -> Result<GpuFrame, ImportError> {
    use sys::AVPixelFormat as F;
    let format = frame.picture_format();
    let ten_bit = match format {
        F::AV_PIX_FMT_YUV420P | F::AV_PIX_FMT_YUVJ420P | F::AV_PIX_FMT_NV12 => false,
        F::AV_PIX_FMT_YUV420P10LE | F::AV_PIX_FMT_P010LE => true,
        // Any other layout (4:2:2, 4:4:4, RGB) is converted to NV12 or P010 first.
        other => {
            let converted =
                clipra_media::to_nv12(frame).map_err(|_| ImportError::Format(other.0))?;
            return upload_frame(gpu, &converted);
        }
    };
    let (width, height) = (frame.width() as u32, frame.height() as u32);
    let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
    let bpc = if ten_bit { 2usize } else { 1 };

    // Luma rows, without padding, and interleaved chroma (as NV12 / P010 hold it).
    let (y_data, y_stride) = frame.plane(0).ok_or(ImportError::Format(format.0))?;
    let mut luma = Vec::with_capacity(width as usize * height as usize * bpc);
    for row in 0..height as usize {
        let line = &y_data[row * y_stride..row * y_stride + width as usize * bpc];
        if format == F::AV_PIX_FMT_YUV420P10LE {
            // 10 bits in the low bits: move them up as P010 has them.
            for px in line.as_chunks::<2>().0 {
                luma.extend_from_slice(&(u16::from_le_bytes(*px) << 6).to_le_bytes());
            }
        } else {
            luma.extend_from_slice(line);
        }
    }
    let mut chroma = Vec::with_capacity(cw as usize * ch as usize * 2 * bpc);
    match format {
        F::AV_PIX_FMT_NV12 | F::AV_PIX_FMT_P010LE => {
            let (uv, stride) = frame.plane(1).ok_or(ImportError::Format(format.0))?;
            for row in 0..ch as usize {
                chroma.extend_from_slice(&uv[row * stride..row * stride + cw as usize * 2 * bpc]);
            }
        }
        _ => {
            let (u, us) = frame.plane(1).ok_or(ImportError::Format(format.0))?;
            let (v, vs) = frame.plane(2).ok_or(ImportError::Format(format.0))?;
            for row in 0..ch as usize {
                for col in 0..cw as usize {
                    if ten_bit {
                        let at = |p: &[u8], s: usize| {
                            (u16::from_le_bytes([p[row * s + col * 2], p[row * s + col * 2 + 1]])
                                << 6)
                                .to_le_bytes()
                        };
                        chroma.extend_from_slice(&at(u, us));
                        chroma.extend_from_slice(&at(v, vs));
                    } else {
                        chroma.push(u[row * us + col]);
                        chroma.push(v[row * vs + col]);
                    }
                }
            }
        }
    }

    let plane = |label, w: u32, h: u32, format, data: &[u8], bytes_per_texel: u32| {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        gpu.queue.write_texture(
            texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * bytes_per_texel),
                rows_per_image: Some(h),
            },
            texture.size(),
        );
        texture
    };
    let (yf, uvf) = if ten_bit {
        (
            wgpu::TextureFormat::R16Unorm,
            wgpu::TextureFormat::Rg16Unorm,
        )
    } else {
        (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
    };
    let y_tex = plane("luma", width, height, yf, &luma, bpc as u32);
    let uv_tex = plane("chroma", cw, ch, uvf, &chroma, 2 * bpc as u32);
    Ok(GpuFrame {
        y: y_tex.create_view(&Default::default()),
        uv: uv_tex.create_view(&Default::default()),
        texture: y_tex,
        ten_bit,
        color: frame.color(),
        width,
        height,
        pts_us: frame.pts_us(),
        rotation: 0,
        image: vk::Image::null(),
        semaphore: vk::Semaphore::null(),
        foreign: None,
        frame: None,
    })
}

/// How a picture `height` lines tall, described by `color`, is read. PQ and HLG pictures are
/// HDR, tone-mapped to SDR BT.709 (ADR 0004, point 7), with BT.2020 primaries unless tagged
/// BT.709. Untagged matrices are read as players read them: BT.2020 for HDR, otherwise BT.601
/// below 720 lines and BT.709 from 720 (AVColorSpace: 1 BT.709; 5 BT.470BG and 6 SMPTE 170M
/// are BT.601; 9 and 10 BT.2020. AVColorPrimaries: 1 BT.709).
pub fn yuv_color(color: &ColorInfo, height: u32, ten_bit: bool) -> YuvColor {
    let transfer = if color.is_pq() {
        Transfer::Pq
    } else if color.is_hlg() {
        Transfer::Hlg
    } else {
        Transfer::Sdr
    };
    let hdr = transfer.is_hdr();
    let matrix = match color.matrix {
        1 => YuvMatrix::Bt709,
        5 | 6 => YuvMatrix::Bt601,
        9 | 10 => YuvMatrix::Bt2020,
        _ if hdr => YuvMatrix::Bt2020,
        _ if height < 720 => YuvMatrix::Bt601,
        _ => YuvMatrix::Bt709,
    };
    let primaries = if hdr && color.primaries != 1 {
        Primaries::Bt2020
    } else {
        Primaries::Bt709
    };
    YuvColor {
        matrix,
        range: if color.is_full_range() {
            YuvRange::Full
        } else {
            YuvRange::Limited
        },
        transfer,
        primaries,
        ten_bit,
    }
}

/// Reads an `Rgba8Unorm` texture back to memory (tests and the M1 spike's checks).
pub fn read_rgba(gpu: &SharedDevice, texture: &wgpu::Texture) -> Vec<u8> {
    let (w, h) = (texture.width(), texture.height());
    let padded = (w * 4).div_ceil(256) * 256;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: padded as u64 * h as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map the readback buffer"));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wait for the GPU");
    let data = buffer
        .slice(..)
        .get_mapped_range()
        .expect("map the readback buffer");
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h as usize {
        out.extend_from_slice(&data[row * padded as usize..row * padded as usize + w as usize * 4]);
    }
    out
}

impl Drop for GpuFrame {
    fn drop(&mut self) {
        // The texture view and texture go first (fields), then the frame returns to FFmpeg.
        self.frame.take();
    }
}

/// Pictures for the tests of everything that reads a decoded picture's planes (#422).
#[cfg(test)]
pub(crate) mod padded {
    use super::*;

    pub(crate) fn gpu() -> Option<Arc<SharedDevice>> {
        match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
            Ok(gpu) => Some(Arc::new(gpu)),
            Err(e) => {
                eprintln!("no GPU to test on: {e}");
                None
            }
        }
    }

    /// A `width` x `height` picture uploaded twice: alone, and at the top left of planes with
    /// 10 more columns and 6 more rows of white, strongly tinted padding, and then given the
    /// picture's size, as [`import_frame`] gives it for Vulkan Video's image. `luma` gives the
    /// 8-bit code at a luma pixel, `chroma` Cb and Cr at a chroma pixel.
    pub(crate) fn pair(
        gpu: &SharedDevice,
        (width, height): (u32, u32),
        ten_bit: bool,
        luma: impl Fn(u32, u32) -> u8,
        chroma: impl Fn(u32, u32) -> [u8; 2],
    ) -> [GpuFrame; 2] {
        let format = if ten_bit {
            sys::AVPixelFormat::AV_PIX_FMT_P010LE
        } else {
            sys::AVPixelFormat::AV_PIX_FMT_NV12
        };
        [(0, 0), (10, 6)].map(|(more_columns, more_rows)| {
            let (w, h) = (width + more_columns, height + more_rows);
            let frame = Frame::in_memory(format, w as i32, h as i32).unwrap();
            // SAFETY: NV12 and P010 have a luma plane of `w` x `h` samples and a chroma plane
            // of pairs, half as many each way, rounded up.
            let put = |plane: usize, x: u32, y: u32, code: u8| unsafe {
                let raw = frame.raw();
                let row = (*raw).data[plane].add(y as usize * (*raw).linesize[plane] as usize);
                if ten_bit {
                    row.cast::<u16>()
                        .add(x as usize)
                        .write(u16::from(code) << 8);
                } else {
                    row.add(x as usize).write(code);
                }
            };
            for y in 0..h {
                for x in 0..w {
                    let inside = x < width && y < height;
                    put(0, x, y, if inside { luma(x, y) } else { 235 });
                }
            }
            for y in 0..h.div_ceil(2) {
                for x in 0..w.div_ceil(2) {
                    let inside = x < width.div_ceil(2) && y < height.div_ceil(2);
                    let [cb, cr] = if inside { chroma(x, y) } else { [240, 240] };
                    put(1, 2 * x, y, cb);
                    put(1, 2 * x + 1, y, cr);
                }
            }
            let mut uploaded = upload_frame(gpu, &frame).unwrap();
            (uploaded.width, uploaded.height) = (width, height);
            uploaded
        })
    }

    /// A luma code of its own for neighbouring pixels, so that an offset shows.
    pub(crate) fn luma(x: u32, y: u32) -> u8 {
        (16 + (x * 3 + y * 7) % 220) as u8
    }

    /// The same for Cb and Cr.
    pub(crate) fn chroma(x: u32, y: u32) -> [u8; 2] {
        [
            (16 + (x * 7 + y * 3) % 225) as u8,
            (16 + (x * 3 + y * 11) % 225) as u8,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_gpu::nv12::YuvToRgb;

    /// `frame` as [`YuvToRgb`] draws it into `width` x `height`, RGBA.
    fn drawn(
        gpu: &SharedDevice,
        convert: &YuvToRgb,
        frame: &GpuFrame,
        (width, height): (u32, u32),
    ) -> Vec<u8> {
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rgb"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        convert.encode(
            &gpu.device,
            &mut encoder,
            &frame.planes(),
            &target.create_view(&Default::default()),
            &frame.yuv_color(),
        );
        gpu.queue.submit([encoder.finish()]);
        read_rgba(gpu, &target)
    }

    /// What a decoder stores beyond the picture is not drawn (#422): Vulkan Video's image holds
    /// the 1080 rows of an H.264 picture as 1088.
    #[test]
    fn padding_beyond_the_picture_is_not_drawn() {
        let Some(gpu) = padded::gpu() else { return };
        let convert = YuvToRgb::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let mut off = Vec::new();
        for (width, height) in [(70, 54), (71, 55)] {
            for ten_bit in [false, true] {
                let [alone, stored] =
                    padded::pair(&gpu, (width, height), ten_bit, padded::luma, padded::chroma);
                // At its own size, smaller and larger.
                for size in [(width, height), (47, 36), (2 * width, 2 * height)] {
                    let expected = drawn(&gpu, &convert, &alone, size);
                    let actual = drawn(&gpu, &convert, &stored, size);
                    let worst = expected
                        .iter()
                        .zip(&actual)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap();
                    if worst > 2 {
                        off.push(format!(
                            "{width}x{height}, ten bit {ten_bit}, drawn {size:?}: {worst} off"
                        ));
                    }
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
    }

    /// Untagged: AVColorSpace, AVColorRange, AVColorTransferCharacteristic and AVColorPrimaries
    /// all 2 (unspecified).
    const UNTAGGED: ColorInfo = ColorInfo {
        matrix: 2,
        range: 0,
        transfer: 2,
        primaries: 2,
    };

    #[test]
    fn untagged_video_is_read_by_its_size() {
        assert_eq!(yuv_color(&UNTAGGED, 240, false).matrix, YuvMatrix::Bt601);
        assert_eq!(yuv_color(&UNTAGGED, 1080, false).matrix, YuvMatrix::Bt709);
        let tagged = ColorInfo {
            matrix: 1,
            ..UNTAGGED
        };
        assert_eq!(yuv_color(&tagged, 240, false).matrix, YuvMatrix::Bt709);
        assert_eq!(yuv_color(&tagged, 240, false).transfer, Transfer::Sdr);
    }

    #[test]
    fn pq_and_hlg_are_tone_mapped_from_bt2020() {
        // AVColorTransferCharacteristic 16 is SMPTE ST 2084 (PQ), 18 ARIB STD-B67 (HLG).
        let pq = ColorInfo {
            matrix: 9,
            range: 1,
            transfer: 16,
            primaries: 9,
        };
        assert_eq!(
            yuv_color(&pq, 2160, true),
            YuvColor {
                matrix: YuvMatrix::Bt2020,
                range: YuvRange::Limited,
                transfer: Transfer::Pq,
                primaries: Primaries::Bt2020,
                ten_bit: true,
            }
        );
        // Tagged HLG alone, as some cameras write it: the rest is BT.2020 too.
        let hlg = ColorInfo {
            transfer: 18,
            ..UNTAGGED
        };
        let read = yuv_color(&hlg, 480, true);
        assert_eq!(read.transfer, Transfer::Hlg);
        assert_eq!(read.matrix, YuvMatrix::Bt2020);
        assert_eq!(read.primaries, Primaries::Bt2020);
        // An SDR BT.2020 picture is drawn as it is.
        let sdr = ColorInfo {
            matrix: 9,
            primaries: 9,
            ..UNTAGGED
        };
        assert_eq!(yuv_color(&sdr, 2160, true).primaries, Primaries::Bt709);
    }
}
