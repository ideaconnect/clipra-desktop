//! A picture with an opacity, placed by a quad: the mobile CLIP_2D (and CLIP_EXTERNAL) program.

use super::{Load, Program, Quad, Scissor, Uniforms};

/// How a clip lands on its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipBlend {
    /// Replaces what is there (a clip drawn alone, or into an effect texture).
    Replace,
    /// Premultiplied alpha blending onto the canvas, as the mobile Normal mode:
    /// `glBlendFunc(ONE, ONE_MINUS_SRC_ALPHA)`.
    Over,
}

pub struct ClipPass {
    program: Program,
}

const OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

impl ClipPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "clip",
                &[include_str!("../shaders/clip.wgsl")],
                &[wgpu::TextureViewDimension::D2],
                format,
                &[None, Some(OVER)],
            ),
        }
    }

    /// Draws `picture` (upright) at `opacity` through `quad` into `target`, premultiplied, cut
    /// to `scissor` when given. `straight` says that the picture has straight alpha, as one from
    /// outside the compositor does; the compositor's own textures are premultiplied.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        load: Load,
        picture: &wgpu::TextureView,
        straight: bool,
        quad: &Quad,
        opacity: f32,
        blend: ClipBlend,
        scissor: Option<Scissor>,
    ) {
        let variant = match blend {
            ClipBlend::Replace => 0,
            ClipBlend::Over => 1,
        };
        self.program.draw(
            device,
            encoder,
            target,
            load,
            quad,
            Uniforms::default().vec4([opacity, f32::from(straight), 0.0, 0.0]),
            &[picture],
            variant,
            scissor,
        );
    }
}
