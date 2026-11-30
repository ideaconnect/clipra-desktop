//! Follow face (#52) on the machine, ported from mobile `FaceTracks`: the face detector looks at
//! a clip ten times a second (in its media, from the proxy when there is one) and follows the
//! face nearest the one before; a small face is looked for in tiles of the frame too (#182).
//! [`FaceTracking`] then fills the gaps and smooths the path. On a steadied clip (#54) the faces
//! are moved where the steadied picture shows them. Nothing leaves the machine.
//!
//! What the detector finds in the whole of each frame looked at is kept in the [`MediaCache`]
//! per media and detector range ([`MediaCache::faces`]), so following a face again, on the same
//! clip or on another clip of the same media, decodes only the frames not looked at yet. Faces
//! found in tiles depend on where the mask is, so they are found again each time. Mobile keeps
//! no such file.
//!
//! The detector runs on ONNX Runtime, on the CPU by default (ADR 0005,
//! [`clipra_ml::vision::DEFAULT_DEVICE`]). Frames are decoded in software and scaled with
//! swscale, as the cutout's are.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use clipra_media::{Demuxer, Frame, MediaError, StreamKind, VideoDecoder, fit, to_rgba};
use clipra_ml::onnx::{ModelOptions, OnnxError};
use clipra_ml::vision::{Face, FaceDetector, Picture, PixelRect, Range, merge};
use clipra_model::face_tracking::Tile;
use clipra_model::stabilizing::Stabilizing;
use clipra_model::{Clip, FaceBox, FaceSample, FaceTracking, MediaAsset, MediaKind};
use clipra_platform::uri_path;
use thiserror::Error;

use crate::cache::MediaCache;
use crate::jobs::{Jobs, Priority};

/// The whole picture is looked at no larger than this; the detector sees 128 or 192 px of it
/// anyway (mobile `FRAME_SIDE`).
const FRAME_SIDE: u32 = 480;
/// Photos are decoded no larger than this (mobile `PHOTO_SIDE`).
const PHOTO_SIDE: u32 = 1024;
/// The first line of a face file.
const FILE_HEADER: &str = "clipra-faces 1";

/// The faces in a frame: in all of it, and with those found in tiles too.
type Seen = (Vec<Face>, Vec<Face>);

/// Why the faces of a clip could not be found.
#[derive(Debug, Error)]
pub enum FaceTrackError {
    #[error(transparent)]
    Model(#[from] OnnxError),
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Picture(String),
}

/// What to follow: the face along `clip` (of `asset`), the one nearest `near` at `at_us` (clip
/// time; where the mask is, so a mask put on a face follows that face), or the surest one there
/// ([`FaceTracking::follow`]). `range` is the face detector's: Reframe looks for faces further
/// away (#182).
#[derive(Clone, Debug)]
pub struct FaceQuery {
    pub asset: MediaAsset,
    pub clip: Clip,
    pub at_us: i64,
    pub near: Option<FaceBox>,
    pub range: Range,
}

impl FaceQuery {
    /// The surest face along `clip`, with the short-range detector, as mobile's defaults.
    pub fn new(asset: MediaAsset, clip: Clip) -> Self {
        Self {
            asset,
            clip,
            at_us: 0,
            near: None,
            range: Range::Short,
        }
    }
}

/// How a face tracking job ended.
#[derive(Clone, Debug, PartialEq)]
pub enum FaceOutcome {
    /// Where the face is, sample by sample ([`FaceTracks::find`]).
    Found(Vec<FaceSample>),
    /// It was cancelled.
    Stopped,
    /// It could not run; the reason, for the log and the message.
    Failed(String),
}

struct Job {
    /// Tells this request from a later one under the same key.
    generation: u64,
    stop: Arc<AtomicBool>,
    progress: f32,
    outcome: Option<FaceOutcome>,
}

/// Finds faces along clips, on background jobs or on the caller's thread.
pub struct FaceTracks {
    cache: MediaCache,
    options: ModelOptions,
    /// One run per media at a time, as they share its face file.
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    jobs: Mutex<HashMap<String, Job>>,
    generation: AtomicU64,
}

impl FaceTracks {
    /// Faces kept in `cache`, found with the detector on `options` (normally
    /// [`clipra_ml::vision::DEFAULT_DEVICE`]).
    pub fn new(cache: MediaCache, options: ModelOptions) -> Self {
        Self {
            cache,
            options,
            locks: Mutex::new(HashMap::new()),
            jobs: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
        }
    }

