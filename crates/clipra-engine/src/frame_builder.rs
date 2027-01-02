//! Frame assembly (docs/architecture.md, section 6): what the compositor draws at one moment of a
//! render timeline. Ported from the frame assembly of the mobile `LayerCompositor.kt`
//! (`drawFrame`, `prepare`, `drawAdjustment`, `drawTransition`, `quadFor`, `mediaTimeAt` and the
//! times of `videoFrame`); `clipra_gpu::compositor` runs the passes.
//!
//! It works in two steps, so the pictures can be made in between:
//!
//! 1. [`FramePlan::at`] says which clips draw at a time, layer by layer from L1 up (hidden layers
//!    draw nothing), with their values at that time: the keyframed (or live) transform moved by
//!    the animation, the opacity with its keyframes, animation and dissolve in, the effects and
//!    the mask, the grade and its LUT, the cutout; a transition under way with its eased
//!    progress and both clips; adjustment clips. It needs no GPU.
//! 2. [`FramePlan::frame`] takes the pictures, LUTs and person masks ([`FrameResources`]) and
//!    gives the compositor's [`Frame`]: each picture placed by `ClipGeometry` (in its mosaic cell,
//!    cropped), stabilized at the media time of the frame shown, its cutout reading the mask of
//!    that time.
//!
//! The preview and the export assemble frames with it alike, at any output size: nothing here
//! depends on the preview.
//!
//! Where the port differs from mobile, on purpose:
//!
//! - A clip is planned without its picture: mobile fetches the picture first and skips a clip
//!   without one; here [`FramePlan::frame`] skips it, which draws the same frame.
//! - The output size is the plan's own, not necessarily the timeline's: geometry, cells, effects
//!   and transitions are all relative to the frame, so a timeline draws the same at any size.

use std::path::Path;
use std::sync::Arc;

use clipra_gpu::compositor::{
    AdjustmentDraw, ClipDraw, CutoutDraw, Draw, FillDraw, Frame, Grading, Layer, Look,
    TransitionDraw, stabilization_matrix,
};
use clipra_gpu::filter_recipes::FilterRecipes;
use clipra_gpu::passes::GpuLut;
use clipra_model::cube_lut::CubeLut;
use clipra_model::kotlin::round_to_int_f32;
use clipra_model::{
    BlendMode, CellRect, Cells, ClipGeometry, ColorGrade, Cutout, Effect, Mask, Size, SpeedCurve,
    Transform, Transitions,
};

use crate::render::live_edits::LiveEdits;
use crate::render::media::CutoutMasks;
use crate::render::timeline::{
    LayerDraw, Picture, RenderClip, RenderSource, RenderTimeline, RenderTransition,
};
use crate::source::{ClipRead, Kept, Playback};

/// What one frame draws, before its pictures are known.
pub struct FramePlan<'t> {
    pub time_us: i64,
    /// The output size in pixels.
    pub size: [u32; 2],
    /// Straight RGB, 0 to 1.
    pub background: [f32; 3],
    /// The draws of each shown layer, L1 first.
    pub layers: Vec<Vec<PlannedDraw<'t>>>,
    /// The Blur background (#93), when the timeline has it: what fills the frame and its
    /// mosaic cells behind the layers, in drawing order.
    pub fills: Vec<PlannedFill<'t>>,
}

/// One draw of a layer, in the order the layer's clips come.
pub enum PlannedDraw<'t> {
    Clip(PlannedClip<'t>),
    Adjustment(PlannedAdjustment<'t>),
    Transition(PlannedTransition<'t>),
}

/// A clip with a picture, at the plan's time (the mobile `prepare` up to its picture).
#[derive(Clone)]
pub struct PlannedClip<'t> {
    pub clip: &'t RenderClip,
    /// Keyframed, or as a gesture holds it, then moved by the animation (#21, #33).
    pub transform: Transform,
    /// Above 0: with the keyframes, the animation and the dissolve in.
    pub opacity: f32,
    /// The effect stack in order (#29), or the live one.
    pub effects: &'t [Effect],
    /// At this time, its keyframes applied, or as a gesture holds it (#27).
    pub mask: Option<Mask>,
    pub grade: Option<PlannedGrade<'t>>,
    pub cutout: Option<PlannedCutout<'t>>,
}

/// A grade that changes the picture (#28), its LUT, and the Color board's split.
#[derive(Clone)]
pub struct PlannedGrade<'t> {
    pub grade: &'t ColorGrade,
    /// The table the grade's LUT names, if it resolved.
    pub lut: Option<&'t Arc<CubeLut>>,
    pub split: Option<f32>,
}

impl PlannedGrade<'_> {
    /// The LUT's id and table, when the grade has one.
    pub fn lut(&self) -> Option<(&str, &Arc<CubeLut>)> {
        Some((self.grade.lut.as_deref()?, self.lut?))
    }
}

/// A cutout that draws (#50, #51): a chroma key, or the person cutout with its masks.
#[derive(Clone)]
pub struct PlannedCutout<'t> {
    pub settings: &'t Cutout,
    pub masks: Option<&'t Arc<dyn CutoutMasks>>,
}

impl<'t> PlannedCutout<'t> {
    /// The masks the cutout reads: the person cutout's, not a chroma key's.
    pub fn person_masks(&self) -> Option<&'t Arc<dyn CutoutMasks>> {
        self.masks.filter(|_| self.settings.key.is_none())
    }
}

/// An adjustment clip (#23) that changes something.
pub struct PlannedAdjustment<'t> {
    pub clip: &'t RenderClip,
    pub opacity: f32,
    pub effects: &'t [Effect],
    pub mask: Option<Mask>,
    pub grade: Option<PlannedGrade<'t>>,
}

/// A transition under way, with both clips: the outgoing one past its end, the incoming one
/// before its start.
pub struct PlannedTransition<'t> {
    pub transition: &'t RenderTransition,
    /// 0 to 1, eased.
    pub progress: f32,
    pub from: &'t RenderClip,
    pub to: &'t RenderClip,
    /// `None` where a side draws nothing at this time.
    pub from_draw: Option<PlannedClip<'t>>,
    pub to_draw: Option<PlannedClip<'t>>,
}

/// The Blur background (#93) of a region: a clip's picture filling the frame, or the clip's
/// mosaic cell, scaled to cover it and blurred, behind the layers.
pub struct PlannedFill<'t> {
    /// The clip as it draws at this time, without its cutout; its opacity is the fill's.
    pub clip: PlannedClip<'t>,
    /// Whether the clip draws over its fill as it is: alone (not in a transition), opaque,
    /// blended normally and not cut out. A picture of such a clip that covers its region hides
    /// the fill, which is then not drawn.
    pub under_clip: bool,
}

/// A clip's picture at this frame.
#[derive(Clone, Copy)]
pub struct ClipPicture<'a> {
    /// Upright, straight alpha.
    pub view: &'a wgpu::TextureView,
    /// The picture's own size in pixels (a video's natural, upright size), whatever size the
    /// texture is.
    pub size: [u32; 2],
    /// For a video, the media time of the frame shown; `None` for pictures.
    pub media_us: Option<i64>,
}

