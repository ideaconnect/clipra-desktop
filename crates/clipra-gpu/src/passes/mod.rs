//! The compositor's passes (docs/architecture.md, section 5), ported from the mobile
//! `Shaders.kt`: one type per program, each holding its pipeline and bind group layout, made
//! once per device and target format. `encode` records one draw into a target from explicit
//! inputs (texture views and plain parameters).
//!
//! Conventions, as on mobile:
//!
//! - Pictures are upright (top row first). They come in with straight (not premultiplied) alpha,
//!   and the clip pass multiplies while it reads them. Every texture of the compositor's own is
//!   premultiplied, so that no read mixes the colour of an empty pixel in; a shader that
//!   calculates with colours divides right after it reads and multiplies right before it writes.
//! - Texture coordinates in parameters (quads, matrices, regions) are GL ones: origin at the
//!   bottom-left, y up. Mask and overlay positions are fractions of the picture, y down.
//! - Targets of the compositor are [`TARGET_FORMAT`] (16-bit float, ADR 0004); every pass
//!   clamps its output to 0 to 1, as the mobile 8-bit targets do.
//!
//! Where the port differs from mobile, on purpose:
//!
//! - Intermediate textures keep 16-bit floats instead of 8 bits, so values between passes are
//!   finer (the goldens allow for the mobile rounding).
//! - A LUT is a 3D texture of half floats, sampled with trilinear filtering at its points'
//!   centres, where mobile tiles the slices in an 8-bit 2D texture and mixes two slices: the
//!   same blend of the eight nearest points.
//! - Flash clamps `sin(PI * p)` at 0 before `pow`; at p = 1 it rounds below 0, where GLSL's
//!   `pow` is undefined.
//! - The `sin` hash of the noise (grain, glitch, shake, film burn, ink) rounds differently on
//!   every GPU, as it does between phones; those goldens compare by likeness.
//! - The blur is a fragment pass, as on mobile (25 taps), not a compute pass.

mod blend;
mod blur;
mod clip;
mod copy;
mod cutout;
mod filter;
mod grade;
mod transition;

use wgpu::util::DeviceExt;

pub use blend::{BlendPass, blend_index};
pub use blur::BlurPass;
pub use clip::{ClipBlend, ClipPass};
pub use copy::CopyPass;
pub use cutout::{CutoutParams, CutoutPass, PersonMask};
pub use filter::{FilterParams, FilterPass, MaskParams};
pub use grade::{GpuLut, GradeParams, GradePass};
pub use transition::{TransitionParams, TransitionPass};

/// The format of the compositor's canvases and intermediate textures (ADR 0004).
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// A 4 x 4 matrix, column-major (as GL and WGSL take it).
pub type Mat4 = [f32; 16];

pub const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// `a` times `b`, column-major (GL's `Matrix.multiplyMM`).
pub fn multiply(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
        }
    }
    out
}

/// Where a draw lands and what it samples: the mobile `aPos`, `aUnit` and `uTexMatrix`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    /// Bottom-left, bottom-right, top-left, top-right (a triangle strip): x and y in NDC, then
    /// the unit coordinates (origin at the source's bottom-left).
    pub corners: [[f32; 4]; 4],
    /// Applied to the unit coordinates to give the texture coordinates.
    pub matrix: Mat4,
}

