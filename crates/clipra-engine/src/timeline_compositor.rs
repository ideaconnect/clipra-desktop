//! The compositor of the render timeline (roadmap M2-compositor): draws frames of a
//! [`RenderTimeline`] with `clipra_gpu`'s compositor, as the mobile `LayerCompositor` does.
//! [`FramePlan`] says what each frame draws; this makes its pictures on the GPU and keeps them
//! between frames:
//!
//! - each video clip's decoded frame converted from YUV to RGB (`Rgba16Float`) into a texture of
//!   its own, reused frame after frame: upright (turned by the stream's rotation, as Android's
//!   decoder surface turns it), at full size up to twice the frame's longest side, as the mobile
//!   frame copies;
//! - photos, decoded once per media with the `image` crate (JPEG, PNG) or FFmpeg (WebP, BMP,
//!   TIFF, GIF, AVIF, HEIC, HEIF): upright (EXIF orientation, HEIF `irot`) and halved while larger
//!   than `max_image_side`, as the mobile `Thumbnails.decodePhoto`;
//! - LUTs by id, and each cut-out clip's person mask at the frame shown.
//!
//! The frame ends in the compositor's `Rgba16Float` canvas ([`TimelineCompositor::output`]);
//! [`TimelineCompositor::render`] copies it to a target (`Rgba8Unorm` for the preview).
//!
//! HDR (HLG, PQ) frames are tone-mapped to SDR BT.709 as they are converted to RGB (ADR 0004,
//! point 7; `clipra_gpu::nv12`), so the preview and the export draw the same SDR picture.
//!
//! Text and captions ([`Picture::Text`], [`Picture::Caption`]) are laid out and drawn by
//! [`TextRenderer`], which keeps the recent pictures itself.
//!
//! Where the port differs from mobile, on purpose:
//!
//! - Photos are cached by media, a few beyond those on screen, where mobile keeps the bitmaps
//!   the render timeline holds: the desktop timeline holds descriptions, and decoding a photo
//!   again each time it comes on screen would stall scrubbing.
//! - Untagged video is read as BT.601 below 720 lines and BT.709 from 720, as players read it;
//!   on Android the decoder's surface decides ([`crate::video_import::yuv_color`]).

use clipra_text::TextRenderer;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_gpu::SharedDevice;
use clipra_gpu::compositor::Compositor;
use clipra_gpu::nv12::YuvToRgb;
use clipra_gpu::passes::{
    ClipBlend, CopyPass, GpuLut, IDENTITY, Load, Mat4, Passes, PersonMask, Quad, TARGET_FORMAT,
};
use clipra_media::{Demuxer, MediaError};
use clipra_model::cube_lut::CubeLut;
use clipra_model::kotlin::round_to_int_f32;

use crate::frame_builder::{ClipPicture, FramePlan, FrameResources};
use crate::player::FrameRequest;
use crate::render::live_edits::LiveEdits;
use crate::render::media::{CutoutMasks, MASK_SIZE};
use crate::render::timeline::{Picture, RenderClip, RenderSource, RenderTimeline};
use crate::source::GpuFrameRef;
use crate::video_import::{FrameImporter, GpuFrame};

/// Photos kept on the GPU besides those on screen, the most recently shown first.
const PHOTOS_KEPT: usize = 8;
/// LUTs kept on the GPU besides those on screen.
const LUTS_KEPT: usize = 16;

/// What one frame is drawn from.
#[derive(Clone, Copy)]
pub struct FrameInput<'a> {
    pub gpu: &'a SharedDevice,
    pub importer: &'a FrameImporter,
    pub timeline: &'a RenderTimeline,
    pub time_us: i64,
    /// Values of a gesture in progress, which replace the clips' own; `None` for the export.
    pub live: Option<&'a LiveEdits>,
    /// The size to draw at: the preview panel's, or the export's. The timeline draws the same
    /// at any size.
    pub size: (u32, u32),
}

/// Draws render timeline frames on the GPU. Its textures are kept between frames: make one per
/// preview or export and keep it.
pub struct TimelineCompositor {
    max_image_side: u32,
    state: Option<GpuState>,
}

impl TimelineCompositor {
    /// A compositor that decodes photos to at most about `max_image_side` pixels on their
    /// longest side (the mobile `maxImageSide`: twice the preview's short side for the preview,
    /// the output's long side for the export); 0 for no limit but the GPU's.
    pub fn new(max_image_side: u32) -> Self {
        Self {
            max_image_side,
            state: None,
        }
    }

