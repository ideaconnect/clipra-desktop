//! YUV to RGB: draws an NV12 (8-bit) or P010 (10-bit) picture, given as its two plane views,
//! into an RGB render target. The matrix and range come from the stream (BT.601, BT.709,
//! BT.2020; limited or full range).
//!
//! HDR pictures (PQ or HLG, [`Transfer`]) are tone-mapped to SDR BT.709 on the way (ADR 0004,
//! point 7), so everything after this pass is SDR:
//!
//! 1. The signal becomes display light: PQ's EOTF (SMPTE ST 2084), or HLG's inverse OETF and
//!    its OOTF on the nominal 1000 cd/m² display (ITU-R BT.2100).
//! 2. BT.2020 primaries become BT.709 (BT.2087), in linear light. A colour outside BT.709 comes
//!    onto its edge toward the grey of its own luminance.
//! 3. The brightest channel goes through BT.2390's EETF, from the source's peak
//!    ([`HDR_SOURCE_PEAK`]) to SDR white, and the other channels keep their share of it, which
//!    keeps the hue. The curve is straight up to its knee and bends above it, in PQ's
//!    perceptual scale.
//! 4. SDR white stands for HDR's reference white ([`HDR_REFERENCE_WHITE`], BT.2408), and BT.1886
//!    (gamma 2.4) encodes the result as the SDR video the rest of the pipeline draws.
//!
//! Mobile does the same maths with the same constants (`ToneMapping` in its `core:model`), so
//! both apps draw an HDR video alike. `ToneMapping` in `clipra-model` is mobile's, ported: it does
//! the maths on the CPU for thumbnails, filmstrips and stills. A change to the maths or the
//! constants here has to reach both.

use wgpu::util::DeviceExt;

/// WGSL for every shader that samples a decoded plane ([`Planes`]): `in_plane` gives where the
/// point `at` (0 to 1) of a picture is in a plane that holds `size` pixels of it, at its top left.
/// What a decoder stores beyond them is padding, which a linear sampler must not reach.
pub const IN_PLANE_WGSL: &str = r#"
fn in_plane(plane: texture_2d<f32>, at: vec2f, size: vec2f) -> vec2f {
    let stored = vec2f(textureDimensions(plane));
    return min(at * (size / stored), (size - 0.5) / stored);
}
"#;

/// A decoded picture's planes. A decoder may store more than the picture: H.264 has whole blocks of
/// 16, so 1080 rows are stored as 1088, and Vulkan Video's image holds them all.
#[derive(Clone, Copy)]
pub struct Planes<'a> {
    pub y: &'a wgpu::TextureView,
    /// The chroma plane, half the size of `y`.
    pub uv: &'a wgpu::TextureView,
    /// The size of the picture, which is at the planes' top left.
    pub picture: [u32; 2],
}

const SHADER: &str = r#"
struct Params {
    // Rows of the 3x3 YCbCr -> RGB matrix, then the range: (y offset, y scale, c offset, c scale).
    r: vec4f,
    g: vec4f,
    b: vec4f,
    range: vec4f,
    // HDR only. Rows of the linear-light conversion from the source's primaries to BT.709.
    gamut_r: vec4f,
    gamut_g: vec4f,
    gamut_b: vec4f,
    // (transfer: 0 SDR, 1 PQ, 2 HLG; the source's peak as a PQ signal; SDR white as a share of
    // it, BT.2390's maxLum; where the curve starts to bend, BT.2390's KS).
    tone: vec4f,
    // (SDR white and HLG's nominal peak in PQ's units, 1.0 = 10000 cd/m2; HLG's system gamma;
    // unused).
    light: vec4f,
    // The picture's width and height in the luma plane, then in the chroma plane.
    picture: vec4f,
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

// SMPTE ST 2084 (PQ).
const PQ_M1: f32 = 0.1593017578125;
const PQ_M2: f32 = 78.84375;
const PQ_C1: f32 = 0.8359375;
const PQ_C2: f32 = 18.8515625;
const PQ_C3: f32 = 18.6875;
// ITU-R BT.2100 (HLG).
const HLG_A: f32 = 0.17883277;
const HLG_B: f32 = 0.28466892;
const HLG_C: f32 = 0.55991073;

// A PQ signal to light, 1.0 = 10000 cd/m2 (the EOTF).
fn pq_light(e: f32) -> f32 {
    let p = pow(clamp(e, 0.0, 1.0), 1.0 / PQ_M2);
    return pow(max(p - PQ_C1, 0.0) / (PQ_C2 - PQ_C3 * p), 1.0 / PQ_M1);
}

// Light, 1.0 = 10000 cd/m2, to a PQ signal (the inverse EOTF).
fn pq_signal(light: f32) -> f32 {
    let y = pow(max(light, 0.0), PQ_M1);
    return pow((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y), PQ_M2);
}

// An HLG signal to scene light, 0 to 1 (the inverse OETF).
fn hlg_scene(e: f32) -> f32 {
    if e <= 0.5 {
        return e * e / 3.0;
    }
    return (exp((e - HLG_C) / HLG_A) + HLG_B) / 12.0;
}

// An HLG picture as its nominal display shows it (the OOTF), in PQ's units.
fn hlg_light(e: vec3f) -> vec3f {
    let scene = vec3f(hlg_scene(e.r), hlg_scene(e.g), hlg_scene(e.b));
    let ys = dot(vec3f(0.2627, 0.6780, 0.0593), scene);
    return params.light.y * pow(max(ys, 1e-6), params.light.z - 1.0) * scene;
}

// BT.2390's EETF on a PQ signal: the source's range onto SDR white's, unchanged below the knee
// and bent by a Hermite spline above it.
fn eetf(e: f32) -> f32 {
    let source = params.tone.y;
    let max_lum = params.tone.z;
    let ks = params.tone.w;
    let e1 = clamp(e / source, 0.0, 1.0);
    if e1 < ks {
        return e1 * source;
    }
    let t = (e1 - ks) / (1.0 - ks);
    let t2 = t * t;
    let t3 = t2 * t;
    let bent = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks)
        + (-2.0 * t3 + 3.0 * t2) * max_lum;
    return bent * source;
}

