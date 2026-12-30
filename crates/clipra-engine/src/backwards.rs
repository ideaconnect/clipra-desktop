//! Plays a video file back to front (#22) without decoding every frame again from its key frame
//! (#229): the decode thread of a [`VideoSource`](crate::source::VideoSource) opened with
//! `Playback::Backwards`, ported from the mobile `ReversedFrameSource.kt`. A decoder only runs
//! forwards from a key frame, and a source asked for each earlier frame seeks back to one: a
//! reversed clip cost half a group of pictures for every frame shown, about 30 frames from a
//! 60 fps file with a key frame a second.
//!
//! This one decodes from the key frame before the time asked for up to that time once, keeps
//! the last [`Kept::slots_for`] frames on the way in textures of its own, and hands them on last
//! first; then it decodes the stretch before them the same way, while those show. A group of
//! pictures that fits in the slots is decoded once; a longer one in a few passes. The frame
//! shown for a time is the one a source playing forwards shows: the last at or before it.
//!
//! Where the port differs from mobile, on purpose:
//!
//! - Mobile decodes a stretch when the compositor asks for a frame it doesn't hold, on the GL
//!   thread. Here a thread decodes the stretch before the frames handed on while they show, so
//!   playback doesn't wait at each one: the frames handed on and the stretch under way take up
//!   to twice the slots. Kept frames are their two YUV planes (1.5 bytes a pixel at 8 bits, 3
//!   at 10), not RGBA, so that stays within the budget mobile counts in RGBA, at 8 bits.
//! - Each kept frame is copied out of the decoder's picture at once, so the decoder gets its
//!   pictures back; a picture uploaded from the software decoder is kept as it is when it
//!   needs no scaling.

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};

use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::IN_PLANE_WGSL;
use clipra_media::{Demuxer, Frame, HwDevice, MediaError, VideoDecoder};
use wgpu::util::DeviceExt;

use crate::source::{Command, Shared};
use crate::video_import::{FrameImporter, GpuFrame};

/// What a source reading back to front keeps: how large its frames are drawn, and the memory
/// its kept frames may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    /// The long side of the frame the pictures are drawn in (the mobile `frameSide`); 0 for
    /// the picture's own. Kept frames are at most twice that on their long side (`maxSide`),
    /// and smaller where the budget would otherwise hold fewer than [`Kept::MIN_SLOTS`] of
    /// them, though not below it.
    pub frame_side: u32,
    /// The memory the kept frames may take, counted as mobile counts its RGBA slots.
    pub budget_bytes: u64,
}

impl Kept {
    /// The memory the kept frames of one clip may take: 16 frames of 1080p, 36 of 720p.
    pub const BUDGET_BYTES: u64 = 128 * 1024 * 1024;

    /// Fewer kept frames than this decode a 60 fps group of pictures too many times over.
    pub const MIN_SLOTS: usize = 15;

    /// Two seconds at 60 fps: more is never needed for the usual groups of pictures.
    pub const MAX_SLOTS: usize = 120;

    /// What mobile counts a slot's pixel as (RGBA).
    const BYTES_PER_PIXEL: f64 = 4.0;

    /// Frames for a frame `frame_side` on its long side, within the usual budget.
    pub fn for_frame(frame_side: u32) -> Self {
        Self {
            frame_side,
            budget_bytes: Self::BUDGET_BYTES,
        }
    }

    /// The size of each kept frame of a `width` x `height` picture, and how many are kept at
    /// most (the mobile `slotWidth`, `slotHeight` and `slots`).
    pub fn slots_for(&self, width: u32, height: u32) -> (u32, u32, usize) {
        let (width, height) = (width.max(1), height.max(1));
        let longest = width.max(height) as f64;
        let frame_side = if self.frame_side == 0 {
            longest
        } else {
            self.frame_side as f64
        };
        let pixels = width as f64 * height as f64;
        let full = (2.0 * frame_side / longest).min(1.0);
        let own = (frame_side / longest).min(1.0);
        let fitting =
            (self.budget_bytes as f64 / Self::MIN_SLOTS as f64 / Self::BYTES_PER_PIXEL / pixels)
                .sqrt();
        let scale = full.min(own.max(fitting));
        let slot_width = ((width as f64 * scale).round() as u32).max(2);
        let slot_height = ((height as f64 * scale).round() as u32).max(2);
        let bytes = slot_width as f64 * slot_height as f64 * Self::BYTES_PER_PIXEL;
        let slots = ((self.budget_bytes as f64 / bytes) as usize).clamp(2, Self::MAX_SLOTS);
        (slot_width, slot_height, slots)
    }
}

