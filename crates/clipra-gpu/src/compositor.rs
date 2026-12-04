//! The compositor of one frame (ADR 0004, decision 5), a port of the mobile `LayerCompositor`'s
//! pass chaining: clear to the background (with the Blur background's fills, #93, a desktop
//! addition), then draw the layers L1 up. Each clip goes through stabilization, its grade, its
//! filters (one masked), its cutout, then lands on the canvas with its blend mode; adjustment
//! clips grade the canvas so far; transitions draw both clips alone and combine them.
//!
//! It knows nothing of projects or the timeline: the engine describes each frame as a
//! [`Frame`] (what to draw, where, with what look) and the compositor records the passes.
//! Pictures are upright with straight alpha, as everywhere in the compositor.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use clipra_model::stabilizing::{Correction, Stabilizing};
use clipra_model::{Behind, BlendMode, ColorGrade, Cutout, Effect, Mask, MaskShape};

use crate::filter_recipes::{FilterRecipe, FilterRecipes};
use crate::passes::{
    ClipBlend, CutoutParams, FilterParams, GpuLut, GradeParams, IDENTITY, Load, MaskParams, Mat4,
    Passes, Quad, Scissor, TARGET_FORMAT, TransitionParams,
};

/// The blur behind a cut-out person (#50), as a share of the picture's short side.
pub const BEHIND_BLUR: f32 = 0.03;

/// The blur of the Blur background (#93): its deviation, as a share of the short side of what
/// it fills.
pub const FILL_BLUR: f32 = 0.05;

/// The Blur background is blurred at this fraction of its region's size on each side, then drawn
/// back up: as smooth, at a sixteenth of the work.
const FILL_SCALE: u32 = 4;

/// One frame to draw.
pub struct Frame<'a> {
    /// The background, straight RGB 0 to 1 (opaque).
    pub background: [f32; 3],
    /// The Blur background (#93): drawn over `background` in order, before the layers.
    pub fills: Vec<FillDraw<'a>>,
    /// The frame's time in seconds: the noise of Grain, Film and Glitch and of the Shake,
    /// Glitch and Film burn transitions moves with it (the mobile `uTime`).
    pub time: f32,
    /// L1 first. Hidden layers are left out.
    pub layers: Vec<Layer<'a>>,
}

/// A layer's draws at this frame, in order.
#[derive(Default)]
pub struct Layer<'a> {
    pub draws: Vec<Draw<'a>>,
}

pub enum Draw<'a> {
    Clip(ClipDraw<'a>),
    Adjustment(AdjustmentDraw<'a>),
    /// Boxed: it holds two clips.
    Transition(Box<TransitionDraw<'a>>),
}

/// A clip's picture and where it lands (the mobile `Prepared` and the clip's look).
pub struct ClipDraw<'a> {
    /// Upright, straight alpha.
    pub picture: &'a wgpu::TextureView,
    /// The picture's size in pixels (a video's natural size), which sets the size its effects
    /// run at.
    pub size: [u32; 2],
    /// In target pixels (x right, y down): top-left, top-right, bottom-left and bottom-right of
    /// the cropped picture, as `ClipGeometry::corners` gives them (moved to the cell's origin in
    /// a mosaic).
    pub corners: [[f32; 2]; 4],
    /// Left, top, right, bottom, in fractions of the picture.
    pub crop: [f32; 4],
    /// 0 to 1, with the clip's fades and animation.
    pub opacity: f32,
    pub blend: BlendMode,
    /// The mosaic cell (#17) the clip is cut to: left, top, width, height in fractions of the
    /// frame.
    pub cell: Option<[f32; 4]>,
    pub look: Look<'a>,
}

/// The Blur background (#93) of a region: a clip's picture through its look, cropped, scaled to
/// cover the frame or its mosaic cell (centred) and blurred, drawn at `opacity`.
pub struct FillDraw<'a> {
    /// Upright, straight alpha.
    pub picture: &'a wgpu::TextureView,
    /// The picture's size in pixels, as [`ClipDraw::size`].
    pub size: [u32; 2],
    /// Left, top, right, bottom, in fractions of the picture.
    pub crop: [f32; 4],
    /// 0 to 1.
    pub opacity: f32,
    /// The mosaic cell it fills: left, top, width, height in fractions of the frame; `None`
    /// fills the frame.
    pub cell: Option<[f32; 4]>,
    /// The clip's look; a cutout in it is left out.
    pub look: Look<'a>,
}