    /// Records the frame of `input` into `encoder`, and returns the command buffers to submit
    /// ahead of it (the layout moves of decoded frames, which wgpu keeps out of its own
    /// encoders). `frames` are the decoded frames of the video clips the frame shows, at
    /// [`crate::frame_builder::video_time_us`]; clips without one draw nothing. The frame is in
    /// [`TimelineCompositor::output`] once the commands run.
    pub fn encode(
        &mut self,
        input: &FrameInput<'_>,
        frames: &mut [(&RenderClip, &mut GpuFrame)],
        encoder: &mut wgpu::CommandEncoder,
    ) -> Vec<wgpu::CommandBuffer> {
        let gpu = input.gpu;
        let device = &gpu.device;
        let size = [input.size.0.max(1), input.size.1.max(1)];
        let state = self
            .state
            .get_or_insert_with(|| GpuState::new(device, self.max_image_side));
        state.frame += 1;
        if state.compositor.as_ref().map(Compositor::size) != Some(size) {
            state.compositor = Some(Compositor::new(
                device,
                state.passes.clone(),
                size[0],
                size[1],
            ));
        }
        let plan = FramePlan::at(input.timeline, input.time_us, size, input.live);

        // The pictures of the frame: photos and drawn text first (drawing text submits work
        // of its own), then the decoded video frames, whose hand-over to FFmpeg goes with the
        // next submission (`GpuFrame::transition`), which is this frame's.
        let mut pictures: HashMap<&str, Shown> = HashMap::new();
        for planned in plan.clips() {
            let clip = planned.clip;
            if let RenderSource::Image(picture) | RenderSource::Drawn(picture) = &clip.source
                && let Some(shown) = state.picture(gpu, picture)
            {
                pictures.insert(&clip.id, shown);
            }
        }
        for planned in plan.clips() {
            let clip = planned.clip;
            if let RenderSource::Video { .. } = &clip.source
                && let Some((_, frame)) = frames.iter_mut().find(|(c, _)| c.id == clip.id)
            {
                let (shown, layout) =
                    state.video(device, encoder, &clip.id, frame, input.importer, size);
                state.pending.extend(layout);
                pictures.insert(&clip.id, shown);
            }
        }
        for (id, table) in plan.luts() {
            state.lut(gpu, id, table);
        }
        let mut masked = HashSet::new();
        for planned in plan.clips() {
            let Some(masks) = planned.cutout.as_ref().and_then(|c| c.person_masks()) else {
                continue;
            };
            let clip = planned.clip;
            let shown = pictures.get(clip.id.as_str()).and_then(|p| p.media_us);
            state.person_mask(gpu, &clip.id, masks, plan.media_us(clip, shown));
            masked.insert(clip.id.as_str());
        }

        // What no clip of this frame uses goes (the mobile `releaseInactive`).
        let planned: HashSet<&str> = plan.clips().map(|c| c.clip.id.as_str()).collect();
        state.videos.retain(|id, _| planned.contains(id.as_str()));
        state.masks.retain(|id, _| masked.contains(id.as_str()));
        let frame_number = state.frame;
        evict(
            &mut state.photos,
            PHOTOS_KEPT,
            |p| p.last_used,
            frame_number,
        );
        evict(&mut state.luts, LUTS_KEPT, |l| l.last_used, frame_number);

        let resources = Resources {
            pictures: &pictures,
            luts: &state.luts,
            masks: &state.masks,
        };
        let frame = plan.frame(&resources);
        let compositor = state.compositor.as_mut().expect("made above");
        compositor.encode(device, encoder, &frame);
        std::mem::take(&mut state.pending)
    }

    /// Draws the frame of `input` into `target` (any size; a non-sRGB colour format, as the
    /// compositor's values are already gamma-encoded) and submits it.
    pub fn render(
        &mut self,
        input: &FrameInput<'_>,
        frames: &mut [(&RenderClip, &mut GpuFrame)],
        target: &wgpu::TextureView,
    ) {
        let gpu = input.gpu;
        let device = &gpu.device;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("timeline frame"),
        });
        let mut buffers = self.encode(input, frames, &mut encoder);
        let state = self.state.as_mut().expect("made by encode");
        let format = target.texture().format();
        let copy = copy_pass(&mut state.copies, device, format);
        let output = state.compositor.as_ref().expect("made by encode").output();
        copy.encode(device, &mut encoder, output, target);
        buffers.push(encoder.finish());
        gpu.queue.submit(buffers);
    }

    /// The last frame drawn (`Rgba16Float`, the output size), once its commands run: what the
    /// export converts for its encoder.
    pub fn output(&self) -> Option<&wgpu::TextureView> {
        self.state
            .as_ref()?
            .compositor
            .as_ref()
            .map(Compositor::output)
    }

    /// The texture behind [`TimelineCompositor::output`].
    pub fn output_texture(&self) -> Option<&wgpu::Texture> {
        self.state
            .as_ref()?
            .compositor
            .as_ref()
            .map(Compositor::output_texture)
    }
}

impl crate::player::Compositor for TimelineCompositor {
    fn draw(&mut self, request: &FrameRequest<'_>, frames: &mut [(&RenderClip, GpuFrameRef<'_>)]) {
        let mut frames: Vec<(&RenderClip, &mut GpuFrame)> =
            frames.iter_mut().map(|(c, f)| (*c, &mut **f)).collect();
        self.render(&request.input(), &mut frames, request.target);
    }
}

/// A clip's picture this frame.
struct Shown {
    view: wgpu::TextureView,
    size: [u32; 2],
    media_us: Option<i64>,
}

/// The frame's GPU side, for [`FramePlan::frame`].
struct Resources<'a> {
    pictures: &'a HashMap<&'a str, Shown>,
    luts: &'a HashMap<String, Lut>,
    masks: &'a HashMap<String, MaskTexture>,
}

impl FrameResources for Resources<'_> {
    fn picture(&self, clip: &RenderClip) -> Option<ClipPicture<'_>> {
        self.pictures.get(clip.id.as_str()).map(|p| ClipPicture {
            view: &p.view,
            size: p.size,
            media_us: p.media_us,
        })
    }

    fn lut(&self, id: &str) -> Option<&GpuLut> {
        self.luts.get(id).map(|l| &l.gpu)
    }

    fn person_mask(&self, clip: &RenderClip) -> Option<&wgpu::TextureView> {
        self.masks.get(&clip.id).map(|m| m.mask.view())
    }
}

/// A video clip's frame in RGB, and which decoded frame it holds.
struct VideoTexture {
    size: [u32; 2],
    view: wgpu::TextureView,
    /// The decoded frame converted last (its time and texture), so each is converted once.
    holds: Option<(Option<i64>, u64)>,
    /// A turned video's frame as shot, before it is turned upright.
    as_shot: Option<([u32; 2], wgpu::TextureView)>,
}