/// What one pass over a stretch of the file gave.
enum Pass {
    /// The frames at or before the time, oldest first (the file's first frame when none is).
    Kept(VecDeque<GpuFrame>),
    /// Nothing to keep: the file is played back to its start (`None`), or no picture at or
    /// before the time can be decoded, the file being damaged (why).
    Nothing(Option<String>),
    /// A seek or a stop came meanwhile.
    Interrupted,
}

/// Where to start next, when decoding from `from` gave nothing up to the time asked for and the
/// first picture from there shows at `shows`: twice that far before `from`, by at least 200 ms,
/// as reading forwards goes back. By at most 10 s: in a damaged file `shows` can be hours late, and
/// all from the file's start would be decoded (#355).
pub(crate) fn further_back(from: i64, shows: i64) -> i64 {
    (from - (2 * (shows - from)).clamp(200_000, 10_000_000)).max(0)
}

/// The decode thread of a source reading its file back to front.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode(
    demuxer: Demuxer,
    (stream, rotation): (usize, i32),
    commands: Receiver<Command>,
    shared: &Arc<(Mutex<Shared>, Condvar)>,
    gpu: &Arc<SharedDevice>,
    hw: Option<Arc<HwDevice>>,
    importer: &FrameImporter,
    kept: Kept,
) -> Result<(), MediaError> {
    let info = demuxer.stream_info(stream);
    let (slot_width, slot_height, slots) =
        kept.slots_for(info.width.max(1) as u32, info.height.max(1) as u32);
    shared.0.lock().unwrap().slots = slots;
    let decoder = VideoDecoder::new(&demuxer, stream, hw.as_deref())?;
    let mut reader = Reader {
        demuxer,
        decoder,
        stream,
        rotation,
        shared,
        gpu,
        importer,
        copy: PlaneCopy::new(&gpu.device),
        slot: (slot_width, slot_height),
        slots,
    };
    // The time to decode up to, and whether frames went out since the last seek.
    let mut next: Option<(i64, bool)> = None;
    let mut generation = 0u64;
    loop {
        let command = if next.is_some() {
            match commands.try_recv() {
                Ok(command) => Some(command),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
            }
        } else {
            match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return Ok(()),
            }
        };
        match command {
            // A seek a newer one replaced is passed over at once (`Pass::Interrupted`).
            Some(Command::Seek(t, of)) => {
                next = Some((t, false));
                generation = of;
            }
            Some(Command::Stop) => return Ok(()),
            // Decoding on is for reading forwards; a source read back to front never asks.
            Some(Command::Forward(_)) | None => {}
        }
        let Some((target, handed)) = next else {
            continue;
        };
        // Until the next pass, wait for a command: a seek or a stop came meanwhile (it is sent
        // right after the bump that stopped the pass), or the file is played to its start.
        next = None;
        match reader.pass(target, handed, generation)? {
            Pass::Kept(frames) => {
                let earliest = frames.front().and_then(|f| f.pts_us).unwrap_or(0);
                if reader.hand_on(frames, generation) {
                    next = Some((earliest - 1, true));
                }
            }
            Pass::Nothing(damaged) => {
                let (lock, cv) = &**shared;
                let mut s = lock.lock().unwrap();
                if s.generation == generation {
                    s.ended = true;
                    s.damaged = damaged;
                    cv.notify_all();
                }
            }
            Pass::Interrupted => {}
        }
    }
}

struct Reader<'a> {
    demuxer: Demuxer,
    decoder: VideoDecoder,
    stream: usize,
    rotation: i32,
    shared: &'a Arc<(Mutex<Shared>, Condvar)>,
    gpu: &'a Arc<SharedDevice>,
    importer: &'a FrameImporter,
    copy: PlaneCopy,
    slot: (u32, u32),
    slots: usize,
}

