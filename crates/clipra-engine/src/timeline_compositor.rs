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
//!   than `max_image_side`, as the mobile `Thumbnails.decodePhoto`; for the preview before they
//!   show, on a thread of their own ([`TimelineCompositor::for_preview`]);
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
use std::thread::JoinHandle;

use clipra_gpu::SharedDevice;
use clipra_gpu::compositor::Compositor;
use clipra_gpu::nv12::YuvToRgb;
use clipra_gpu::passes::{
    ClipBlend, CopyPass, GpuLut, IDENTITY, Load, Mat4, Passes, PersonMask, Quad, TARGET_FORMAT,
};
use clipra_media::{Demuxer, MediaError};
use clipra_model::cube_lut::CubeLut;
use clipra_model::kotlin::round_to_int_f32;

use crate::frame_builder::{ClipPicture, FramePlan, FrameResources, photos_between};
use crate::player::FrameRequest;
use crate::render::live_edits::LiveEdits;
use crate::render::media::{CutoutMasks, MASK_SIZE};
use crate::render::timeline::{Picture, RenderClip, RenderSource, RenderTimeline};
use crate::source::GpuFrameRef;
use crate::video_import::{FrameImporter, GpuFrame};

/// Photos kept on the GPU besides those on screen and, in the preview, those that show within
/// [`PHOTOS_AHEAD_US`], the most recently shown first.
const PHOTOS_KEPT: usize = 8;
/// How long before it shows the preview has a photo decoded (#390). The second that a video's
/// decoder gets is too short for a HEIC of 48 megapixels, and for several photos that come on
/// together.
const PHOTOS_AHEAD_US: i64 = 2_000_000;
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
    /// The size to draw at: the preview's, or the export's. The timeline draws the same at any
    /// size.
    pub size: (u32, u32),
}

/// Draws render timeline frames on the GPU. Its textures are kept between frames: make one per
/// preview or export and keep it.
pub struct TimelineCompositor {
    max_image_side: u32,
    /// Whether photos are decoded before they show ([`TimelineCompositor::for_preview`]).
    photos_ahead: bool,
    /// [`decode_photo`], or a test's own.
    decode: DecodePhoto,
    state: Option<GpuState>,
}

impl TimelineCompositor {
    /// A compositor that decodes photos to at most about `max_image_side` pixels on their
    /// longest side (the mobile `maxImageSide`: twice the preview's short side for the preview,
    /// the output's long side for the export); 0 for no limit but the GPU's.
    pub fn new(max_image_side: u32) -> Self {
        Self {
            max_image_side,
            photos_ahead: false,
            decode: decode_photo,
            state: None,
        }
    }