/// A photo of a media, decoded (or not, when it couldn't be) from `path`.
struct Photo {
    path: PathBuf,
    texture: Option<(wgpu::TextureView, [u32; 2])>,
    last_used: u64,
}

struct Lut {
    table: Arc<CubeLut>,
    gpu: GpuLut,
    last_used: u64,
}

/// A clip's person mask (#50) and the frame of its masks it holds.
struct MaskTexture {
    mask: PersonMask,
    frame: usize,
    masks: Arc<dyn CutoutMasks>,
}

/// Everything made on the device, on the first frame.
struct GpuState {
    max_image_side: u32,
    passes: Arc<Passes>,
    compositor: Option<Compositor>,
    yuv: YuvToRgb,
    copies: Vec<(wgpu::TextureFormat, CopyPass)>,
    videos: HashMap<String, VideoTexture>,
    photos: HashMap<String, Photo>,
    luts: HashMap<String, Lut>,
    masks: HashMap<String, MaskTexture>,
    mask_bytes: Vec<u8>,
    /// One clear pixel, for [`Picture::Blank`].
    blank: wgpu::TextureView,
    /// Command buffers to submit ahead of this frame's.
    pending: Vec<wgpu::CommandBuffer>,
    /// Frames drawn, for the caches' ages.
    frame: u64,
    /// Text and captions, made the first time one shows (`Err`: the renderer can't start).
    text: Option<Result<TextRenderer, ()>>,
}

impl GpuState {
    fn new(device: &wgpu::Device, max_image_side: u32) -> Self {
        let blank = rgba_texture(device, "blank", [1, 1]);
        Self {
            max_image_side,
            passes: Arc::new(Passes::new(device, TARGET_FORMAT)),
            compositor: None,
            yuv: YuvToRgb::new(device, TARGET_FORMAT),
            copies: Vec::new(),
            videos: HashMap::new(),
            photos: HashMap::new(),
            luts: HashMap::new(),
            masks: HashMap::new(),
            mask_bytes: vec![0; MASK_SIZE * MASK_SIZE],
            blank: blank.create_view(&Default::default()),
            pending: Vec::new(),
            frame: 0,
            text: None,
        }
    }

    /// The clip's decoded `frame` in RGB, upright, converted when it is a new one; with the
    /// command buffer that readies the decoded frame for sampling, the first time.
    fn video(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        clip_id: &str,
        frame: &mut GpuFrame,
        importer: &FrameImporter,
        output: [u32; 2],
    ) -> (Shown, Option<wgpu::CommandBuffer>) {
        let layout = frame.transition(importer);
        let turn = frame.rotation.rem_euclid(360);
        let quarter = turn % 180 != 0;
        let natural = if quarter {
            [frame.height, frame.width]
        } else {
            [frame.width, frame.height]
        };
        // Full size, up to twice the frame's longest side, so zooming in keeps its detail.
        let longest = 2.0 * output[0].max(output[1]) as f32;
        let scale = (longest / natural[0].max(natural[1]).max(1) as f32).min(1.0);
        let size = natural.map(|side| round_to_int_f32(side as f32 * scale).max(2) as u32);
        let video = match self.videos.get(clip_id) {
            Some(v) if v.size == size => self.videos.get_mut(clip_id).expect("just found"),
            _ => {
                let view =
                    target_texture(device, "video frame", size).create_view(&Default::default());
                self.videos.insert(
                    clip_id.to_string(),
                    VideoTexture {
                        size,
                        view,
                        holds: None,
                        as_shot: None,
                    },
                );
                self.videos.get_mut(clip_id).expect("just put")
            }
        };
        let holds = (frame.pts_us, identity(&frame.texture));
        if video.holds != Some(holds) {
            let color = frame.yuv_color();
            if turn == 0 {
                self.yuv
                    .encode(device, encoder, &frame.y, &frame.uv, &video.view, &color);
            } else {
                let shot = if quarter { [size[1], size[0]] } else { size };
                if video.as_shot.as_ref().map(|(s, _)| *s) != Some(shot) {
                    let view = target_texture(device, "video frame as shot", shot)
                        .create_view(&Default::default());
                    video.as_shot = Some((shot, view));
                }
                let (_, as_shot) = video.as_shot.as_ref().expect("made above");
                self.yuv
                    .encode(device, encoder, &frame.y, &frame.uv, as_shot, &color);
                self.passes.clip.encode(
                    device,
                    encoder,
                    &video.view,
                    Load::TRANSPARENT,
                    as_shot,
                    false,
                    &Quad::FULL.with_matrix(upright(turn)),
                    1.0,
                    ClipBlend::Replace,
                    None,
                );
            }
            video.holds = Some(holds);
        }
        let shown = Shown {
            view: video.view.clone(),
            size: natural,
            media_us: frame.pts_us,
        };
        (shown, layout)
    }

    /// The picture of a photo, a drawn picture or a blank.
    fn picture(&mut self, gpu: &SharedDevice, picture: &Picture) -> Option<Shown> {
        match picture {
            Picture::Photo { media_id, path } => self.photo(gpu, media_id, path),
            Picture::Blank => Some(Shown {
                view: self.blank.clone(),
                size: [1, 1],
                media_us: None,
            }),
            Picture::Text { .. } | Picture::Caption { .. } => self.drawn_picture(gpu, picture),
        }
    }