impl Reader<'_> {
    fn current(&self, generation: u64) -> bool {
        self.shared.0.lock().unwrap().generation == generation
    }

    /// Decodes from the key frame at or before `target` up to the first frame after it, and
    /// keeps the last slots' worth of frames at or before it. `handed`: frames from after the
    /// target went out already, so a file that has nothing before them is played to its start.
    /// While the key packet or the first picture from there shows after the target, or none comes,
    /// it starts again further back.
    fn pass(&mut self, target: i64, handed: bool, generation: u64) -> Result<Pass, MediaError> {
        let mut from = target;
        let (mut eof, mut key_us) = self.start(from)?;
        let mut frames: VecDeque<GpuFrame> = VecDeque::new();
        loop {
            if !self.current(generation) {
                self.release(frames);
                return Ok(Pass::Interrupted);
            }
            // The key packet shows after the target, so what is due comes from an earlier one. Its
            // time can also be wrong, after the file's end: every picture from here would then
            // count as one that leads it, and all the file to its end be decoded for none (#355).
            if key_us > target && from > 0 {
                from = further_back(from, key_us);
                (eof, key_us) = self.start(from)?;
                continue;
            }
            if !eof {
                match self.demuxer.read()? {
                    Some(p) if p.stream_index() == self.stream => self.decoder.send(Some(&p))?,
                    Some(_) => continue,
                    None => {
                        self.decoder.send(None)?;
                        eof = true;
                    }
                }
            }
            loop {
                let frame = match self.decoder.receive() {
                    Ok(Some(f)) => f,
                    Ok(None) => break,
                    // At the end of the file the last frame kept holds.
                    Err(MediaError::Eof) if !frames.is_empty() => return Ok(Pass::Kept(frames)),
                    // No picture came at all: a file can end before the decoder has recovered
                    // from its last key frame (#327), or be damaged from here on (#325). Go back
                    // further here too, as far as it takes: the clip plays that way anyway.
                    Err(MediaError::Eof | MediaError::Damaged) if from > 0 => {
                        from = further_back(from, target);
                        (eof, key_us) = self.start(from)?;
                        break;
                    }
                    Err(MediaError::Eof) => return Ok(Pass::Nothing(None)),
                    // Not the thread's end: a seek past the damage shows pictures.
                    Err(e @ MediaError::Damaged) => return Ok(Pass::Nothing(Some(e.to_string()))),
                    Err(e) => return Err(e),
                };
                self.shared.0.lock().unwrap().decoded += 1;
                let time = frame.pts_us().unwrap_or(0);
                // Pictures that lead a key frame in an open group of pictures come out before
                // it after a seek, without the pictures they refer to; the group before holds
                // them. From the file's start there is no group before, so all are kept: a good
                // file can start with such pictures, and where the first key packet's time is
                // wrong, every picture shows before it (#377).
                if time < key_us && from > 0 {
                    continue;
                }
                if time > target {
                    if !frames.is_empty() {
                        return Ok(Pass::Kept(frames));
                    }
                    // The pictures due come from an earlier key frame: a file can list a key
                    // frame by when it is decoded, which is before it shows (#323), and a decoder
                    // holds back what it has not recovered yet (#327). Go back further, as
                    // reading forwards does.
                    if from > 0 {
                        from = further_back(from, time);
                        (eof, key_us) = self.start(from)?;
                        break;
                    }
                    if handed {
                        return Ok(Pass::Nothing(None));
                    }
                    // Nothing of the file comes at or before the time: its first frame holds.
                    frames.push_back(self.keep(frame)?);
                    return Ok(Pass::Kept(frames));
                }
                frames.push_back(self.keep(frame)?);
                if frames.len() > self.slots
                    && let Some(old) = frames.pop_front()
                {
                    old.release_after(&self.gpu.queue);
                    // As reading forwards does on its way to a jump's target (#347).
                    let _ = self.gpu.device.poll(wgpu::PollType::Poll);
                }
            }
        }
    }

    /// Starts decoding at the key frame at or before `from`, or the file's first one. Gives
    /// whether the file ends before a packet comes from there, and when that packet shows
    /// (`i64::MIN` when the file doesn't say).
    fn start(&mut self, from: i64) -> Result<(bool, i64), MediaError> {
        self.decoder.flush();
        self.demuxer.seek(self.stream, from.max(0))?;
        loop {
            match self.demuxer.read()? {
                Some(packet) if packet.stream_index() == self.stream => {
                    self.decoder.send(Some(&packet))?;
                    let key_us = self.demuxer.packet_time_us(&packet);
                    return Ok((false, key_us.unwrap_or(i64::MIN)));
                }
                Some(_) => {}
                None => {
                    self.decoder.send(None)?;
                    return Ok((true, i64::MIN));
                }
            }
        }
    }

    /// A decoded frame in planes of its own, at the slots' size.
    fn keep(&mut self, frame: Frame) -> Result<GpuFrame, MediaError> {
        let size = (frame.width().max(1) as u32, frame.height().max(1) as u32);
        let mut gpu_frame = self
            .importer
            .import(frame)
            .map_err(|e| MediaError::Unsupported(e.to_string()))?;
        gpu_frame.rotation = self.rotation;
        if !gpu_frame.is_decoders() && size == self.slot {
            return Ok(gpu_frame);
        }
        Ok(self
            .copy
            .keep(self.gpu, self.importer, gpu_frame, self.slot))
    }

    /// Hands `frames` on to the source, last first, as there is room; false when a seek or a
    /// stop came meanwhile.
    fn hand_on(&self, mut frames: VecDeque<GpuFrame>, generation: u64) -> bool {
        let (lock, cv) = &**self.shared;
        while let Some(frame) = frames.pop_back() {
            let s = lock.lock().unwrap();
            let mut s = cv
                .wait_while(s, |s| {
                    s.frames.len() >= self.slots && s.generation == generation
                })
                .unwrap();
            if s.generation != generation {
                drop(s);
                frame.release_after(&self.gpu.queue);
                self.release(frames);
                return false;
            }
            s.frames.push_back(frame);
            cv.notify_all();
        }
        true
    }

    fn release(&self, frames: VecDeque<GpuFrame>) {
        for frame in frames {
            frame.release_after(&self.gpu.queue);
        }
    }
}

