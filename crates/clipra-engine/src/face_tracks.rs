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
//!
//! The trackings of a media take turns, as they share its face file: on the job pool
//! ([`FaceTracks::request`]) a tracking waits for its turn in the queue, holding no worker, and
//! face jobs never take every worker, so thumbnails and waveforms go on (#89).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use clipra_media::{Demuxer, Frame, MediaError, StreamKind, VideoDecoder, fit, to_rgba};
use clipra_ml::onnx::{ModelOptions, OnnxError};
use clipra_ml::vision::{Face, FaceDetector, Picture, PixelRect, Range, merge};
use clipra_model::face_tracking::Tile;
use clipra_model::stabilizing::Stabilizing;
use clipra_model::{Clip, FaceBox, FaceSample, FaceTracking, MediaAsset, MediaKind};
use thiserror::Error;

use crate::backwards::further_back;
use crate::cache::MediaCache;
use crate::jobs::{Jobs, Priority, Turn};
use crate::partial_file::PartialFile;
use crate::render::CameraMotion;
use crate::resolver::DesktopResolver;

/// The whole picture is looked at no larger than this; the detector sees 128 or 192 px of it
/// anyway (mobile `FRAME_SIDE`).
const FRAME_SIDE: u32 = 480;
/// Photos are decoded no larger than this (mobile `PHOTO_SIDE`).
const PHOTO_SIDE: u32 = 1024;
/// The first line of a face file. Its number goes up when what a line means changes, so that an
/// older file counts as none: 2 holds the faces of the picture showing at each time, 1 held those
/// of the nearest one (#460).
const FILE_HEADER: &str = "clipra-faces 2";
/// How often a run waiting for its media looks whether it was stopped.
const WAIT_LOOK: Duration = Duration::from_millis(50);

/// The faces in a frame: in all of it, and with those found in tiles too.
type Seen = (Vec<Face>, Vec<Face>);

/// The answer of a tracking ([`FaceTracks::find`]): the samples, `None` when stopped or when no
/// picture came.
type Found = Result<Option<Vec<FaceSample>>, FaceTrackError>;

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
    /// The media being looked at: one run per media at a time, as they share its face file.
    busy: (Mutex<HashSet<String>>, Condvar),
    jobs: Mutex<HashMap<String, Job>>,
    generation: AtomicU64,
}

/// A media's turn ([`FaceTracks::media_turn`]), given back when dropped.
struct MediaTurn<'a> {
    busy: &'a (Mutex<HashSet<String>>, Condvar),
    media_id: String,
}

impl Drop for MediaTurn<'_> {
    fn drop(&mut self) {
        let (busy, cv) = self.busy;
        busy.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.media_id);
        cv.notify_all();
    }
}

/// The pool job of the request under `key` made `generation`.
fn job_key(key: &str, generation: u64) -> String {
    format!("faces {key} {generation}")
}

impl FaceTracks {
    /// Faces kept in `cache`, found with the detector on `options` (normally
    /// [`clipra_ml::vision::DEFAULT_DEVICE`]).
    pub fn new(cache: MediaCache, options: ModelOptions) -> Self {
        Self {
            cache,
            options,
            busy: (Mutex::new(HashSet::new()), Condvar::new()),
            jobs: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
        }
    }

    // Background jobs.

    /// Finds the faces of `query` on a background job under `key` (a clip id, say); a request
    /// under a key already working replaces it, and that one's answer is dropped. Trackings of
    /// the same media take turns, the waiting one queued at 0% (#89).
    pub fn request(self: &Arc<Self>, jobs: &Jobs, key: &str, query: FaceQuery) {
        let this = self.clone();
        let media_id = query.asset.id.clone();
        self.track(jobs, key, &media_id, move |progress, stopped| {
            this.find(&query, progress, stopped)
        });
    }

