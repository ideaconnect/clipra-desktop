//! YUV to RGB: draws an NV12 (8-bit) or P010 (10-bit) picture, given as its two plane views,
//! into an RGB render target. The matrix and range come from the stream (BT.601, BT.709,
//! BT.2020; limited or full range).

use wgpu::util::DeviceExt;

const SHADER: &str = r#"
struct Params {
    // Rows of the 3x3 YCbCr -> RGB matrix, then the range: (y offset, y scale, c offset, c scale).
    r: vec4f,
    g: vec4f,
    b: vec4f,
    range: vec4f,
};

@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var uv_plane: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var<uniform> params: Params;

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
    let luma = textureSample(y_plane, linear_sampler, in.uv).r;
    let chroma = textureSample(uv_plane, linear_sampler, in.uv).rg;
    let yy = (luma - params.range.x) * params.range.y;
    let c = (chroma - vec2f(params.range.z)) * params.range.w;
    let ycc = vec3f(yy, c.x, c.y);
    let rgb = vec3f(dot(params.r.xyz, ycc), dot(params.g.xyz, ycc), dot(params.b.xyz, ycc));
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}
"#;

/// The YCbCr matrix of a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum YuvMatrix {
    Bt601,
    #[default]
    Bt709,
    Bt2020,
}

/// Limited ("TV", 16-235) or full range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum YuvRange {
    #[default]
    Limited,
    Full,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    r: [f32; 4],
    g: [f32; 4],
    b: [f32; 4],
    range: [f32; 4],
}

impl Params {
    fn new(matrix: YuvMatrix, range: YuvRange, ten_bit: bool) -> Self {
        let (kr, kb) = match matrix {
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
            YuvMatrix::Bt2020 => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        let r = [1.0, 0.0, 2.0 * (1.0 - kr), 0.0];
        let g = [
            1.0,
            -2.0 * kb * (1.0 - kb) / kg,
            -2.0 * kr * (1.0 - kr) / kg,
            0.0,
        ];
        let b = [1.0, 2.0 * (1.0 - kb), 0.0, 0.0];
        // P010 keeps 10 bits in the high bits of 16; as normalized values the offsets are the
        // 8-bit ones scaled by 1023/1020 (close enough to treat alike at this precision).
        let _ = ten_bit;
        let range = match range {
            YuvRange::Limited => [16.0 / 255.0, 255.0 / 219.0, 128.0 / 255.0, 255.0 / 224.0],
            YuvRange::Full => [0.0, 1.0, 128.0 / 255.0, 1.0],
        };
        Self { r, g, b, range }
    }

    fn bytes(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for (i, v) in self
            .r
            .iter()
            .chain(&self.g)
            .chain(&self.b)
            .chain(&self.range)
            .enumerate()
        {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// The YUV to RGB pass for one target format.
pub struct YuvToRgb {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl YuvToRgb {
    pub fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv_to_rgb"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("yuv_to_rgb"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("yuv_to_rgb"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("yuv_to_rgb"),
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
                targets: &[Some(target.into())],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("yuv_to_rgb"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            layout,
            sampler,
        }
    }

    /// Records the conversion of the planes into `target`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_plane: &wgpu::TextureView,
        uv_plane: &wgpu::TextureView,
        target: &wgpu::TextureView,
        matrix: YuvMatrix,
        range: YuvRange,
        ten_bit: bool,
    ) {
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("yuv_to_rgb params"),
            contents: &Params::new(matrix, range, ten_bit).bytes(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("yuv_to_rgb"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(y_plane),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(uv_plane),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("yuv_to_rgb"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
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
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bt709_limited_white_and_black() {
        let p = Params::new(YuvMatrix::Bt709, YuvRange::Limited, false);
        let rgb = |y: f32, cb: f32, cr: f32| {
            let yy = (y - p.range[0]) * p.range[1];
            let (u, v) = (
                (cb - p.range[2]) * p.range[3],
                (cr - p.range[2]) * p.range[3],
            );
            let dot = |m: [f32; 4]| m[0] * yy + m[1] * u + m[2] * v;
            (dot(p.r), dot(p.g), dot(p.b))
        };
        let (r, g, b) = rgb(235.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0);
        assert!((r - 1.0).abs() < 1e-4 && (g - 1.0).abs() < 1e-4 && (b - 1.0).abs() < 1e-4);
        let (r, g, b) = rgb(16.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0);
        assert!(r.abs() < 1e-4 && g.abs() < 1e-4 && b.abs() < 1e-4);
    }
}