const PLANE_SHADER: &str = r#"
@group(0) @binding(0) var plane: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
// The size of the picture in the plane.
@group(0) @binding(2) var<uniform> size: vec2f;

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    // One triangle that covers the target.
    let x = f32((index << 1u) & 2u);
    let y = f32(index & 2u);
    var out: VertexOut;
    out.position = vec4f(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2f(x, y);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    return textureSample(plane, linear_sampler, in_plane(plane, in.uv, size));
}
"#;

/// Copies a decoded frame's planes into textures of its own, scaled: what a kept frame is (the
/// mobile `Slot`, drawn there by its `CLIP_EXTERNAL` program). At the same size the copy is
/// exact: each target pixel samples its source texel's centre.
struct PlaneCopy {
    layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    sampler: wgpu::Sampler,
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
}

impl PlaneCopy {
    fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kept plane"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kept plane"),
            source: wgpu::ShaderSource::Wgsl([IN_PLANE_WGSL, PLANE_SHADER].concat().into()),
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("kept plane"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            shader,
            sampler,
            pipelines: Vec::new(),
        }
    }

    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> usize {
        if let Some(i) = self.pipelines.iter().position(|(f, _)| *f == format) {
            return i;
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kept plane"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("kept plane"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.push((format, pipeline));
        self.pipelines.len() - 1
    }

    fn draw(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        picture: [u32; 2],
        target: &wgpu::Texture,
    ) {
        let index = self.pipeline(device, target.format());
        let size: Vec<u8> = picture
            .iter()
            .flat_map(|&v| (v as f32).to_le_bytes())
            .collect();
        let size = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("kept plane size"),
            contents: &size,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kept plane"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: size.as_entire_binding(),
                },
            ],
        });
        let view = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("kept plane"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipelines[index].1);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// `frame` copied into planes of its own at `size`; the frame goes back to its decoder.
    fn keep(
        &mut self,
        gpu: &SharedDevice,
        importer: &FrameImporter,
        mut frame: GpuFrame,
        (width, height): (u32, u32),
    ) -> GpuFrame {
        let device = &gpu.device;
        // 10 bits stay above 8 in half floats; 16-bit normalized targets can't be drawn into.
        let (y_format, uv_format) = if frame.ten_bit {
            (
                wgpu::TextureFormat::R16Float,
                wgpu::TextureFormat::Rg16Float,
            )
        } else {
            (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
        };
        let plane = |label, w: u32, h: u32, format| {
            device.create_texture(&wgpu::TextureDescriptor {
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
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let y = plane("kept luma", width, height, y_format);
        let uv = plane(
            "kept chroma",
            width.div_ceil(2),
            height.div_ceil(2),
            uv_format,
        );
        let layout = frame.transition(importer);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("kept frame"),
        });
        let planes = frame.planes();
        let chroma = planes.picture.map(|side| side.div_ceil(2));
        self.draw(device, &mut encoder, planes.y, planes.picture, &y);
        self.draw(device, &mut encoder, planes.uv, chroma, &uv);
        gpu.queue
            .submit(layout.into_iter().chain([encoder.finish()]));
        let kept = GpuFrame::of_planes(
            y,
            &uv,
            frame.ten_bit,
            frame.color,
            frame.pts_us,
            frame.rotation,
        );
        frame.release_after(&gpu.queue);
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video_import::padded;

    /// A kept plane's values, drawn at their own size into a texture that can be read back.
    fn values(
        gpu: &SharedDevice,
        copy: &mut PlaneCopy,
        plane: &wgpu::TextureView,
        (width, height): (u32, u32),
        channels: u32,
    ) -> Vec<f32> {
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("values"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if channels == 1 {
                wgpu::TextureFormat::R32Float
            } else {
                wgpu::TextureFormat::Rg32Float
            },
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row = (width * channels * 4).next_multiple_of(256);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("values"),
            size: u64::from(row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        copy.draw(&gpu.device, &mut encoder, plane, [width, height], &target);
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(height),
                },
            },
            target.size(),
        );
        gpu.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.expect("map the readback buffer"));
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        data.chunks(row as usize)
            .flat_map(|line| line[..(width * channels * 4) as usize].as_chunks::<4>().0)
            .map(|v| f32::from_le_bytes(*v))
            .collect()
    }

    /// The largest difference between two planes.
    fn apart(a: &[f32], b: &[f32]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .fold(0.0, |worst, (a, b)| worst.max((a - b).abs()))
    }

    /// A kept frame holds the picture, not what its decoder stored beyond it (#422).
    #[test]
    fn a_kept_frame_leaves_the_padding_out() {
        let Some(gpu) = padded::gpu() else { return };
        let importer = FrameImporter::new(gpu.clone()).unwrap();
        let mut copy = PlaneCopy::new(&gpu.device);
        let (width, height) = (71, 55);
        let mut off = Vec::new();
        for ten_bit in [false, true] {
            // The planes as they were uploaded.
            let value = |code: u8| {
                if ten_bit {
                    f32::from(u16::from(code) << 8) / 65535.0
                } else {
                    f32::from(code) / 255.0
                }
            };
            let luma: Vec<f32> = (0..height)
                .flat_map(|y| (0..width).map(move |x| value(padded::luma(x, y))))
                .collect();
            let chroma: Vec<f32> = (0..height.div_ceil(2))
                .flat_map(|y| (0..width.div_ceil(2)).flat_map(move |x| padded::chroma(x, y)))
                .map(value)
                .collect();
            // At their own size, and smaller.
            for size in [(width, height), (47, 36)] {
                let [alone, stored] =
                    padded::pair(&gpu, (width, height), ten_bit, padded::luma, padded::chroma).map(
                        |frame| {
                            let kept = copy.keep(&gpu, &importer, frame, size);
                            let planes = kept.planes();
                            let half = (size.0.div_ceil(2), size.1.div_ceil(2));
                            (
                                values(&gpu, &mut copy, planes.y, size, 1),
                                values(&gpu, &mut copy, planes.uv, half, 2),
                            )
                        },
                    );
                let mut check = |name: &str, a: &[f32], b: &[f32], within: f32| {
                    let worst = apart(a, b);
                    if worst > within {
                        off.push(format!(
                            "ten bit {ten_bit}, kept {size:?}, {name}: {worst} apart"
                        ));
                    }
                };
                if size == (width, height) {
                    // Exact, but for what a half float rounds off a 10-bit value.
                    check("luma alone", &alone.0, &luma, 0.0005);
                    check("chroma alone", &alone.1, &chroma, 0.0005);
                    check("luma with padding", &stored.0, &luma, 0.0005);
                    check("chroma with padding", &stored.1, &chroma, 0.0005);
                } else {
                    check("luma", &stored.0, &alone.0, 1.0 / 255.0);
                    check("chroma", &stored.1, &alone.1, 1.0 / 255.0);
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
    }

    #[test]
    fn slots_fit_the_budget_and_keep_at_least_the_frame_size() {
        // The mobile test's numbers: a 160 x 96 picture in a 160 px frame, 8 slots' budget.
        let small = Kept {
            frame_side: 160,
            budget_bytes: 8 * 160 * 96 * 4,
        };
        assert_eq!(small.slots_for(160, 96), (160, 96, 8));
        // 1080p in a 1080p frame: 16 full-size slots.
        assert_eq!(
            Kept::for_frame(1920).slots_for(1920, 1080),
            (1920, 1080, 16)
        );
        // 4K drawn in a 1080p frame: smaller, to keep about 15 (the sizes are rounded), but
        // not below the frame.
        assert_eq!(
            Kept::for_frame(1920).slots_for(3840, 2160),
            (1994, 1122, 14)
        );
        assert_eq!(Kept::for_frame(2400).slots_for(3840, 2160).0, 2400);
        // A tiny picture: at most two seconds at 60 fps.
        assert_eq!(Kept::for_frame(64).slots_for(64, 36).2, Kept::MAX_SLOTS);
    }

    #[test]
    fn a_picture_hours_late_is_looked_for_at_most_ten_seconds_back() {
        let from = 60_000_000;
        let hours = 23 * 3_600_000_000;
        assert_eq!(further_back(from, from + hours), 50_000_000);
        assert_eq!(further_back(from, from + 1_000_000), 58_000_000);
    }
}