    /// Text (#31) and captions (#45), laid out with parley and drawn with vello (ADR 0004, point
    /// 11) into a frame-sized texture; the renderer keeps the recent ones.
    fn drawn_picture(&mut self, gpu: &SharedDevice, picture: &Picture) -> Option<Shown> {
        if self.text.is_none() {
            match TextRenderer::with_device(&gpu.device, &gpu.queue) {
                Ok(renderer) => self.text = Some(Ok(renderer)),
                Err(e) => {
                    log::error!("text can't be drawn: {e}");
                    self.text = Some(Err(()));
                }
            }
        }
        let renderer = self.text.as_mut()?.as_mut().ok()?;
        let drawn = match picture {
            Picture::Text {
                spec,
                card,
                width,
                height,
                motion,
            } => renderer.render_text(spec, *card, *width as u32, *height as u32, motion.as_ref()),
            Picture::Caption {
                caption,
                current,
                width,
                height,
            } => renderer.render_caption(caption, *current, *width as u32, *height as u32),
            _ => return None,
        };
        match drawn {
            Ok(texture) => Some(Shown {
                size: [texture.width(), texture.height()],
                view: texture.create_view(&Default::default()),
                media_us: None,
            }),
            Err(e) => {
                log::warn!("text not drawn: {e}");
                None
            }
        }
    }

    fn photo(&mut self, gpu: &SharedDevice, media_id: &str, path: &Path) -> Option<Shown> {
        let frame = self.frame;
        let stale = self.photos.get(media_id).is_none_or(|p| p.path != path);
        if stale {
            let limit = gpu.device.limits().max_texture_dimension_2d;
            let side = match self.max_image_side {
                0 => limit,
                side => side.min(limit),
            };
            let texture = match decode_photo(path, side, limit) {
                Ok(image) => {
                    let size = [image.width(), image.height()];
                    let texture = rgba_texture(&gpu.device, "photo", size);
                    gpu.queue.write_texture(
                        texture.as_image_copy(),
                        image.as_raw(),
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(size[0] * 4),
                            rows_per_image: Some(size[1]),
                        },
                        texture.size(),
                    );
                    Some((texture.create_view(&Default::default()), size))
                }
                Err(e) => {
                    log::warn!("cannot draw the photo {}: {e}", path.display());
                    None
                }
            };
            self.photos.insert(
                media_id.to_string(),
                Photo {
                    path: path.to_path_buf(),
                    texture,
                    last_used: frame,
                },
            );
        }
        let photo = self.photos.get_mut(media_id).expect("just made");
        photo.last_used = frame;
        let (view, size) = photo.texture.as_ref()?;
        Some(Shown {
            view: view.clone(),
            size: *size,
            media_us: None,
        })
    }

    /// The LUT `id` on the GPU, uploaded again when its table changed.
    fn lut(&mut self, gpu: &SharedDevice, id: &str, table: &Arc<CubeLut>) {
        let frame = self.frame;
        match self.luts.get_mut(id) {
            Some(held) if Arc::ptr_eq(&held.table, table) => held.last_used = frame,
            _ => {
                self.luts.insert(
                    id.to_string(),
                    Lut {
                        table: table.clone(),
                        gpu: GpuLut::new(&gpu.device, &gpu.queue, table),
                        last_used: frame,
                    },
                );
            }
        }
    }

    /// The clip's person mask at `media_us`, uploaded when the frame of its masks changes.
    fn person_mask(
        &mut self,
        gpu: &SharedDevice,
        clip_id: &str,
        masks: &Arc<dyn CutoutMasks>,
        media_us: i64,
    ) {
        if masks.frames() == 0 {
            self.masks.remove(clip_id);
            return;
        }
        let frame = masks.index_at(media_us);
        if let Some(held) = self.masks.get(clip_id)
            && held.frame == frame
            && Arc::ptr_eq(&held.masks, masks)
        {
            return;
        }
        masks.frame(frame, &mut self.mask_bytes);
        let held = self
            .masks
            .entry(clip_id.to_string())
            .or_insert_with(|| MaskTexture {
                mask: PersonMask::new(&gpu.device),
                frame,
                masks: masks.clone(),
            });
        held.mask.write(&gpu.queue, &self.mask_bytes);
        held.frame = frame;
        held.masks = masks.clone();
    }
}

/// The copy to targets of `format`, made the first time.
fn copy_pass<'a>(
    copies: &'a mut Vec<(wgpu::TextureFormat, CopyPass)>,
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> &'a CopyPass {
    let index = match copies.iter().position(|(f, _)| *f == format) {
        Some(index) => index,
        None => {
            copies.push((format, CopyPass::new(device, format)));
            copies.len() - 1
        }
    };
    &copies[index].1
}

/// Drops the entries not used this `frame` past the `kept` most recently used.
fn evict<T>(cache: &mut HashMap<String, T>, kept: usize, used: impl Fn(&T) -> u64, frame: u64) {
    let mut older: Vec<u64> = cache
        .values()
        .map(&used)
        .filter(|&last| last != frame)
        .collect();
    if older.len() <= kept {
        return;
    }
    older.sort_unstable_by(|a, b| b.cmp(a));
    // The last use of the oldest entry kept; with none kept, only this frame's stay.
    let cut = if kept == 0 { u64::MAX } else { older[kept - 1] };
    cache.retain(|_, entry| {
        let last = used(entry);
        last == frame || last >= cut
    });
}

/// Something that tells one wgpu texture from another while both live.
fn identity(texture: &wgpu::Texture) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    texture.hash(&mut hasher);
    hasher.finish()
}

/// The texture matrix that reads a picture turned `turn` degrees clockwise (90, 180 or 270)
/// from the picture as shot, on GL unit coordinates (origin at the bottom-left).
fn upright(turn: i32) -> Mat4 {
    let mut m = IDENTITY;
    let (u, v, offset) = match turn {
        // Source (1 - v, u): the shot's bottom-left lands at the top-left.
        90 => ([0.0, 1.0], [-1.0, 0.0], [1.0, 0.0]),
        180 => ([-1.0, 0.0], [0.0, -1.0], [1.0, 1.0]),
        // Source (v, 1 - u).
        270 => ([0.0, -1.0], [1.0, 0.0], [0.0, 1.0]),
        _ => return m,
    };
    m[0] = u[0];
    m[1] = u[1];
    m[4] = v[0];
    m[5] = v[1];
    m[12] = offset[0];
    m[13] = offset[1];
    m
}