impl Quad {
    /// The whole target, sampling the whole source (`FULL_FRAME`, `FULL_UNIT`, identity).
    pub const FULL: Quad = Quad {
        corners: [
            [-1.0, -1.0, 0.0, 0.0],
            [1.0, -1.0, 1.0, 0.0],
            [-1.0, 1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
        ],
        matrix: IDENTITY,
    };

    /// A clip's quad (the mobile `quadFor`): `corners` in target pixels (x right, y down) as
    /// `ClipGeometry::corners` gives them (top-left, top-right, bottom-left, bottom-right of the
    /// cropped source), on a `width` x `height` target, with the source's `crop` (left, top,
    /// right, bottom, fractions).
    pub fn placed(corners: [[f32; 2]; 4], width: u32, height: u32, crop: [f32; 4]) -> Quad {
        let ndc = |p: [f32; 2]| {
            [
                p[0] / width as f32 * 2.0 - 1.0,
                1.0 - p[1] / height as f32 * 2.0,
            ]
        };
        let [left, top, right, bottom] = crop;
        let (u0, u1) = (left, 1.0 - right);
        let (v0, v1) = (bottom, 1.0 - top);
        let strip = [
            (corners[2], u0, v0),
            (corners[3], u1, v0),
            (corners[0], u0, v1),
            (corners[1], u1, v1),
        ];
        Quad {
            corners: strip.map(|(p, u, v)| {
                let [x, y] = ndc(p);
                [x, y, u, v]
            }),
            matrix: IDENTITY,
        }
    }

    pub fn with_matrix(self, matrix: Mat4) -> Quad {
        Quad { matrix, ..self }
    }

    fn bytes(&self) -> Uniforms {
        let mut u = Uniforms::default();
        for c in &self.corners {
            u = u.vec4(*c);
        }
        u.mat4(&self.matrix)
    }
}

/// A rectangle of the target that a draw is cut to, in pixels from the top-left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scissor {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Scissor {
    /// A mosaic cell (#17) on a `width` x `height` target, rounded as the mobile `inCell`.
    /// `cell` is left, top, width and height in fractions of the frame, y down.
    pub fn cell(cell: [f32; 4], width: u32, height: u32) -> Scissor {
        let round = |v: f32| clipra_model::kotlin::round_to_int_f32(v).max(0) as u32;
        let [l, t, w, h] = cell;
        let left = round(l * width as f32);
        let right = round((l + w) * width as f32);
        // GL counts rows from the bottom; wgpu from the top.
        let bottom = round((1.0 - t - h) * height as f32);
        let top = round((1.0 - t) * height as f32);
        let x = left.min(width);
        let y = height.saturating_sub(top);
        Scissor {
            x,
            y,
            width: right.min(width).saturating_sub(x),
            height: (height.saturating_sub(bottom)).saturating_sub(y),
        }
    }
}

/// Uniform data, written as 16-byte members (every member of the WGSL structs is a `vec4`, a
/// `mat4x4f` or an array of `vec4`, so the layout has no padding to work out).
#[derive(Default, Clone)]
pub(crate) struct Uniforms(Vec<u8>);

impl Uniforms {
    pub(crate) fn vec4(mut self, v: [f32; 4]) -> Self {
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
        self
    }

    pub(crate) fn ivec4(mut self, v: [i32; 4]) -> Self {
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
        self
    }

    pub(crate) fn mat4(mut self, m: &Mat4) -> Self {
        for x in m {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
        self
    }
}

/// Uniform buffer offsets must be multiples of this (the largest value Vulkan allows).
const UNIFORM_ALIGN: usize = 256;

/// How a draw writes to its target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Load {
    /// Clears the whole target to this colour (premultiplied RGBA) first.
    Clear([f32; 4]),
    /// Keeps what the target holds.
    Keep,
}

impl Load {
    /// Transparent black: what the mobile compositor clears a clip's own texture to.
    pub const TRANSPARENT: Load = Load::Clear([0.0; 4]);

    fn op(self) -> wgpu::LoadOp<wgpu::Color> {
        match self {
            Load::Clear([r, g, b, a]) => wgpu::LoadOp::Clear(wgpu::Color {
                r: r as f64,
                g: g as f64,
                b: b as f64,
                a: a as f64,
            }),
            Load::Keep => wgpu::LoadOp::Load,
        }
    }
}