    /// As [`TimelineCompositor::new`], for the preview, which is drawn on the window's thread:
    /// photos are decoded on a thread of their own, one at a time, from two seconds before they
    /// show, so that decoding one doesn't hold the window up (#390). A photo due while it is
    /// still being decoded is waited for, and one that wasn't started is decoded on the spot.
    pub fn for_preview(max_image_side: u32) -> Self {
        Self {
            photos_ahead: true,
            ..Self::new(max_image_side)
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
            .get_or_insert_with(|| GpuState::new(device, self.max_image_side, self.decode));
        state.frame += 1;
        state.unread = None;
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
        if self.photos_ahead {
            state.prepare_photos(gpu, input.timeline, input.time_us);
        }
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

    fn unread_photo(&self) -> Option<(PathBuf, String)> {
        self.state.as_ref()?.unread.clone()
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

/// A photo of a media, decoded from `path`, or why it couldn't be.
struct Photo {
    path: PathBuf,
    texture: Result<(wgpu::TextureView, [u32; 2]), String>,
    /// The last frame that showed it, or that it was coming up at.
    last_used: u64,
}

/// Decodes a photo as [`decode_photo`] does.
type DecodePhoto = fn(&Path, u32, u32) -> Result<image::RgbaImage, MediaError>;

/// A photo that shows soon, being decoded from `path` on a thread of its own (#390). Let go, its
/// thread ends by itself and what it decoded is dropped.
struct ComingPhoto {
    media_id: String,
    path: PathBuf,
    thread: JoinHandle<Result<image::RgbaImage, MediaError>>,
}

impl ComingPhoto {
    /// The decoded photo, once it is.
    fn wait(self) -> Result<image::RgbaImage, MediaError> {
        self.thread
            .join()
            .unwrap_or_else(|_| Err(MediaError::Unsupported("its decoder panicked".into())))
    }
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
    /// The photo being decoded ahead, in the preview.
    coming: Option<ComingPhoto>,
    decode: DecodePhoto,
    luts: HashMap<String, Lut>,
    masks: HashMap<String, MaskTexture>,
    mask_bytes: Vec<u8>,
    /// One clear pixel, for [`Picture::Blank`].
    blank: wgpu::TextureView,
    /// Command buffers to submit ahead of this frame's.
    pending: Vec<wgpu::CommandBuffer>,
    /// Frames drawn, for the caches' ages.
    frame: u64,
    /// The first photo the last frame asked for that has no picture, and why (#444).
    unread: Option<(PathBuf, String)>,
    /// Text and captions, made the first time one shows (`Err`: the renderer can't start).
    text: Option<Result<TextRenderer, ()>>,
}

impl GpuState {
    fn new(device: &wgpu::Device, max_image_side: u32, decode: DecodePhoto) -> Self {
        let blank = rgba_texture(device, "blank", [1, 1]);
        Self {
            max_image_side,
            passes: Arc::new(Passes::new(device, TARGET_FORMAT)),
            compositor: None,
            yuv: YuvToRgb::new(device, TARGET_FORMAT),
            copies: Vec::new(),
            videos: HashMap::new(),
            photos: HashMap::new(),
            coming: None,
            decode,
            luts: HashMap::new(),
            masks: HashMap::new(),
            mask_bytes: vec![0; MASK_SIZE * MASK_SIZE],
            blank: blank.create_view(&Default::default()),
            pending: Vec::new(),
            frame: 0,
            unread: None,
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
                    .encode(device, encoder, &frame.planes(), &video.view, &color);
            } else {
                let shot = if quarter { [size[1], size[0]] } else { size };
                if video.as_shot.as_ref().map(|(s, _)| *s) != Some(shot) {
                    let view = target_texture(device, "video frame as shot", shot)
                        .create_view(&Default::default());
                    video.as_shot = Some((shot, view));
                }
                let (_, as_shot) = video.as_shot.as_ref().expect("made above");
                self.yuv
                    .encode(device, encoder, &frame.planes(), as_shot, &color);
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

    /// The photo of a media, from `path`: the one held, else the one being decoded ahead, waited
    /// for, else decoded here.
    fn photo(&mut self, gpu: &SharedDevice, media_id: &str, path: &Path) -> Option<Shown> {
        let stale = self.photos.get(media_id).is_none_or(|p| p.path != path);
        if stale {
            let ahead = self
                .coming
                .take_if(|c| c.media_id == media_id && c.path == path);
            let decoded = match ahead {
                Some(coming) => coming.wait(),
                None => {
                    let (side, limit) = self.photo_sides(gpu);
                    (self.decode)(path, side, limit)
                }
            };
            self.keep_photo(gpu, media_id, path, decoded);
        }
        let photo = self.photos.get_mut(media_id).expect("just made");
        photo.last_used = self.frame;
        match &photo.texture {
            Ok((view, size)) => Some(Shown {
                view: view.clone(),
                size: *size,
                media_us: None,
            }),
            Err(why) => {
                self.unread
                    .get_or_insert_with(|| (photo.path.clone(), why.clone()));
                None
            }
        }
    }

    /// The longest side photos are decoded for, and the most the GPU takes ([`decode_photo`]).
    fn photo_sides(&self, gpu: &SharedDevice) -> (u32, u32) {
        let limit = gpu.device.limits().max_texture_dimension_2d;
        let side = match self.max_image_side {
            0 => limit,
            side => side.min(limit),
        };
        (side, limit)
    }

    /// Uploads the media's photo decoded from `path`, in place of one from another file. One that
    /// couldn't be decoded is kept without a picture, so that its file isn't read again.
    fn keep_photo(
        &mut self,
        gpu: &SharedDevice,
        media_id: &str,
        path: &Path,
        decoded: Result<image::RgbaImage, MediaError>,
    ) {
        let texture = match decoded {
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
                Ok((texture.create_view(&Default::default()), size))
            }
            Err(e) => {
                log::warn!("cannot draw the photo {}: {e}", path.display());
                Err(e.to_string())
            }
        };
        self.photos.insert(
            media_id.to_string(),
            Photo {
                path: path.to_path_buf(),
                texture,
                last_used: self.frame,
            },
        );
    }

    /// Has the photos that show within [`PHOTOS_AHEAD_US`] of `time_us` decoded, one at a time,
    /// the one that shows first leading, and takes in the one that is ready (#390). Those held
    /// count as used, however many they are, so that none is dropped before it shows.
    fn prepare_photos(&mut self, gpu: &SharedDevice, timeline: &RenderTimeline, time_us: i64) {
        let soon = photos_between(timeline, time_us, time_us + PHOTOS_AHEAD_US);
        if let Some(coming) = self.coming.take_if(|c| c.thread.is_finished()) {
            // Not for a clip that is gone, or a media that has another file by now: its picture
            // must not take the place of the new file's.
            let (media_id, path) = (coming.media_id.clone(), coming.path.clone());
            if soon.contains(&(media_id.as_str(), path.as_path())) {
                self.keep_photo(gpu, &media_id, &path, coming.wait());
            }
        }
        let mut next = None;
        for (media_id, path) in soon {
            match self.photos.get_mut(media_id) {
                Some(photo) if photo.path == path => photo.last_used = self.frame,
                _ => next = next.or(Some((media_id, path))),
            }
        }
        if self.coming.is_none()
            && let Some((media_id, path)) = next
        {
            let (side, limit) = self.photo_sides(gpu);
            let (decode, from) = (self.decode, path.to_path_buf());
            let thread = std::thread::Builder::new()
                .name("photo".into())
                .spawn(move || decode(&from, side, limit));
            // Without a thread it is decoded when it is due.
            self.coming = thread.ok().map(|thread| ComingPhoto {
                media_id: media_id.to_string(),
                path: path.to_path_buf(),
                thread,
            });
        }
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
/// orientation, where FFmpeg puts a WebP's or TIFF's EXIF), alpha kept. FFmpeg also reads
/// whatever `image` can't: a photo of another type than its name says, and a damaged or unusual
/// JPEG or PNG, since import goes by FFmpeg (#411). The colours are sRGB's (#383): a JPEG or PNG
/// with an ICC profile is converted by it here, and `read_photo`'s pictures are converted
/// already. A picture is made smaller by [`smaller`].
pub(crate) fn decode_photo(
    path: &Path,
    max_side: u32,
    limit: u32,
) -> Result<image::RgbaImage, MediaError> {
    let (mut picture, orientation, profile) = match read_jpeg_or_png(path) {
        Ok(photo) => photo,
        Err(_) => {
            let photo = clipra_media::read_photo(&mut Demuxer::open(path)?)?;
            let picture = image::RgbaImage::from_raw(photo.width, photo.height, photo.pixels)
                .ok_or_else(|| MediaError::Unsupported("a photo of the wrong size".into()))?;
            (
                image::DynamicImage::ImageRgba8(picture),
                image::metadata::Orientation::NoTransforms,
                None,
            )
        }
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

/// The JPEG or PNG at `path` as the `image` crate reads it: its pixels as stored, its EXIF
/// orientation and its ICC profile.
fn read_jpeg_or_png(
    path: &Path,
) -> image::ImageResult<(
    image::DynamicImage,
    image::metadata::Orientation,
    Option<Vec<u8>>,
)> {
    use image::ImageDecoder;

    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    // A profile that can't be read leaves the pixels as they are.
    let profile = decoder.icc_profile().ok().flatten();
    let picture = image::DynamicImage::from_decoder(decoder)?;
    Ok((picture, orientation, profile))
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
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::player::Compositor as _;
    use crate::render::timeline::RenderLayer;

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
            ("photo-anim.webp", (64, 48)),
            ("photo-anim.png", (64, 48)),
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
            // The first of an animation's frames.
            ("photo-anim.webp", 8.0),
            ("photo-anim.png", 1.0),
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

    /// `bytes` in a file whose name ends in `extension`, imported and read as drawing reads it:
    /// a photo, drawn at the size it was imported at. `what` names it when it isn't.
    fn drawn_from(bytes: &[u8], extension: &str, what: &str) -> image::RgbaImage {
        let name = format!("clipra-photo-{}.{extension}", crate::library::new_id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, bytes).unwrap();
        let asset = crate::import::inspect(&path);
        let decoded = decode_photo(&path, 4096, 16384);
        std::fs::remove_file(&path).unwrap();
        let asset = asset.unwrap_or_else(|e| panic!("{what} import: {e}"));
        let drawn = decoded.unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(asset.kind, clipra_model::MediaKind::Photo, "{what}");
        assert_eq!(
            (asset.width, asset.height),
            (drawn.width() as i32, drawn.height() as i32),
            "{what}"
        );
        drawn
    }

    /// #411: a file whose name says another type than its content is drawn as the content.
    #[test]
    fn a_photo_is_drawn_whatever_its_name_says() {
        for (name, extension) in [
            ("photo.heic", "jpg"),
            ("photo.heic", "png"),
            ("photo-rot.heic", "jpg"),
            ("photo-grid.heic", "jpg"),
            ("photo-p3.heic", "png"),
            ("photo.avif", "jpg"),
            ("photo-exif6.jpg", "png"),
            ("photo.png", "heic"),
        ] {
            let what = format!("{name} as .{extension}");
            let bytes = std::fs::read(media(name)).unwrap();
            let drawn = drawn_from(&bytes, extension, &what);
            let under_its_own_name = decode_photo(&media(name), 4096, 16384).unwrap();
            assert!(drawn == under_its_own_name, "{what}");
        }
    }

    /// #411: a PNG that `image` refuses and FFmpeg reads is drawn, and turned and converted to
    /// sRGB once.
    #[test]
    fn a_damaged_png_photo_is_drawn() {
        let whole = std::fs::read(media("photo.png")).unwrap();
        let mut bad_checksum = whole.clone();
        // The first byte of IHDR's checksum.
        bad_checksum[29] ^= 0xff;
        // The last 12 bytes are IEND.
        let without_end = &whole[..whole.len() - 12];
        let want = decode_photo(&media("photo.png"), 4096, 16384).unwrap();
        for (bytes, what) in [(&bad_checksum[..], "checksum"), (without_end, "no IEND")] {
            assert!(drawn_from(bytes, "png", what) == want, "{what}");
        }

        // The same with a colour profile and an EXIF orientation, which `image` reads before it
        // fails at the end of the file.
        let mut turned = std::fs::read(media("photo-p3-mac.png")).unwrap();
        turned.truncate(turned.len() - 12);
        // An eXIf chunk of orientation 6 (a quarter clockwise), after IHDR.
        let exif = b"\0\0\0\x1aeXIfII*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0\xb7\x48\x11\x29";
        turned.splice(33..33, *exif);
        let drawn = drawn_from(&turned, "png", "turned");
        let upright = decode_photo(&media("photo-p3-mac.png"), 4096, 16384).unwrap();
        let want = image::imageops::rotate90(&upright);
        assert_eq!(drawn.dimensions(), want.dimensions());
        for (x, y, pixel) in drawn.enumerate_pixels() {
            let want = want.get_pixel(x, y);
            assert!(near(pixel, want, 2), "{x}, {y}: {pixel:?}, not {want:?}");
        }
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
            ("photo-p3-exif6-mpf.jpg", P3, 255, true),
            ("photo-adobe-rgb.jpg", ADOBE_RGB, 255, false),
            ("photo-p3-deep.png", P3, 128, false),
            ("photo-p3-mac.png", P3, 255, false),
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

    /// A PNG that names its colours by number alone keeps its pixels, drawn and in stills:
    /// `image`, which reads it for both, doesn't pass the number on. A still read by
    /// `read_photo` would be converted by it (#399).
    #[test]
    fn a_png_photo_with_only_the_number_of_its_colours_keeps_its_pixels() {
        for (reader, picture) in both_readers("photo-p3-cicp.png") {
            // The second patch, as stored.
            assert_eq!(picture.get_pixel(48, 16).0, [234, 51, 35, 255], "{reader}");
        }
    }

    /// A photo is drawn at the size it was imported at, so the panels that lay a clip out by
    /// its asset's size (handles, masks, Auto-reframe) see the picture the compositor draws
    /// (#110).
    #[test]
    fn a_photo_draws_at_the_size_it_imports_at() {
        for name in [
            "photo-exif6.jpg",
            "photo-exif5.jpg",
            "photo-exif6.tif",
            "photo-p3-exif6-mpf.jpg",
        ] {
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

    // The photos the preview has decoded before they show (#390).

    /// The files [`stand_in`] read, in order. Each test's have names of their own.
    static READ: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    /// The "held" files that [`stand_in`] may finish.
    static LET_GO: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// In place of [`decode_photo`]: a picture of the colour in the file's name, without a file.
    /// "slow" takes 200 ms, "held" takes until the file is in [`LET_GO`], "panic" panics, and a
    /// name without a colour is no picture.
    fn stand_in(path: &Path, _: u32, _: u32) -> Result<image::RgbaImage, MediaError> {
        READ.lock().unwrap().push(path.to_path_buf());
        let name = path.to_str().unwrap();
        if name.contains("slow") {
            std::thread::sleep(Duration::from_millis(200));
        }
        let start = Instant::now();
        while name.contains("held") && !LET_GO.lock().unwrap().iter().any(|p| p == path) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{name} is held for good"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!name.contains("panic"), "a decoder that panics");
        let colour = match name.rsplit(['/', ' ']).next() {
            Some("red") => RED,
            Some("blue") => BLUE,
            _ => return Err(MediaError::Unsupported("no picture".into())),
        };
        Ok(image::RgbaImage::from_pixel(4, 3, image::Rgba(colour)))
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    /// The timeline's background: no photo is drawn.
    const NONE: [u8; 4] = [0, 0, 0, 255];

    /// How often `file` was read.
    fn reads(file: &str) -> usize {
        READ.lock()
            .unwrap()
            .iter()
            .filter(|p| *p == Path::new(file))
            .count()
    }

    /// A second of the photo `file` of the media `id` from `start_us`.
    fn photo_clip(id: &str, start_us: i64, file: &str) -> RenderClip {
        let photo = Picture::Photo {
            media_id: id.into(),
            path: file.into(),
        };
        RenderClip::new(id, start_us, 1_000_000, RenderSource::Image(photo))
    }

    /// A timeline of `clips`, each on a layer of its own.
    fn photos(clips: impl IntoIterator<Item = RenderClip>) -> RenderTimeline {
        RenderTimeline {
            width: 64,
            height: 48,
            frame_rate: 30,
            duration_us: 9_000_000,
            background: 0xFF000000,
            blurred_fill: false,
            layers: clips
                .into_iter()
                .map(|clip| RenderLayer::new(vec![clip]))
                .collect(),
        }
    }

    /// A compositor whose photos [`stand_in`] decodes, and the frame it draws into.
    struct Drawing {
        gpu: Arc<SharedDevice>,
        importer: FrameImporter,
        compositor: TimelineCompositor,
        target: wgpu::Texture,
    }

    impl Drawing {
        /// `None` (with a message) without a GPU to draw on.
        fn with(mut compositor: TimelineCompositor) -> Option<Self> {
            let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
                Ok(gpu) => Arc::new(gpu),
                Err(e) => {
                    eprintln!("no GPU to draw on: {e}");
                    return None;
                }
            };
            compositor.decode = stand_in;
            let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("test frame"),
                size: wgpu::Extent3d {
                    width: 64,
                    height: 48,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            Some(Self {
                importer: FrameImporter::new(gpu.clone()).unwrap(),
                gpu,
                compositor,
                target,
            })
        }

        /// Draws the frame of `timeline` at `time_us`: the colour in its middle.
        fn draw(&mut self, timeline: &RenderTimeline, time_us: i64) -> [u8; 4] {
            let input = FrameInput {
                gpu: &self.gpu,
                importer: &self.importer,
                timeline,
                time_us,
                live: None,
                size: (64, 48),
            };
            let view = self.target.create_view(&Default::default());
            self.compositor.render(&input, &mut [], &view);
            let pixels = crate::video_import::read_rgba(&self.gpu, &self.target);
            let middle = (24 * 64 + 32) * 4;
            pixels[middle..middle + 4].try_into().unwrap()
        }

        /// Draws the frame at `time_us` again and again until nothing is decoded ahead any more.
        fn settle(&mut self, timeline: &RenderTimeline, time_us: i64) {
            let start = Instant::now();
            loop {
                self.draw(timeline, time_us);
                if self.decoding().is_none() {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(10), "still decoding");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn state(&self) -> &GpuState {
            self.compositor.state.as_ref().expect("a frame was drawn")
        }

        /// The file being decoded ahead.
        fn decoding(&self) -> Option<&Path> {
            self.state().coming.as_ref().map(|c| c.path.as_path())
        }
    }

    #[test]
    fn the_preview_decodes_a_photo_before_it_shows() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        let soon = photos([photo_clip("p", 1_900_000, "before/red")]);
        preview.settle(&soon, 0);
        assert_eq!(reads("before/red"), 1);
        assert_eq!(preview.draw(&soon, 0), NONE);
        assert_eq!(preview.draw(&soon, 1_900_000), RED);
        assert_eq!(reads("before/red"), 1);
        // Not one that shows later than that.
        let later = photos([photo_clip("later", 2_100_000, "before/later red")]);
        preview.settle(&later, 0);
        assert_eq!(reads("before/later red"), 0);
        // The export's compositor decodes none before it shows.
        let mut export = Drawing::with(TimelineCompositor::new(64)).unwrap();
        export.draw(&soon, 0);
        assert!(export.decoding().is_none() && export.state().photos.is_empty());
        assert_eq!(export.draw(&soon, 1_900_000), RED);
        assert_eq!(reads("before/red"), 2);
    }

    #[test]
    fn photos_that_come_on_together_are_all_kept_until_they_show() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        let files: Vec<String> = (0..PHOTOS_KEPT + 3)
            .map(|i| format!("together/{i} red"))
            .collect();
        // A hundredth of a second apart.
        let clips = files.iter().zip(0..);
        let timeline = photos(clips.map(|(f, i)| photo_clip(f, 900_000 + 10_000 * i, f)));
        preview.settle(&timeline, 0);
        for time_us in [100_000, 500_000, 900_000, 1_000_000] {
            preview.draw(&timeline, time_us);
        }
        for file in &files {
            assert_eq!(reads(file), 1, "{file}");
        }
        // Gone from the screen one after another, they are kept as any others are.
        for i in 0..=files.len() as i64 {
            preview.draw(&timeline, 1_895_000 + 10_000 * i);
        }
        assert_eq!(preview.state().photos.len(), PHOTOS_KEPT);
    }

    #[test]
    fn the_photo_that_shows_first_is_decoded_first() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        let timeline = photos([
            photo_clip("a", 1_500_000, "order/third red"),
            photo_clip("b", 500_000, "order/first red"),
            photo_clip("c", 1_000_000, "order/second red"),
        ]);
        preview.settle(&timeline, 0);
        let read = READ.lock().unwrap().clone();
        let order: Vec<&str> = read
            .iter()
            .filter_map(|p| p.to_str()?.strip_prefix("order/"))
            .collect();
        assert_eq!(order, ["first red", "second red", "third red"]);
    }

    #[test]
    fn a_photo_due_while_it_is_decoded_is_waited_for() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        let timeline = photos([photo_clip("p", 900_000, "due/slow red")]);
        for time_us in [0, 8_000, 16_000] {
            assert_eq!(preview.draw(&timeline, time_us), NONE);
        }
        assert_eq!(preview.draw(&timeline, 900_000), RED);
        assert_eq!(reads("due/slow red"), 1);
    }

    #[test]
    fn a_photo_due_while_another_is_decoded_does_not_wait_for_that_one() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        let timeline = photos([
            photo_clip("a", 500_000, "other/held red"),
            photo_clip("b", 5_000_000, "other/blue"),
        ]);
        preview.draw(&timeline, 0);
        // A jump onto the second.
        assert_eq!(preview.draw(&timeline, 5_000_000), BLUE);
        assert_eq!(preview.decoding(), Some(Path::new("other/held red")));
        LET_GO.lock().unwrap().push("other/held red".into());
        preview.settle(&timeline, 5_000_000);
        assert_eq!(preview.draw(&timeline, 5_000_000), BLUE);
        assert_eq!(reads("other/blue"), 1);
    }

    #[test]
    fn a_media_s_old_file_does_not_replace_its_new_one() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        let before = photos([photo_clip("p", 900_000, "relink/held red")]);
        let after = photos([photo_clip("p", 900_000, "relink/blue")]);
        preview.draw(&before, 0);
        // Relinked, and on screen before the old file is decoded.
        assert_eq!(preview.draw(&after, 900_000), BLUE);
        LET_GO.lock().unwrap().push("relink/held red".into());
        preview.settle(&after, 900_000);
        for time_us in [950_000, 1_000_000] {
            assert_eq!(preview.draw(&after, time_us), BLUE);
        }
        assert_eq!(reads("relink/held red"), 1);
        assert_eq!(reads("relink/blue"), 1);
        // The file found again elsewhere: the picture held is the old file's.
        assert_eq!(preview.draw(&before, 1_000_000), RED);
    }

    #[test]
    fn a_file_that_is_no_picture_is_read_once() {
        let Some(mut preview) = Drawing::with(TimelineCompositor::for_preview(64)) else {
            return;
        };
        for file in ["broken/text", "broken/panic red"] {
            let timeline = photos([photo_clip(file, 900_000, file)]);
            preview.settle(&timeline, 0);
            for time_us in [100_000, 200_000, 900_000, 950_000] {
                assert_eq!(preview.draw(&timeline, time_us), NONE, "{file} {time_us}");
                assert!(preview.decoding().is_none(), "{file} {time_us}");
                // Only a frame that shows it misses it (#444).
                let unread = preview.compositor.unread_photo().map(|(path, _)| path);
                let shows = (time_us >= 900_000).then(|| PathBuf::from(file));
                assert_eq!(unread, shows, "{file} {time_us}");
            }
            assert_eq!(reads(file), 1, "{file}");
        }
    }
}
