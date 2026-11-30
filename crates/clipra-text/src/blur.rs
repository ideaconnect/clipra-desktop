//! Blurred copies of glyphs: text shadows, glows and neon (ADR 0004 point 11: our own shader
//! passes, as vello has no blur of arbitrary shapes).
//!
//! The shapes are drawn by vello as a white mask, each in its own tile of one texture, at a
//! scale where the blur's deviation is about [`TARGET_SIGMA`] texels: a wide glow at 4K blurs a
//! small texture, not a frame. Two passes blur the mask across and down and colour it; the result
//! goes back to vello as an image, which the final scene draws (scaled up, bilinear) wherever a
//! tile's shadow belongs, under the same transforms, clips and layers as the letters.

use vello::kurbo::{Affine, Rect};
use vello::peniko::{Color, ImageBrush, ImageData, ImageQuality};
use vello::wgpu::util::DeviceExt;
use vello::{AaConfig, RenderParams, Scene, wgpu};

/// The deviation, in mask texels, that a blur is drawn at; wider blurs draw a smaller mask.
const TARGET_SIGMA: f64 = 3.0;

/// The widest row of tiles in a mask, in texels.
const MAX_ROW: u32 = 4096;

const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const ACROSS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const IMAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The two blur programs (across, then down and coloured).
pub(crate) struct BlurPass {
    layout: wgpu::BindGroupLayout,
    across: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
}

