//! One direction of a separable Gaussian blur: the mobile BLUR program.

use super::{Load, Program, Quad, Uniforms};

pub struct BlurPass {
    program: Program,
}

impl BlurPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "blur",
                &[include_str!("../shaders/blur.wgsl")],
                &[wgpu::TextureViewDimension::D2],
                format,
                &[None],
            ),
        }
    }

    /// Blurs `input` into `target` along `step` (texture coordinates between taps: a quarter of
    /// the deviation, across or down).
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        target: &wgpu::TextureView,
        step: [f32; 2],
    ) {
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            Uniforms::default().vec4([step[0], step[1], 0.0, 0.0]),
            &[input],
            0,
            None,
        );
    }
}