/// One fragment program on the shared vertex stage: its pipelines (one per blend state) and
/// bind group layout. Bindings: 0 the quad, 1 the sampler, 2 the parameters, 3 on the textures.
pub(crate) struct Program {
    label: &'static str,
    pipelines: Vec<wgpu::RenderPipeline>,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

const COMMON: &str = include_str!("../shaders/common.wgsl");
pub(crate) const BLEND_FUNCTIONS: &str = include_str!("../shaders/blend_functions.wgsl");

impl Program {
    /// `sources` are joined after the common code; `textures` gives each texture binding's
    /// dimension; `blends` makes one pipeline per blend state (`None` replaces).
    pub(crate) fn new(
        device: &wgpu::Device,
        label: &'static str,
        sources: &[&str],
        textures: &[wgpu::TextureViewDimension],
        format: wgpu::TextureFormat,
        blends: &[Option<wgpu::BlendState>],
    ) -> Self {
        let mut source = String::from(COMMON);
        for s in sources {
            source.push('\n');
            source.push_str(s);
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let mut entries = vec![
            uniform(0, wgpu::ShaderStages::VERTEX),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            uniform(2, wgpu::ShaderStages::FRAGMENT),
        ];
        for (i, dimension) in textures.iter().enumerate() {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 3 + i as u32,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: *dimension,
                    multisampled: false,
                },
                count: None,
            });
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(label),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipelines = blends
            .iter()
            .map(|blend| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some("fs_main"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: *blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleStrip,
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .collect();
        // GL's defaults for the mobile textures: linear, clamped to the edge.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(label),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            label,
            pipelines,
            layout,
            sampler,
        }
    }

    /// Records one draw of the quad with pipeline `variant`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        load: Load,
        quad: &Quad,
        params: Uniforms,
        textures: &[&wgpu::TextureView],
        variant: usize,
        scissor: Option<Scissor>,
    ) {
        let quad_bytes = quad.bytes().0;
        let mut contents = quad_bytes.clone();
        contents.resize(UNIFORM_ALIGN, 0);
        let params_offset = contents.len() as u64;
        let mut params = params.0;
        if params.is_empty() {
            params.resize(16, 0);
        }
        contents.extend_from_slice(&params);
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(self.label),
            contents: &contents,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(quad_bytes.len() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: params_offset,
                    size: wgpu::BufferSize::new(params.len() as u64),
                }),
            },
        ];
        for (i, view) in textures.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 3 + i as u32,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(self.label),
            layout: &self.layout,
            entries: &entries,
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(self.label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: load.op(),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(s) = scissor {
            if s.width == 0 || s.height == 0 {
                // Nothing of the draw shows; the clear above still happened.
                return;
            }
            pass.set_scissor_rect(s.x, s.y, s.width, s.height);
        }
        pass.set_pipeline(&self.pipelines[variant]);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// All the passes for one target format, made once per device.
pub struct Passes {
    pub clip: ClipPass,
    pub blend: BlendPass,
    pub grade: GradePass,
    pub filter: FilterPass,
    pub blur: BlurPass,
    pub transition: TransitionPass,
    pub cutout: CutoutPass,
    pub copy: CopyPass,
}

impl Passes {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            clip: ClipPass::new(device, format),
            blend: BlendPass::new(device, format),
            grade: GradePass::new(device, format),
            filter: FilterPass::new(device, format),
            blur: BlurPass::new(device, format),
            transition: TransitionPass::new(device, format),
            cutout: CutoutPass::new(device, format),
            copy: CopyPass::new(device, format),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_frame_clip_quad_is_the_full_quad() {
        let quad = Quad::placed(
            [[0.0, 0.0], [10.0, 0.0], [0.0, 20.0], [10.0, 20.0]],
            10,
            20,
            [0.0; 4],
        );
        assert_eq!(quad, Quad::FULL);
    }

    #[test]
    fn a_cell_scissor_counts_rows_from_the_top() {
        // The top-right quarter of a 540 x 960 frame.
        let s = Scissor::cell([0.5, 0.0, 0.5, 0.5], 540, 960);
        assert_eq!(
            s,
            Scissor {
                x: 270,
                y: 0,
                width: 270,
                height: 480
            }
        );
    }

    #[test]
    fn matrices_multiply_column_major() {
        // A translation by (2, 3) after a scale by 4.
        let mut translate = IDENTITY;
        translate[12] = 2.0;
        translate[13] = 3.0;
        let mut scale = IDENTITY;
        scale[0] = 4.0;
        scale[5] = 4.0;
        let m = multiply(&translate, &scale);
        assert_eq!((m[0], m[5], m[12], m[13]), (4.0, 4.0, 2.0, 3.0));
    }
}