/// Decodes a photo upright (its EXIF orientation applied), halved while its longest side is
/// at least twice `max_side` (the mobile `inSampleSize`), and no larger than `limit`. JPEG and
/// PNG are read with the `image` crate; the other types the import dialog offers (WebP, BMP,
/// TIFF, GIF, AVIF, HEIC and HEIF) with FFmpeg ([`clipra_media::read_photo`]: a HEIC grid
/// whole and turned by its `irot`, a single picture turned and mirrored by its decoded frame's
/// orientation, where FFmpeg puts a WebP's or TIFF's EXIF), alpha kept. The colours are sRGB's
/// (#383): a JPEG or PNG with an ICC profile is converted by it here, and `read_photo`'s
/// pictures are converted already. A picture is made smaller by [`smaller`].
pub(crate) fn decode_photo(
    path: &Path,
    max_side: u32,
    limit: u32,
) -> Result<image::RgbaImage, MediaError> {
    use image::ImageDecoder;

    let decoded = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder();
    let (mut picture, orientation, profile) = match decoded {
        Ok(mut decoder) => {
            let orientation = decoder
                .orientation()
                .unwrap_or(image::metadata::Orientation::NoTransforms);
            // A profile that can't be read leaves the pixels as they are.
            let profile = decoder.icc_profile().ok().flatten();
            let picture = image::DynamicImage::from_decoder(decoder).map_err(image_error)?;
            (picture, orientation, profile)
        }
        Err(image::ImageError::Unsupported(_)) => {
            let photo = clipra_media::read_photo(&mut Demuxer::open(path)?)?;
            let picture = image::RgbaImage::from_raw(photo.width, photo.height, photo.pixels)
                .ok_or_else(|| MediaError::Unsupported("a photo of the wrong size".into()))?;
            (
                image::DynamicImage::ImageRgba8(picture),
                image::metadata::Orientation::NoTransforms,
                None,
            )
        }
        Err(e) => return Err(image_error(e)),
    };
    let (width, height) = (picture.width(), picture.height());
    let longest = width.max(height);
    let mut sample = 1;
    while longest / (sample * 2) >= max_side.max(1) || longest / sample > limit {
        sample *= 2;
    }
    if sample > 1 {
        picture = smaller(picture, sample);
    }
    picture.apply_orientation(orientation);
    let mut picture = picture.into_rgba8();
    // Last, when the picture is small already.
    if let Some(profile) = profile {
        clipra_media::icc_to_srgb(&mut picture, &profile);
    }
    Ok(picture)
}

/// `picture` made smaller by the whole number `sample`: each pixel is the mean of `sample` x
/// `sample` of its pixels, their colours weighed by their alpha where there is one and left
/// straight, so that see-through pixels lend their neighbours no colour (#382). What is left over
/// at the right and at the bottom is cut off, less than a pixel of the smaller picture. Without
/// alpha the picture keeps its three channels, which takes less time and memory (#390).
fn smaller(picture: image::DynamicImage, sample: u32) -> image::DynamicImage {
    let (width, height) = (picture.width(), picture.height());
    let (w, h) = ((width / sample).max(1), (height / sample).max(1));
    if picture.color().has_alpha() {
        let small = means::<4>(picture.into_rgba8().as_raw(), width, sample, w, h);
        let small = image::RgbaImage::from_raw(w, h, small);
        small.expect("w x h pixels of four channels").into()
    } else {
        let small = means::<3>(picture.into_rgb8().as_raw(), width, sample, w, h);
        let small = image::RgbImage::from_raw(w, h, small);
        small.expect("w x h pixels of three channels").into()
    }
}

/// The `w` x `h` means of [`smaller`], of `pixels` of `C` channels, the fourth of them alpha,
/// `width` a row.
fn means<const C: usize>(pixels: &[u8], width: u32, sample: u32, w: u32, h: u32) -> Vec<u8> {
    let (row, sample) = (width as usize * C, sample as usize);
    let mean = |total: u64, of: u64| ((total + of / 2) / of.max(1)) as u8;
    let mut small = Vec::with_capacity(w as usize * h as usize * C);
    for rows in pixels.chunks(row * sample).take(h as usize) {
        for x in 0..w as usize {
            let (mut colour, mut weight, mut count) = ([0u64; 3], 0, 0);
            for line in rows.chunks_exact(row) {
                let end = ((x + 1) * sample * C).min(row);
                for pixel in line[x * sample * C..end].as_chunks::<C>().0 {
                    let alpha = if C == 4 { u64::from(pixel[3]) } else { 1 };
                    for (sum, c) in colour.iter_mut().zip(pixel) {
                        *sum += u64::from(*c) * alpha;
                    }
                    weight += alpha;
                    count += 1;
                }
            }
            small.extend(colour.map(|sum| mean(sum, weight)));
            if C == 4 {
                small.push(mean(weight, count));
            }
        }
    }
    small
}

fn image_error(e: image::ImageError) -> MediaError {
    match e {
        image::ImageError::IoError(e) => MediaError::Io(e),
        e => MediaError::Unsupported(e.to_string()),
    }
}