impl BlurPass {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("text blur"),
            source: wgpu::ShaderSource::Wgsl(include_str!("blur.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("text blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("text blur"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            across: pipeline("fs_across", ACROSS_FORMAT),
            down: pipeline("fs_down", IMAGE_FORMAT),
            layout,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        sigma: f32,
        taps: u32,
        down: bool,
        color: [f32; 4],
    ) {
        let direction = if down { [0.0, 1.0] } else { [1.0, 0.0] };
        let params: [f32; 8] = [
            sigma,
            taps as f32,
            direction[0],
            direction[1],
            color[0],
            color[1],
            color[2],
            color[3],
        ];
        let bytes: Vec<u8> = params.iter().flat_map(|v| v.to_le_bytes()).collect();
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("text blur"),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("text blur"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(source),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("text blur"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(if down { &self.down } else { &self.across });
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// Where a tile of a blurred image is and how it maps onto the layout it was drawn from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tile {
    /// The tile in the image, in texels.
    pub rect: Rect,
    /// From the image's texels to the layout's pixels.
    pub to_layout: Affine,
}

/// Blurred, coloured shapes as one image vello can draw, a tile per shape.
pub(crate) struct Blurred {
    pub image: ImageData,
    pub tiles: Vec<Tile>,
}

impl Blurred {
    /// Draws tile `index` with `transform` (layout to device).
    pub fn draw(&self, scene: &mut Scene, index: usize, transform: Affine) {
        let tile = self.tiles[index];
        scene.fill(
            vello::peniko::Fill::NonZero,
            transform * tile.to_layout,
            &ImageBrush::new(self.image.clone()).with_quality(ImageQuality::Medium),
            None,
            &tile.rect,
        );
    }
}

/// What the blur draws with: the GPU, vello and the passes.
pub(crate) struct Blurrer<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub vello: &'a mut vello::Renderer,
    pub pass: &'a BlurPass,
}

impl Blurrer<'_> {
    /// `bounds.len()` shapes, each drawn by `draw` (the scene, the shape's index, and the
    /// transform from layout pixels to the mask) in opaque white within its `bounds` (layout
    /// pixels), blurred by a Gaussian of deviation `sigma` (layout pixels) and coloured `color`.
    pub fn blur(
        &mut self,
        sigma: f64,
        color: Color,
        bounds: &[Rect],
        draw: impl Fn(&mut Scene, usize, Affine),
    ) -> Result<Blurred, vello::Error> {
        let limit = self.device.limits().max_texture_dimension_2d;
        let mut scale = (sigma / TARGET_SIGMA).max(1.0);
        let (taps, places, size) = loop {
            let deviation = sigma / scale;
            let taps = (3.0 * deviation).ceil().max(1.0) as u32;
            let margin = taps + 1;
            let (places, size) = pack(bounds, scale, margin);
            if size[0] <= limit && size[1] <= limit {
                break (taps, places, size);
            }
            scale *= 2.0;
        };
        let deviation = (sigma / scale) as f32;
        let margin = f64::from(taps + 1);

        let mut scene = Scene::new();
        let mut tiles = Vec::with_capacity(bounds.len());
        for (index, (b, place)) in bounds.iter().zip(&places).enumerate() {
            let to_mask = Affine::translate((place.x0 + margin, place.y0 + margin))
                * Affine::scale(1.0 / scale)
                * Affine::translate((-b.x0, -b.y0));
            draw(&mut scene, index, to_mask);
            tiles.push(Tile {
                rect: *place,
                to_layout: to_mask.inverse(),
            });
        }

        let texture = |label: &str, format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let mask = texture(
            "text blur mask",
            MASK_FORMAT,
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let across = texture(
            "text blur across",
            ACROSS_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let image = texture(
            "text blur",
            IMAGE_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let mask_view = mask.create_view(&Default::default());
        let across_view = across.create_view(&Default::default());
        let image_view = image.create_view(&Default::default());
        self.vello.render_to_texture(
            self.device,
            self.queue,
            &scene,
            &mask_view,
            &RenderParams {
                base_color: Color::TRANSPARENT,
                width: size[0],
                height: size[1],
                antialiasing_method: AaConfig::Area,
            },
        )?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("text blur"),
            });
        let rgba = color.components;
        self.pass.encode(
            self.device,
            &mut encoder,
            &mask_view,
            &across_view,
            deviation,
            taps,
            false,
            rgba,
        );
        self.pass.encode(
            self.device,
            &mut encoder,
            &across_view,
            &image_view,
            deviation,
            taps,
            true,
            rgba,
        );
        self.queue.submit([encoder.finish()]);
        Ok(Blurred {
            image: self.vello.register_texture(image),
            tiles,
        })
    }
}

/// Places tiles of `bounds` (layout pixels) drawn at 1 / `scale`, each with `margin` texels
/// around it, in rows: their rectangles in the image and the image's size.
fn pack(bounds: &[Rect], scale: f64, margin: u32) -> (Vec<Rect>, [u32; 2]) {
    let mut places = Vec::with_capacity(bounds.len());
    let (mut x, mut y, mut row, mut width) = (0u32, 0u32, 0u32, 1u32);
    for b in bounds {
        let w = (b.width() / scale).ceil().max(0.0) as u32 + 2 * margin;
        let h = (b.height() / scale).ceil().max(0.0) as u32 + 2 * margin;
        if x > 0 && x + w > MAX_ROW {
            x = 0;
            y += row;
            row = 0;
        }
        places.push(Rect::new(
            f64::from(x),
            f64::from(y),
            f64::from(x + w),
            f64::from(y + h),
        ));
        x += w;
        row = row.max(h);
        width = width.max(x);
    }
    (places, [width, (y + row).max(1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_wrap_into_rows_with_their_margins() {
        let bounds = [Rect::new(0.0, 0.0, 3000.0, 10.0); 3];
        let (places, size) = pack(&bounds, 1.0, 5);
        assert_eq!(places[0], Rect::new(0.0, 0.0, 3010.0, 20.0));
        assert_eq!(places[1], Rect::new(0.0, 20.0, 3010.0, 40.0));
        assert_eq!(size, [3010, 60]);
        let (places, size) = pack(&bounds, 2.0, 5);
        assert_eq!(places[1], Rect::new(1510.0, 0.0, 3020.0, 15.0));
        assert_eq!(places[2], Rect::new(0.0, 15.0, 1510.0, 30.0));
        assert_eq!(size, [3020, 30]);
    }
}