/// What [`FramePlan::frame`] reads the GPU side of a frame from.
pub trait FrameResources {
    /// The picture `clip` shows at this frame; `None` while it has none (a video whose frame is
    /// still decoding, a picture not drawn yet): the clip then draws nothing.
    fn picture(&self, clip: &RenderClip) -> Option<ClipPicture<'_>>;

    /// The LUT with `id` on the GPU, as [`FramePlan::luts`] listed it.
    fn lut(&self, id: &str) -> Option<&GpuLut>;

    /// The person mask (#50) `clip` shows at this frame, uploaded for the media time
    /// [`FramePlan::media_us`] gives; `None` draws the picture as it is.
    fn person_mask(&self, clip: &RenderClip) -> Option<&wgpu::TextureView>;
}

impl<'t> FramePlan<'t> {
    /// What `timeline` draws at `time_us` at `size`. `live` values, while set, replace the
    /// clips' own (a gesture in progress); the export passes `None`.
    pub fn at(
        timeline: &'t RenderTimeline,
        time_us: i64,
        size: [u32; 2],
        live: Option<&'t LiveEdits>,
    ) -> Self {
        let mut layers = Vec::with_capacity(timeline.layers.len());
        for layer in &timeline.layers {
            if layer.hidden {
                continue;
            }
            let draws = layer
                .drawn_at(time_us)
                .into_iter()
                .filter_map(|draw| match draw {
                    LayerDraw::Alone(clip) if clip.source == RenderSource::Adjustment => {
                        plan_adjustment(clip, time_us, live).map(PlannedDraw::Adjustment)
                    }
                    LayerDraw::Alone(clip) => plan_clip(clip, time_us, live).map(PlannedDraw::Clip),
                    LayerDraw::Joined {
                        transition,
                        from,
                        to,
                    } => {
                        let linear =
                            (time_us - transition.start_us) as f32 / transition.duration_us as f32;
                        Some(PlannedDraw::Transition(PlannedTransition {
                            transition,
                            progress: Transitions::ease(transition.easing, linear),
                            from,
                            to,
                            from_draw: plan_clip(from, time_us, live),
                            to_draw: plan_clip(to, time_us, live),
                        }))
                    }
                });
            layers.push(draws.collect());
        }
        let fills = if timeline.blurred_fill {
            fills_of(&layers)
        } else {
            Vec::new()
        };
        Self {
            time_us,
            size,
            background: rgb(timeline.background),
            layers,
            fills,
        }
    }

    /// Every clip the frame draws a picture of, transition sides included, L1 first.
    pub fn clips(&self) -> impl Iterator<Item = &PlannedClip<'t>> {
        self.layers.iter().flatten().flat_map(|draw| {
            let (one, two) = match draw {
                PlannedDraw::Clip(clip) => (Some(clip), None),
                PlannedDraw::Transition(t) => (t.from_draw.as_ref(), t.to_draw.as_ref()),
                PlannedDraw::Adjustment(_) => (None, None),
            };
            one.into_iter().chain(two)
        })
    }

    /// The LUTs the frame's grades use, by id.
    pub fn luts(&self) -> impl Iterator<Item = (&str, &Arc<CubeLut>)> {
        let clips = self.clips().filter_map(|c| c.grade.as_ref());
        let adjustments = self.layers.iter().flatten().filter_map(|draw| match draw {
            PlannedDraw::Adjustment(a) => a.grade.as_ref(),
            _ => None,
        });
        clips.chain(adjustments).filter_map(PlannedGrade::lut)
    }

    /// The media time `clip` shows at this frame: the decoded frame's, given as `shown`, for a
    /// video; 0 for a picture (the mobile `raw.mediaUs ?: mediaTimeAt`). What follows the
    /// picture (the person's masks, the camera's path) follows the frame shown: a video's frames
    /// rarely fall on the project's own.
    pub fn media_us(&self, clip: &RenderClip, shown: Option<i64>) -> i64 {
        shown.unwrap_or_else(|| media_time_at(clip, self.time_us))
    }

    /// The compositor's frame, with `resources` for the pictures.
    pub fn frame<'a>(&'a self, resources: &'a dyn FrameResources) -> Frame<'a> {
        let layers = self
            .layers
            .iter()
            .map(|draws| Layer {
                draws: draws
                    .iter()
                    .filter_map(|draw| match draw {
                        PlannedDraw::Clip(clip) => self.clip_draw(clip, resources).map(Draw::Clip),
                        PlannedDraw::Adjustment(a) => {
                            Some(Draw::Adjustment(self.adjustment_draw(a, resources)))
                        }
                        PlannedDraw::Transition(t) => Some(Draw::Transition(Box::new(
                            self.transition_draw(t, resources),
                        ))),
                    })
                    .collect(),
            })
            .collect();
        Frame {
            background: self.background,
            fills: self
                .fills
                .iter()
                .filter_map(|fill| self.fill_draw(fill, resources))
                .collect(),
            time: self.time_us as f32 / 1_000_000.0,
            layers,
        }
    }

    /// A fill of the Blur background (#93), unless the clip's picture isn't there yet or the
    /// clip hides it.
    fn fill_draw<'a>(
        &'a self,
        fill: &'a PlannedFill<'t>,
        resources: &'a dyn FrameResources,
    ) -> Option<FillDraw<'a>> {
        let ClipDraw {
            picture,
            size,
            corners,
            crop,
            opacity,
            cell,
            look,
            ..
        } = self.clip_draw(&fill.clip, resources)?;
        if fill.under_clip && covers(corners, cell, self.size) {
            return None;
        }
        Some(FillDraw {
            picture,
            size,
            corners,
            crop,
            opacity,
            cell,
            look,
        })
    }

    fn clip_draw<'a>(
        &'a self,
        planned: &'a PlannedClip<'t>,
        resources: &'a dyn FrameResources,
    ) -> Option<ClipDraw<'a>> {
        let clip = planned.clip;
        let picture = resources.picture(clip)?;
        let media_us = self.media_us(clip, picture.media_us);
        // Stabilization (#54) moves the frame onto the steadied path, before everything else.
        let stabilization = clip.stabilized.as_ref().map(|stabilized| {
            stabilization_matrix(
                &stabilized.at(media_us),
                stabilized.zoom,
                picture.size[0] as f32 / picture.size[1].max(1) as f32,
            )
        });
        let cutout = planned.cutout.as_ref().map(|cutout| CutoutDraw {
            settings: cutout.settings,
            mask: cutout
                .person_masks()
                .and_then(|_| resources.person_mask(clip)),
        });
        let look = Look {
            stabilization,
            grade: planned.grade.as_ref().map(|g| grading(g, resources)),
            effects: planned.effects,
            mask: planned.mask.as_ref(),
            cutout,
        };
        // The quad has the size of what the compositor places: the effect texture when the
        // picture goes through its look, the picture itself when it doesn't (mobile `quadFor`
        // with the filtered frame's size).
        let placed = if draws_look(&look) {
            effect_size(picture.size, self.size)
        } else {
            picture.size
        };
        let transform = &planned.transform;
        Some(ClipDraw {
            picture: picture.view,
            size: picture.size,
            corners: corners(transform, clip.cell, self.size, placed),
            crop: [
                transform.crop_left,
                transform.crop_top,
                transform.crop_right,
                transform.crop_bottom,
            ],
            opacity: planned.opacity,
            blend: clip.blend,
            cell: clip.cell.map(cell),
            look,
        })
    }

    fn adjustment_draw<'a>(
        &'a self,
        planned: &'a PlannedAdjustment<'t>,
        resources: &'a dyn FrameResources,
    ) -> AdjustmentDraw<'a> {
        AdjustmentDraw {
            opacity: planned.opacity,
            grade: planned.grade.as_ref().map(|g| grading(g, resources)),
            effects: planned.effects,
            mask: planned.mask.as_ref(),
            cell: planned.clip.cell.map(cell),
        }
    }

    fn transition_draw<'a>(
        &'a self,
        planned: &'a PlannedTransition<'t>,
        resources: &'a dyn FrameResources,
    ) -> TransitionDraw<'a> {
        let transition = planned.transition;
        TransitionDraw {
            r#type: &transition.r#type,
            progress: planned.progress,
            region: transition
                .region
                .map(|r| [r.left, r.top, r.width, r.height]),
            from: planned
                .from_draw
                .as_ref()
                .and_then(|c| self.clip_draw(c, resources)),
            to: planned
                .to_draw
                .as_ref()
                .and_then(|c| self.clip_draw(c, resources)),
            from_blend: planned.from.blend,
            to_blend: planned.to.blend,
        }
    }
}