/// An 8-bit RGBA texture to upload a picture into (as an uploaded Android bitmap).
fn rgba_texture(device: &wgpu::Device, label: &str, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// A texture in the compositor's format to draw a picture into.
fn target_texture(device: &wgpu::Device, label: &str, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(m: &Mat4, u: f32, v: f32) -> (f32, f32) {
        (m[0] * u + m[4] * v + m[12], m[1] * u + m[5] * v + m[13])
    }

    #[test]
    fn a_turned_video_reads_its_shot_corners_upright() {
        // The upright picture's top-left (GL 0, 1) reads the shot's bottom-left for a quarter
        // turn clockwise, its bottom-right for a half turn, its top-right for three quarters.
        assert_eq!(read(&upright(90), 0.0, 1.0), (0.0, 0.0));
        assert_eq!(read(&upright(180), 0.0, 1.0), (1.0, 0.0));
        assert_eq!(read(&upright(270), 0.0, 1.0), (1.0, 1.0));
        assert_eq!(upright(0), IDENTITY);
    }

    #[test]
    fn caches_keep_what_is_on_screen_and_the_latest_others() {
        let mut cache: HashMap<String, u64> = (1..=6).map(|i| (format!("{i}"), i)).collect();
        // Frame 6 uses "6"; two more are kept: the most recent, 5 and 4.
        evict(&mut cache, 2, |&last| last, 6);
        let mut kept: Vec<&String> = cache.keys().collect();
        kept.sort();
        assert_eq!(kept, ["4", "5", "6"]);
        evict(&mut cache, 0, |&last| last, 6);
        assert_eq!(cache.keys().collect::<Vec<_>>(), ["6"]);
    }

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
    }

    /// Whether two pixels differ by at most `by` in every channel.
    fn near(a: &image::Rgba<u8>, b: &image::Rgba<u8>, by: u8) -> bool {
        a.0.iter().zip(b.0).all(|(x, y)| x.abs_diff(y) <= by)
    }

    #[test]
    fn every_photo_type_draws_at_its_size() {
        for (name, size) in [
            ("photo.png", (64, 48)),
            ("photo.jpg", (64, 48)),
            ("photo.webp", (64, 48)),
            ("photo-alpha.webp", (64, 48)),
            ("photo.bmp", (64, 48)),
            ("photo.tif", (64, 48)),
            ("photo.gif", (64, 48)),
            ("photo.avif", (64, 48)),
            ("photo.heic", (64, 48)),
            ("photo-grid.heic", (128, 96)),
            ("photo-rot.heic", (48, 64)),
            ("photo-grid-rot.heic", (96, 128)),
            ("photo-exif6.jpg", (48, 64)),
            ("photo-exif5.jpg", (48, 64)),
            ("photo-exif6.tif", (48, 64)),
        ] {
            let photo =
                decode_photo(&media(name), 4096, 16384).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(photo.dimensions(), size, "{name}");
        }
        // The halving holds for them too: 128 is twice 64.
        let half = decode_photo(&media("photo-grid.heic"), 64, 16384).unwrap();
        assert_eq!(half.dimensions(), (64, 48));
    }

    #[test]
    fn every_photo_type_draws_its_picture() {
        // All are the same `testsrc2` picture as photo.png, encoded with loss (GIF in 256
        // colours); the turned ones a quarter anticlockwise (`irot` 1), a quarter clockwise
        // (EXIF orientation 6), or a quarter clockwise and mirrored left to right (5).
        let png = image::open(media("photo.png")).unwrap().into_rgba8();
        for (name, most) in [
            ("photo.jpg", 10.0),
            ("photo.webp", 6.0),
            ("photo.bmp", 1.0),
            ("photo.tif", 1.0),
            ("photo.gif", 12.0),
            ("photo.avif", 6.0),
            ("photo.heic", 6.0),
            ("photo-rot.heic", 6.0),
            ("photo-exif6.jpg", 10.0),
            ("photo-exif5.jpg", 10.0),
            ("photo-exif6.tif", 10.0),
        ] {
            let photo = decode_photo(&media(name), 4096, 16384).unwrap();
            let want = if name.contains("rot") {
                image::imageops::rotate270(&png)
            } else if name.contains("exif6") {
                image::imageops::rotate90(&png)
            } else if name.contains("exif5") {
                image::imageops::flip_horizontal(&image::imageops::rotate90(&png))
            } else {
                png.clone()
            };
            let off = mean_difference(&photo, &want);
            assert!(off < most, "{name}: {off}");
        }
    }

    /// `picture` as a PNG, read as drawing reads it, made no smaller than `max_side`.
    fn decoded_png<P>(picture: &image::ImageBuffer<P, Vec<u8>>, max_side: u32) -> image::RgbaImage
    where
        P: image::Pixel<Subpixel = u8> + image::PixelWithColorType,
    {
        let name = format!("clipra-photo-{}.png", crate::library::new_id());
        let path = std::env::temp_dir().join(name);
        picture.save(&path).unwrap();
        let decoded = decode_photo(&path, max_side, 16384);
        std::fs::remove_file(&path).unwrap();
        decoded.unwrap()
    }

    /// #382: a photo with see-through pixels that is made smaller takes no colour from them, so
    /// white letters on transparent black stay white over white. An opaque one, with an alpha
    /// channel or without, is as light as its pixels are on average (#390).
    #[test]
    fn a_see_through_photo_made_smaller_stays_white_over_white() {
        // Upright, slanted and level strokes, none lined up with the blocks of four pixels.
        let stroke = |x: u32, y: u32| (x + 2) % 23 < 9 || (x + y) % 31 < 6 || (y + 1) % 29 < 3;
        let letters = image::RgbaImage::from_fn(256, 256, |x, y| {
            image::Rgba(if stroke(x, y) { [255; 4] } else { [0; 4] })
        });
        // How many of 255 a block of 4 x 4 pixels is covered by letters on average.
        let covered = |x: u32, y: u32| {
            let block = (0..16).map(|i| letters.get_pixel(4 * x + i % 4, 4 * y + i / 4)[3]);
            (block.map(u32::from).sum::<u32>() + 8) / 16
        };
        let small = decoded_png(&letters, 64);
        assert_eq!(small.dimensions(), (64, 64));
        let mut soft = 0;
        for (x, y, pixel) in small.enumerate_pixels() {
            let [r, g, b, a] = pixel.0.map(u32::from);
            for colour in [r, g, b] {
                let over_white = (colour * a + 255 * (255 - a) + 127) / 255;
                assert!(over_white >= 254, "{x}, {y}: {:?}", pixel.0);
            }
            assert!(a.abs_diff(covered(x, y)) <= 1, "{x}, {y}: {a}");
            soft += u32::from(a > 0 && a < 255);
        }
        assert!(soft > 500, "{soft}");

        let opaque = image::RgbaImage::from_fn(256, 256, |x, y| {
            image::Rgba(if stroke(x, y) {
                [255; 4]
            } else {
                [0, 0, 0, 255]
            })
        });
        let grey = image::RgbaImage::from_fn(64, 64, |x, y| {
            let mean = covered(x, y) as u8;
            image::Rgba([mean, mean, mean, 255])
        });
        assert!(decoded_png(&opaque, 64) == grey);
        let without_alpha = image::DynamicImage::ImageRgba8(opaque).into_rgb8();
        assert!(decoded_png(&without_alpha, 64) == grey);
    }

    /// #390: the numbers of [`smaller`]. #382's test says what they are for.
    #[test]
    fn a_photo_made_smaller_is_the_mean_of_its_pixels() {
        // 5 x 3 to 2 x 1: the last column and the last row are cut off.
        let pixels: Vec<u8> = (0..15).flat_map(|i| [i * 10, 255 - i * 10, i]).collect();
        let picture = image::RgbImage::from_raw(5, 3, pixels).unwrap();
        let small = smaller(picture.into(), 2);
        // Pixels 0, 1, 5 and 6, and 2, 3, 7 and 8; three channels, as before.
        let small = small.as_rgb8().expect("three channels");
        assert_eq!(small.dimensions(), (2, 1));
        assert_eq!(small.as_raw()[..], [30, 225, 3, 50, 205, 5]);

        // The colour of an empty pixel doesn't count, but that it is empty does. Halves go up.
        let picture = [[200, 100, 51, 255], [9; 4], [0; 4], [100, 200, 150, 255]].concat();
        let mut picture = image::RgbaImage::from_raw(2, 2, picture).unwrap();
        picture.put_pixel(1, 0, image::Rgba([9, 9, 9, 0]));
        let small = smaller(picture.into(), 2).into_rgba8();
        assert_eq!(small.as_raw()[..], [150, 150, 101, 128]);
        let empty = image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 9, 9, 0]));
        assert_eq!(smaller(empty.into(), 2).into_rgba8().as_raw()[..], [0; 4]);

        // A picture narrower than the pixels one stands for.
        let line = image::RgbImage::from_fn(1, 4, |_, y| image::Rgb([y as u8 * 10, 8, 9]));
        let small = smaller(line.into(), 2).into_rgb8();
        assert_eq!(small.dimensions(), (1, 2));
        assert_eq!(small.as_raw()[..], [5, 8, 9, 25, 8, 9]);

        // As many pixels in one as a panorama asked for small has.
        let white = image::RgbaImage::from_pixel(512, 512, image::Rgba([255; 4]));
        assert_eq!(
            smaller(white.into(), 512).into_rgba8().as_raw()[..],
            [255; 4]
        );
    }

    /// `name` as drawing reads it and as a still reads it (thumbnails, stills, Color's Auto).
    fn both_readers(name: &str) -> [(&'static str, image::RgbaImage); 2] {
        let path = media(name);
        let drawn = decode_photo(&path, 4096, 16384).unwrap_or_else(|e| panic!("{name}: {e}"));
        let still =
            crate::cache::still(&path, 0, 128).unwrap_or_else(|e| panic!("{name} still: {e}"));
        let still = image::RgbaImage::from_raw(still.width, still.height, still.pixels).unwrap();
        [("drawn", drawn), ("still", still)]
    }

    /// The colour photos of `scripts/goldens/photos.py` (#383): eight flat patches, four across
    /// and two down, whose numbers are in Display P3 or Adobe RGB, come out in sRGB.
    #[test]
    fn a_photo_in_other_colours_comes_out_in_srgb() {
        const P3: [[u8; 3]; 8] = [
            [255, 0, 0],
            [255, 0, 0],
            [3, 255, 0],
            [224, 112, 33],
            [128, 128, 128],
            [0, 0, 255],
            [0, 255, 0],
            [209, 147, 126],
        ];
        const ADOBE_RGB: [[u8; 3]; 8] = [
            [255, 0, 0],
            [255, 48, 29],
            [0, 251, 50],
            [236, 119, 46],
            [129, 129, 129],
            [0, 0, 255],
            [0, 255, 0],
            [217, 151, 130],
        ];
        let mut off = Vec::new();
        for (name, want, alpha, turned) in [
            ("photo-p3.jpg", P3, 255, false),
            ("photo-p3-exif6.jpg", P3, 255, true),
            ("photo-adobe-rgb.jpg", ADOBE_RGB, 255, false),
            ("photo-p3-deep.png", P3, 128, false),
            ("photo-p3.heic", P3, 255, false),
            ("photo-p3-tiles.heic", P3, 255, false),
            ("photo-p3-grid.heic", P3, 255, false),
            ("photo-p3.avif", P3, 255, false),
        ] {
            for (reader, picture) in both_readers(name) {
                for (i, want) in want.iter().enumerate() {
                    // The middle of the patch as stored, 64 pixels high; EXIF orientation 6
                    // turns that a quarter clockwise.
                    let (x, y) = (16 + 32 * (i as u32 % 4), 16 + 32 * (i as u32 / 4));
                    let (x, y) = if turned { (63 - y, x) } else { (x, y) };
                    let got = picture.get_pixel(x, y).0;
                    if got[..3].iter().zip(want).any(|(a, b)| a.abs_diff(*b) > 8)
                        || got[3].abs_diff(alpha) > 1
                    {
                        off.push(format!("{name} {reader} patch {i}: {got:?}, not {want:?}"));
                    }
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
    }

    /// A profile of sRGB, and one of CMYK inks (a CMYK JPEG is RGB once decoded), change nothing
    /// (#383).
    #[test]
    fn a_photo_with_a_profile_of_srgb_or_of_inks_keeps_its_bytes() {
        let plain = both_readers("photo-patches.jpg");
        for name in ["photo-srgb.jpg", "photo-inks.jpg"] {
            for ((reader, picture), (_, want)) in both_readers(name).iter().zip(&plain) {
                assert!(picture == want, "{name} {reader}");
            }
        }
    }

    /// `image`, which draws a PNG, doesn't pass its primaries number on, so a still doesn't go
    /// by it either (#383): the two show it alike.
    #[test]
    fn a_png_photo_that_names_its_colours_by_number_is_drawn_and_shown_alike() {
        let [(_, drawn), (_, still)] = both_readers("photo-p3-cicp.png");
        assert!(drawn == still);
    }

    /// A photo is drawn at the size it was imported at, so the panels that lay a clip out by
    /// its asset's size (handles, masks, Auto-reframe) see the picture the compositor draws
    /// (#110).
    #[test]
    fn a_photo_draws_at_the_size_it_imports_at() {
        for name in ["photo-exif6.jpg", "photo-exif5.jpg", "photo-exif6.tif"] {
            let path = media(name);
            let drawn = decode_photo(&path, 4096, 16384).unwrap().dimensions();
            let asset = crate::import::inspect(&path).unwrap();
            assert_eq!(
                (drawn.0 as i32, drawn.1 as i32),
                (asset.width, asset.height),
                "{name}"
            );
        }
    }

    /// The mean colour of the 4 x 4 pixels in a corner of `image`: 0 top-left, 1 top-right,
    /// 2 bottom-left, 3 bottom-right.
    fn corner(image: &image::RgbaImage, corner: u32) -> [f32; 4] {
        let (right, bottom) = (image.width() - 4, image.height() - 4);
        let (x0, y0) = match corner {
            0 => (0, 0),
            1 => (right, 0),
            2 => (0, bottom),
            _ => (right, bottom),
        };
        let mut sum = [0f32; 4];
        for y in y0..y0 + 4 {
            for x in x0..x0 + 4 {
                for (s, v) in sum.iter_mut().zip(image.get_pixel(x, y).0) {
                    *s += v as f32 / 16.0;
                }
            }
        }
        sum
    }

    /// The mean difference of two pictures of one size, per channel.
    fn mean_difference(a: &image::RgbaImage, b: &image::RgbaImage) -> f32 {
        assert_eq!(a.dimensions(), b.dimensions());
        let sum: u64 = a
            .as_raw()
            .iter()
            .zip(b.as_raw())
            .map(|(x, y)| x.abs_diff(*y) as u64)
            .sum();
        sum as f32 / a.as_raw().len() as f32
    }

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 16.0)
    }

    #[test]
    fn a_heic_grid_draws_whole_and_turned() {
        let reference = image::open(media("photo-grid-reference.png"))
            .unwrap()
            .into_rgba8();
        let grid = decode_photo(&media("photo-grid.heic"), 4096, 16384).unwrap();
        // The whole picture, so every tile in its place and the canvas cut to the picture.
        let off = mean_difference(&grid, &reference);
        assert!(off < 6.0, "{off}");
        // One corner in each tile.
        for c in 0..4 {
            let (got, want) = (corner(&grid, c), corner(&reference, c));
            assert!(close(got, want), "corner {c}: {got:?} for {want:?}");
        }
        // `irot` 1: turned a quarter anticlockwise (270 degrees clockwise). The bottom-left is
        // the picture's top-left and the bottom-right its bottom-left (a clockwise turn would
        // swap them; the picture's two right corners are both cyan and would not tell).
        let turned = decode_photo(&media("photo-grid-rot.heic"), 4096, 16384).unwrap();
        let off = mean_difference(&turned, &image::imageops::rotate270(&reference));
        assert!(off < 6.0, "{off}");
        for (c, rc) in [(2, 0), (3, 2)] {
            let (got, want) = (corner(&turned, c), corner(&reference, rc));
            assert!(close(got, want), "corner {c}: {got:?} for {want:?}");
        }
    }

    #[test]
    fn a_webp_keeps_its_transparency() {
        let photo = decode_photo(&media("photo-alpha.webp"), 4096, 16384).unwrap();
        for y in [0, 24, 47] {
            assert_eq!(photo.get_pixel(0, y).0[3], 255);
            assert_eq!(photo.get_pixel(31, y).0[3], 255);
            assert_eq!(photo.get_pixel(32, y).0[3], 0);
            assert_eq!(photo.get_pixel(63, y).0[3], 0);
        }
        assert!(near(
            photo.get_pixel(10, 10),
            &image::Rgba([255, 0, 0, 255]),
            8
        ));
    }
}
