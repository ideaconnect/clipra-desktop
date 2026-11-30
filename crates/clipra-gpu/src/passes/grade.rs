//! A clip's colour grade (#28): the mobile GRADE program, as `ColorMath` grades a pixel, and
//! the LUT as a 3D texture.

use clipra_model::color_math::ColorMath;
use clipra_model::cube_lut::CubeLut;
use clipra_model::{ColorGrade, HueRange};

use super::{Load, Program, Quad, Uniforms};

/// A LUT (#28) on the GPU: a `size`³ 3D texture, red across, green down and blue through the
/// slices, with the table's domain. Make one per table and keep it while clips use it.
pub struct GpuLut {
    view: wgpu::TextureView,
    size: i32,
    domain_min: [f32; 3],
    domain_max: [f32; 3],
}

impl GpuLut {
    /// Uploads `lut`. Values are clamped to 0 to 1 as the mobile texture holds them, and kept
    /// as 16-bit floats (mobile rounds them to 8 bits).
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, lut: &CubeLut) -> Self {
        let n = lut.size() as u32;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lut"),
            size: wgpu::Extent3d {
                width: n,
                height: n,
                depth_or_array_layers: n,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // `.cube` order (red fastest, then green, then blue) is the texture's row order.
        let mut data = Vec::with_capacity((n * n * n * 8) as usize);
        for rgb in lut.values().as_chunks::<3>().0 {
            for &v in rgb.iter().chain(&[1.0]) {
                data.extend_from_slice(&f16_bits(v.clamp(0.0, 1.0)).to_le_bytes());
            }
        }
        queue.write_texture(
            texture.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n * 8),
                rows_per_image: Some(n),
            },
            texture.size(),
        );
        Self {
            view: texture.create_view(&Default::default()),
            size: lut.size(),
            domain_min: lut.domain_min(),
            domain_max: lut.domain_max(),
        }
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }
}

/// The grade pass's parameters (the mobile `gradePass` uniforms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradeParams {
    pub gain: [f32; 3],
    pub contrast: f32,
    pub saturation: f32,
    /// Per range in `HueRange::ALL` order: hue, saturation and luminance shifts (-1 to 1).
    pub hsl: Option<[[f32; 3]; 8]>,
    /// The LUT's strength (0 to 1) when a LUT applies.
    pub lut_strength: Option<f32>,
    /// -1 to 1.
    pub vignette: f32,
    /// Left of this (a fraction of the width) the picture shows ungraded; `None` for no split.
    pub split: Option<f32>,
}

impl GradeParams {
    /// The parameters of `grade`, as the mobile `gradePass` sets them. `has_lut`: the clip's
    /// LUT resolved to a table, which is used when the grade names one at a strength above 0.
    pub fn new(grade: &ColorGrade, has_lut: bool, split: Option<f32>) -> Self {
        let exposure = 2f64.powf((grade.exposure / 100.0 / ColorMath::GAMMA) as f64) as f32;
        let warm = ColorMath::TEMPERATURE * grade.temperature / 100.0;
        let magenta = ColorMath::TINT * grade.tint / 100.0;
        let shifts = ColorMath::shifts(grade);
        let hsl = shifts.iter().any(|s| *s != 0.0).then(|| {
            let mut out = [[0.0; 3]; HueRange::ALL.len()];
            for (i, range) in out.iter_mut().enumerate() {
                range.copy_from_slice(&shifts[i * 3..i * 3 + 3]);
            }
            out
        });
        let uses_lut = has_lut && grade.lut.is_some() && grade.lut_strength > 0.0;
        Self {
            gain: [
                exposure * (1.0 + warm),
                exposure * (1.0 - magenta),
                exposure * (1.0 - warm),
            ],
            contrast: 1.0 + ColorMath::CONTRAST * grade.contrast / 100.0,
            saturation: 1.0 + grade.saturation / 100.0,
            hsl,
            lut_strength: uses_lut.then(|| grade.lut_strength.clamp(0.0, 1.0)),
            vignette: grade.vignette / 100.0,
            split,
        }
    }