/// The fills of the Blur background (#93): in the frame and in each mosaic cell, the lowest video
/// or photo drawn there, L1 up. A transition's sides both fill: the incoming one over the
/// outgoing one by its progress, so the two cross-fade, and a side that fills alone fades with
/// it. The frame's fill comes first, under the cells'.
fn fills_of<'t>(layers: &[Vec<PlannedDraw<'t>>]) -> Vec<PlannedFill<'t>> {
    let mut fills: Vec<PlannedFill<'t>> = Vec::new();
    let free = |fills: &[PlannedFill<'t>], planned: &PlannedClip<'t>| {
        fills_with(planned.clip) && fills.iter().all(|f| f.clip.clip.cell != planned.clip.cell)
    };
    let fill = |planned: &PlannedClip<'t>, share: f32, under_clip: bool| PlannedFill {
        clip: PlannedClip {
            opacity: planned.opacity * share,
            cutout: None,
            ..planned.clone()
        },
        under_clip,
    };
    for draw in layers.iter().flatten() {
        match draw {
            PlannedDraw::Clip(planned) if free(&fills, planned) => {
                let under_clip = planned.opacity >= 1.0
                    && planned.clip.blend == BlendMode::Normal
                    && planned.cutout.is_none();
                fills.push(fill(planned, 1.0, under_clip));
            }
            PlannedDraw::Transition(t) => {
                let from = t.from_draw.as_ref().filter(|p| free(&fills, p));
                let to = t.to_draw.as_ref().filter(|p| free(&fills, p));
                let together =
                    matches!((from, to), (Some(a), Some(b)) if a.clip.cell == b.clip.cell);
                if let Some(from) = from {
                    let share = if together { 1.0 } else { 1.0 - t.progress };
                    fills.push(fill(from, share, false));
                }
                if let Some(to) = to {
                    fills.push(fill(to, t.progress, false));
                }
            }
            _ => {}
        }
    }
    fills.retain(|f| f.clip.opacity > 0.0);
    // Stable: the cells' fills keep their order.
    fills.sort_by_key(|f| f.clip.clip.cell.is_some());
    fills
}

/// Whether `clip`'s picture fills the Blur background (#93): videos and photos do; text,
/// captions and cards don't.
fn fills_with(clip: &RenderClip) -> bool {
    matches!(
        clip.source,
        RenderSource::Video { .. } | RenderSource::Image(Picture::Photo { .. })
    )
}

/// Whether a picture placed at `corners` (frame pixels, as [`ClipDraw::corners`]) covers its
/// region, the frame or its mosaic `cell`, upright (turned by a quarter or so, it may not).
fn covers(corners: [[f32; 2]; 4], cell: Option<[f32; 4]>, frame: [u32; 2]) -> bool {
    // Half a pixel either way.
    const SLACK: f32 = 0.5;
    let [tl, tr, bl, br] = corners;
    let level = (tl[1] - tr[1]).abs() < SLACK && (bl[1] - br[1]).abs() < SLACK;
    let plumb = (tl[0] - bl[0]).abs() < SLACK && (tr[0] - br[0]).abs() < SLACK;
    if !level || !plumb {
        return false;
    }
    let [left, top, width, height] = cell.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let (w, h) = (frame[0] as f32, frame[1] as f32);
    tl[0].min(tr[0]) <= left * w + SLACK
        && tl[0].max(tr[0]) >= (left + width) * w - SLACK
        && tl[1].min(bl[1]) <= top * h + SLACK
        && tl[1].max(bl[1]) >= (top + height) * h - SLACK
}

/// A clip's values at `time_us`, or `None` when it draws nothing then (no picture of its own, or
/// transparent).
fn plan_clip<'t>(
    clip: &'t RenderClip,
    time_us: i64,
    live: Option<&'t LiveEdits>,
) -> Option<PlannedClip<'t>> {
    if matches!(
        clip.source,
        RenderSource::Audio { .. } | RenderSource::Adjustment
    ) {
        return None;
    }
    let id = clip.clip_id.as_str();
    // Keyframed values at this frame (#21); a gesture in progress shows its own. The animation
    // (#33) moves and fades from there.
    let base = live
        .and_then(|l| l.transform(id))
        .unwrap_or_else(|| clip.transform_at(time_us));
    let motion = clip.motion_at(time_us, base);
    let keyed = live
        .and_then(|l| l.opacity(id))
        .unwrap_or_else(|| clip.keyed_opacity_at(time_us));
    let opacity = clip.opacity_at(time_us, keyed * motion.opacity);
    if opacity <= 0.0 {
        return None;
    }
    // The person cutout (#50) comes last, over the graded and filtered picture; it needs its
    // masks, a chroma key (#51) doesn't.
    let cutout = clip.cutout.as_ref().and_then(|cut| {
        let settings = live.and_then(|l| l.cutout(id)).unwrap_or(&cut.settings);
        (settings.key.is_some() || cut.masks.is_some()).then_some(PlannedCutout {
            settings,
            masks: cut.masks.as_ref(),
        })
    });
    Some(PlannedClip {
        clip,
        transform: motion.transform,
        opacity,
        effects: effects(clip, live),
        mask: mask(clip, time_us, live),
        grade: grade(clip, live),
        cutout,
    })
}

