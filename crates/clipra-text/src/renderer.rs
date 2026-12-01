//! [`TextRenderer`]: text clips and captions drawn on the shared device into frame-sized
//! textures, as the compositor's other pictures (straight alpha, `Rgba8Unorm`).

use clipra_gpu::SharedDevice;
use clipra_model::animations::TextMotion;
use clipra_model::{CaptionSpec, TextSpec};
use vello::kurbo::{Affine, Rect};
use vello::peniko::{Brush, Color, Fill, ImageData};
use vello::{AaConfig, AaSupport, RenderParams, Renderer, RendererOptions, Scene, wgpu};

use crate::blur::{BlurPass, Blurred, Blurrer};
use crate::captions::{self, Part};
use crate::effects::{self, EffectPainter, FILL, Step, argb, css_sigma, draw_runs};
use crate::layout::Layouter;
use crate::motion::MotionPainter;
use crate::text;

/// The format of the pictures the renderer draws.
pub const PICTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// A text card's colour when its text has none (the mobile `DEFAULT_CARD`).
const DEFAULT_CARD: u32 = 0xFF000000;

/// Still pictures kept, and pictures of animations (a new one each frame, so they get their own
/// few and never push out the still ones).
const STILL_PICTURES: usize = 12;
const MOVING_PICTURES: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum TextError {
    #[error("vello: {0}")]
    Vello(#[from] vello::Error),
}

/// What a picture shows: the description the cache is keyed by.
#[derive(Clone, Debug, PartialEq)]
enum Key {
    Text {
        spec: TextSpec,
        card: bool,
        width: u32,
        height: u32,
        motion: Option<TextMotion>,
    },
    Caption {
        caption: CaptionSpec,
        current: i32,
        width: u32,
        height: u32,
    },
}

/// The last pictures drawn, the most recent first.
#[derive(Default)]
struct Cache {
    still: Vec<(Key, wgpu::Texture)>,
    moving: Vec<(Key, wgpu::Texture)>,
}

impl Cache {
    fn shelf(&mut self, key: &Key) -> (&mut Vec<(Key, wgpu::Texture)>, usize) {
        match key {
            Key::Text {
                motion: Some(_), ..
            } => (&mut self.moving, MOVING_PICTURES),
            _ => (&mut self.still, STILL_PICTURES),
        }
    }

    fn get(&mut self, key: &Key) -> Option<wgpu::Texture> {
        let (shelf, _) = self.shelf(key);
        let at = shelf.iter().position(|(k, _)| k == key)?;
        let entry = shelf.remove(at);
        let texture = entry.1.clone();
        shelf.insert(0, entry);
        Some(texture)
    }

    fn put(&mut self, key: Key, texture: wgpu::Texture) {
        let (shelf, size) = self.shelf(&key);
        shelf.insert(0, (key, texture));
        shelf.truncate(size);
    }
}

/// Draws text clips (#31, #32, #33) and captions (#45) with parley and vello on the shared
/// device (ADR 0004 point 11). Make one per device; it keeps the bundled fonts, vello's
/// pipelines and the last pictures it drew.
pub struct TextRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    vello: Renderer,
    blur: BlurPass,
    layouter: Layouter,
    cache: Cache,
}

impl TextRenderer {
    /// A renderer for the app's shared device.
    pub fn new(shared: &SharedDevice) -> Result<Self, TextError> {
        Self::with_device(&shared.device, &shared.queue)
    }