    /// [`FaceTracks::request`] with the finding given: `find` gets the progress to report and
    /// whether to stop. The job takes two turns ([`Turn`]): its media's, and the face jobs'
    /// (all the pool's workers but one), so a tracking waiting for either holds no worker and a
    /// worker is always left for thumbnails and waveforms (#89).
    fn track(
        self: &Arc<Self>,
        jobs: &Jobs,
        key: &str,
        media_id: &str,
        find: impl FnOnce(&mut dyn FnMut(f32), &dyn Fn() -> bool) -> Found + Send + 'static,
    ) {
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
            jobs.remove(&job_key(key, earlier.generation));
        }
        let turns = vec![
            Turn::new(format!("faces of {media_id}"), 1),
            Turn::new("faces", jobs.workers().saturating_sub(1)),
        ];
        let this = self.clone();
        let (key, media_id) = (key.to_owned(), media_id.to_owned());
        jobs.add_in_turns(job_key(&key, generation), Priority::Now, turns, move || {
            let mut progress = |p: f32| this.set_progress(&key, generation, p);
            let stopped = || stop.load(Ordering::Relaxed);
            let outcome = match find(&mut progress, &stopped) {
                Ok(Some(samples)) => FaceOutcome::Found(samples),
                // Cancelled or replaced: the job is gone, and nobody waits for its answer.
                Ok(None) if stopped() => return,
                // Not stopped, so no picture came.
                Ok(None) => {
                    let why = "no picture could be decoded";
                    log::warn!("faces of {media_id}: {why}");
                    FaceOutcome::Failed(why.into())
                }
                Err(e) => {
                    log::warn!("faces of {media_id}: {e}");
                    FaceOutcome::Failed(e.to_string())
                }
            };
            if let Some(job) = this.jobs.lock().unwrap().get_mut(&key)
                && job.generation == generation
            {
                job.outcome = Some(outcome);
            }
        });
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

