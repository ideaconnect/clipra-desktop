//! A picture with an opacity, placed by a quad: the mobile CLIP_2D (and CLIP_EXTERNAL) program.

use super::{Load, Program, Quad, Scissor, Uniforms};

/// How a clip lands on its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipBlend {
    /// Replaces what is there (a clip drawn alone, or into an effect texture).
    Replace,
    /// Alpha blending onto the canvas, as the mobile Normal mode:
    /// `glBlendFuncSeparate(SRC_ALPHA, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)`.
    Over,
}

pub struct ClipPass {
    program: Program,
}

const OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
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

    /// Draws `picture` (upright, straight alpha) at `opacity` through `quad` into `target`, cut
    /// to `scissor` when given.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        load: Load,
        picture: &wgpu::TextureView,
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
            Uniforms::default().vec4([opacity, 0.0, 0.0, 0.0]),
            &[picture],
            variant,
            scissor,
        );
    }
}