    // Background jobs.

    /// Finds the faces of `query` on a background job under `key` (a clip id, say); a request
    /// under a key already working replaces it, and that one's answer is dropped.
    pub fn request(self: &Arc<Self>, jobs: &Jobs, key: &str, query: FaceQuery) {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let stop = Arc::new(AtomicBool::new(false));
        let earlier = self.jobs.lock().unwrap().insert(
            key.to_owned(),
            Job {
                generation,
                stop: stop.clone(),
                progress: 0.0,
                outcome: None,
            },
        );
        if let Some(earlier) = earlier {
            earlier.stop.store(true, Ordering::Relaxed);
        }
        let this = self.clone();
        let key = key.to_owned();
        jobs.add(
            format!("faces {key} {generation}"),
            Priority::Now,
            move || {
                let mut progress = |p: f32| this.set_progress(&key, generation, p);
                let stopped = || stop.load(Ordering::Relaxed);
                let outcome = match this.find(&query, &mut progress, &stopped) {
                    Ok(Some(samples)) => FaceOutcome::Found(samples),
                    Ok(None) => FaceOutcome::Stopped,
                    Err(e) => {
                        log::warn!("faces of {}: {e}", query.asset.id);
                        FaceOutcome::Failed(e.to_string())
                    }
                };
                if let Some(job) = this.jobs.lock().unwrap().get_mut(&key)
                    && job.generation == generation
                {
                    job.outcome = Some(outcome);
                }
            },
        );
    }

    /// How far the job under `key` is (0 to 1) while it is queued or running.
    pub fn progress(&self, key: &str) -> Option<f32> {
        let jobs = self.jobs.lock().unwrap();
        jobs.get(key)
            .filter(|j| j.outcome.is_none())
            .map(|j| j.progress)
    }

    /// The answer of the job under `key` once it is done, taken: asked again, there is none.
    pub fn take(&self, key: &str) -> Option<FaceOutcome> {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.get(key)?.outcome.as_ref()?;
        jobs.remove(key).and_then(|j| j.outcome)
    }

    /// Stops the job under `key` and forgets it.
    pub fn cancel(&self, key: &str) {
        if let Some(job) = self.jobs.lock().unwrap().remove(key) {
            job.stop.store(true, Ordering::Relaxed);
        }
    }

    fn set_progress(&self, key: &str, generation: u64, progress: f32) {
        if let Some(job) = self.jobs.lock().unwrap().get_mut(key)
            && job.generation == generation
        {
            job.progress = progress.clamp(0.0, 1.0);
        }
    }

    // The work.

