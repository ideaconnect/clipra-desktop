//! Blends a clip layer onto the canvas with one of the 16 blend modes: the mobile BLEND program.

use clipra_model::BlendMode;

use super::{Load, Program, Quad, Uniforms};

pub struct BlendPass {
    program: Program,
}

/// The number the shaders use for `mode` (the mobile `Shaders.blendIndex`): its place in
/// `BlendMode::ALL`.
pub fn blend_index(mode: BlendMode) -> i32 {
    BlendMode::ALL.iter().position(|m| *m == mode).unwrap_or(0) as i32
}

impl BlendPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "blend",
                &[
                    super::BLEND_FUNCTIONS,
                    include_str!("../shaders/blend.wgsl"),
                ],
                &[
                    wgpu::TextureViewDimension::D2,
                    wgpu::TextureViewDimension::D2,
                ],
                format,
                &[None],
            ),
        }
    }

    /// Writes `layer` (premultiplied) at `opacity`, blended with `mode` over `canvas`, into
    /// `target` (another texture of the same size; a pass cannot read its own target).
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        canvas: &wgpu::TextureView,
        layer: &wgpu::TextureView,
        target: &wgpu::TextureView,
        mode: BlendMode,
        opacity: f32,
    ) {
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            Uniforms::default()
                .ivec4([blend_index(mode), 0, 0, 0])
                .vec4([opacity, 0.0, 0.0, 0.0]),
            &[canvas, layer],
            0,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_numbered_as_on_mobile() {
        assert_eq!(blend_index(BlendMode::Normal), 0);
        assert_eq!(blend_index(BlendMode::Dodge), 8);
        assert_eq!(blend_index(BlendMode::Luminosity), 15);
    }
}