/// An adjustment clip's values at `time_us`: its grade and effects run over the layers below,
/// back over them at its opacity (no animation), so a fade in or out eases the look in and out.
/// `None` when it changes nothing.
fn plan_adjustment<'t>(
    clip: &'t RenderClip,
    time_us: i64,
    live: Option<&'t LiveEdits>,
) -> Option<PlannedAdjustment<'t>> {
    let keyed = live
        .and_then(|l| l.opacity(&clip.clip_id))
        .unwrap_or_else(|| clip.keyed_opacity_at(time_us));
    let opacity = clip.opacity_at(time_us, keyed);
    if opacity <= 0.0 {
        return None;
    }
    let effects = effects(clip, live);
    let grade = grade(clip, live);
    if !effects.iter().any(draws_filter) && grade.is_none() {
        return None;
    }
    Some(PlannedAdjustment {
        clip,
        opacity,
        effects,
        mask: mask(clip, time_us, live),
        grade,
    })
}

/// The stack in order (#29), or the one a slider is changing.
fn effects<'t>(clip: &'t RenderClip, live: Option<&'t LiveEdits>) -> &'t [Effect] {
    live.and_then(|l| l.effects(&clip.clip_id))
        .unwrap_or(&clip.effects)
}

fn mask(clip: &RenderClip, time_us: i64, live: Option<&LiveEdits>) -> Option<Mask> {
    live.and_then(|l| l.mask(&clip.clip_id))
        .cloned()
        .or_else(|| clip.mask_at(time_us))
}

/// The grade (#28), unless it changes nothing; the Color board shows its own while a slider
/// moves, with its own LUT.
fn grade<'t>(clip: &'t RenderClip, live: Option<&'t LiveEdits>) -> Option<PlannedGrade<'t>> {
    let live_color = live.and_then(|l| l.color(&clip.clip_id));
    let grade = live_color
        .map(|c| &c.grade)
        .or(clip.color.as_ref())
        .filter(|g| !g.is_neutral())?;
    let lut = match live_color {
        Some(color) => color.lut.as_ref(),
        None => clip.lut.as_ref(),
    };
    Some(PlannedGrade {
        grade,
        lut,
        split: live.and_then(|l| l.split(&clip.clip_id)),
    })
}

fn grading<'a>(planned: &'a PlannedGrade<'_>, resources: &'a dyn FrameResources) -> Grading<'a> {
    Grading {
        grade: planned.grade,
        lut: planned.lut().and_then(|(id, _)| resources.lut(id)),
        split: planned.split,
    }
}