    /// Where the face is along `query.clip` (clip time), sample by sample ten times a second;
    /// `None` in a sample where none was seen ([`FaceQuery`] says which face). `on_progress`
    /// gets 0 to 1; `stopped` ends it early (`Ok(None)` comes back).
    pub fn find(
        &self,
        query: &FaceQuery,
        on_progress: &mut dyn FnMut(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<FaceSample>>, FaceTrackError> {
        let asset = &query.asset;
        let lock = self
            .locks
            .lock()
            .unwrap()
            .entry(asset.id.clone())
            .or_default()
            .clone();
        let _one = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut detector = FaceDetector::new(query.range, self.options)?;
        let original = uri_path(&asset.uri)
            .filter(|p| p.is_file())
            .ok_or_else(|| FaceTrackError::Picture("the media is missing".into()));
        if asset.kind == MediaKind::Photo {
            let photo = crate::timeline_compositor::decode_photo(&original?, PHOTO_SIDE, u32::MAX)
                .map_err(|e| FaceTrackError::Picture(e.to_string()))?;
            let (w, h) = (photo.width() as usize, photo.height() as usize);
            let picture = Picture::new(w, h, photo.as_raw());
            let whole = detector.detect(&shrink(&picture).picture())?;
            let faces = with_tiles(&mut detector, &picture, whole, query.near)?;
            on_progress(1.0);
            let box_ = FaceTracking::follow(&[boxes(&faces)], 0, query.near)[0];
            return Ok(Some(vec![FaceSample::new(0, box_)]));
        }
        let proxy = self.cache.proxy(&asset.id);
        let file = if proxy.is_file() { proxy } else { original? };
        let clip = &query.clip;
        // The frame each sample shows (any speed, forwards or reversed).
        let times: Vec<i64> = (0..clip.duration_us.max(0))
            .step_by(FaceTracking::SAMPLE_US as usize)
            .collect();
        let wanted: Vec<i64> = times
            .iter()
            .map(|&t| clip.media_time_at(t).unwrap_or(0).max(0))
            .collect();
        let found = self.faces_at(
            &file,
            asset,
            query.range,
            &wanted,
            query.near,
            &mut detector,
            on_progress,
            stopped,
        )?;
        let Some(found) = found else {
            return Ok(None);
        };
        on_progress(1.0);
        let anchor = (0..times.len())
            .min_by_key(|&i| (times[i] - query.at_us).abs())
            .unwrap_or(0);
        let seen: Vec<Vec<FaceBox>> = wanted
            .iter()
            .map(|t| found.get(t).map(|f| boxes(f)).unwrap_or_default())
            .collect();
        let picked = FaceTracking::follow(&seen, anchor, query.near);
        let motion = crate::stabilize::cached(&self.cache.stabilize(&asset.id));
        let steadied = motion.as_ref().and_then(|m| m.over(clip));
        let samples = times
            .iter()
            .zip(&wanted)
            .zip(picked)
            .map(|((&time, &media_us), box_)| {
                let shown = match (box_, &steadied, &motion) {
                    (Some(b), Some(steadied), Some(motion)) => Some(Stabilizing::steady(
                        &b,
                        &steadied.at(media_us),
                        steadied.zoom,
                        motion.aspect,
                    )),
                    _ => box_,
                };
                FaceSample::new(time, shown)
            })
            .collect();
        Ok(Some(samples))
    }

    /// The faces in the frames of `file` showing at each of `wanted` (media times), the surest
    /// first: from the face file where it has them and no tiles are needed, else decoded in
    /// order (far quicker than seeking each). `None` when `stopped`.
    #[allow(clippy::too_many_arguments)]
    fn faces_at(
        &self,
        file: &Path,
        asset: &MediaAsset,
        range: Range,
        wanted: &[i64],
        near: Option<FaceBox>,
        detector: &mut FaceDetector,
        on_progress: &mut dyn FnMut(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<BTreeMap<i64, Vec<Face>>>, FaceTrackError> {
        let path = self.cache.faces(&asset.id, range);
        let mut known = read_faces(&path);
        let mut demuxer = Demuxer::open(file)?;
        let stream = demuxer
            .best_stream(StreamKind::Video)
            .ok_or_else(|| FaceTrackError::Picture("no picture".into()))?;
        let info = demuxer.stream_info(stream);
        let upright = if info.rotation.rem_euclid(180) == 90 {
            (info.height, info.width)
        } else {
            (info.width, info.height)
        };
        let tiled = !tiles_for(upright.0 as usize, upright.1 as usize, near).is_empty();
        let mut needed: Vec<i64> = wanted
            .iter()
            .copied()
            .filter(|t| tiled || !known.contains_key(t))
            .collect();
        needed.sort_unstable();
        needed.dedup();
        let mut found: BTreeMap<i64, Vec<Face>> = BTreeMap::new();
        if !needed.is_empty() {
            let mut look = |frame: &Frame| -> Result<Seen, FaceTrackError> {
                look_at(frame, info.rotation, near, detector)
            };
            let done = decode_at(
                &mut demuxer,
                stream,
                &needed,
                &mut look,
                on_progress,
                stopped,
                &mut found,
                &mut known,
            )?;
            // What was looked at is kept, even when stopped.
            if let Err(e) = write_faces(&path, &known) {
                log::warn!("face file of {}: {e}", asset.id);
            }
            if !done {
                return Ok(None);
            }
        }
        for t in wanted {
            if !found.contains_key(t)
                && let Some(faces) = known.get(t)
            {
                found.insert(*t, faces.clone());
            }
        }
        Ok(Some(found))
    }
}

/// Decodes `stream` from just before `needed[0]` to `needed`'s end, and for each of `needed`
/// (in order) looks at the frame nearest it with `look`, which gives the faces in the whole
/// picture and those with tiles too: the first are kept in `known`, the second in `found`.
/// `false` when `stopped`.
#[allow(clippy::too_many_arguments)]
fn decode_at(
    demuxer: &mut Demuxer,
    stream: usize,
    needed: &[i64],
    look: &mut dyn FnMut(&Frame) -> Result<Seen, FaceTrackError>,
    on_progress: &mut dyn FnMut(f32),
    stopped: &dyn Fn() -> bool,
    found: &mut BTreeMap<i64, Vec<Face>>,
    known: &mut BTreeMap<i64, Vec<Face>>,
) -> Result<bool, FaceTrackError> {
    // A file that can't seek is decoded from its start, which reaches every frame too.
    if needed[0] > 0
        && let Err(e) = demuxer.seek(stream, needed[0])
    {
        log::info!("faces: decoding from the start ({e})");
    }
    let mut decoder = VideoDecoder::new(demuxer, stream, None)?;
    let mut next = 0;
    // The frame before the one at hand, and the faces of the last frame looked at.
    let mut before: Option<(i64, Frame)> = None;
    let mut looked: Option<(i64, Seen)> = None;
    let mut eof = false;
    let mut take = |at: i64,
                    frame: &Frame,
                    target: i64,
                    looked: &mut Option<(i64, Seen)>|
     -> Result<(), FaceTrackError> {
        let faces = match looked {
            Some((time, faces)) if *time == at => faces.clone(),
            _ => {
                let faces = look(frame)?;
                *looked = Some((at, faces.clone()));
                faces
            }
        };
        known.insert(target, faces.0);
        found.insert(target, faces.1);
        Ok(())
    };
    'decoding: loop {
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
                Ok(None) if eof => break 'decoding,
                Ok(None) => break,
                Err(MediaError::Eof) => break 'decoding,
                Err(e) => return Err(e.into()),
            };
            let last = before.as_ref().map(|(t, _)| *t);
            let time = frame.pts_us().unwrap_or_else(|| last.map_or(0, |t| t + 1));
            if last.is_some_and(|t| time <= t) {
                continue;
            }
            while next < needed.len() && needed[next] <= time {
                let target = needed[next];
                match &before {
                    // The nearer of the frame before and this one.
                    Some((at, earlier)) if target - at < time - target => {
                        take(*at, earlier, target, &mut looked)?;
                    }
                    _ => take(time, &frame, target, &mut looked)?,
                }
                next += 1;
                on_progress(next as f32 / needed.len() as f32);
                if stopped() {
                    return Ok(false);
                }
            }
            if next == needed.len() {
                return Ok(true);
            }
            before = Some((time, frame));
        }
    }
    // Past the last frame: the times left show it.
    if let Some((at, frame)) = &before {
        while next < needed.len() {
            take(*at, frame, needed[next], &mut looked)?;
            next += 1;
            on_progress(next as f32 / needed.len() as f32);
        }
    }
    Ok(next == needed.len())
}

/// The faces in `frame` (turned upright by `rotation`): in all of it, made no larger than
/// [`FRAME_SIDE`]; then those with the tiles of `near` too ([`with_tiles`]). The first, and
/// both merged.
fn look_at(
    frame: &Frame,
    rotation: i32,
    near: Option<FaceBox>,
    detector: &mut FaceDetector,
) -> Result<Seen, FaceTrackError> {
    let (fw, fh) = (frame.width().max(1) as u32, frame.height().max(1) as u32);
    let (sw, sh) = fit(fw, fh, FRAME_SIDE);
    let small = Owned::upright(
        to_rgba(frame, sw, sh)?.pixels,
        sw as usize,
        sh as usize,
        rotation,
    );
    let whole = detector.detect(&small.picture())?;
    let (uw, uh) = if rotation.rem_euclid(180) == 90 {
        (fh, fw)
    } else {
        (fw, fh)
    };
    if tiles_for(uw as usize, uh as usize, near).is_empty() {
        return Ok((whole.clone(), whole));
    }
    let picture = Owned::upright(
        to_rgba(frame, fw, fh)?.pixels,
        fw as usize,
        fh as usize,
        rotation,
    );
    let all = with_tiles(detector, &picture.picture(), whole.clone(), near)?;
    Ok((whole, all))
}

/// The tiles of a `width` × `height` picture to look for the face under the mask (`near`) in:
/// none without a mask, or when the face is big enough in all of it.
fn tiles_for(width: usize, height: usize, near: Option<FaceBox>) -> Vec<Tile> {
    near.map(|n| FaceTracking::tiles(width as i32, height as i32, &n))
        .unwrap_or_default()
}

/// `whole`, the faces in all of `picture`, and when the face under the mask (`near`) is too
/// small to find that way, those in tiles of `picture` at its full size too, merged (#182). The
/// tiles find other faces and things like faces as well, but Follow face takes the one nearest
/// the mask.
fn with_tiles(
    detector: &mut FaceDetector,
    picture: &Picture<'_>,
    whole: Vec<Face>,
    near: Option<FaceBox>,
) -> Result<Vec<Face>, FaceTrackError> {
    let tiles = tiles_for(picture.width, picture.height, near);
    if tiles.is_empty() {
        return Ok(whole);
    }
    let mut all = whole;
    for tile in tiles {
        let region = PixelRect::new(tile.x, tile.y, tile.x + tile.side, tile.y + tile.side);
        all.extend(detector.detect_with(picture, detector.range().min_score(), Some(region))?);
    }
    Ok(merge(&all))
}

/// `picture` no larger than [`FRAME_SIDE`]; the detector looks at 128 × 128 anyway.
fn shrink(picture: &Picture<'_>) -> Owned {
    let (w, h) = fit(picture.width as u32, picture.height as u32, FRAME_SIDE);
    let (w, h) = (w as usize, h as usize);
    if (w, h) == (picture.width, picture.height) {
        return Owned::new(w, h, picture.rgba.to_vec());
    }
    Owned::new(w, h, clipra_ml::vision::resize(picture, w, h))
}

/// The detector's faces as boxes, the surest first.
fn boxes(faces: &[Face]) -> Vec<FaceBox> {
    faces
        .iter()
        .map(|f| {
            FaceBox::new(
                f.bounds.center_x(),
                f.bounds.center_y(),
                f.bounds.width(),
                f.bounds.height(),
            )
        })
        .collect()
}

/// An RGBA picture we own.
struct Owned {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Owned {
    fn new(width: usize, height: usize, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
        }
    }