/// What happens to a clip's picture before it lands, in this order.
#[derive(Clone, Default)]
pub struct Look<'a> {
    /// Stabilization (#54): a texture matrix on the picture's unit coordinates (GL, origin at
    /// the bottom-left), from [`stabilization_matrix`].
    pub stabilization: Option<Mat4>,
    pub grade: Option<Grading<'a>>,
    /// The effect stack in order (#29); disabled effects, effects that aren't filters and zero
    /// strengths draw nothing.
    pub effects: &'a [Effect],
    /// Limits the effect it names, or the first filter (#27).
    pub mask: Option<&'a Mask>,
    pub cutout: Option<CutoutDraw<'a>>,
}

/// A grade to draw (#28).
#[derive(Clone)]
pub struct Grading<'a> {
    pub grade: &'a ColorGrade,
    /// The table the grade's LUT names, if it resolved.
    pub lut: Option<&'a GpuLut>,
    /// Where the Color board's before and after divide (a fraction of the width), if it does.
    pub split: Option<f32>,
}

/// A cutout to draw (#50, #51).
#[derive(Clone)]
pub struct CutoutDraw<'a> {
    pub settings: &'a Cutout,
    /// The person mask at this frame ([`crate::passes::PersonMask`]); `None` with a chroma key.
    /// A person cutout without its mask draws the picture as it is.
    pub mask: Option<&'a wgpu::TextureView>,
}

/// An adjustment clip (#23): its grade and effects run over everything drawn so far, and the
/// result goes back over it at `opacity`, in its cell.
pub struct AdjustmentDraw<'a> {
    pub opacity: f32,
    pub grade: Option<Grading<'a>>,
    pub effects: &'a [Effect],
    pub mask: Option<&'a Mask>,
    pub cell: Option<[f32; 4]>,
}

/// A transition across a cut: both clips drawn alone (the outgoing one past its end, the
/// incoming one before its start), combined, then blended like one clip with the outgoing
/// clip's mode for the first half and the incoming one's after.
pub struct TransitionDraw<'a> {
    /// The transition's type, as `Transitions::ALL` names it.
    pub r#type: &'a str,
    /// 0 to 1, eased.
    pub progress: f32,
    /// Left, top, width, height in fractions of the frame; `None` for the whole frame.
    pub region: Option<[f32; 4]>,
    /// `None` where a clip draws nothing at this time.
    pub from: Option<ClipDraw<'a>>,
    pub to: Option<ClipDraw<'a>>,
    pub from_blend: BlendMode,
    pub to_blend: BlendMode,
}

/// A texture the compositor draws into.
struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Target {
    fn new(device: &wgpu::Device, label: &str, width: u32, height: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TARGET_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self { texture, view }
    }
}

/// A picture ready to place.
#[derive(Clone)]
struct Picture {
    view: wgpu::TextureView,
}

/// A prepared clip: its picture after the look, where it lands, its opacity and cell.
struct Prepared {
    picture: Picture,
    quad: Quad,
    opacity: f32,
    scissor: Option<Scissor>,
}

/// Draws frames of one size. Its textures are kept between frames; effect textures of sizes no
/// clip used in a frame are freed at its end.
pub struct Compositor {
    passes: Arc<Passes>,
    width: u32,
    height: u32,
    canvas: [Target; 2],
    current: usize,
    clip_target: Target,
    transition_targets: Option<[Target; 2]>,
    effect_targets: HashMap<(u32, u32), [Target; 3]>,
    effect_sizes_used: HashSet<(u32, u32)>,
    fill_targets: HashMap<(u32, u32), [Target; 2]>,
    fill_sizes_used: HashSet<(u32, u32)>,
}