// An HDR picture's R'G'B' (BT.2020) to SDR BT.709 R'G'B'.
fn to_sdr(signal: vec3f) -> vec3f {
    var light: vec3f;
    if params.tone.x < 1.5 {
        light = vec3f(pq_light(signal.r), pq_light(signal.g), pq_light(signal.b));
    } else {
        light = hlg_light(signal);
    }
    var rgb = vec3f(
        dot(params.gamut_r.xyz, light),
        dot(params.gamut_g.xyz, light),
        dot(params.gamut_b.xyz, light),
    );
    // A colour outside BT.709 comes onto its edge toward the grey of its own luminance.
    let low = min(rgb.r, min(rgb.g, rgb.b));
    if low < 0.0 {
        let luma = dot(vec3f(0.2126, 0.7152, 0.0722), rgb);
        rgb = select(vec3f(0.0), luma + (rgb - luma) * (luma / (luma - low)), luma > 0.0);
    }
    // The brightest channel goes through the curve; the others keep their share of it.
    let peak = max(rgb.r, max(rgb.g, rgb.b));
    if peak > 0.0 {
        rgb *= pq_light(eetf(pq_signal(peak))) / peak;
    }
    // SDR white is HDR's reference white, encoded with BT.1886's gamma.
    return pow(clamp(rgb / params.light.x, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / 2.4));
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let y_at = in_plane(y_plane, in.uv, params.picture.xy);
    let uv_at = in_plane(uv_plane, in.uv, params.picture.zw);
    let luma = textureSample(y_plane, linear_sampler, y_at).r;
    let chroma = textureSample(uv_plane, linear_sampler, uv_at).rg;
    let yy = (luma - params.range.x) * params.range.y;
    let c = (chroma - vec2f(params.range.z)) * params.range.w;
    let ycc = vec3f(yy, c.x, c.y);
    let rgb = vec3f(dot(params.r.xyz, ycc), dot(params.g.xyz, ycc), dot(params.b.xyz, ycc));
    let signal = clamp(rgb, vec3f(0.0), vec3f(1.0));
    if params.tone.x < 0.5 {
        return vec4f(signal, 1.0);
    }
    return vec4f(to_sdr(signal), 1.0);
}
"#;

/// The luminance SDR white stands for in a tone-mapped HDR picture, in cd/m²: HDR's reference
/// (diffuse) white, ITU-R BT.2408, where PQ and HLG put a white page or a face's highlights.
pub const HDR_REFERENCE_WHITE: f32 = 203.0;

/// The peak luminance of HDR sources, in cd/m², which the tone mapping brings down to SDR
/// white: HLG's nominal display peak (BT.2100), and the mastering peak of most PQ video, phone
/// footage included. Brighter PQ highlights clip at it.
pub const HDR_SOURCE_PEAK: f32 = 1000.0;

/// HLG's system gamma on its nominal 1000 cd/m² display (BT.2100).
const HLG_SYSTEM_GAMMA: f32 = 1.2;

/// PQ's full scale, in cd/m².
const PQ_PEAK: f32 = 10000.0;