    /// A renderer for `device`, submitting to `queue`.
    pub fn with_device(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, TextError> {
        let vello = Renderer::new(
            device,
            RendererOptions {
                use_cpu: false,
                antialiasing_support: AaSupport::area_only(),
                num_init_threads: None,
                pipeline_cache: None,
            },
        )?;
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            vello,
            blur: BlurPass::new(device),
            layouter: Layouter::new(),
            cache: Cache::default(),
        })
    }

    /// Text `spec` drawn at `width` x `height` (the mobile `TextRenderer.render`): a `card` fills
    /// the frame with the text's background (black without one); text over video is clear around
    /// the letters. With a `motion`, the letters are at that moment of their animation in or out.
    pub fn render_text(
        &mut self,
        spec: &TextSpec,
        card: bool,
        width: u32,
        height: u32,
        motion: Option<&TextMotion>,
    ) -> Result<wgpu::Texture, TextError> {
        let (width, height) = (width.max(1), height.max(1));
        let key = Key::Text {
            spec: spec.clone(),
            card,
            width,
            height,
            motion: motion.cloned(),
        };
        if let Some(texture) = self.cache.get(&key) {
            return Ok(texture);
        }
        let mut images = Vec::new();
        let drawn = self
            .text_scene(spec, card, width, height, motion, &mut images)
            .and_then(|scene| self.finish(&scene, width, height));
        self.release(images);
        let texture = drawn?;
        self.cache.put(key, texture.clone());
        Ok(texture)
    }

    /// The scene of [`Self::render_text`], with the blurred images it draws added to `images`.
    fn text_scene(
        &mut self,
        spec: &TextSpec,
        card: bool,
        width: u32,
        height: u32,
        motion: Option<&TextMotion>,
        images: &mut Vec<ImageData>,
    ) -> Result<Scene, TextError> {
        let frame = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let mut scene = Scene::new();
        if card {
            let color = spec.background.map_or(DEFAULT_CARD, |c| c as u32);
            scene.fill(Fill::NonZero, Affine::IDENTITY, argb(color), None, &frame);
        }
        if let Some((layout, [x, y])) = text::layout(&mut self.layouter, spec, width, height) {
            let steps = effects::steps(spec, card);
            let mut blurred: Vec<Option<Blurred>> = Vec::with_capacity(steps.len());
            for step in &steps {
                blurred.push(match *step {
                    Step::Shadow { blur, color, .. } if blur > 0.0 => {
                        let sigma = css_sigma(blur / 30.0 * layout.em);
                        let bounds = [effects::ink_bounds(&layout)];
                        let image = self.blurrer().blur(
                            f64::from(sigma),
                            argb(color),
                            &bounds,
                            |scene, _, transform| {
                                draw_runs(
                                    scene,
                                    &layout.runs,
                                    transform,
                                    &Brush::Solid(Color::WHITE),
                                    &FILL,
                                );
                            },
                        )?;
                        images.push(image.image.clone());
                        Some(image)
                    }
                    _ => None,
                });
            }
            let effect = EffectPainter {
                layout: &layout,
                steps: &steps,
                blurred: &blurred,
                frame,
            };
            let origin = Affine::translate((f64::from(x), f64::from(y)));
            match motion {
                None => effect.draw(&mut scene, origin),
                Some(motion) => MotionPainter {
                    layout: &layout,
                    frame_width: width as f32,
                    frame_height: height as f32,
                    origin,
                }
                .draw(&mut scene, motion, &|scene, transform| {
                    effect.draw(scene, transform)
                }),
            }
        }
        Ok(scene)
    }

    /// Caption `caption` drawn at `width` x `height` with word `current` spoken (-1: none), the
    /// mobile `CaptionRenderer.render`.
    pub fn render_caption(
        &mut self,
        caption: &CaptionSpec,
        current: i32,
        width: u32,
        height: u32,
    ) -> Result<wgpu::Texture, TextError> {
        let (width, height) = (width.max(1), height.max(1));
        let key = Key::Caption {
            caption: caption.clone(),
            current,
            width,
            height,
        };
        if let Some(texture) = self.cache.get(&key) {
            return Ok(texture);
        }
        let mut images = Vec::new();
        let drawn = self
            .caption_scene(caption, current, width, height, &mut images)
            .and_then(|scene| self.finish(&scene, width, height));
        self.release(images);
        let texture = drawn?;
        self.cache.put(key, texture.clone());
        Ok(texture)
    }

    /// The scene of [`Self::render_caption`], with the blurred images it draws added to
    /// `images`.
    fn caption_scene(
        &mut self,
        caption: &CaptionSpec,
        current: i32,
        width: u32,
        height: u32,
        images: &mut Vec<ImageData>,
    ) -> Result<Scene, TextError> {
        let mut scene = Scene::new();
        if let Some(plan) = captions::plan(&mut self.layouter, caption, current, width, height) {
            // Each word's shadow in a tile of its own, so a word's shadow lies over the word
            // before it, as Android draws them word by word.
            let shadowed: Vec<(usize, f32, f32)> = plan
                .parts
                .iter()
                .filter_map(|part| match *part {
                    Part::Word {
                        index,
                        x,
                        baseline,
                        shadow: true,
                        ..
                    } => Some((index, x, baseline)),
                    _ => None,
                })
                .collect();
            let blurred = match plan.shadow {
                Some((sigma, _, color)) if !shadowed.is_empty() => {
                    let em = f64::from(plan.size);
                    let bounds: Vec<Rect> = shadowed
                        .iter()
                        .map(|&(index, x, baseline)| {
                            let (x, baseline) = (f64::from(x), f64::from(baseline));
                            Rect::new(
                                x - em,
                                baseline - 2.0 * em,
                                x + f64::from(plan.words[index].advance) + em,
                                baseline + em,
                            )
                        })
                        .collect();
                    let image = self.blurrer().blur(
                        f64::from(sigma),
                        argb(color),
                        &bounds,
                        |scene, tile, transform| {
                            let (index, x, baseline) = shadowed[tile];
                            draw_runs(
                                scene,
                                &plan.words[index].runs,
                                transform * Affine::translate((f64::from(x), f64::from(baseline))),
                                &Brush::Solid(Color::WHITE),
                                &FILL,
                            );
                        },
                    )?;
                    images.push(image.image.clone());
                    Some(image)
                }
                _ => None,
            };
            let mut tile = 0;
            for part in &plan.parts {
                match part {
                    Part::Shape { shape, color } => {
                        scene.fill(Fill::NonZero, Affine::IDENTITY, argb(*color), None, shape);
                    }
                    Part::Word {
                        index,
                        x,
                        baseline,
                        color,
                        shadow,
                    } => {
                        if *shadow && let (Some(image), Some((_, dy, _))) = (&blurred, plan.shadow)
                        {
                            image.draw(&mut scene, tile, Affine::translate((0.0, f64::from(dy))));
                            tile += 1;
                        }
                        draw_runs(
                            &mut scene,
                            &plan.words[*index].runs,
                            Affine::translate((f64::from(*x), f64::from(*baseline))),
                            &Brush::Solid(argb(*color)),
                            &FILL,
                        );
                    }
                }
            }
        }
        Ok(scene)
    }

    /// Where `spec`'s words show in a `width` x `height` frame, as fractions of it (left, top,
    /// right, bottom), before the clip's transform (the mobile `TextRenderer.box`, for
    /// Auto-reframe, #53). `None` without words.
    pub fn text_bounds(&mut self, spec: &TextSpec, width: u32, height: u32) -> Option<[f32; 4]> {
        text::bounds(&mut self.layouter, spec, width.max(1), height.max(1))
    }

    fn blurrer(&mut self) -> Blurrer<'_> {
        Blurrer {
            device: &self.device,
            queue: &self.queue,
            vello: &mut self.vello,
            pass: &self.blur,
        }
    }

    /// Lets go of blurred images once the scene that drew them is rendered (or failed).
    fn release(&mut self, images: Vec<ImageData>) {
        for image in images {
            self.vello.unregister_texture(image);
        }
    }

    /// Draws `scene` into a new `width` x `height` picture.
    fn finish(
        &mut self,
        scene: &Scene,
        width: u32,
        height: u32,
    ) -> Result<wgpu::Texture, TextError> {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("text"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: PICTURE_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        self.vello.render_to_texture(
            &self.device,
            &self.queue,
            scene,
            &view,
            &RenderParams {
                base_color: Color::TRANSPARENT,
                width,
                height,
                antialiasing_method: AaConfig::Area,
            },
        )?;
        Ok(texture)
    }
}

// The engine renders on its own thread.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<TextRenderer>();
};
