//! Copies a texture to another target, converting the format on the way (the final frame to
//! `Rgba8Unorm` for the preview or a readback): the mobile COPY program.

use super::{Load, Program, Quad, Uniforms};

pub struct CopyPass {
    program: Program,
}

impl CopyPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "copy",
                &[include_str!("../shaders/copy.wgsl")],
                &[wgpu::TextureViewDimension::D2],
                format,
                &[None],
            ),
        }
    }

    /// Copies all of `source` over all of `target`, scaling with linear filtering if the sizes
    /// differ.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            Uniforms::default(),
            &[source],
            0,
            None,
        );
    }
}