/// BT.2020 to BT.709 primaries in linear light (ITU-R BT.2087), rows.
const BT2020_TO_BT709: [[f32; 3]; 3] = [
    [1.660_491, -0.587_641_1, -0.072_849_9],
    [-0.124_550_5, 1.132_899_9, -0.008_349_4],
    [-0.018_150_8, -0.100_578_9, 1.118_729_7],
];

const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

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

/// The transfer function a picture is encoded with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Transfer {
    /// SDR (BT.709, BT.601, sRGB and the like): drawn as it is.
    #[default]
    Sdr,
    /// PQ (SMPTE ST 2084), as HDR10 and HDR10+: tone-mapped to SDR.
    Pq,
    /// HLG (ARIB STD-B67): tone-mapped to SDR.
    Hlg,
}

impl Transfer {
    pub fn is_hdr(self) -> bool {
        self != Transfer::Sdr
    }
}

/// The colour primaries of an HDR picture; SDR pictures are drawn in their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Primaries {
    #[default]
    Bt709,
    Bt2020,
}

/// What the stream says of a picture's colour, and its depth: how [`YuvToRgb`] reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct YuvColor {
    pub matrix: YuvMatrix,
    pub range: YuvRange,
    pub transfer: Transfer,
    pub primaries: Primaries,
    /// P010 (10 bits in the high bits of 16) rather than NV12.
    pub ten_bit: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    r: [f32; 4],
    g: [f32; 4],
    b: [f32; 4],
    range: [f32; 4],
    gamut: [[f32; 4]; 3],
    tone: [f32; 4],
    light: [f32; 4],
    picture: [f32; 4],
}