    /// Stops the job under `key` and forgets it; one still waiting for its turn leaves `jobs`'
    /// queue at once (#89).
    pub fn cancel(&self, jobs: &Jobs, key: &str) {
        let job = self.jobs.lock().unwrap().remove(key);
        if let Some(job) = job {
            job.stop.store(true, Ordering::Relaxed);
            jobs.remove(&job_key(key, job.generation));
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

    /// Waits until no other run looks at `media_id`, then holds it until the turn is dropped;
    /// `None` once `stopped`, which it looks at while it waits too.
    fn media_turn(&self, media_id: &str, stopped: &dyn Fn() -> bool) -> Option<MediaTurn<'_>> {
        let (busy, cv) = &self.busy;
        // `stopped` is the caller's: it is never asked with the lock held.
        while !stopped() {
            let mut taken = busy.lock().unwrap_or_else(PoisonError::into_inner);
            if taken.insert(media_id.to_owned()) {
                return Some(MediaTurn {
                    busy: &self.busy,
                    media_id: media_id.to_owned(),
                });
            }
            // Woken when a turn is given back, or after a while to look at `stopped` again.
            let _ = cv
                .wait_timeout(taken, WAIT_LOOK)
                .unwrap_or_else(PoisonError::into_inner);
        }
        None
    }

    /// Where the face is along `query.clip` (clip time), sample by sample ten times a second;
    /// `None` in a sample where none was seen ([`FaceQuery`] says which face). `on_progress`
    /// gets 0 to 1; `stopped` ends it early (`Ok(None)` comes back), also while it waits for
    /// another run on the same media to end. `Ok(None)` comes back too when no picture of the
    /// media can be decoded.
    pub fn find(
        &self,
        query: &FaceQuery,
        on_progress: &mut dyn FnMut(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Found {
        let asset = &query.asset;
        let Some(_turn) = self.media_turn(&asset.id, stopped) else {
            return Ok(None);
        };
        let mut detector = FaceDetector::new(query.range, self.options)?;
        let file = DesktopResolver::proxy_or_original(&self.cache, asset)
            .ok_or_else(|| FaceTrackError::Picture("the media is missing".into()))?;
        if asset.kind == MediaKind::Photo {
            let photo = crate::timeline_compositor::decode_photo(&file, PHOTO_SIDE, u32::MAX)
                .map_err(|e| FaceTrackError::Picture(e.to_string()))?;
            let (w, h) = (photo.width() as usize, photo.height() as usize);
            let picture = Picture::new(w, h, photo.as_raw());
            let whole = detector.detect(&shrink(&picture).picture())?;
            let faces = with_tiles(&mut detector, &picture, whole, query.near)?;
            on_progress(1.0);
            let box_ = FaceTracking::follow(&[boxes(&faces)], 0, query.near)[0];
            return Ok(Some(vec![FaceSample::new(0, box_)]));
        }
        let clip = &query.clip;
        let (times, wanted) = samples(clip);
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
        Ok(Some(placed(
            clip,
            motion.as_deref(),
            &times,
            &wanted,
            picked,
        )))
    }

    /// The faces in the frames of `file` showing at each of `wanted` (media times), the surest
    /// first: from the face file where it has them and no tiles are needed, else decoded in
    /// order (far quicker than seeking each). `None` when `stopped`, or when no picture came.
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

/// The samples along `clip`: their clip times, ten a second, and the media time each one's
/// picture is looked up at, as the clip draws it (any speed, forwards or reversed).
fn samples(clip: &Clip) -> (Vec<i64>, Vec<i64>) {
    let times: Vec<i64> = (0..clip.duration_us.max(0))
        .step_by(FaceTracking::SAMPLE_US as usize)
        .collect();
    let wanted = times
        .iter()
        .map(|&t| clip.picture_time_at(t).unwrap_or(0).max(0))
        .collect();
    (times, wanted)
}

/// The samples at `times` of the faces `picked` in the pictures at `wanted`, where `clip` shows
/// them: on a steadied clip (#54, `motion`) each is moved by the correction its picture is drawn
/// with, not one between that picture's and the next one's.
fn placed(
    clip: &Clip,
    motion: Option<&CameraMotion>,
    times: &[i64],
    wanted: &[i64],
    picked: Vec<Option<FaceBox>>,
) -> Vec<FaceSample> {
    let steadied = motion.and_then(|m| Some((m, m.shown(clip)?)));
    times
        .iter()
        .zip(wanted)
        .zip(picked)
        .map(|((&time, &media_us), box_)| {
            let shown = match (box_, &steadied) {
                (Some(b), Some((motion, steadied))) => Some(Stabilizing::steady(
                    &b,
                    &steadied.at(motion.frame_at(media_us)),
                    steadied.zoom,
                    motion.aspect,
                )),
                _ => box_,
            };
            FaceSample::new(time, shown)
        })
        .collect()
}

/// Decodes `stream` from just before `needed[0]` to `needed`'s end, and for each of `needed`
/// (in order) looks at the frame showing then, the last one at or before it, with `look`, which
/// gives the faces in the whole picture and those with tiles too: the first are kept in `known`,
/// the second in `found`. Where the key frame found gives no frame showing at `needed[0]`,
/// decoding starts again further back, as the preview's does.
/// `false` when `stopped`, or when no picture came.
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
    // Where decoding began. A file that can't seek is decoded from its start, which reaches every
    // frame too.
    let mut from = needed[0];
    if from > 0
        && let Err(e) = demuxer.seek(stream, from)
    {
        log::info!("faces: decoding from the start ({e})");
        from = 0;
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
        // Left only when decoding from `from` gives no frame showing at `needed[0]`, with the
        // time to go back by: the first picture's, or `needed[0]` when none came.
        let shows = loop {
            let frame = match decoder.receive() {
                Ok(Some(frame)) => frame,
                Ok(None) if !eof => continue 'decoding,
                // No picture came at all: the file ends before the decoder has recovered, or is
                // damaged there.
                Ok(None) | Err(MediaError::Eof | MediaError::Damaged)
                    if before.is_none() && from > 0 =>
                {
                    break needed[0];
                }
                Ok(None) | Err(MediaError::Eof) => break 'decoding,
                Err(e) => return Err(e.into()),
            };
            let last = before.as_ref().map(|(t, _)| *t);
            let time = frame.pts_us().unwrap_or_else(|| last.map_or(0, |t| t + 1));
            if last.is_some_and(|t| time <= t) {
                continue;
            }
            // The key frame found can show after the time: the frame showing then comes from an
            // earlier one.
            if before.is_none() && time > needed[0] && from > 0 {
                break time;
            }
            while next < needed.len() && needed[next] <= time {
                let target = needed[next];
                match &before {
                    // The frame before shows until this one begins.
                    Some((at, earlier)) if target < time => {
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
        };
        from = further_back(from, shows);
        demuxer.seek(stream, from)?;
        decoder.flush();
        eof = false;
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
    let partial = PartialFile::beside(path)?;
    let mut file = std::fs::File::create(partial.path())?;
    file.write_all(format_faces(faces).as_bytes())?;
    file.sync_all()?;
    drop(file);
    partial.keep()
}

#[cfg(test)]
#[path = "../../clipra-media/tests/common/damage.rs"]
mod damage;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_builder::video_time_us;
    use crate::partial_file::tests::names_in;
    use crate::render::{MediaResolver, ProjectRender};
    use clipra_model::stabilizing::CameraStep;
    use clipra_model::{
        ClipType, EditCommand, FreezeFrame, Layer, MediaRef, Project, Speed, SpeedCurve,
        Stabilization, TextSpec,
    };
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::sync::mpsc;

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

    /// Numbered pictures, 60 a second, a key frame every second.
    fn numbered_pictures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/frame-numbers-long.mp4")
    }

    /// The media time of its picture `n`.
    fn picture_us(n: i64) -> i64 {
        (n * 1_000_000 + 30) / 60
    }

    /// What the stand-in detector sees in picture `n`: a face whose place says which it is.
    fn face_of(n: i64) -> Face {
        let left = 0.1 + n as f32 * 0.0008;
        face(0.9, left, 0.4, left + 0.1, 0.5)
    }

    /// [`decode_at`] on the numbered pictures with [`face_of`] as the detector: the faces it
    /// finds for `needed`.
    fn decoded(needed: &[i64]) -> BTreeMap<i64, Vec<Face>> {
        let mut demuxer = Demuxer::open(&numbered_pictures()).unwrap();
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        let mut look = |frame: &Frame| {
            let n = (frame.pts_us().unwrap() * 60 + 500_000) / 1_000_000;
            Ok((vec![face_of(n)], vec![face_of(n)]))
        };
        let (mut found, mut known) = (BTreeMap::new(), BTreeMap::new());
        let done = decode_at(
            &mut demuxer,
            stream,
            needed,
            &mut look,
            &mut |_| {},
            &|| false,
            &mut found,
            &mut known,
        );
        assert!(done.unwrap());
        found
    }

    #[test]
    fn each_time_is_looked_at_in_the_picture_showing_then() {
        let needed = [
            // On a picture, just before the next one, nearer to the next one, past the last.
            picture_us(90),
            picture_us(92) - 1,
            picture_us(100) + 12_000,
            picture_us(899) + 1_000_000,
        ];
        let shown = [90, 91, 100, 899].map(|n| vec![face_of(n)]);
        assert_eq!(
            BTreeMap::from_iter(needed.into_iter().zip(shown)),
            decoded(&needed)
        );
    }

    /// The time of the picture [`decode_at`] looks at in `file` for `at`, if any, and how often
    /// it asks whether to stop: once a packet, and once more after the picture.
    fn looked_at(file: &Path, at: i64) -> (Option<i64>, u32) {
        let mut demuxer = Demuxer::open(file).unwrap();
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        let mut looked = None;
        let mut look = |frame: &Frame| {
            looked = frame.pts_us();
            Ok((Vec::new(), Vec::new()))
        };
        let asked = Cell::new(0);
        // It stops in the end, so that a run going back for ever fails instead of hanging.
        let stopped = || {
            asked.set(asked.get() + 1);
            asked.get() > 10_000
        };
        decode_at(
            &mut demuxer,
            stream,
            &[at],
            &mut look,
            &mut |_| {},
            &stopped,
            &mut BTreeMap::new(),
            &mut BTreeMap::new(),
        )
        .unwrap();
        (looked, asked.get())
    }

    /// #469: the seek can land on a key frame that shows after the time, or on one from which no
    /// picture comes at all.
    #[test]
    fn the_picture_showing_then_is_looked_at_also_before_the_key_frame_found() {
        let shows = [
            // The file's clock is too coarse for the microsecond and rounds up to a key frame.
            ("frame-numbers-long.mp4", 1_999_999, Some(1_983_333)),
            ("frame-numbers.avi", 1_999_999, Some(1_983_333)),
            // B-frames: a key frame is decoded before it shows.
            ("frame-numbers.avi", 1_008_333, Some(1_000_000)),
            // Intra refresh: one step back is not enough.
            (
                "frame-numbers-refresh-30fps.mp4",
                3_340_000,
                Some(3_333_333),
            ),
            // The file ends before the decoder has recovered.
            ("frame-numbers-refresh-end.mp4", 2_655_000, Some(2_650_000)),
            // Before the first picture: that one.
            ("frame-numbers.avi", 1_000, Some(33_333)),
            // No picture comes, from the file's start either.
            ("frame-numbers-refresh-none.mp4", 20_000, None),
        ];
        let media = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
        let looked = shows.map(|(name, at, _)| (name, at, looked_at(&media.join(name), at).0));
        assert_eq!(shows, looked);
    }

    /// #469: where nothing can be decoded, the file being damaged, the last picture before shows,
    /// as in the preview.
    #[test]
    fn a_time_in_a_damaged_stretch_is_looked_at_in_the_last_good_picture() {
        let path = std::env::temp_dir().join(format!(
            "clipra-faces-damaged-{}.mp4",
            crate::library::new_id()
        ));
        std::fs::write(
            &path,
            super::damage::damaged(&numbered_pictures(), 840..900),
        )
        .unwrap();
        let (looked, _) = looked_at(&path, 14_500_000);
        std::fs::remove_file(&path).ok();
        assert_eq!(Some(13_983_333), looked);
    }

    /// #469: going back decodes little more than it has to.
    #[test]
    fn going_back_decodes_little_more() {
        // Picture 890 is 50 after its key frame: decoded once, from there.
        let (_, packets) = looked_at(&numbered_pictures(), picture_us(890));
        assert!(packets <= 120, "{packets} packets");
        // Just before the key frame 840: from the one before, not from the file's start.
        let (_, packets) = looked_at(&numbered_pictures(), picture_us(840) - 1);
        assert!(packets <= 200, "{packets} packets");
    }

    const SEC: i64 = 1_000_000;

    /// How long T2's clips play: a sample then falls just before their end.
    const CLIP_US: i64 = 90 * 33_334;

    /// The numbered pictures, filmed by a camera that shakes differently into each of them.
    struct Filmed(Arc<CameraMotion>);

    impl Filmed {
        fn shaking() -> Self {
            let steps = (0..900i64)
                .map(|n| {
                    let dx = 0.02 * (0.9 * n as f32).sin();
                    let dy = 0.01 * (1.3 * n as f32).cos();
                    CameraStep::new(picture_us(n), dx, dy, 0.0, 1.0)
                })
                .collect();
            Self(Arc::new(CameraMotion {
                aspect: 160.0 / 96.0,
                steps,
            }))
        }
    }

    impl MediaResolver for Filmed {
        fn source(&self, _asset: &MediaAsset) -> Option<PathBuf> {
            Some(numbered_pictures())
        }

        fn image(&self, _asset: &MediaAsset) -> Option<crate::render::Picture> {
            None
        }

        fn text(
            &self,
            _spec: &Arc<TextSpec>,
            _card: bool,
            _width: i32,
            _height: i32,
        ) -> Option<crate::render::Picture> {
            None
        }

        fn camera_motion(&self, _asset: &MediaAsset) -> Option<Arc<CameraMotion>> {
            Some(self.0.clone())
        }
    }

    /// The least media that plays for [`CLIP_US`] at `speed`.
    fn span_of(speed: &Speed) -> i64 {
        let (mut short, mut long) = (0, 12 * SEC);
        while long - short > 1 {
            let middle = (short + long) / 2;
            if SpeedCurve::timeline_duration(speed, middle) < CLIP_US {
                short = middle;
            } else {
                long = middle;
            }
        }
        long
    }

    /// A stabilized clip of the numbered pictures from `in_us` at `speed`, frozen half a second
    /// in: its left part, the still and its right part.
    fn frozen_clip(in_us: i64, speed: &Speed) -> Project {
        let mut media = MediaAsset::new("m", "content://media/1", MediaKind::Video);
        media.duration_us = 15 * SEC;
        let mut clip = Clip::new("left", ClipType::Video, 0, CLIP_US);
        clip.source = Some(MediaRef::new("m", in_us, in_us + span_of(speed)));
        clip.speed = speed.clone();
        clip.stabilize = Some(Stabilization::default());
        let mut layer = Layer::new("L1");
        layer.clips.push(Arc::new(clip));
        let project = Project {
            media: vec![media],
            layers: vec![layer],
            ..Project::new("p", "Numbered")
        };
        let ids = Mutex::new(vec!["still", "right"]);
        FreezeFrame {
            duration_us: SEC / 2,
            ..FreezeFrame::new("left", SEC / 2)
        }
        .ids(move || ids.lock().unwrap().pop().unwrap().to_string())
        .apply(&project)
        .unwrap()
    }

    /// At every sample the mask is where the timeline draws the face: over the picture it draws
    /// then, moved by that picture's correction.
    #[test]
    fn the_mask_is_where_the_timeline_draws_the_face() {
        let constant = |rate: f64, reverse: bool| Speed {
            rate,
            reverse,
            ..Speed::default()
        };
        let ramp = |reverse: bool| Speed {
            reverse,
            ramp: Some(SpeedCurve::CUSTOM.to_string()),
            custom: Some(vec![0.5, 2.0, 4.0]),
            ramp_steps: SpeedCurve::steps_for(4 * SEC),
            ..Speed::default()
        };
        let speeds = [
            ("1x", constant(1.0, false)),
            ("2x", constant(2.0, false)),
            ("0.5x", constant(0.5, false)),
            ("reversed", constant(1.0, true)),
            ("reversed 2x", constant(2.0, true)),
            ("ramp", ramp(false)),
            ("reversed ramp", ramp(true)),
        ];
        let filmed = Filmed::shaking();
        let motion = filmed.0.as_ref();
        let (mut checked, mut beside) = (0, Vec::new());
        for (speed_name, speed) in &speeds {
            // Picture 120 begins at 2 s.
            for past_us in [0, 5_000, 12_000] {
                let project = frozen_clip(2 * SEC + past_us, speed);
                let timeline = ProjectRender::timeline(&project, &filmed);
                for clip in &project.layers[0].clips {
                    let render = timeline.layers[0]
                        .clips
                        .iter()
                        .find(|c| c.clip_id == clip.id)
                        .unwrap();
                    let stabilized = render.stabilized.as_ref().expect("steadied");
                    let (times, wanted) = samples(clip);
                    let mut needed = wanted.clone();
                    needed.sort_unstable();
                    needed.dedup();
                    let found = decoded(&needed);
                    let picked = wanted
                        .iter()
                        .map(|t| boxes(&found[t]).first().copied())
                        .collect();
                    let mask = placed(clip, Some(motion), &times, &wanted, picked);
                    let off = mask
                        .iter()
                        .filter(|sample| {
                            let at = clip.start_us + sample.time_us;
                            let media_us = video_time_us(render, at).unwrap();
                            let n = motion.steps.partition_point(|s| s.time_us <= media_us) - 1;
                            let drawn = Stabilizing::steady(
                                &boxes(&[face_of(n as i64)])[0],
                                &stabilized.at(motion.steps[n].time_us),
                                stabilized.zoom,
                                motion.aspect,
                            );
                            let face = sample.r#box.unwrap();
                            (face.x - drawn.x).abs().max((face.y - drawn.y).abs()) > 1e-5
                        })
                        .count();
                    checked += 1;
                    if off > 0 {
                        beside.push(format!(
                            "{speed_name}, {past_us} us past a picture, {}: {off} of {}",
                            clip.id,
                            mask.len()
                        ));
                    }
                }
            }
        }
        assert_eq!(63, checked);
        assert!(beside.is_empty(), "{} clips: {beside:#?}", beside.len());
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
        assert!(text.starts_with("clipra-faces 2\n0 0.93 0.41"), "{text}");
        assert_eq!(Some(faces.clone()), parse_faces(&text));
        // Another version, or a damaged line, is no file at all.
        assert_eq!(None, parse_faces("clipra-faces 1\n0\n"));
        assert_eq!(None, parse_faces("clipra-faces 2\n0 0.5 0.1\n"));
        assert_eq!(None, parse_faces("clipra-faces 2\nzero\n"));

        let path = std::env::temp_dir()
            .join(format!("clipra-faces-{}", crate::library::new_id()))
            .join("a.faces");
        write_faces(&path, &faces).unwrap();
        assert_eq!(faces, read_faces(&path));
        assert_eq!(names_in(path.parent().unwrap()), ["a.faces"]);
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

    /// Long enough for a free worker to take a job on a loaded machine.
    const WAIT: Duration = Duration::from_secs(10);

    /// A face tracker whose finding is stubbed ([`FaceTracks::track`]): no model, no media.
    fn stub_tracks() -> Arc<FaceTracks> {
        let cache = MediaCache::new(std::env::temp_dir().join("clipra-faces-stub"));
        Arc::new(FaceTracks::new(
            cache,
            ModelOptions::new(clipra_ml::vision::DEFAULT_DEVICE),
        ))
    }

    /// Lets the stubbed trackings end.
    #[derive(Clone, Default)]
    struct Gate(Arc<(Mutex<bool>, Condvar)>);

    impl Gate {
        fn open(&self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }
    }

    /// A stubbed finding that reports half way, then says it has started, and holds its worker
    /// until `gate` opens (a face found in its one sample) or it is stopped. The progress comes
    /// first, so a test that has the start message reads 0.5 however late this thread runs on
    /// (#176). Not for ever: a test that fails with the gate closed ends, its pool too.
    fn held(
        name: &'static str,
        started: &mpsc::Sender<&'static str>,
        gate: &Gate,
    ) -> impl FnOnce(&mut dyn FnMut(f32), &dyn Fn() -> bool) -> Found + Send + 'static {
        let (started, gate) = (started.clone(), gate.clone());
        move |progress, stopped| {
            progress(0.5);
            started.send(name).ok();
            let until = std::time::Instant::now() + WAIT * 2;
            let (open, cv) = &*gate.0;
            let mut open = open.lock().unwrap();
            while !*open && std::time::Instant::now() < until {
                if stopped() {
                    return Ok(None);
                }
                open = cv.wait_timeout(open, WAIT_LOOK).unwrap().0;
            }
            Ok(Some(vec![FaceSample::new(
                0,
                Some(FaceBox::new(0.5, 0.5, 0.2, 0.2)),
            )]))
        }
    }

    /// #474: a job that no picture came to has failed, as it was not stopped.
    #[test]
    fn a_job_no_picture_comes_to_fails() {
        let jobs = Jobs::new(2);
        let tracks = stub_tracks();
        tracks.track(&jobs, "a", "m", |on_progress, stopped| {
            let file = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/media/frame-numbers-refresh-none.mp4");
            let mut demuxer = Demuxer::open(&file)?;
            let stream = demuxer.best_stream(StreamKind::Video).unwrap();
            let done = decode_at(
                &mut demuxer,
                stream,
                &[0],
                &mut |_| Ok((Vec::new(), Vec::new())),
                on_progress,
                stopped,
                &mut BTreeMap::new(),
                &mut BTreeMap::new(),
            )?;
            // As `find` answers then.
            Ok(done.then(Vec::new))
        });
        jobs.wait_idle();
        let outcome = tracks.take("a");
        assert!(
            matches!(outcome, Some(FaceOutcome::Failed(_))),
            "{outcome:?}"
        );
    }

    /// #89, mobile has no such case: with two workers, clip A of media M tracking and clip B of M
    /// asked for, B waits for its turn at 0% holding no worker, so a thumbnail runs before A
    /// ends; turned off, B leaves the pool at once and never runs.
    #[test]
    fn a_tracking_waiting_for_its_media_holds_no_worker() {
        let jobs = Jobs::new(2);
        let tracks = stub_tracks();
        let (started, starts) = mpsc::channel();
        let gate = Gate::default();
        tracks.track(&jobs, "a", "m", held("a", &started, &gate));
        assert_eq!(Ok("a"), starts.recv_timeout(WAIT));
        tracks.track(&jobs, "b", "m", held("b", &started, &gate));
        assert_eq!(Some(0.0), tracks.progress("b"));
        tracks.cancel(&jobs, "b");
        assert_eq!(None, tracks.progress("b"));
        assert_eq!(1, jobs.pending(), "only A is left");

        let (shown, thumbnail) = mpsc::channel();
        jobs.add("thumbnail", Priority::Visible, move || {
            shown.send(()).unwrap()
        });
        assert_eq!(Ok(()), thumbnail.recv_timeout(WAIT), "before A ends");
        assert_eq!(Some(0.5), tracks.progress("a"), "A is still tracking");

        gate.open();
        jobs.wait_idle();
        assert!(starts.try_recv().is_err(), "B never ran");
        assert!(matches!(tracks.take("a"), Some(FaceOutcome::Found(_))));
        assert_eq!(None, tracks.take("b"));
    }

    /// #89: a clip of a busy media turned off and on again, or on twice, leaves one request; it
    /// runs once A ends, and a worker stays free meanwhile.
    #[test]
    fn a_waiting_clip_turned_on_again_has_one_request() {
        let jobs = Jobs::new(2);
        let tracks = stub_tracks();
        let (started, starts) = mpsc::channel();
        let gate = Gate::default();
        tracks.track(&jobs, "a", "m", held("a", &started, &gate));
        assert_eq!(Ok("a"), starts.recv_timeout(WAIT));
        tracks.track(&jobs, "b", "m", held("b", &started, &gate));
        tracks.cancel(&jobs, "b");
        tracks.track(&jobs, "b", "m", held("b", &started, &gate));
        tracks.track(&jobs, "b", "m", held("b", &started, &gate));
        assert_eq!(2, jobs.pending(), "A and one B");
        assert!(
            starts.recv_timeout(Duration::from_millis(200)).is_err(),
            "B waits for A"
        );
        let (shown, waveform) = mpsc::channel();
        jobs.add("waveform", Priority::Visible, move || {
            shown.send(()).unwrap()
        });
        assert_eq!(Ok(()), waveform.recv_timeout(WAIT));

        gate.open();
        assert_eq!(Ok("b"), starts.recv_timeout(WAIT));
        jobs.wait_idle();
        assert!(starts.try_recv().is_err(), "B ran once");
        assert!(matches!(tracks.take("a"), Some(FaceOutcome::Found(_))));
        assert!(matches!(tracks.take("b"), Some(FaceOutcome::Found(_))));
    }

    /// #89: face jobs leave a worker of the pool to the others: with two workers, clips of two
    /// media take turns too, and a waveform runs meanwhile.
    #[test]
    fn face_jobs_leave_a_worker_free() {
        let jobs = Jobs::new(2);
        let tracks = stub_tracks();
        let (started, starts) = mpsc::channel();
        let gate = Gate::default();
        tracks.track(&jobs, "a", "m", held("a", &started, &gate));
        tracks.track(&jobs, "c", "n", held("c", &started, &gate));
        assert_eq!(Ok("a"), starts.recv_timeout(WAIT));
        let (shown, waveform) = mpsc::channel();
        jobs.add("waveform", Priority::Visible, move || {
            shown.send(()).unwrap()
        });
        assert_eq!(Ok(()), waveform.recv_timeout(WAIT));
        assert!(starts.try_recv().is_err(), "C waits");
        assert_eq!(Some(0.0), tracks.progress("c"));
        gate.open();
        assert_eq!(Ok("c"), starts.recv_timeout(WAIT));
        jobs.wait_idle();

        // With three workers, both track at once and one worker is left.
        let jobs = Jobs::new(3);
        let gate = Gate::default();
        tracks.track(&jobs, "a", "m", held("a", &started, &gate));
        tracks.track(&jobs, "c", "n", held("c", &started, &gate));
        let mut both = [starts.recv_timeout(WAIT), starts.recv_timeout(WAIT)].map(Result::ok);
        both.sort();
        assert_eq!([Some("a"), Some("c")], both);
        gate.open();
        jobs.wait_idle();
    }

    /// A run on the caller's thread waiting for a media another run looks at ends as soon as it
    /// is stopped (#89), and takes the media once it is free.
    #[test]
    fn a_run_waiting_for_its_media_stops_at_once() {
        let tracks = stub_tracks();
        let turn = tracks.media_turn("m", &|| false).expect("m is free");
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            let waiting = s.spawn(|| {
                tracks
                    .media_turn("m", &|| stop.load(Ordering::Relaxed))
                    .is_some()
            });
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
            assert!(!waiting.join().unwrap(), "stopped while it waited");
        });
        assert!(tracks.media_turn("n", &|| false).is_some(), "another media");
        drop(turn);
        assert!(
            tracks.media_turn("m", &|| false).is_some(),
            "m is free again"
        );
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