    fn picture(&self) -> Picture<'_> {
        Picture::new(self.width, self.height, &self.rgba)
    }

    /// The `width` × `height` RGBA `pixels` turned clockwise by `rotation` (0, 90, 180, 270),
    /// so the picture stands as it is shown.
    fn upright(pixels: Vec<u8>, width: usize, height: usize, rotation: i32) -> Self {
        let turn = rotation.rem_euclid(360);
        if turn == 0 {
            return Self::new(width, height, pixels);
        }
        let (ow, oh) = if turn == 180 {
            (width, height)
        } else {
            (height, width)
        };
        let mut out = vec![0u8; pixels.len()];
        for y in 0..oh {
            for x in 0..ow {
                // Where (x, y) of the turned picture comes from.
                let (sx, sy) = match turn {
                    90 => (y, height - 1 - x),
                    180 => (width - 1 - x, height - 1 - y),
                    _ => (width - 1 - y, x),
                };
                let from = (sy * width + sx) * 4;
                let to = (y * ow + x) * 4;
                out[to..to + 4].copy_from_slice(&pixels[from..from + 4]);
            }
        }
        Self::new(ow, oh, out)
    }
}

/// The faces kept in `path`, by media time: none when there is no file or it can't be read.
fn read_faces(path: &Path) -> BTreeMap<i64, Vec<Face>> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse_faces(&text))
        .unwrap_or_default()
}

