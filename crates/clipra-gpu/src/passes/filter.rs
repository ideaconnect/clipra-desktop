//! One filter (#25) on a clip's picture, limited by a mask (#27): the mobile FILTER program.
//! `FilterRecipes` gives what each filter does.

use clipra_model::filters::Filters;
use clipra_model::{BlendMode, Mask, MaskShape};

use super::blend::blend_index;
use super::{Load, Mat4, Program, Quad, Uniforms};
use crate::filter_recipes::{FilterRecipe, Overlay, Stop};

/// Where a filter shows (the mobile `setMaskUniforms`), in fractions of the picture, y down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskParams {
    /// 0 none, 1 rectangle, 2 oval.
    pub shape: i32,
    pub centre: [f32; 2],
    pub size: [f32; 2],
    /// Turned clockwise, radians.
    pub turn: f32,
    /// In fractions of the picture's shorter side.
    pub feather: f32,
    pub corner_radius: f32,
    pub invert: bool,
}

impl MaskParams {
    /// No mask: the filter shows everywhere.
    pub const NONE: MaskParams = MaskParams {
        shape: 0,
        centre: [0.5, 0.5],
        size: [1.0, 1.0],
        turn: 0.0,
        feather: 0.0,
        corner_radius: 0.0,
        invert: false,
    };

    pub fn new(mask: Option<&Mask>) -> Self {
        let Some(mask) = mask else {
            return Self::NONE;
        };
        Self {
            shape: match mask.shape {
                MaskShape::None => 0,
                MaskShape::Rectangle => 1,
                MaskShape::Oval => 2,
            },
            centre: [mask.x, mask.y],
            size: [mask.width, mask.height],
            turn: (mask.rotation as f64).to_radians() as f32,
            feather: mask.feather,
            corner_radius: mask.corner_radius,
            invert: mask.invert,
        }
    }
}

/// The filter pass's parameters (the mobile `setFilterUniforms`).
#[derive(Clone, Debug, PartialEq)]
pub struct FilterParams {
    /// The colour matrix, column-major, applied to (r, g, b, 1).
    pub matrix: Mat4,
    /// 0 plain, 1 mosaic, 2 RGB split, 3 glitch, 4 VHS.
    pub sampling: i32,
    /// The picture's size in pixels.
    pub size: [f32; 2],
    /// A mosaic block, in texture coordinates.
    pub block: [f32; 2],
    /// Seconds; moves the grain and the glitch bands.
    pub time: f32,
    /// 0 to 1.
    pub strength: f32,
    /// 0 none, 1 linear, 2 radial, 3 glitch lines, 4 scanlines, 5 grain, 6 halftone.
    pub overlay: i32,
    pub overlay_blend: BlendMode,
    pub gradient: [f32; 4],
    pub stops: [f32; 4],
    /// Straight RGBA.
    pub colors: [[f32; 4]; 4],
    pub mask: MaskParams,
}

impl FilterParams {
    /// The parameters for `recipe` at `strength` on a `width` x `height` picture at `time`
    /// seconds; `params` are the effect's own (Mosaic's block size).
    pub fn new(
        recipe: &FilterRecipe,
        strength: f32,
        params: &std::collections::BTreeMap<String, f32>,
        width: u32,
        height: u32,
        time: f32,
        mask: MaskParams,
    ) -> Self {
        let (w, h) = (width as f32, height as f32);
        let block = params
            .get(Filters::MOSAIC_SIZE)
            .copied()
            .unwrap_or(Filters::DEFAULT_MOSAIC_SIZE)
            * w.min(h);
        let none = [0.0; 4];
        let (overlay, gradient, stops): (i32, [f32; 4], &[Stop]) = match &recipe.overlay {
            None => (0, none, &[]),
            Some(Overlay::Linear { degrees, stops, .. }) => {
                let angle = (*degrees as f64).to_radians();
                (
                    1,
                    [angle.sin() as f32, -angle.cos() as f32, 0.0, 0.0],
                    stops,
                )
            }
            Some(Overlay::Radial {
                x,
                y,
                ellipse,
                stops,
                ..
            }) => (2, [*x, *y, if *ellipse { 1.0 } else { 0.0 }, 0.0], stops),
            Some(Overlay::GlitchLines) => (3, none, &[]),
            Some(Overlay::Scanlines) => (4, none, &[]),
            Some(Overlay::Grain) => (5, none, &[]),
            Some(Overlay::Halftone) => (6, none, &[]),
        };
        // Four stops; fewer repeat the last one.
        let last = stops.last().copied().unwrap_or(Stop {
            position: 1.0,
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        });
        let padded: [Stop; 4] = std::array::from_fn(|i| stops.get(i).copied().unwrap_or(last));
        Self {
            matrix: recipe.matrix.to_gl(),
            sampling: recipe.sampling as i32,
            size: [w, h],
            block: [block / w, block / h],
            time,
            strength: strength.clamp(0.0, 1.0),
            overlay,
            overlay_blend: recipe
                .overlay
                .as_ref()
                .map_or(BlendMode::Normal, Overlay::blend),
            gradient,
            stops: padded.map(|s| s.position),
            colors: padded.map(|s| [s.r, s.g, s.b, s.a]),
            mask,
        }
    }

    fn uniforms(&self) -> Uniforms {
        let m = &self.mask;
        let mut u = Uniforms::default()
            .mat4(&self.matrix)
            .vec4([self.size[0], self.size[1], self.block[0], self.block[1]])
            .ivec4([
                self.sampling,
                self.overlay,
                blend_index(self.overlay_blend),
                m.shape,
            ])
            .vec4([self.time, self.strength, m.turn, m.feather])
            .vec4([m.centre[0], m.centre[1], m.size[0], m.size[1]])
            .vec4([m.corner_radius, if m.invert { 1.0 } else { 0.0 }, 0.0, 0.0])
            .vec4(self.gradient)
            .vec4(self.stops);
        for c in self.colors {
            u = u.vec4(c);
        }
        u
    }
}

pub struct FilterPass {
    program: Program,
}

impl FilterPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            program: Program::new(
                device,
                "filter",
                &[
                    super::BLEND_FUNCTIONS,
                    include_str!("../shaders/filter.wgsl"),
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

    /// Filters `input` into `target`, mixed with `original` (usually `input` too) by strength
    /// inside the mask.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        original: &wgpu::TextureView,
        target: &wgpu::TextureView,
        params: &FilterParams,
    ) {
        self.program.draw(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &Quad::FULL,
            params.uniforms(),
            &[input, original],
            0,
            None,
        );
    }
}
