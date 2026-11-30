//! One of the 24 transitions (#26) between two clips, each drawn alone: the mobile TRANSITION
//! program.

use clipra_model::transitions::Transitions;

use super::{Load, Program, Quad, Uniforms};

/// The transition pass's parameters (the mobile `drawTransition` uniforms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionParams {
    /// Its place in `Transitions::ALL`.
    pub kind: i32,
    /// 0 to 1, eased.
    pub progress: f32,
    /// Left, top, width and height of where it plays, in fractions of the frame, y down (the
    /// whole frame in a project; a cell in a mosaic).
    pub region: [f32; 4],
    /// The frame's size in pixels, for the region's aspect.
    pub frame: [u32; 2],
    /// Seconds; moves the shake, the glitch bands and the burn's edge.
    pub time: f32,
}

impl TransitionParams {
    /// The number the shader uses for transition `type`, or `None` for an unknown one.
    pub fn kind_of(r#type: &str) -> Option<i32> {
        Transitions::ALL
            .iter()
            .position(|t| *t == r#type)
            .map(|i| i as i32)
    }

    fn uniforms(&self) -> Uniforms {
        let [left, top, width, height] = self.region;
        let aspect = width * self.frame[0] as f32 / (height * self.frame[1] as f32);
        Uniforms::default()
            .vec4([left, 1.0 - top - height, width, height])
            .vec4([self.progress, aspect, self.time, 0.0])
            .ivec4([self.kind, 0, 0, 0])
    }
}

pub struct TransitionPass {
    program: Program,
}

impl TransitionPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "transition",
                &[include_str!("../shaders/transition.wgsl")],
                &[
                    wgpu::TextureViewDimension::D2,
                    wgpu::TextureViewDimension::D2,
                ],
                format,
                &[None],
            ),
        }
    }

    /// Combines `from` and `to` (each a clip drawn alone, frame-sized) into `target`.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        from: &wgpu::TextureView,
        to: &wgpu::TextureView,
        target: &wgpu::TextureView,
        params: &TransitionParams,
    ) {
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            params.uniforms(),
            &[from, to],
            0,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_are_numbered_as_on_mobile() {
        assert_eq!(TransitionParams::kind_of("dissolve"), Some(0));
        assert_eq!(TransitionParams::kind_of("cube"), Some(16));
        assert_eq!(TransitionParams::kind_of("ink"), Some(23));
        assert_eq!(TransitionParams::kind_of("nope"), None);
    }
}