/// A face file: its header, then a line per frame looked at, its media time and each face's
/// score and box (left, top, right, bottom; fractions of the upright picture).
fn parse_faces(text: &str) -> Option<BTreeMap<i64, Vec<Face>>> {
    let mut lines = text.lines();
    if lines.next()? != FILE_HEADER {
        return None;
    }
    let mut faces = BTreeMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let mut values = line.split(' ');
        let time: i64 = values.next()?.parse().ok()?;
        let numbers: Vec<f32> = values.map(|v| v.parse().ok()).collect::<Option<_>>()?;
        if !numbers.len().is_multiple_of(5) {
            return None;
        }
        let found = numbers
            .as_chunks::<5>()
            .0
            .iter()
            .map(|[score, left, top, right, bottom]| Face {
                score: *score,
                bounds: clipra_ml::vision::FaceBox {
                    left: *left,
                    top: *top,
                    right: *right,
                    bottom: *bottom,
                },
            })
            .collect();
        faces.insert(time, found);
    }
    Some(faces)
}

fn format_faces(faces: &BTreeMap<i64, Vec<Face>>) -> String {
    let mut text = String::from(FILE_HEADER);
    text.push('\n');
    for (time, found) in faces {
        text.push_str(&time.to_string());
        for f in found {
            let b = &f.bounds;
            // Rust writes the shortest text that reads back as the same float.
            text.push_str(&format!(
                " {} {} {} {} {}",
                f.score, b.left, b.top, b.right, b.bottom
            ));
        }
        text.push('\n');
    }
    text
}