impl Params {
    fn new(color: &YuvColor, [width, height]: [u32; 2]) -> Self {
        let (kr, kb) = match color.matrix {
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
        // A code value as the texture reads it: n / 255 at 8 bits, and at 10 bits, which P010
        // keeps in the high bits of 16, n * 64 / 65535. Limited range is 16-235 (luma) and
        // 16-240 (chroma) at 8 bits, four times that at 10.
        let (unit, scale) = if color.ten_bit {
            (64.0 / 65535.0, 4.0)
        } else {
            (1.0 / 255.0, 1.0)
        };
        let zero = 128.0 * scale * unit;
        let range = match color.range {
            YuvRange::Limited => [
                16.0 * scale * unit,
                1.0 / (219.0 * scale * unit),
                zero,
                1.0 / (224.0 * scale * unit),
            ],
            YuvRange::Full => {
                let full = 1.0 / ((256.0 * scale - 1.0) * unit);
                [0.0, full, zero, full]
            }
        };
        let gamut = match color.primaries {
            Primaries::Bt709 => IDENTITY,
            Primaries::Bt2020 => BT2020_TO_BT709,
        }
        .map(|[x, y, z]| [x, y, z, 0.0]);
        let (tone, light) = match color.transfer {
            Transfer::Sdr => ([0.0; 4], [1.0, 0.0, 0.0, 0.0]),
            transfer => {
                let source = pq_signal(HDR_SOURCE_PEAK);
                let max_lum = pq_signal(HDR_REFERENCE_WHITE) / source;
                let kind = if transfer == Transfer::Pq { 1.0 } else { 2.0 };
                (
                    [kind, source, max_lum, 1.5 * max_lum - 0.5],
                    [
                        HDR_REFERENCE_WHITE / PQ_PEAK,
                        HDR_SOURCE_PEAK / PQ_PEAK,
                        HLG_SYSTEM_GAMMA,
                        0.0,
                    ],
                )
            }
        };
        Self {
            r,
            g,
            b,
            range,
            gamut,
            tone,
            light,
            picture: [width, height, width.div_ceil(2), height.div_ceil(2)].map(|v| v as f32),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        [self.r, self.g, self.b, self.range]
            .iter()
            .chain(&self.gamut)
            .chain([&self.tone, &self.light, &self.picture])
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }
}

/// `nits` as a PQ signal (SMPTE ST 2084's inverse EOTF).
fn pq_signal(nits: f32) -> f32 {
    let (m1, m2) = (2610.0 / 16384.0, 2523.0 / 4096.0 * 128.0);
    let (c1, c2, c3) = (
        3424.0 / 4096.0,
        2413.0 / 4096.0 * 32.0,
        2392.0 / 4096.0 * 32.0,
    );
    let y = (f64::from(nits) / f64::from(PQ_PEAK)).max(0.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2) as f32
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
            source: wgpu::ShaderSource::Wgsl([IN_PLANE_WGSL, SHADER].concat().into()),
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

    /// Records the conversion of the planes, read as `color` says, into `target`.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        planes: &Planes,
        target: &wgpu::TextureView,
        color: &YuvColor,
    ) {
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("yuv_to_rgb params"),
            contents: &Params::new(color, planes.picture).bytes(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("yuv_to_rgb"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(planes.y),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(planes.uv),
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

    /// R'G'B' of a code value triple, as the shader computes it before any tone mapping.
    fn rgb(p: &Params, y: f32, cb: f32, cr: f32) -> [f32; 3] {
        let yy = (y - p.range[0]) * p.range[1];
        let (u, v) = (
            (cb - p.range[2]) * p.range[3],
            (cr - p.range[2]) * p.range[3],
        );
        let dot = |m: [f32; 4]| m[0] * yy + m[1] * u + m[2] * v;
        [dot(p.r), dot(p.g), dot(p.b)]
    }

    fn close(actual: [f32; 3], expected: f32) -> bool {
        actual.iter().all(|c| (c - expected).abs() < 1e-4)
    }

    #[test]
    fn bt709_limited_white_and_black() {
        let p = Params::new(&YuvColor::default(), [1, 1]);
        let code = |v: f32| v / 255.0;
        assert!(close(rgb(&p, code(235.0), code(128.0), code(128.0)), 1.0));
        assert!(close(rgb(&p, code(16.0), code(128.0), code(128.0)), 0.0));
    }

    #[test]
    fn ten_bit_codes_are_read_where_p010_keeps_them() {
        // P010 keeps 10 bits in the high bits of 16: limited range is 64-940, full 0-1023.
        let code = |v: f32| v * 64.0 / 65535.0;
        let limited = Params::new(
            &YuvColor {
                ten_bit: true,
                ..YuvColor::default()
            },
            [1, 1],
        );
        assert!(close(
            rgb(&limited, code(940.0), code(512.0), code(512.0)),
            1.0
        ));
        assert!(close(
            rgb(&limited, code(64.0), code(512.0), code(512.0)),
            0.0
        ));
        let full = Params::new(
            &YuvColor {
                ten_bit: true,
                range: YuvRange::Full,
                ..YuvColor::default()
            },
            [1, 1],
        );
        assert!(close(
            rgb(&full, code(1023.0), code(512.0), code(512.0)),
            1.0
        ));
        assert!(close(rgb(&full, 0.0, code(512.0), code(512.0)), 0.0));
    }

    #[test]
    fn pq_signals_of_the_reference_luminances() {
        // SMPTE ST 2084: 1000 cd/m² is 0.7518 and BT.2408's reference white 0.5807.
        assert!((pq_signal(1000.0) - 0.751_827).abs() < 1e-5);
        assert!((pq_signal(203.0) - 0.580_689).abs() < 1e-5);
        assert!(pq_signal(0.0) < 1e-6);
        assert!((pq_signal(10000.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn hdr_maps_its_peak_to_sdr_white_and_bends_above_the_knee() {
        for transfer in [Transfer::Pq, Transfer::Hlg] {
            let p = Params::new(
                &YuvColor {
                    transfer,
                    primaries: Primaries::Bt2020,
                    ..YuvColor::default()
                },
                [1, 1],
            );
            let [kind, source, max_lum, ks] = p.tone;
            assert_eq!(kind, if transfer == Transfer::Pq { 1.0 } else { 2.0 });
            assert!((source - 0.751_827).abs() < 1e-5);
            assert!((max_lum - 0.580_689 / 0.751_827).abs() < 1e-5);
            // The knee lies under SDR white, and BT.2390 needs it at or above zero.
            assert!(ks > 0.0 && ks < max_lum, "{ks}");
            assert!((p.light[0] - 0.0203).abs() < 1e-7);
            assert_eq!(p.gamut[0][..3], BT2020_TO_BT709[0]);
        }
        let sdr = Params::new(&YuvColor::default(), [1, 1]);
        assert_eq!(sdr.tone[0], 0.0);
    }

    #[test]
    fn bt2020_to_bt709_keeps_white() {
        for row in BT2020_TO_BT709 {
            assert!((row.iter().sum::<f32>() - 1.0).abs() < 1e-5, "{row:?}");
        }
    }

    #[test]
    fn params_fill_the_uniform_in_order() {
        let p = Params::new(
            &YuvColor {
                transfer: Transfer::Hlg,
                primaries: Primaries::Bt2020,
                ..YuvColor::default()
            },
            [71, 55],
        );
        let bytes = p.bytes();
        assert_eq!(bytes.len(), 10 * 16);
        let at = |i: usize| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(at(16), BT2020_TO_BT709[0][0]);
        assert_eq!(at(28), 2.0);
        assert_eq!(at(34), HLG_SYSTEM_GAMMA);
        // The picture in the luma plane, then in the chroma plane, rounded up.
        assert_eq!([at(36), at(37), at(38), at(39)], [71.0, 55.0, 36.0, 28.0]);
    }
}
