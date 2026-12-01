//! Cutout (#50) and chroma key (#51): the mobile CUTOUT program.

use clipra_model::cutout_math::CutoutMath;
use clipra_model::{Behind, Cutout};

use super::{IDENTITY, Load, Mat4, Program, Quad, Uniforms};

/// A person mask (#50) on the GPU: `CutoutMath::MASK_SIZE`² confidences, top row first, one
/// byte each. Upload each frame's mask with [`PersonMask::write`].
pub struct PersonMask {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl PersonMask {
    pub const SIZE: u32 = CutoutMath::MASK_SIZE as u32;

    pub fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("person mask"),
            size: wgpu::Extent3d {
                width: Self::SIZE,
                height: Self::SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self { texture, view }
    }

    /// Uploads one frame's mask: `SIZE`² bytes, top row first.
    pub fn write(&self, queue: &wgpu::Queue, mask: &[u8]) {
        assert_eq!(
            mask.len(),
            (Self::SIZE * Self::SIZE) as usize,
            "a mask is 256 x 256"
        );
        queue.write_texture(
            self.texture.as_image_copy(),
            mask,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(Self::SIZE),
                rows_per_image: Some(Self::SIZE),
            },
            self.texture.size(),
        );
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }
}

/// The cutout pass's parameters (the mobile `cutoutPass` uniforms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutoutParams {
    /// 0 the layers below (straight alpha), 1 the blurred background, 2 a colour, 3 the
    /// weighted background the blur behind blurs.
    pub behind: i32,
    /// Straight RGB, 0 to 1.
    pub color: [f32; 3],
    pub edge_refine: f32,
    pub hair_detail: f32,
    /// The key's chroma (`CutoutMath::chroma`) when keyed.
    pub key: Option<[f32; 2]>,
    pub similarity: f32,
    pub smoothness: f32,
    pub spill: f32,
    /// Where the mask reads from (stabilization, #54), on GL texture coordinates.
    pub mask_matrix: Mat4,
}

impl CutoutParams {
    /// The parameters of `cutout`; `background` asks for the weighted background of the blur
    /// behind (#238) instead of the cut-out picture.
    pub fn new(cutout: &Cutout, mask_matrix: Option<Mat4>, background: bool) -> Self {
        let behind = if background {
            3
        } else {
            match cutout.behind {
                Behind::LayerBelow | Behind::Clear => 0,
                Behind::Blur => 1,
                Behind::Color => 2,
            }
        };
        let channel = |color: i64, shift: u32| ((color >> shift) & 0xFF) as f32 / 255.0;
        let key = cutout.key.as_ref();
        let key_color = key.map_or(0, |k| k.color);
        Self {
            behind,
            color: [
                channel(cutout.color, 16),
                channel(cutout.color, 8),
                channel(cutout.color, 0),
            ],
            edge_refine: cutout.edge_refine,
            hair_detail: cutout.hair_detail,
            key: key.map(|_| {
                CutoutMath::chroma(
                    channel(key_color, 16),
                    channel(key_color, 8),
                    channel(key_color, 0),
                )
            }),
            similarity: key.map_or(0.0, |k| k.similarity),
            smoothness: key.map_or(0.0, |k| k.smoothness),
            spill: key.map_or(0.0, |k| k.spill),
            mask_matrix: mask_matrix.unwrap_or(IDENTITY),
        }
    }

    fn uniforms(&self) -> Uniforms {
        let key = self.key.unwrap_or([0.0; 2]);
        Uniforms::default()
            .mat4(&self.mask_matrix)
            .vec4([self.color[0], self.color[1], self.color[2], 0.0])
            .vec4([key[0], key[1], self.similarity, self.smoothness])
            .vec4([self.spill, self.edge_refine, self.hair_detail, 0.0])
            .ivec4([self.behind, self.key.is_some() as i32, 0, 0])
    }
}

pub struct CutoutPass {
    program: Program,
}

impl CutoutPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "cutout",
                &[include_str!("../shaders/cutout.wgsl")],
                &[
                    wgpu::TextureViewDimension::D2,
                    wgpu::TextureViewDimension::D2,
                    wgpu::TextureViewDimension::D2,
                ],
                format,
                &[None],
            ),
        }
    }

    /// Cuts `input` out into `target`. `mask` is the person mask (`None` when keyed: the
    /// shader doesn't read it), `blurred` the blurred weighted background for Blur behind (any
    /// texture otherwise).
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        mask: Option<&wgpu::TextureView>,
        blurred: &wgpu::TextureView,
        target: &wgpu::TextureView,
        params: &CutoutParams,
    ) {
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            params.uniforms(),
            &[input, mask.unwrap_or(input), blurred],
            0,
            None,
        );
    }
}