/// Writes `faces` to `path` whole, through a file beside it, so a reader never sees half.
fn write_faces(path: &Path, faces: &BTreeMap<i64, Vec<Face>>) -> std::io::Result<()> {
    if faces.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial: PathBuf = path.with_extension("faces.part");
    let mut file = std::fs::File::create(&partial)?;
    file.write_all(format_faces(faces).as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(score: f32, left: f32, top: f32, right: f32, bottom: f32) -> Face {
        Face {
            score,
            bounds: clipra_ml::vision::FaceBox {
                left,
                top,
                right,
                bottom,
            },
        }
    }

    #[test]
    fn a_face_file_reads_back_as_written() {
        let mut faces = BTreeMap::new();
        faces.insert(0, vec![face(0.93, 0.41, 0.12, 0.6, 0.31)]);
        faces.insert(100_000, Vec::new());
        faces.insert(
            200_033,
            vec![
                face(0.8125, 0.1 + 0.2, 1.0 / 3.0, 0.7, 0.9),
                face(0.61, -0.01, 0.0, 0.05, 0.07),
            ],
        );
        let text = format_faces(&faces);
        assert!(text.starts_with("clipra-faces 1\n0 0.93 0.41"), "{text}");
        assert_eq!(Some(faces.clone()), parse_faces(&text));
        // Another version, or a damaged line, is no file at all.
        assert_eq!(None, parse_faces("clipra-faces 2\n0\n"));
        assert_eq!(None, parse_faces("clipra-faces 1\n0 0.5 0.1\n"));
        assert_eq!(None, parse_faces("clipra-faces 1\nzero\n"));

        let path = std::env::temp_dir()
            .join(format!("clipra-faces-{}", crate::library::new_id()))
            .join("a.faces");
        write_faces(&path, &faces).unwrap();
        assert_eq!(faces, read_faces(&path));
        assert!(!path.with_extension("faces.part").exists());
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
        assert!(read_faces(&path).is_empty());
    }

    /// A 3 × 2 picture with its pixels numbered 1 to 6, row by row.
    fn numbered() -> Vec<u8> {
        (1..=6u8).flat_map(|v| [v, 0, 0, 255]).collect()
    }

    fn reds(picture: &Owned) -> Vec<u8> {
        picture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect()
    }

    #[test]
    fn a_turned_frame_stands_upright() {
        // 1 2 3      90:  4 1     180:  6 5 4     270:  3 6
        // 4 5 6           5 2           3 2 1           2 5
        //                 6 3                           1 4
        let at = |rotation| Owned::upright(numbered(), 3, 2, rotation);
        let straight = at(0);
        assert_eq!(
            (3, 2, vec![1, 2, 3, 4, 5, 6]),
            (straight.width, straight.height, reds(&straight))
        );
        let right = at(90);
        assert_eq!(
            (2, 3, vec![4, 1, 5, 2, 6, 3]),
            (right.width, right.height, reds(&right))
        );
        let over = at(180);
        assert_eq!(
            (3, 2, vec![6, 5, 4, 3, 2, 1]),
            (over.width, over.height, reds(&over))
        );
        let left = at(270);
        assert_eq!(
            (2, 3, vec![3, 6, 2, 5, 1, 4]),
            (left.width, left.height, reds(&left))
        );
        assert_eq!(reds(&left), reds(&at(-90)));
    }

    #[test]
    fn boxes_are_centres_and_sizes_the_surest_first() {
        let found = boxes(&[face(0.9, 0.2, 0.1, 0.4, 0.5), face(0.7, 0.6, 0.6, 0.7, 0.8)]);
        assert_eq!(2, found.len());
        let first = found[0];
        assert!((first.x - 0.3).abs() < 1e-6 && (first.y - 0.3).abs() < 1e-6);
        assert!((first.width - 0.2).abs() < 1e-6 && (first.height - 0.4).abs() < 1e-6);
        assert!((found[1].x - 0.65).abs() < 1e-6);
    }
}