    fn uniforms(&self, lut: Option<&GpuLut>) -> Uniforms {
        let lut = lut.filter(|_| self.lut_strength.is_some());
        let size = lut.map_or(2, |l| l.size) as f32;
        let min = lut.map_or([0.0; 3], |l| l.domain_min);
        let max = lut.map_or([1.0; 3], |l| l.domain_max);
        let mut u = Uniforms::default()
            .vec4([self.gain[0], self.gain[1], self.gain[2], 0.0])
            .vec4([
                self.contrast,
                self.saturation,
                self.vignette,
                self.split.unwrap_or(-1.0),
            ])
            .ivec4([self.hsl.is_some() as i32, lut.is_some() as i32, 0, 0])
            .vec4([min[0], min[1], min[2], size])
            .vec4([max[0], max[1], max[2], self.lut_strength.unwrap_or(0.0)]);
        for s in self.hsl.unwrap_or_default() {
            u = u.vec4([s[0], s[1], s[2], 0.0]);
        }
        u
    }
}

pub struct GradePass {
    program: Program,
    /// Bound when no LUT applies; the shader doesn't read it.
    no_lut: wgpu::TextureView,
}

impl GradePass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let no_lut = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("no lut"),
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 2,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        Self {
            program: Program::new(
                device,
                "grade",
                &[include_str!("../shaders/grade.wgsl")],
                &[
                    wgpu::TextureViewDimension::D2,
                    wgpu::TextureViewDimension::D3,
                ],
                format,
                &[None],
            ),
            no_lut,
        }
    }

    /// Grades `input` into `target`.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        target: &wgpu::TextureView,
        params: &GradeParams,
        lut: Option<&GpuLut>,
    ) {
        let lut_view = lut
            .filter(|_| params.lut_strength.is_some())
            .map_or(&self.no_lut, |l| &l.view);
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            params.uniforms(lut),
            &[input, lut_view],
            0,
            None,
        );
    }
}

/// `x` as an IEEE half float, rounded to nearest, ties to even.
pub(crate) fn f16_bits(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xFF) as i32;
    let mantissa = bits & 0x7F_FFFF;
    if exponent == 0xFF {
        // Infinity or NaN.
        return sign | 0x7C00 | if mantissa != 0 { 0x200 } else { 0 };
    }
    let e = exponent - 127 + 15;
    if e >= 0x1F {
        return sign | 0x7C00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        // Subnormal: shift the full mantissa (with its leading 1) into place.
        let m = mantissa | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rest = m & ((1 << shift) - 1);
        let mut out = m >> shift;
        if rest > half || (rest == half && out & 1 == 1) {
            out += 1;
        }
        return sign | out as u16;
    }
    let mut out = ((e as u32) << 10) | (mantissa >> 13);
    let rest = mantissa & 0x1FFF;
    if rest > 0x1000 || (rest == 0x1000 && out & 1 == 1) {
        // A carry into the exponent is the right rounding too.
        out += 1;
    }
    sign | out as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_round_to_nearest() {
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(1.0), 0x3C00);
        assert_eq!(f16_bits(0.5), 0x3800);
        assert_eq!(f16_bits(-2.0), 0xC000);
        // 1 + 2^-11 is a tie between 1 and 1 + 2^-10: it goes to the even one, 1.
        assert_eq!(f16_bits(1.0 + 2f32.powi(-11)), 0x3C00);
        assert_eq!(f16_bits(2f32.powi(-24)), 1);
    }

    #[test]
    fn a_neutral_grade_has_unit_gains() {
        let p = GradeParams::new(&ColorGrade::default(), false, None);
        assert_eq!(p.gain, [1.0; 3]);
        assert_eq!((p.contrast, p.saturation), (1.0, 1.0));
        assert!(p.hsl.is_none() && p.lut_strength.is_none());
    }

    #[test]
    fn a_lut_applies_only_when_named_and_resolved() {
        let named = ColorGrade {
            lut: Some("builtin:teal_orange".into()),
            lut_strength: 0.8,
            ..Default::default()
        };
        assert_eq!(GradeParams::new(&named, true, None).lut_strength, Some(0.8));
        assert_eq!(GradeParams::new(&named, false, None).lut_strength, None);
        let off = ColorGrade {
            lut_strength: 0.0,
            ..named.clone()
        };
        assert_eq!(GradeParams::new(&off, true, None).lut_strength, None);
    }
}