impl Compositor {
    /// A compositor for `width` x `height` frames. `passes` must be made for
    /// [`TARGET_FORMAT`]; one set serves every compositor of the device.
    pub fn new(device: &wgpu::Device, passes: Arc<Passes>, width: u32, height: u32) -> Self {
        Self {
            passes,
            width,
            height,
            canvas: [
                Target::new(device, "canvas 0", width, height),
                Target::new(device, "canvas 1", width, height),
            ],
            current: 0,
            clip_target: Target::new(device, "clip layer", width, height),
            transition_targets: None,
            effect_targets: HashMap::new(),
            effect_sizes_used: HashSet::new(),
            fill_targets: HashMap::new(),
            fill_sizes_used: HashSet::new(),
        }
    }

    pub fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    /// The last frame drawn ([`TARGET_FORMAT`]).
    pub fn output(&self) -> &wgpu::TextureView {
        &self.canvas[self.current].view
    }

    /// The texture behind [`Compositor::output`].
    pub fn output_texture(&self) -> &wgpu::Texture {
        &self.canvas[self.current].texture
    }

    /// Records `frame` into `encoder`; [`Compositor::output`] holds it once the commands run.
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame<'_>,
    ) {
        let [r, g, b] = frame.background;
        clear(encoder, &self.canvas[self.current].view, [r, g, b, 1.0]);
        for fill in &frame.fills {
            self.draw_fill(device, encoder, fill, frame.time);
        }
        for layer in &frame.layers {
            for draw in &layer.draws {
                match draw {
                    Draw::Clip(clip) => self.draw_clip(device, encoder, clip, frame.time),
                    Draw::Adjustment(adjustment) => {
                        self.draw_adjustment(device, encoder, adjustment, frame.time)
                    }
                    Draw::Transition(transition) => {
                        self.draw_transition(device, encoder, transition, frame.time)
                    }
                }
            }
        }
        let used = std::mem::take(&mut self.effect_sizes_used);
        self.effect_targets.retain(|size, _| used.contains(size));
        let used = std::mem::take(&mut self.fill_sizes_used);
        self.fill_targets.retain(|size, _| used.contains(size));
    }

    /// The Blur background of a region (#93): the picture through its look, drawn to cover a
    /// texture a quarter of the region's size, blurred across and down, and drawn back up over
    /// the region on the canvas.
    fn draw_fill(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        fill: &FillDraw<'_>,
        time: f32,
    ) {
        if fill.opacity <= 0.0 {
            return;
        }
        let region = Scissor::cell(
            fill.cell.unwrap_or([0.0, 0.0, 1.0, 1.0]),
            self.width,
            self.height,
        );
        if region.width == 0 || region.height == 0 {
            return;
        }
        let look = Look {
            cutout: None,
            ..fill.look.clone()
        };
        let picture = self.looked(device, encoder, fill.picture, fill.size, &look, time);
        let small = [
            (region.width / FILL_SCALE).max(2),
            (region.height / FILL_SCALE).max(2),
        ];
        let key = (small[0], small[1]);
        self.fill_sizes_used.insert(key);
        let targets = self.fill_targets.entry(key).or_insert_with(|| {
            [0, 1].map(|i| Target::new(device, &format!("fill {i}"), small[0], small[1]))
        });
        let [a, b] = [targets[0].view.clone(), targets[1].view.clone()];
        let passes = self.passes.clone();
        passes.clip.encode(
            device,
            encoder,
            &a,
            Load::TRANSPARENT,
            &picture.view,
            &cover_quad(fill.size, fill.crop, [region.width, region.height]),
            1.0,
            ClipBlend::Replace,
            None,
        );
        let deviation = FILL_BLUR * small[0].min(small[1]) as f32;
        passes.blur.encode(
            device,
            encoder,
            &a,
            &b,
            [deviation / 4.0 / small[0] as f32, 0.0],
        );
        passes.blur.encode(
            device,
            encoder,
            &b,
            &a,
            [0.0, deviation / 4.0 / small[1] as f32],
        );
        let (left, top) = (region.x as f32, region.y as f32);
        let (right, bottom) = (left + region.width as f32, top + region.height as f32);
        let corners = [[left, top], [right, top], [left, bottom], [right, bottom]];
        passes.clip.encode(
            device,
            encoder,
            &self.canvas[self.current].view,
            Load::Keep,
            &a,
            &Quad::placed(corners, self.width, self.height, [0.0; 4]),
            fill.opacity,
            ClipBlend::Over,
            Some(region),
        );
    }

    fn draw_clip(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        clip: &ClipDraw<'_>,
        time: f32,
    ) {
        let Some(prepared) = self.prepare(device, encoder, clip, time) else {
            return;
        };
        if clip.blend == BlendMode::Normal {
            // Alpha blending straight onto the canvas.
            self.passes.clip.encode(
                device,
                encoder,
                &self.canvas[self.current].view,
                Load::Keep,
                &prepared.picture.view,
                &prepared.quad,
                prepared.opacity,
                ClipBlend::Over,
                prepared.scissor,
            );
            return;
        }
        // Other modes read the canvas: draw the clip alone, then blend it into the other canvas.
        let layer = self.clip_target.view.clone();
        self.draw_alone(device, encoder, &layer, Some(&prepared));
        self.blend_layer(device, encoder, clip.blend);
    }

    /// The clip's picture through its look, with where it lands; `None` when it draws nothing.
    fn prepare(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        clip: &ClipDraw<'_>,
        time: f32,
    ) -> Option<Prepared> {
        if clip.opacity <= 0.0 {
            return None;
        }
        let picture = self.looked(device, encoder, clip.picture, clip.size, &clip.look, time);
        Some(Prepared {
            picture,
            quad: Quad::placed(clip.corners, self.width, self.height, clip.crop),
            opacity: clip.opacity,
            scissor: clip.cell.map(|c| Scissor::cell(c, self.width, self.height)),
        })
    }

    /// `picture` (`size` pixels) through `look`; the picture itself when the look changes
    /// nothing.
    fn looked(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        picture: &wgpu::TextureView,
        size: [u32; 2],
        look: &Look<'_>,
        time: f32,
    ) -> Picture {
        let filters = filters_of(look.effects);
        let grading = look.grade.as_ref().filter(|g| !g.grade.is_neutral());
        // The person cutout needs its mask; a chroma key doesn't.
        let cutout = look
            .cutout
            .as_ref()
            .filter(|c| c.settings.key.is_some() || c.mask.is_some());
        let raw = Picture {
            view: picture.clone(),
        };
        if filters.is_empty()
            && grading.is_none()
            && cutout.is_none()
            && look.stabilization.is_none()
        {
            return raw;
        }
        self.filtered(
            device,
            encoder,
            &raw,
            size,
            &filters,
            look.mask,
            time,
            grading,
            cutout,
            look.stabilization,
        )
    }

    /// Draws `prepared` alone into `target`, over transparency.
    fn draw_alone(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        prepared: Option<&Prepared>,
    ) {
        let Some(prepared) = prepared else {
            clear(encoder, target, [0.0; 4]);
            return;
        };
        self.passes.clip.encode(
            device,
            encoder,
            target,
            Load::TRANSPARENT,
            &prepared.picture.view,
            &prepared.quad,
            prepared.opacity,
            ClipBlend::Replace,
            prepared.scissor,
        );
    }

    /// Blends the clip layer (straight alpha) into the other canvas with `mode`.
    fn blend_layer(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        mode: BlendMode,
    ) {
        let source = self.current;
        self.current = 1 - self.current;
        self.passes.blend.encode(
            device,
            encoder,
            &self.canvas[source].view,
            &self.clip_target.view,
            &self.canvas[self.current].view,
            mode,
        );
    }

    fn draw_adjustment(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        adjustment: &AdjustmentDraw<'_>,
        time: f32,
    ) {
        if adjustment.opacity <= 0.0 {
            return;
        }
        let filters = filters_of(adjustment.effects);
        let grading = adjustment.grade.as_ref().filter(|g| !g.grade.is_neutral());
        if filters.is_empty() && grading.is_none() {
            return;
        }
        let below = Picture {
            view: self.canvas[self.current].view.clone(),
        };
        let adjusted = self.filtered(
            device,
            encoder,
            &below,
            [self.width, self.height],
            &filters,
            adjustment.mask,
            time,
            grading,
            None,
            None,
        );
        self.passes.clip.encode(
            device,
            encoder,
            &below.view,
            Load::Keep,
            &adjusted.view,
            &Quad::FULL,
            adjustment.opacity,
            ClipBlend::Over,
            adjustment
                .cell
                .map(|c| Scissor::cell(c, self.width, self.height)),
        );
    }

    fn draw_transition(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        transition: &TransitionDraw<'_>,
        time: f32,
    ) {
        if self.transition_targets.is_none() {
            self.transition_targets = Some([
                Target::new(device, "transition 0", self.width, self.height),
                Target::new(device, "transition 1", self.width, self.height),
            ]);
        }
        let targets = self.transition_targets.as_ref().unwrap();
        let (a, b) = (targets[0].view.clone(), targets[1].view.clone());
        let from = transition
            .from
            .as_ref()
            .and_then(|c| self.prepare(device, encoder, c, time));
        self.draw_alone(device, encoder, &a, from.as_ref());
        let to = transition
            .to
            .as_ref()
            .and_then(|c| self.prepare(device, encoder, c, time));
        self.draw_alone(device, encoder, &b, to.as_ref());
        let params = TransitionParams {
            kind: TransitionParams::kind_of(transition.r#type).unwrap_or(-1),
            progress: transition.progress,
            region: transition.region.unwrap_or([0.0, 0.0, 1.0, 1.0]),
            frame: [self.width, self.height],
            time,
        };
        self.passes
            .transition
            .encode(device, encoder, &a, &b, &self.clip_target.view, &params);
        let mode = if transition.progress < 0.5 {
            transition.from_blend
        } else {
            transition.to_blend
        };
        self.blend_layer(device, encoder, mode);
    }

    /// The picture through its stabilization, grade, filters and cutout: drawn upright into an
    /// effect texture (no larger than the frame), then one pass per step, two or three for a
    /// blur. The mask limits one of the filters.
    #[allow(clippy::too_many_arguments)]
    fn filtered(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        picture: &Picture,
        size: [u32; 2],
        filters: &[(&'static FilterRecipe, &Effect)],
        mask: Option<&Mask>,
        time: f32,
        grading: Option<&Grading<'_>>,
        cutout: Option<&CutoutDraw<'_>>,
        steady: Option<Mat4>,
    ) -> Picture {
        let longest = self.width.max(self.height) as f32;
        let scale = (longest / size[0].max(size[1]).max(1) as f32).min(1.0);
        let round = |v: f32| clipra_model::kotlin::round_to_int_f32(v).max(2) as u32;
        let (width, height) = (round(size[0] as f32 * scale), round(size[1] as f32 * scale));
        let key = (width, height);
        self.effect_sizes_used.insert(key);
        let targets = self.effect_targets.entry(key).or_insert_with(|| {
            [0, 1, 2].map(|i| Target::new(device, &format!("effect {i}"), width, height))
        });
        let views: [wgpu::TextureView; 3] = std::array::from_fn(|i| targets[i].view.clone());
        let passes = self.passes.clone();

        let mut current = 0;
        // Read the frame through the correction when it is steadied.
        passes.clip.encode(
            device,
            encoder,
            &views[0],
            Load::TRANSPARENT,
            &picture.view,
            &Quad::FULL.with_matrix(steady.unwrap_or(IDENTITY)),
            1.0,
            ClipBlend::Replace,
            None,
        );
        if let Some(grading) = grading {
            let has_lut = grading.lut.is_some();
            let params = GradeParams::new(grading.grade, has_lut, grading.split);
            passes
                .grade
                .encode(device, encoder, &views[0], &views[1], &params, grading.lut);
            current = 1;
        }

        // The mask limits the effect it names, or the first filter.
        let masked_type = mask.filter(|m| m.shape != MaskShape::None).and_then(|m| {
            m.effect
                .as_deref()
                .or_else(|| filters.first().map(|(_, e)| e.r#type.as_str()))
        });

        for (recipe, effect) in filters {
            let effect_mask = mask.filter(|_| masked_type == Some(effect.r#type.as_str()));
            if recipe.blur > 0.0 {
                // Blur's strength is its radius; a mask then fades it against the original.
                let deviation = recipe.blur * effect.strength * width.min(height) as f32;
                let across = (current + 1) % 3;
                let down = (current + 2) % 3;
                passes.blur.encode(
                    device,
                    encoder,
                    &views[current],
                    &views[across],
                    [deviation / 4.0 / width as f32, 0.0],
                );
                passes.blur.encode(
                    device,
                    encoder,
                    &views[across],
                    &views[down],
                    [0.0, deviation / 4.0 / height as f32],
                );
                match effect_mask {
                    None => current = down,
                    Some(m) => {
                        let params = FilterParams::new(
                            &FilterRecipe::default(),
                            1.0,
                            &effect.params,
                            width,
                            height,
                            time,
                            MaskParams::new(Some(m)),
                        );
                        passes.filter.encode(
                            device,
                            encoder,
                            &views[down],
                            &views[current],
                            &views[across],
                            &params,
                        );
                        current = across;
                    }
                }
                continue;
            }
            let next = (current + 1) % 3;
            let params = FilterParams::new(
                recipe,
                effect.strength,
                &effect.params,
                width,
                height,
                time,
                MaskParams::new(effect_mask),
            );
            passes.filter.encode(
                device,
                encoder,
                &views[current],
                &views[current],
                &views[next],
                &params,
            );
            current = next;
        }

        if let Some(cutout) = cutout {
            let blurred = (current + 2) % 3;
            if cutout.settings.behind == Behind::Blur {
                // A strong blur of what is behind the person (#238): the picture weighted by
                // how much of each pixel is background, blurred; the cutout pass divides by the
                // blurred weight, so only the background is averaged next to the outline.
                let across = (current + 1) % 3;
                let params = CutoutParams::new(cutout.settings, steady, true);
                passes.cutout.encode(
                    device,
                    encoder,
                    &views[current],
                    cutout.mask,
                    &views[current],
                    &views[blurred],
                    &params,
                );
                let deviation = BEHIND_BLUR * width.min(height) as f32;
                passes.blur.encode(
                    device,
                    encoder,
                    &views[blurred],
                    &views[across],
                    [deviation / 4.0 / width as f32, 0.0],
                );
                passes.blur.encode(
                    device,
                    encoder,
                    &views[across],
                    &views[blurred],
                    [0.0, deviation / 4.0 / height as f32],
                );
            }
            let next = (current + 1) % 3;
            let params = CutoutParams::new(cutout.settings, steady, false);
            passes.cutout.encode(
                device,
                encoder,
                &views[current],
                cutout.mask,
                &views[blurred],
                &views[next],
                &params,
            );
            current = next;
        }
        Picture {
            view: views[current].clone(),
        }
    }
}

/// The filters of an effect stack that draw something, with their recipes.
fn filters_of(effects: &[Effect]) -> Vec<(&'static FilterRecipe, &Effect)> {
    effects
        .iter()
        .filter(|e| e.enabled)
        .filter_map(|e| {
            FilterRecipes::of(&e.r#type)
                .filter(|_| e.strength > 0.0)
                .map(|r| (r, e))
        })
        .collect()
}

/// A quad over its whole target showing the middle of a `size` picture cropped by `crop` (left,
/// top, right, bottom, fractions), as much of it as has the `target` size's shape: the picture
/// scaled to cover the target, centred.
fn cover_quad(size: [u32; 2], crop: [f32; 4], target: [u32; 2]) -> Quad {
    let [left, top, right, bottom] = crop;
    // GL unit coordinates: origin at the picture's bottom-left.
    let (mut u0, mut u1) = (left, 1.0 - right);
    let (mut v0, mut v1) = (bottom, 1.0 - top);
    let shown = ((u1 - u0) * size[0] as f32).max(f32::MIN_POSITIVE)
        / ((v1 - v0) * size[1] as f32).max(f32::MIN_POSITIVE);
    let wanted = target[0].max(1) as f32 / target[1].max(1) as f32;
    let narrow = |from: &mut f32, to: &mut f32, keep: f32| {
        let (middle, half) = ((*from + *to) / 2.0, (*to - *from) * keep / 2.0);
        (*from, *to) = (middle - half, middle + half);
    };
    if shown > wanted {
        narrow(&mut u0, &mut u1, wanted / shown);
    } else {
        narrow(&mut v0, &mut v1, shown / wanted);
    }
    Quad {
        corners: [
            [-1.0, -1.0, u0, v0],
            [1.0, -1.0, u1, v0],
            [-1.0, 1.0, u0, v1],
            [1.0, 1.0, u1, v1],
        ],
        matrix: IDENTITY,
    }
}

/// Clears `target` to `color` (straight RGBA).
fn clear(encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, color: [f32; 4]) {
    let [r, g, b, a] = color.map(|c| c as f64);
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}

/// Stabilization (#54) as a texture matrix on the picture's unit coordinates (origin at the
/// bottom-left): each point of the steadied picture reads from where `Stabilizing::source`
/// says, in the frame as shot. `aspect` is the picture's width over its height. The mobile
/// `stabilizationMatrix`.
pub fn stabilization_matrix(correction: &Correction, zoom: f32, aspect: f32) -> Mat4 {
    let read = |u: f32, v: f32| {
        let (px, py) = Stabilizing::source(correction, zoom, u - 0.5, (0.5 - v) / aspect);
        (px + 0.5, 0.5 - py * aspect)
    };
    let (bx, by) = read(0.0, 0.0);
    let (ux, uy) = read(1.0, 0.0);
    let (vx, vy) = read(0.0, 1.0);
    [
        ux - bx,
        uy - by,
        0.0,
        0.0,
        vx - bx,
        vy - by,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        bx,
        by,
        0.0,
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_correction_reads_the_frame_as_shot() {
        let m = stabilization_matrix(&Correction::NONE, 1.0, 16.0 / 9.0);
        for (a, b) in m.iter().zip(IDENTITY.iter()) {
            assert!((a - b).abs() < 1e-6, "{m:?}");
        }
    }

    /// #93: the Blur background shows the middle of the cropped picture, as wide or as tall as
    /// the region's shape allows.
    #[test]
    fn a_fill_covers_its_region_with_the_pictures_middle() {
        let units = |q: Quad| q.corners.map(|c| [c[2], c[3]]);
        // A 16:9 picture filling a 9:16 frame: its middle columns, the whole height.
        let [bl, br, tl, tr] = units(cover_quad([1920, 1080], [0.0; 4], [1080, 1920]));
        let width = (9.0f32 / 16.0) / (16.0 / 9.0);
        assert!((br[0] - bl[0] - width).abs() < 1e-6);
        assert!(((bl[0] + br[0]) / 2.0 - 0.5).abs() < 1e-6);
        assert_eq!((bl[1], tl[1]), (0.0, 1.0));
        assert_eq!((tl[0], tr[0]), (bl[0], br[0]));
        // A 9:16 picture filling a 16:9 cell: its middle rows, the whole width.
        let [bl, br, tl, _] = units(cover_quad([1080, 1920], [0.0; 4], [1920, 1080]));
        assert_eq!((bl[0], br[0]), (0.0, 1.0));
        assert!((tl[1] - bl[1] - width).abs() < 1e-6);
        // Cropped (a quarter off the left), the rest is what is shown: a square of 1600 x 1200
        // becomes 1200 x 1200, the middle of the 0.25 to 1 part.
        let [bl, br, tl, _] = units(cover_quad([1600, 1200], [0.25, 0.0, 0.0, 0.0], [500, 500]));
        assert!((bl[0] - 0.25).abs() < 1e-6 && (br[0] - 1.0).abs() < 1e-6);
        assert_eq!((bl[1], tl[1]), (0.0, 1.0));
        let [bl, br, _, _] = units(cover_quad([2000, 1000], [0.0; 4], [1000, 1000]));
        assert!((bl[0] - 0.25).abs() < 1e-6 && (br[0] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn only_drawing_filters_count() {
        let mut off = Effect::new("mono", 1.0);
        off.enabled = false;
        let effects = [
            Effect::new("vivid", 1.0),
            off,
            Effect::new("sepia", 0.0),
            Effect::new("not-a-filter", 1.0),
            Effect::new("blur", 0.5),
        ];
        let types: Vec<&str> = filters_of(&effects)
            .iter()
            .map(|(_, e)| e.r#type.as_str())
            .collect();
        assert_eq!(types, ["vivid", "blur"]);
    }
}