/// Whether an effect draws a filter: enabled, a filter the compositor has, above 0.
fn draws_filter(effect: &Effect) -> bool {
    effect.enabled && effect.strength > 0.0 && FilterRecipes::of(&effect.r#type).is_some()
}

/// Whether the compositor runs the picture through its look (the mobile `prepare`'s test before
/// `filtered`).
fn draws_look(look: &Look<'_>) -> bool {
    look.effects.iter().any(draws_filter)
        || look.grade.as_ref().is_some_and(|g| !g.grade.is_neutral())
        || look
            .cutout
            .as_ref()
            .is_some_and(|c| c.settings.key.is_some() || c.mask.is_some())
        || look.stabilization.is_some()
}

/// The size of the texture the compositor runs a `picture`'s look in on a `frame`: no larger
/// than the frame's longest side (the mobile `filtered`, as `clipra_gpu::compositor` sizes it).
fn effect_size(picture: [u32; 2], frame: [u32; 2]) -> [u32; 2] {
    let longest = frame[0].max(frame[1]) as f32;
    let scale = (longest / picture[0].max(picture[1]).max(1) as f32).min(1.0);
    picture.map(|side| round_to_int_f32(side as f32 * scale).max(2) as u32)
}

/// The clip's corners in frame pixels, from `ClipGeometry` (the mobile `quadFor`): in a mosaic
/// cell (#17) the cell is the clip's frame.
fn corners(
    transform: &Transform,
    cell: Option<CellRect>,
    frame: [u32; 2],
    source: [u32; 2],
) -> [[f32; 2]; 4] {
    let frame = Size::new(frame[0] as i32, frame[1] as i32);
    let origin = Cells::origin(frame, cell);
    ClipGeometry::corners(
        transform,
        Cells::size(frame, cell),
        Size::new(source[0] as i32, source[1] as i32),
    )
    .map(|p| [p.x + origin.x, p.y + origin.y])
}

fn cell(c: CellRect) -> [f32; 4] {
    [c.left, c.top, c.width, c.height]
}

/// An ARGB colour as straight RGB, 0 to 1.
fn rgb(argb: i64) -> [f32; 3] {
    [16, 8, 0].map(|shift| ((argb >> shift) & 0xFF) as f32 / 255.0)
}

/// The media time a clip shows at `time_us`: a photo has one picture (mobile `mediaTimeAt`).
pub fn media_time_at(clip: &RenderClip, time_us: i64) -> i64 {
    match &clip.source {
        RenderSource::Video { in_point_us, .. } => in_point_us + clip.source_offset_at(time_us),
        _ => 0,
    }
}

/// The media time of the video frame `clip` shows at `time_us` (timeline time), for its decoder:
/// in a transition the clip runs on past its end or starts early, and outside the file the
/// nearest frame holds (the mobile `videoFrame`). `None` for a clip that isn't a video.
///
/// A source shows the last frame at or before the time asked for, so the time goes up to the
/// file's length: the last frame holds from where it begins. Mobile stops one frame of the project
/// earlier, which leaves out the last frames of a slow clip or a fast file (#464).
///
/// Forwards the frame shown is the frame due. Played back to front, the frame due at a moment of
/// the media is the one that shows up to it, not the one that begins there (#446), so this asks
/// [`SpeedCurve::BACKWARDS_US`] earlier: a part starts with its own last frame, not with the one
/// after it, and ends with its first. While the clip plays, the time is never before its in point,
/// where a frame from before the part would show.
pub fn video_time_us(clip: &RenderClip, time_us: i64) -> Option<i64> {
    let RenderSource::Video {
        in_point_us,
        duration_us,
        ..
    } = &clip.source
    else {
        return None;
    };
    let moment = in_point_us + clip.source_offset_at(time_us);
    if plays_backwards(clip) {
        let mut asked = moment - SpeedCurve::BACKWARDS_US;
        if time_us < clip.end_us() {
            asked = asked.max(*in_point_us);
        }
        return Some(asked.clamp(0, (*duration_us).max(0)));
    }
    Some(moment.clamp(0, (*duration_us).max(0)))
}

/// Whether `clip` plays its media back to front (#22): reversed, at a speed or on a ramp (a
/// held frame holds its frame whichever way).
pub fn plays_backwards(clip: &RenderClip) -> bool {
    clip.speed.plays_backwards()
}

/// Where `clip`'s frames come from and how they are read, for a frame `frame_side` on its long
/// side (the mobile `videoFrame`): its media forwards; played back to front, the copy laid out
/// back to front once it is made (the preview, #229), forwards, its frame at `t` the media's at
/// the clip's out point less `t`; until then, and in the export, its media back to front.
/// `None` for a clip that isn't a video.
pub fn clip_read(clip: &RenderClip, frame_side: u32) -> Option<ClipRead> {
    let RenderSource::Video {
        path, in_point_us, ..
    } = &clip.source
    else {
        return None;
    };
    if !plays_backwards(clip) {
        return Some(ClipRead {
            path: path.clone(),
            playback: Playback::Forwards,
        });
    }
    Some(match &clip.reversed_video_path {
        Some(copy) => ClipRead {
            path: copy.clone(),
            playback: Playback::Mirrored {
                mirror_us: in_point_us + clip.source_span_us,
            },
        },
        None => ClipRead {
            path: path.clone(),
            playback: Playback::Backwards(Kept::for_frame(frame_side)),
        },
    })
}

/// The video clips whose frames the frame at `time_us` draws, L1 first: the clips on screen,
/// and both clips of the transition under way on a layer (the outgoing one past its end, the
/// incoming one before its start), as each layer's [`LayerDraw`]s list them. Hidden layers draw
/// nothing.
pub fn video_clips_at(timeline: &RenderTimeline, time_us: i64) -> Vec<&RenderClip> {
    timeline
        .layers
        .iter()
        .filter(|l| !l.hidden)
        .flat_map(|layer| layer.drawn_at(time_us))
        .flat_map(|draw| match draw {
            LayerDraw::Alone(clip) => [Some(clip), None],
            LayerDraw::Joined { from, to, .. } => [Some(from), Some(to)],
        })
        .flatten()
        .filter(|clip| matches!(clip.source, RenderSource::Video { .. }))
        .collect()
}

/// The video clips whose frames any frame from `from_us` to `to_us` may draw: the clips on
/// screen in that time and both clips of every transition in it. For opening decoders ahead.
pub fn video_clips_between(
    timeline: &RenderTimeline,
    from_us: i64,
    to_us: i64,
) -> Vec<&RenderClip> {
    clips_between(timeline, from_us, to_us, |source| {
        matches!(source, RenderSource::Video { .. })
    })
}

/// The photos any frame from `from_us` to `to_us` may draw, found as [`video_clips_between`]
/// finds videos: each one's media id and file, the one that shows first leading. For decoding
/// them ahead.
pub(crate) fn photos_between(
    timeline: &RenderTimeline,
    from_us: i64,
    to_us: i64,
) -> Vec<(&str, &Path)> {
    let mut clips = clips_between(timeline, from_us, to_us, |source| {
        matches!(source, RenderSource::Image(Picture::Photo { .. }))
    });
    clips.sort_by_cached_key(|clip| first_shown_us(timeline, clip));
    clips
        .into_iter()
        .filter_map(|clip| match &clip.source {
            RenderSource::Image(Picture::Photo { media_id, path }) => {
                Some((media_id.as_str(), path.as_path()))
            }
            _ => None,
        })
        .collect()
}

/// When `clip` first shows: at its start, or earlier at the start of the transition into it.
pub(crate) fn first_shown_us(timeline: &RenderTimeline, clip: &RenderClip) -> i64 {
    timeline
        .layers
        .iter()
        .flat_map(|l| &l.transitions)
        .filter(|t| t.to_clip_id == clip.clip_id)
        .map(|t| t.start_us)
        .fold(clip.start_us, i64::min)
}

/// The clips of `kind` on screen at any time from `from_us` to `to_us`, and those of every
/// transition in it, L1 first. Hidden layers show nothing.
fn clips_between(
    timeline: &RenderTimeline,
    from_us: i64,
    to_us: i64,
    kind: impl Fn(&RenderSource) -> bool,
) -> Vec<&RenderClip> {
    let mut clips: Vec<&RenderClip> = Vec::new();
    for layer in timeline.layers.iter().filter(|l| !l.hidden) {
        let in_transition = |clip: &RenderClip| {
            layer.transitions.iter().any(|t| {
                t.start_us <= to_us
                    && t.start_us + t.duration_us > from_us
                    && (t.from_clip_id == clip.clip_id || t.to_clip_id == clip.clip_id)
            })
        };
        clips.extend(layer.clips.iter().filter(|clip| {
            kind(&clip.source)
                && ((clip.start_us <= to_us && clip.end_us() > from_us) || in_transition(clip))
        }));
    }
    clips
}

#[cfg(test)]
mod tests {
    use clipra_model::{
        Animation, ChromaKey, Easing, Keyframe, MaskShape, Speed, TextSpec, Transform,
    };

    use super::*;
    use crate::render::timeline::{Picture, RenderCutout, RenderLayer, RenderTransition};

    fn photo(id: &str, start: i64, duration: i64) -> RenderClip {
        RenderClip::new(
            id,
            start,
            duration,
            RenderSource::Image(Picture::Photo {
                media_id: id.into(),
                path: format!("{id}.png").into(),
            }),
        )
    }

    fn video(id: &str, start: i64, duration: i64, media_us: i64) -> RenderClip {
        RenderClip::new(
            id,
            start,
            duration,
            RenderSource::Video {
                path: format!("{id}.mp4").into(),
                in_point_us: 0,
                duration_us: media_us,
                has_audio: false,
            },
        )
    }

    fn timeline(layers: Vec<RenderLayer>) -> RenderTimeline {
        RenderTimeline {
            width: 1080,
            height: 1920,
            frame_rate: 30,
            duration_us: 2_000_000,
            background: 0xFF203040,
            blurred_fill: false,
            layers,
        }
    }

    fn ids(plan: &FramePlan<'_>) -> Vec<Vec<String>> {
        plan.layers
            .iter()
            .map(|draws| {
                draws
                    .iter()
                    .map(|d| match d {
                        PlannedDraw::Clip(c) => c.clip.id.clone(),
                        PlannedDraw::Adjustment(a) => format!("adjust {}", a.clip.id),
                        PlannedDraw::Transition(t) => format!("{} into {}", t.from.id, t.to.id),
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn layers_draw_from_l1_up_and_hidden_ones_not_at_all() {
        let hidden = RenderLayer {
            hidden: true,
            ..RenderLayer::new(vec![photo("hidden", 0, 1_000_000)])
        };
        let t = timeline(vec![
            RenderLayer::new(vec![photo("a", 0, 500_000), photo("b", 500_000, 500_000)]),
            hidden,
            RenderLayer::new(vec![photo("c", 0, 1_000_000)]),
        ]);
        let plan = FramePlan::at(&t, 600_000, [540, 960], None);
        assert_eq!(ids(&plan), [vec!["b"], vec!["c"]]);
        assert_eq!(
            plan.background,
            [0x20, 0x30, 0x40].map(|c| c as f32 / 255.0)
        );
        // A gap draws nothing: the layers below show through.
        let plan = FramePlan::at(&t, 1_000_000, [540, 960], None);
        assert!(plan.layers.iter().all(Vec::is_empty));
    }

    #[test]
    fn a_transition_draws_both_clips_once_where_the_first_comes() {
        let mut layer = RenderLayer::new(vec![
            photo("from", 0, 1_000_000),
            photo("to", 1_000_000, 1_000_000),
        ]);
        layer.transitions = vec![RenderTransition {
            easing: Easing::Linear,
            ..RenderTransition::new("from", "to", 500_000, 1_000_000, "dissolve")
        }];
        let t = timeline(vec![layer]);
        let plan = FramePlan::at(&t, 750_000, [108, 192], None);
        assert_eq!(ids(&plan), [vec!["from into to"]]);
        let PlannedDraw::Transition(tr) = &plan.layers[0][0] else {
            unreachable!()
        };
        assert_eq!(tr.progress, 0.25);
        // Both sides draw, the incoming one before its start.
        assert!(tr.from_draw.is_some() && tr.to_draw.is_some());
        // Eased in and out by default.
        let mut eased = t.clone();
        eased.layers[0].transitions[0].easing = Easing::EaseInOut;
        let plan = FramePlan::at(&eased, 750_000, [108, 192], None);
        let PlannedDraw::Transition(tr) = &plan.layers[0][0] else {
            unreachable!()
        };
        assert!((tr.progress - 0.15625).abs() < 1e-6);
        // Before and after it, plain clips.
        assert_eq!(
            ids(&FramePlan::at(&t, 400_000, [108, 192], None)),
            [vec!["from"]]
        );
        assert_eq!(
            ids(&FramePlan::at(&t, 1_500_000, [108, 192], None)),
            [vec!["to"]]
        );
    }

    #[test]
    fn values_come_from_keyframes_animations_and_live_edits() {
        let mut clip = photo("clip", 0, 1_000_000);
        clip.transform_keyframes = vec![
            Keyframe::with_easing(0, Transform::default(), Easing::Linear),
            Keyframe::with_easing(
                1_000_000,
                Transform {
                    x: 0.5,
                    ..Transform::default()
                },
                Easing::Linear,
            ),
        ];
        clip.opacity_keyframes = vec![
            Keyframe::with_easing(0, 0.0, Easing::Linear),
            Keyframe::with_easing(1_000_000, 1.0, Easing::Linear),
        ];
        let t = timeline(vec![RenderLayer::new(vec![clip.clone()])]);
        let plan = FramePlan::at(&t, 500_000, [540, 960], None);
        let planned = plan.clips().next().unwrap();
        assert!((planned.transform.x - 0.25).abs() < 1e-6);
        assert!((planned.opacity - 0.5).abs() < 1e-6);
        // Transparent at the start: nothing draws.
        assert!(
            FramePlan::at(&t, 0, [540, 960], None)
                .clips()
                .next()
                .is_none()
        );

        let mut live = LiveEdits::default();
        live.set_opacity("clip", 0.3);
        live.set_transform(
            "clip",
            Transform {
                y: 0.2,
                ..Transform::default()
            },
        );
        let plan = FramePlan::at(&t, 500_000, [540, 960], Some(&live));
        let planned = plan.clips().next().unwrap();
        assert_eq!((planned.transform.x, planned.transform.y), (0.0, 0.2));
        assert!((planned.opacity - 0.3).abs() < 1e-6);

        // An animation moves and fades from the keyframed values.
        clip.opacity_keyframes.clear();
        clip.animation = Some(Animation {
            enter: Some("fade".into()),
            ..Animation::default()
        });
        let t = timeline(vec![RenderLayer::new(vec![clip.clone()])]);
        let plan = FramePlan::at(&t, 100_000, [540, 960], None);
        let motion = clip.motion_at(100_000, clip.transform_at(100_000));
        let planned = plan.clips().next().unwrap();
        assert_eq!(planned.opacity, motion.opacity);
        assert!(planned.opacity < 1.0);
    }

    #[test]
    fn a_live_split_reaches_the_planned_grade() {
        let mut clip = photo("clip", 0, 1_000_000);
        clip.color = Some(ColorGrade {
            saturation: -50.0,
            ..ColorGrade::default()
        });
        let t = timeline(vec![
            RenderLayer::new(vec![clip]),
            RenderLayer::new(vec![photo("other", 0, 1_000_000)]),
        ]);
        let split = |live: Option<&LiveEdits>| {
            let plan = FramePlan::at(&t, 0, [540, 960], live);
            let planned = plan.clips().find(|c| c.clip.id == "clip").unwrap();
            planned.grade.as_ref().unwrap().split
        };
        assert_eq!(split(None), None);
        let mut live = LiveEdits::default();
        live.set_split("clip", Some(0.3));
        assert_eq!(split(Some(&live)), Some(0.3));
        // Another clip's split leaves this one whole.
        let mut other = LiveEdits::default();
        other.set_split("other", Some(0.3));
        assert_eq!(split(Some(&other)), None);
    }

    #[test]
    fn adjustments_draw_only_what_changes_something() {
        let mut adjust = RenderClip::new("adjust", 0, 1_000_000, RenderSource::Adjustment);
        let t = timeline(vec![RenderLayer::new(vec![adjust.clone()])]);
        assert!(FramePlan::at(&t, 0, [540, 960], None).layers[0].is_empty());
        adjust.effects = vec![Effect::new("mono", 1.0)];
        adjust.mask = Some(Mask {
            shape: MaskShape::Oval,
            ..Mask::default()
        });
        let t = timeline(vec![RenderLayer::new(vec![adjust])]);
        let plan = FramePlan::at(&t, 0, [540, 960], None);
        let PlannedDraw::Adjustment(a) = &plan.layers[0][0] else {
            unreachable!()
        };
        assert_eq!(a.effects.len(), 1);
        assert_eq!(a.mask.as_ref().unwrap().shape, MaskShape::Oval);
        // Sound has no picture.
        let sound = RenderClip::new("sound", 0, 1_000_000, RenderSource::audio("a.m4a", 0));
        let t = timeline(vec![RenderLayer::new(vec![sound])]);
        assert!(FramePlan::at(&t, 0, [540, 960], None).layers[0].is_empty());
    }

    #[test]
    fn a_person_cutout_needs_its_masks_and_a_chroma_key_does_not() {
        let mut clip = photo("clip", 0, 1_000_000);
        clip.cutout = Some(RenderCutout {
            settings: Cutout::default(),
            masks: None,
        });
        let t = timeline(vec![RenderLayer::new(vec![clip.clone()])]);
        let plan = FramePlan::at(&t, 0, [540, 960], None);
        assert!(plan.clips().next().unwrap().cutout.is_none());
        clip.cutout = Some(RenderCutout {
            settings: Cutout {
                key: Some(ChromaKey::default()),
                ..Cutout::default()
            },
            masks: None,
        });
        let t = timeline(vec![RenderLayer::new(vec![clip])]);
        let plan = FramePlan::at(&t, 0, [540, 960], None);
        let cutout = plan.clips().next().unwrap().cutout.as_ref().unwrap();
        assert!(cutout.settings.key.is_some() && cutout.person_masks().is_none());
    }

    #[test]
    fn a_video_holds_its_edge_frames_outside_the_file() {
        // The file is 1 s long.
        let clip = video("v", 1_000_000, 1_000_000, 1_000_000);
        assert_eq!(video_time_us(&clip, 1_500_000), Some(500_000));
        // Before its start (an incoming clip in a transition): its first frame.
        assert_eq!(video_time_us(&clip, 600_000), Some(0));
        // Past its end: the file's last frame.
        assert_eq!(video_time_us(&clip, 2_400_000), Some(1_000_000));
        // A slowed clip runs out of media before its end and holds the last frame too.
        let mut slow = video("v", 0, 2_000_000, 1_000_000);
        slow.speed = Speed {
            rate: 1.0,
            ..Speed::default()
        };
        slow.source_span_us = 2_000_000;
        assert_eq!(video_time_us(&slow, 1_500_000), Some(1_000_000));
        assert_eq!(video_time_us(&photo("p", 0, 1), 0), None);
    }

    /// #446: back to front, the frame due is the one that shows up to the moment.
    #[test]
    fn a_reversed_video_asks_for_the_frame_that_shows_up_to_the_moment() {
        // 1 to 2 s on the timeline: the last second of a file of 1.5 s.
        let mut clip = video("v", 1_000_000, 1_000_000, 1_500_000);
        let RenderSource::Video { in_point_us, .. } = &mut clip.source else {
            unreachable!()
        };
        *in_point_us = 500_000;
        clip.speed.reverse = true;
        // Its first moment: the file's last frame, whatever the project's frame rate.
        assert_eq!(video_time_us(&clip, 1_000_000), Some(1_499_000));
        assert_eq!(video_time_us(&clip, 1_500_000), Some(999_000));
        // Its last one: not the frame before its in point.
        assert_eq!(video_time_us(&clip, 1_999_999), Some(500_000));
        // In a transition it starts early, where the file's last frame holds, and runs on past its
        // end, down to the file's first.
        assert_eq!(video_time_us(&clip, 900_000), Some(1_500_000));
        assert_eq!(video_time_us(&clip, 2_000_000), Some(499_000));
        assert_eq!(video_time_us(&clip, 2_600_000), Some(0));
        // So slow that its last microsecond is at the in point already.
        let mut slow = clip.clone();
        slow.speed.rate = 0.25;
        slow.duration_us = 4_000_000;
        assert_eq!(media_time_at(&slow, 4_999_999), 500_000);
        assert_eq!(video_time_us(&slow, 4_999_999), Some(500_000));
        // A held frame is asked for as forwards.
        clip.speed.rate = 0.0;
        assert_eq!(video_time_us(&clip, 1_500_000), Some(1_500_000));
    }

    #[test]
    fn the_video_clips_of_a_frame_include_both_sides_of_a_transition() {
        let mut layer = RenderLayer::new(vec![
            video("from", 0, 1_000_000, 1_000_000),
            video("to", 1_000_000, 1_000_000, 1_000_000),
        ]);
        layer.transitions = vec![RenderTransition::new(
            "from", "to", 500_000, 1_000_000, "dissolve",
        )];
        let t = timeline(vec![
            layer,
            RenderLayer::new(vec![video("top", 0, 400_000, 1_000_000)]),
        ]);
        let at = |time| -> Vec<&str> {
            video_clips_at(&t, time)
                .iter()
                .map(|c| c.id.as_str())
                .collect()
        };
        assert_eq!(at(300_000), ["from", "top"]);
        assert_eq!(at(600_000), ["from", "to"]);
        assert_eq!(at(1_400_000), ["from", "to"]);
        assert_eq!(at(1_600_000), ["to"]);
        let ahead: Vec<&str> = video_clips_between(&t, 300_000, 1_300_000)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ahead, ["from", "to", "top"]);
    }

    /// #390: the photos decoded ahead are found as the videos whose decoders are.
    #[test]
    fn photos_come_up_at_their_clip_or_the_transition_that_brings_them_in() {
        let mut layer = RenderLayer::new(vec![
            photo("from", 0, 3_000_000),
            photo("to", 3_000_000, 3_000_000),
        ]);
        let coming = |layers: &[RenderLayer], from_us: i64| -> Vec<String> {
            photos_between(&timeline(layers.to_vec()), from_us, from_us + 1_000_000)
                .into_iter()
                .map(|(id, path)| {
                    assert_eq!(path, Path::new(&format!("{id}.png")));
                    id.to_string()
                })
                .collect()
        };
        let layers = [layer.clone()];
        assert_eq!(coming(&layers, 1_999_999), ["from"]);
        assert_eq!(coming(&layers, 2_000_000), ["from", "to"]);
        assert_eq!(coming(&layers, 3_000_000), ["to"]);
        // A transition from 2.5 to 3.5 s.
        layer.transitions = vec![RenderTransition::new(
            "from", "to", 2_500_000, 1_000_000, "dissolve",
        )];
        let layers = [layer.clone()];
        assert_eq!(coming(&layers, 1_499_999), ["from"]);
        assert_eq!(coming(&layers, 1_500_000), ["from", "to"]);
        assert_eq!(coming(&layers, 3_499_999), ["from", "to"]);
        assert_eq!(coming(&layers, 3_500_000), ["to"]);
        // The one that shows first leads, whatever its layer, "to" by its transition. Videos are
        // none.
        let layers = [
            RenderLayer::new(vec![video("video", 0, 6_000_000, 6_000_000)]),
            RenderLayer::new(vec![photo("later", 2_700_000, 1_000_000)]),
            layer.clone(),
            RenderLayer::new(vec![photo("sooner", 2_400_000, 1_000_000)]),
        ];
        assert_eq!(
            coming(&layers, 1_700_000),
            ["from", "sooner", "to", "later"]
        );
        layer.hidden = true;
        assert!(coming(&[layer], 2_000_000).is_empty());
    }

    fn fill_ids(plan: &FramePlan<'_>) -> Vec<(String, f32)> {
        plan.fills
            .iter()
            .map(|f| (f.clip.clip.id.clone(), f.clip.opacity))
            .collect()
    }

    fn blurred(layers: Vec<RenderLayer>) -> RenderTimeline {
        RenderTimeline {
            blurred_fill: true,
            ..timeline(layers)
        }
    }

    /// #93: the Blur background fills with the lowest video or photo on screen; drawn pictures
    /// (text, text cards, captions) and sound don't fill it.
    #[test]
    fn the_blur_background_fills_with_the_lowest_video_or_photo() {
        let caption = RenderClip::new("caption", 0, 1_000_000, RenderSource::Drawn(Picture::Blank));
        let sound = RenderClip::new("sound", 0, 1_000_000, RenderSource::audio("a.m4a", 0));
        let layers = vec![
            RenderLayer::new(vec![caption, sound]),
            RenderLayer::new(vec![video("lowest", 0, 1_000_000, 1_000_000)]),
            RenderLayer::new(vec![photo("above", 0, 1_000_000)]),
        ];
        let fills = |t: &RenderTimeline| fill_ids(&FramePlan::at(t, 500_000, [540, 960], None));
        let t = blurred(layers.clone());
        assert_eq!(fills(&t), [("lowest".to_string(), 1.0)]);
        assert!(FramePlan::at(&t, 500_000, [540, 960], None).fills[0].under_clip);
        // Hidden layers don't fill it.
        let mut hidden = layers.clone();
        hidden[1].hidden = true;
        assert_eq!(fills(&blurred(hidden)), [("above".to_string(), 1.0)]);
        // Other backgrounds have no fills.
        assert!(fills(&timeline(layers)).is_empty());
        // Nothing to fill with: the background's colour alone.
        assert!(fills(&blurred(Vec::new())).is_empty());
        // A still text card is a picture too, but not one to fill with: the photo above fills.
        let card = RenderClip::new(
            "card",
            0,
            1_000_000,
            RenderSource::Image(Picture::Text {
                spec: Arc::new(TextSpec::new("Card")),
                card: true,
                width: 540,
                height: 960,
                motion: None,
            }),
        );
        let t = blurred(vec![
            RenderLayer::new(vec![card]),
            RenderLayer::new(vec![photo("photo", 0, 1_000_000)]),
        ]);
        assert_eq!(fills(&t), [("photo".to_string(), 1.0)]);
    }

    /// A clip the fill shows through or beside (see-through, blended, cut out) can't hide it.
    #[test]
    fn a_fill_is_under_its_clip_only_where_the_clip_is_opaque() {
        let under = |clip: RenderClip| {
            let t = blurred(vec![RenderLayer::new(vec![clip])]);
            FramePlan::at(&t, 500_000, [540, 960], None).fills[0].under_clip
        };
        assert!(under(photo("plain", 0, 1_000_000)));
        let mut faded = photo("faded", 0, 1_000_000);
        faded.opacity = 0.5;
        assert!(!under(faded));
        let mut multiplied = photo("multiplied", 0, 1_000_000);
        multiplied.blend = BlendMode::Multiply;
        assert!(!under(multiplied));
        let mut keyed = photo("keyed", 0, 1_000_000);
        keyed.cutout = Some(RenderCutout {
            settings: Cutout {
                key: Some(ChromaKey::default()),
                ..Cutout::default()
            },
            masks: None,
        });
        let t = blurred(vec![RenderLayer::new(vec![keyed])]);
        let plan = FramePlan::at(&t, 500_000, [540, 960], None);
        // The fill is the whole picture: the cutout stays with the clip.
        assert!(!plan.fills[0].under_clip && plan.fills[0].clip.cutout.is_none());
        // The fill fades with its clip.
        let mut half = photo("half", 0, 1_000_000);
        half.opacity = 0.5;
        let t = blurred(vec![RenderLayer::new(vec![half])]);
        let plan = FramePlan::at(&t, 500_000, [540, 960], None);
        assert_eq!(fill_ids(&plan), [("half".to_string(), 0.5)]);
    }

    /// Each mosaic cell fills with its own lowest picture, the frame's fill under them.
    #[test]
    fn each_mosaic_cell_has_a_fill_of_its_own() {
        let in_cell = |id: &str, left: f32| RenderClip {
            cell: Some(CellRect {
                left,
                top: 0.0,
                width: 0.5,
                height: 1.0,
            }),
            ..photo(id, 0, 1_000_000)
        };
        let t = blurred(vec![
            RenderLayer::new(vec![in_cell("left", 0.0)]),
            RenderLayer::new(vec![in_cell("right", 0.5), in_cell("left above", 0.0)]),
            RenderLayer::new(vec![photo("whole", 0, 1_000_000)]),
        ]);
        let plan = FramePlan::at(&t, 500_000, [540, 960], None);
        let ids: Vec<String> = fill_ids(&plan).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["whole", "left", "right"]);
    }

    /// Across a transition the fills cross-fade: the incoming clip's over the outgoing one's by
    /// the transition's progress; a side that fills alone fades with it.
    #[test]
    fn fills_cross_fade_across_a_transition() {
        let transition = |from: RenderClip, to: RenderClip| {
            let mut layer = RenderLayer::new(vec![from, to]);
            layer.transitions = vec![RenderTransition {
                easing: Easing::Linear,
                ..RenderTransition::new("from", "to", 500_000, 1_000_000, "dissolve")
            }];
            blurred(vec![layer])
        };
        let t = transition(
            photo("from", 0, 1_000_000),
            photo("to", 1_000_000, 1_000_000),
        );
        let plan = FramePlan::at(&t, 750_000, [540, 960], None);
        assert_eq!(
            fill_ids(&plan),
            [("from".to_string(), 1.0), ("to".to_string(), 0.25)]
        );
        assert!(plan.fills.iter().all(|f| !f.under_clip));
        // Into a caption: the outgoing fill fades out.
        let caption = RenderClip::new(
            "to",
            1_000_000,
            1_000_000,
            RenderSource::Drawn(Picture::Blank),
        );
        let t = transition(photo("from", 0, 1_000_000), caption);
        let plan = FramePlan::at(&t, 750_000, [540, 960], None);
        assert_eq!(fill_ids(&plan), [("from".to_string(), 0.75)]);
    }

    #[test]
    fn a_picture_hides_its_fill_only_when_it_covers_its_region_upright() {
        let frame = [540, 960];
        let box_at = |l: f32, t: f32, r: f32, b: f32| [[l, t], [r, t], [l, b], [r, b]];
        assert!(covers(box_at(0.0, 0.0, 540.0, 960.0), None, frame));
        // Larger than the frame, or mirrored: still covered.
        assert!(covers(box_at(-100.0, -10.0, 700.0, 1000.0), None, frame));
        assert!(covers(box_at(540.0, 0.0, 0.0, 960.0), None, frame));
        // Letterboxed: the fill shows above and below.
        assert!(!covers(box_at(0.0, 328.0, 540.0, 632.0), None, frame));
        // Turned: not upright.
        let turned = [[10.0, 0.0], [540.0, 20.0], [0.0, 960.0], [530.0, 980.0]];
        assert!(!covers(turned, None, frame));
        // Turned half a degree: its corners reach past every edge of the frame, yet the frame's
        // top right corner is off the picture and shows the background.
        let half_degree = Transform {
            scale: 1.1,
            y: 0.05,
            rotation: 0.5,
            ..Transform::default()
        };
        assert!(!covers(
            corners(&half_degree, None, frame, [1920, 1080]),
            None,
            frame
        ));
        // In a cell, the cell is what it covers.
        let cell = Some([0.5, 0.0, 0.5, 1.0]);
        assert!(covers(box_at(270.0, 0.0, 540.0, 960.0), cell, frame));
        assert!(!covers(box_at(270.0, 100.0, 540.0, 860.0), cell, frame));
    }

    #[test]
    fn a_looked_at_picture_is_placed_at_its_effect_size() {
        assert_eq!(effect_size([4000, 3001], [540, 960]), [960, 720]);
        assert_eq!(effect_size([320, 240], [540, 960]), [320, 240]);
        assert_eq!(effect_size([1, 1], [540, 960]), [2, 2]);
        // In a cell, the corners move to the cell's origin.
        let c = corners(
            &Transform::default(),
            Some(CellRect {
                left: 0.5,
                top: 0.0,
                width: 0.5,
                height: 0.5,
            }),
            [540, 960],
            [270, 480],
        );
        assert_eq!(
            c,
            [[270.0, 0.0], [540.0, 0.0], [270.0, 480.0], [540.0, 480.0]]
        );
    }
}
