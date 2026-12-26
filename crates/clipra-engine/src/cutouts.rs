//! Person cutout (#50) on the machine, ported from mobile `Cutouts`: the selfie segmenter runs
//! once over every frame of a media (its proxy when there is one), each mask steadied by the one
//! before ([`CutoutMath::smooth_in_place`]), and the masks are kept in the [`MediaCache`] as the
//! mobile CLPM file ([`crate::cutout_file`]), which the resolver hands the compositor. Clips
//! show the cutout once they are there. Nothing leaves the machine.
//!
//! The segmenter runs on ONNX Runtime, where ADR 0005 measured it fastest
//! ([`clipra_ml::vision::DEFAULT_DEVICE`]). Without the runtime the job fails at once and says
//! so ([`CutoutFailure::Unavailable`]), so the Cutout panel can tell the user instead of
//! searching for ever. Frames are decoded in software and squeezed to
//! 256 x 256 with swscale, as the thumbnails are; a photo is decoded no larger than 1024 px and
//! squeezed as mobile's `createScaledBitmap` does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use clipra_media::{Demuxer, MediaError, StreamKind, VideoDecoder, to_rgba};
use clipra_ml::onnx::{ModelOptions, OnnxError};
use clipra_ml::vision::{Picture, SelfieSegmenter, resize};
use clipra_model::cutout_math::CutoutMath;
use clipra_model::{MediaAsset, MediaKind, Project};
use thiserror::Error;

use crate::cache::MediaCache;
use crate::cutout_file::{MaskFile, MaskWriter};
use crate::failed_media::FailedMedia;
use crate::import::uri_path;
use crate::jobs::{Jobs, Priority};
use crate::render::media::MASK_SIZE;

/// Photos are decoded no larger than this before the model squeezes them (mobile
/// `Cutouts.PHOTO_SIDE`).
const PHOTO_SIDE: u32 = 1024;

/// Why the masks of a media could not be made.
#[derive(Debug, Error)]
pub enum CutoutError {
    #[error(transparent)]
    Model(#[from] OnnxError),
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Picture(String),
}

/// Why the last try at the masks of a media came to nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutoutFailure {
    /// ONNX Runtime is missing or turned off (`CLIPRA_NO_ONNX`): no person can be found on this
    /// machine until it is there.
    Unavailable,
    /// The media could not be read, or the model failed on it.
    Failed,
}

impl CutoutError {
    /// What the failure means for the user.
    pub fn failure(&self) -> CutoutFailure {
        match self {
            CutoutError::Model(OnnxError::Unavailable(_)) => CutoutFailure::Unavailable,
            _ => CutoutFailure::Failed,
        }
    }
}

/// Makes and finds the person masks of media, once per media id.
pub struct Cutouts {
    cache: MediaCache,
    options: ModelOptions,
    working: Mutex<HashMap<String, f32>>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
    failed: Mutex<FailedMedia<CutoutFailure>>,
}

impl Cutouts {
    /// Masks kept in `cache`, made with the segmenter on `options` (normally
    /// [`clipra_ml::vision::DEFAULT_DEVICE`]).
    pub fn new(cache: MediaCache, options: ModelOptions) -> Self {
        Self {
            cache,
            options,
            working: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
            stops: Mutex::new(HashMap::new()),
            failed: Mutex::default(),
        }
    }

    /// Why the masks of `media_id` could not be made, since the app started; asking for them
    /// again forgets it, and so does an attempt that works.
    pub fn failure(&self, media_id: &str) -> Option<CutoutFailure> {
        self.failed.lock().unwrap().why(media_id)
    }

    /// The masks of `media_id`, once they are made.
    pub fn masks(&self, media_id: &str) -> Option<MaskFile> {
        MaskFile::open(&self.cache.cutout(media_id))
    }

    /// The media being worked on, with how far along (0 to 1).
    pub fn progress(&self) -> HashMap<String, f32> {
        self.working.lock().unwrap().clone()
    }

    /// Makes the masks of `asset` (at `path`, its original) on a background job unless they
    /// are there or being made; `false` when nothing was added.
    pub fn request(self: &Arc<Self>, jobs: &Jobs, asset: &MediaAsset, path: PathBuf) -> bool {
        if self.cache.cutout(&asset.id).exists() {
            return false;
        }
        self.failed.lock().unwrap().forget(&asset.id);
        // One flag per media, shared by its job whether it is new or already queued; asking
        // again takes back a cancel.
        let stop = self
            .stops
            .lock()
            .unwrap()
            .entry(asset.id.clone())
            .or_default()
            .clone();
        stop.store(false, Ordering::Relaxed);
        let this = self.clone();
        let key = format!("cutout-{}", asset.id);
        let asset = asset.clone();
        jobs.add(key, Priority::Background, move || {
            match this.prepare(&asset, &path, &|| stop.load(Ordering::Relaxed)) {
                Ok(true) => log::info!("person masks of {} made", asset.id),
                Ok(false) => log::info!("person masks of {} stopped", asset.id),
                Err(e) => log::warn!("person masks of {}: {e}", asset.id),
            }
        })
    }

    /// Makes the masks of every clip with a person cutout that has none, such as after the
    /// cache was cleared (mobile `requestAll`). A chroma key (#51) needs none, and a media with
    /// neither a proxy nor its original waits for one. A media whose masks failed is left while
    /// the file to read is still the one that was tried, unless it is asked for again.
    pub fn request_all(self: &Arc<Self>, jobs: &Jobs, project: &Project) {
        for clip in project.layers.iter().flat_map(|l| &l.clips) {
            if clip.cutout.as_ref().is_none_or(|c| c.key.is_some()) {
                continue;
            }
            let Some(asset) = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
            else {
                continue;
            };
            // A media with a proxy needs no original, nor even a path to one.
            let path = uri_path(&asset.uri).unwrap_or_default();
            let Some(file) = self.source(asset, &path) else {
                continue;
            };
            if self.failed.lock().unwrap().holds(&asset.id, &file) {
                continue;
            }
            self.request(jobs, asset, path);
        }
    }

    /// Stops making the masks of `media_id`, if that is running (#240). A stopped run leaves no
    /// file, so a later [`Self::request`] starts again from the first frame.
    pub fn cancel(&self, media_id: &str) {
        if let Some(stop) = self.stops.lock().unwrap().get(media_id) {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Makes the masks of `asset` (at `path`) now unless they are there: `Ok(false)` when
    /// `stopped` said so or the media has no frames. Safe to call from several threads.
    pub fn prepare(
        &self,
        asset: &MediaAsset,
        path: &Path,
        stopped: &dyn Fn() -> bool,
    ) -> Result<bool, CutoutError> {
        let lock = self
            .locks
            .lock()
            .unwrap()
            .entry(asset.id.clone())
            .or_default()
            .clone();
        let _one = lock.lock().unwrap_or_else(|e| e.into_inner());
        let target = self.cache.cutout(&asset.id);
        if target.exists() {
            self.failed.lock().unwrap().forget(&asset.id);
            return Ok(true);
        }
        // Looked up before the attempt: a proxy made during it has not been tried.
        let source = self.source(asset, path);
        self.working.lock().unwrap().insert(asset.id.clone(), 0.0);
        let result = self.make(asset, source.as_deref(), &target, stopped);
        // Stopped is not a failure; a media without a single frame is.
        let failure = match &result {
            Err(e) => Some(e.failure()),
            Ok(false) if !stopped() => Some(CutoutFailure::Failed),
            Ok(_) => None,
        };
        if let Some(failure) = failure {
            self.failed.lock().unwrap().add(&asset.id, failure, source);
        } else if matches!(result, Ok(true)) {
            self.failed.lock().unwrap().forget(&asset.id);
        }
        self.working.lock().unwrap().remove(&asset.id);
        result
    }

    /// The file the masks of `asset` are made from: a video's proxy, or `path`, its original;
    /// `None` when neither is there.
    fn source(&self, asset: &MediaAsset, path: &Path) -> Option<PathBuf> {
        if asset.kind == MediaKind::Video {
            let proxy = self.cache.proxy(&asset.id);
            if proxy.is_file() {
                return Some(proxy);
            }
        }
        Some(path.to_path_buf()).filter(|p| p.is_file())
    }

    fn make(
        &self,
        asset: &MediaAsset,
        source: Option<&Path>,
        target: &Path,
        stopped: &dyn Fn() -> bool,
    ) -> Result<bool, CutoutError> {
        let mut maker = MaskMaker::new(SelfieSegmenter::new(self.options)?);
        // After the model, so that a machine without ONNX Runtime says that and not this.
        let source = source.ok_or_else(|| CutoutError::Picture("the media is missing".into()))?;
        let mut writer = MaskWriter::create(target)?;
        let done = if asset.kind == MediaKind::Photo {
            photo(source, &mut maker, &mut writer)
        } else {
            self.video(&asset.id, source, &mut maker, &mut writer, stopped)
        };
        match done {
            Ok(true) => {
                writer.finish()?;
                Ok(true)
            }
            other => {
                writer.discard();
                other
            }
        }
    }

    fn video(
        &self,
        media_id: &str,
        path: &Path,
        maker: &mut MaskMaker,
        writer: &mut MaskWriter,
        stopped: &dyn Fn() -> bool,
    ) -> Result<bool, CutoutError> {
        let mut demuxer = Demuxer::open(path)?;
        let stream = demuxer
            .best_stream(StreamKind::Video)
            .ok_or_else(|| CutoutError::Picture("no picture".into()))?;
        let rotation = demuxer.stream_info(stream).rotation;
        let duration = demuxer.duration_us().max(1);
        let mut decoder = VideoDecoder::new(&demuxer, stream, None)?;
        let side = MASK_SIZE as u32;
        let mut last: Option<i64> = None;
        let mut eof = false;
        loop {
            if stopped() {
                return Ok(false);
            }
            if !eof {
                match demuxer.read()? {
                    Some(p) if p.stream_index() == stream => decoder.send(Some(&p))?,
                    Some(_) => continue,
                    None => {
                        decoder.send(None)?;
                        eof = true;
                    }
                }
            }
            loop {
                let frame = match decoder.receive() {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    Err(MediaError::Eof) => return Ok(last.is_some()),
                    Err(e) => return Err(e.into()),
                };
                // Masks go in time order, one per shown frame.
                let time = frame.pts_us().unwrap_or_else(|| last.map_or(0, |t| t + 1));
                if last.is_some_and(|t| time <= t) {
                    continue;
                }
                let square = to_rgba(&frame, side, side)?;
                let upright = turn(&square.pixels, MASK_SIZE, rotation);
                writer.add(time, maker.next(&upright)?)?;
                last = Some(time);
                let done = (time as f64 / duration as f64).clamp(0.0, 1.0) as f32;
                self.working
                    .lock()
                    .unwrap()
                    .insert(media_id.to_owned(), done);
                if stopped() {
                    return Ok(false);
                }
            }
        }
    }
}

impl Cutouts {
    /// The masks of video `path` at `times_us` (media time) only, kept in memory: each frame
    /// from the first wanted one on is decoded, and the first at or after each wanted time is
    /// cut out, steadied by the one cut out before. Following the people along a minute of a
    /// long film takes seconds this way, where masks of the whole film take many minutes (#50).
    /// `None` when stopped; `on_progress` gets 0 to 1.
    pub fn masks_at(
        &self,
        path: &Path,
        times_us: &[i64],
        on_progress: &dyn Fn(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<SampledMasks>, CutoutError> {
        let mut wanted = times_us.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        let mut found = SampledMasks::default();
        let Some(&first) = wanted.first() else {
            return Ok(Some(found));
        };
        let mut maker = MaskMaker::new(SelfieSegmenter::new(self.options)?);
        let mut demuxer = Demuxer::open(path)?;
        let stream = demuxer
            .best_stream(StreamKind::Video)
            .ok_or_else(|| CutoutError::Picture("no picture".into()))?;
        let rotation = demuxer.stream_info(stream).rotation;
        if first > 0 {
            demuxer.seek(stream, first)?;
        }
        let mut decoder = VideoDecoder::new(&demuxer, stream, None)?;
        let side = MASK_SIZE as u32;
        let mut eof = false;
        loop {
            if stopped() {
                return Ok(None);
            }
            if !eof {
                match demuxer.read()? {
                    Some(p) if p.stream_index() == stream => decoder.send(Some(&p))?,
                    Some(_) => continue,
                    None => {
                        decoder.send(None)?;
                        eof = true;
                    }
                }
            }
            loop {
                let frame = match decoder.receive() {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    // Times past the last frame show it.
                    Err(MediaError::Eof) => {
                        found.extend_last(&wanted);
                        on_progress(1.0);
                        return Ok(Some(found));
                    }
                    Err(e) => return Err(e.into()),
                };
                let time = frame.pts_us().unwrap_or(0);
                let next = wanted[found.times.len()];
                if time < next {
                    continue;
                }
                let square = to_rgba(&frame, side, side)?;
                let upright = turn(&square.pixels, MASK_SIZE, rotation);
                let mask = maker.next(&upright)?;
                for &at in wanted[found.times.len()..]
                    .iter()
                    .take_while(|&&t| t <= time)
                {
                    found.times.push(at);
                    found.masks.push(mask.to_vec());
                }
                on_progress(found.times.len() as f32 / wanted.len() as f32);
                if found.times.len() == wanted.len() {
                    return Ok(Some(found));
                }
            }
        }
    }
}

/// Masks of a few frames of a media, kept in memory (see [`Cutouts::masks_at`]).
#[derive(Debug, Default)]
pub struct SampledMasks {
    times: Vec<i64>,
    masks: Vec<Vec<u8>>,
}

impl SampledMasks {
    /// The wanted times not reached (past the last frame) show the last mask.
    fn extend_last(&mut self, wanted: &[i64]) {
        let Some(last) = self.masks.last().cloned() else {
            return;
        };
        for &at in &wanted[self.times.len()..] {
            self.times.push(at);
            self.masks.push(last.clone());
        }
    }
}

impl crate::render::media::CutoutMasks for SampledMasks {
    fn times_us(&self) -> &[i64] {
        &self.times
    }

    /// A person counts from about 2 % of the picture, as in a mask file.
    fn found(&self) -> bool {
        self.masks.iter().any(|m| {
            let person = m.iter().filter(|&&v| v >= 128).count();
            person * 255 / m.len().max(1) >= 5
        })
    }

    fn frame(&self, index: usize, out: &mut [u8]) {
        match self.masks.get(index) {
            Some(mask) => out.copy_from_slice(mask),
            None => out.fill(0),
        }
    }
}

fn photo(path: &Path, maker: &mut MaskMaker, writer: &mut MaskWriter) -> Result<bool, CutoutError> {
    let image = crate::timeline_compositor::decode_photo(path, PHOTO_SIDE, u32::MAX)
        .map_err(|e| CutoutError::Picture(e.to_string()))?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let picture = Picture::new(width, height, image.as_raw());
    let square = resize(&picture, MASK_SIZE, MASK_SIZE);
    writer.add(0, maker.next(&square)?)?;
    Ok(true)
}

/// Masks one frame after another, each steadied by the last.
struct MaskMaker {
    segmenter: SelfieSegmenter,
    current: Vec<f32>,
    steady: Vec<f32>,
    bytes: Vec<u8>,
    first: bool,
}

impl MaskMaker {
    fn new(segmenter: SelfieSegmenter) -> Self {
        let n = MASK_SIZE * MASK_SIZE;
        Self {
            segmenter,
            current: vec![0.0; n],
            steady: vec![0.0; n],
            bytes: vec![0; n],
            first: true,
        }
    }

    /// The mask of the next frame, `square` being it squeezed to 256 x 256 RGBA.
    fn next(&mut self, square: &[u8]) -> Result<&[u8], CutoutError> {
        self.segmenter.segment(square, &mut self.current)?;
        if self.first {
            self.steady.copy_from_slice(&self.current);
            self.first = false;
        } else {
            CutoutMath::smooth_in_place(&mut self.steady, &self.current);
        }
        for (byte, &m) in self.bytes.iter_mut().zip(&self.steady) {
            *byte = (m * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        Ok(&self.bytes)
    }
}

/// The `side` x `side` RGBA `square` turned clockwise by `rotation` (0, 90, 180, 270), as the
/// compositor turns the frame upright before it cuts it out (mobile `upright`).
fn turn(square: &[u8], side: usize, rotation: i32) -> Vec<u8> {
    let turn = rotation.rem_euclid(360);
    if turn == 0 {
        return square.to_vec();
    }
    let n = side - 1;
    let mut out = vec![0u8; square.len()];
    for r in 0..side {
        for c in 0..side {
            let (sr, sc) = match turn {
                90 => (n - c, r),
                180 => (n - r, n - c),
                270 => (c, n - r),
                _ => (r, c),
            };
            let from = (sr * side + sc) * 4;
            let to = (r * side + c) * 4;
            out[to..to + 4].copy_from_slice(&square[from..from + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 x 2 square of pixels numbered 1 to 4, row by row.
    fn square() -> Vec<u8> {
        (1..=4u8).flat_map(|v| [v, 0, 0, 255]).collect()
    }

    fn reds(pixels: &[u8]) -> Vec<u8> {
        pixels.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn a_turned_square_reads_upright() {
        // 1 2      90:  3 1     180:  4 3     270:  2 4
        // 3 4           4 2           2 1           1 3
        assert_eq!(vec![1, 2, 3, 4], reds(&turn(&square(), 2, 0)));
        assert_eq!(vec![3, 1, 4, 2], reds(&turn(&square(), 2, 90)));
        assert_eq!(vec![4, 3, 2, 1], reds(&turn(&square(), 2, 180)));
        assert_eq!(vec![2, 4, 1, 3], reds(&turn(&square(), 2, 270)));
        assert_eq!(vec![2, 4, 1, 3], reds(&turn(&square(), 2, -90)));
    }
}
