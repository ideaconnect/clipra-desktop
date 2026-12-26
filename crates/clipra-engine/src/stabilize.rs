//! Video stabilization's analysis on the machine (#54), ported from the mobile `Stabilizer.kt`:
//! the media (its proxy when there is one) is read in order, each frame made grey at 320 px wide
//! and upright, and the camera's motion from each frame to the next estimated: on the GPU when
//! there is one (`crate::motion_gpu`; frames decoded and made grey there too where the GPU can
//! decode them), otherwise on the CPU (`crate::motion`, up to six threads). The steps are kept
//! in the [`MediaCache`] in the mobile `.motion` format, in fractions of the picture, keyed by
//! media time, so they fit the proxy and the original, and trims, speed and reverse. Nothing
//! leaves the machine.
//!
//! The `.motion` file is text: `aspect <width / height>`, then one line per frame,
//! `<time µs> <dx> <dy> <angle> <scale>` (dx and dy in fractions of the width), with numbers as
//! Kotlin writes them.
//!
//! Deliberate differences from mobile:
//! - frames come from FFmpeg in presentation order with their own times (mobile asks
//!   `MediaMetadataRetriever` for frame indices and looks their times up in the container,
//!   `FrameTimes`);
//! - the grey picture is the mean of each analysed pixel's footprint (GPU) or swscale's bicubic
//!   (CPU), where mobile scales the bitmap bilinearly;
//! - every step's RANSAC starts from the same seed, so the result does not depend on how frames
//!   are shared between threads (mobile keeps one estimator per thread);
//! - a failed GPU analysis is run again on the CPU.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use clipra_gpu::SharedDevice;
use clipra_media::{Demuxer, Frame, HwDevice, MediaError, StreamKind, VideoDecoder, to_rgba};
use clipra_model::kotlin::is_blank;
use clipra_model::stabilizing::CameraStep;
use clipra_model::{ClipType, MediaAsset, MediaKind, Project};

use crate::cache::MediaCache;
use crate::failed_media::FailedMedia;
use crate::import::uri_path;
use crate::jobs::{Jobs, Priority};
use crate::motion::{Gray, Motion, MotionEstimator, Prepared};
use crate::motion_gpu::GpuMotionEstimator;
use crate::render::media::CameraMotion;
use crate::video_import::FrameImporter;

/// The width frames are analysed at.
pub const ANALYSIS_WIDTH: usize = 320;

/// Frames decoded at a time (and run together on the GPU).
pub const BATCH: usize = 12;

/// Threads that prepare frames and estimate steps on the CPU.
pub const MAX_THREADS: usize = 6;

/// Where the analysis runs.
#[derive(Clone, Copy)]
pub enum Device<'a> {
    /// Motion estimated on the GPU; frames decoded there too with `hw`, when it can decode the
    /// stream.
    Gpu {
        gpu: &'a Arc<SharedDevice>,
        hw: Option<&'a HwDevice>,
    },
    /// Software decoding, swscale and the CPU estimator.
    Cpu,
}

/// A finished analysis.
#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    pub motion: CameraMotion,
    /// Whether the motion was estimated on the GPU.
    pub on_gpu: bool,
    /// Frames decoded on the GPU.
    pub gpu_decoded: usize,
}

/// The analysed picture's size for an upright `width` x `height` picture: 320 wide (mobile
/// `Stabilizer.gray`).
pub fn analysis_size(width: usize, height: usize) -> (usize, usize) {
    let h = (height * ANALYSIS_WIDTH)
        .checked_div(width)
        .map_or(2, |h| h.max(2));
    (ANALYSIS_WIDTH, h)
}

/// `rotation` (clockwise degrees to show the picture upright) as 0, 90, 180 or 270.
fn quarter_turns(rotation: i32) -> i32 {
    match rotation.rem_euclid(360) {
        r @ (90 | 180 | 270) => r,
        _ => 0,
    }
}

/// The picture of `frame` (in memory) as grey at `width` x `height` upright: scaled by swscale
/// in its stored orientation, then turned by `rotation`.
fn gray_of(frame: &Frame, width: usize, height: usize, rotation: i32) -> Result<Gray, MediaError> {
    let sideways = rotation == 90 || rotation == 270;
    let (sw, sh) = if sideways {
        (height, width)
    } else {
        (width, height)
    };
    let rgba = to_rgba(frame, sw as u32, sh as u32)?;
    Ok(turn(Gray::from_rgba(&rgba.pixels, sw, sh), rotation))
}

/// `picture` turned clockwise by `rotation` (0, 90, 180 or 270).
fn turn(picture: Gray, rotation: i32) -> Gray {
    let (w, h) = (picture.width, picture.height);
    let v = &picture.values;
    match rotation {
        90 => Gray::new(
            h,
            w,
            (0..w * h)
                .map(|i| {
                    let (u, r) = (i % h, i / h);
                    v[(h - 1 - u) * w + r]
                })
                .collect(),
        ),
        180 => Gray::new(w, h, v.iter().rev().copied().collect()),
        270 => Gray::new(
            h,
            w,
            (0..w * h)
                .map(|i| {
                    let (u, r) = (i % h, i / h);
                    v[u * w + (w - 1 - r)]
                })
                .collect(),
        ),
        _ => picture,
    }
}

/// The frames of a video stream in presentation order.
struct Frames {
    demuxer: Demuxer,
    decoder: VideoDecoder,
    stream: usize,
    eof: bool,
}

impl Frames {
    fn next(&mut self) -> Result<Option<Frame>, MediaError> {
        loop {
            match self.decoder.receive() {
                Ok(Some(frame)) => return Ok(Some(frame)),
                Ok(None) if self.eof => return Ok(None),
                Ok(None) => {}
                Err(MediaError::Eof) => return Ok(None),
                Err(e) => return Err(e),
            }
            match self.demuxer.read()? {
                Some(p) if p.stream_index() == self.stream => self.decoder.send(Some(&p))?,
                Some(_) => {}
                None => {
                    self.decoder.send(None)?;
                    self.eof = true;
                }
            }
        }
    }
}

/// Runs `work` on each of `items` on up to `threads` threads; the results in order.
fn parallel<T: Send, R: Send>(
    items: Vec<T>,
    threads: usize,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let n = items.len();
    let threads = threads.clamp(1, n.max(1));
    let mut groups: Vec<Vec<(usize, T)>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, item) in items.into_iter().enumerate() {
        groups[i % threads].push((i, item));
    }
    let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();
    let work = &work;
    std::thread::scope(|scope| {
        let handles: Vec<_> = groups
            .into_iter()
            .map(|group| {
                scope.spawn(move || {
                    group
                        .into_iter()
                        .map(|(i, item)| (i, work(item)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for handle in handles {
            for (i, r) in handle.join().expect("an analysis thread") {
                out[i] = Some(r);
            }
        }
    });
    out.into_iter().map(|r| r.expect("a result")).collect()
}

/// The step into the frame at `time_us`: `motion` in fractions of the picture's `width`, or
/// none.
fn step(time_us: i64, motion: Option<Motion>, width: usize) -> CameraStep {
    match motion {
        Some(m) => CameraStep::new(
            time_us,
            m.dx / width as f32,
            m.dy / width as f32,
            m.angle,
            m.scale,
        ),
        None => CameraStep::new(time_us, 0.0, 0.0, 0.0, 1.0),
    }
}

fn unsupported(e: impl std::fmt::Display) -> MediaError {
    MediaError::Unsupported(e.to_string())
}

/// What the analysis loops share.
struct Run<'a> {
    width: usize,
    height: usize,
    rotation: i32,
    frame_us: i64,
    duration_us: i64,
    next_us: i64,
    progress: &'a mut dyn FnMut(f32),
    stopped: &'a dyn Fn() -> bool,
}

impl Run<'_> {
    /// The time of `frame`: its own, or one frame after the one before.
    fn time(&mut self, frame: &Frame) -> i64 {
        let t = frame.pts_us().unwrap_or(self.next_us);
        self.next_us = t + self.frame_us;
        t
    }

    fn report(&mut self, last_us: i64) {
        if self.duration_us > 0 {
            (self.progress)((last_us as f32 / self.duration_us as f32).clamp(0.0, 1.0));
        }
    }
}

/// Analyses the video at `path` on `device`: the camera's step into each frame. `progress`
/// hears how far along it is (0 to 1) after each batch; `stopped` is asked before each batch,
/// and `Ok(None)` comes back when it said so. An error when the video can't be read or has
/// fewer than two frames.
pub fn analyse(
    path: &Path,
    device: Device<'_>,
    progress: &mut dyn FnMut(f32),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Analysis>, MediaError> {
    let demuxer = Demuxer::open(path)?;
    let stream = demuxer
        .best_stream(StreamKind::Video)
        .ok_or_else(|| unsupported("no picture"))?;
    let info = demuxer.stream_info(stream);
    let rotation = quarter_turns(info.rotation);
    let (stored_w, stored_h) = (info.width.max(0) as usize, info.height.max(0) as usize);
    let (upright_w, upright_h) = if rotation == 90 || rotation == 270 {
        (stored_h, stored_w)
    } else {
        (stored_w, stored_h)
    };
    let (width, height) = analysis_size(upright_w, upright_h);
    let frame_us = if info.frame_rate.0 > 0 && info.frame_rate.1 > 0 {
        1_000_000 * i64::from(info.frame_rate.1) / i64::from(info.frame_rate.0)
    } else {
        33_333
    };
    let duration_us = if info.duration_us > 0 {
        info.duration_us
    } else {
        demuxer.duration_us()
    };
    let hw = match device {
        Device::Gpu { hw, .. } => hw,
        Device::Cpu => None,
    };
    let decoder = VideoDecoder::new(&demuxer, stream, hw)?;
    let mut frames = Frames {
        demuxer,
        decoder,
        stream,
        eof: false,
    };
    let mut run = Run {
        width,
        height,
        rotation,
        frame_us,
        duration_us,
        next_us: 0,
        progress,
        stopped,
    };
    let result = match device {
        Device::Gpu { gpu, .. } => on_gpu(&mut frames, gpu, &mut run)?,
        Device::Cpu => on_cpu(&mut frames, &mut run)?.map(|steps| (steps, false, 0)),
    };
    let Some((steps, on_gpu, gpu_decoded)) = result else {
        return Ok(None);
    };
    if steps.len() < 2 {
        return Err(unsupported("too few frames to stabilize"));
    }
    Ok(Some(Analysis {
        motion: CameraMotion {
            aspect: width as f32 / height as f32,
            steps,
        },
        on_gpu,
        gpu_decoded,
    }))
}

/// The CPU analysis: each batch prepared and its steps estimated on every core (up to
/// [`MAX_THREADS`]), as mobile does it.
fn on_cpu(frames: &mut Frames, run: &mut Run<'_>) -> Result<Option<Vec<CameraStep>>, MediaError> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, MAX_THREADS);
    let (width, height, rotation) = (run.width, run.height, run.rotation);
    let mut steps = Vec::new();
    let mut previous: Option<Prepared> = None;
    loop {
        if (run.stopped)() {
            return Ok(None);
        }
        let mut batch = Vec::with_capacity(BATCH);
        while batch.len() < BATCH {
            let Some(frame) = frames.next()? else { break };
            let time = run.time(&frame);
            batch.push((frame, time));
        }
        let Some(&(_, last_us)) = batch.last() else {
            break;
        };
        let times: Vec<i64> = batch.iter().map(|(_, t)| *t).collect();
        let prepared = parallel(batch, threads, |(frame, _)| {
            gray_of(&frame, width, height, rotation).map(|g| MotionEstimator::new().prepare(g))
        })
        .into_iter()
        .collect::<Result<Vec<Prepared>, MediaError>>()?;
        let before = previous.take();
        let motions = parallel((0..prepared.len()).collect(), threads, |i| {
            let from = if i == 0 {
                before.as_ref()
            } else {
                Some(&prepared[i - 1])
            };
            from.and_then(|from| MotionEstimator::new().estimate(from, &prepared[i]))
        });
        steps.extend(
            motions
                .into_iter()
                .zip(&times)
                .map(|(m, &t)| step(t, m, width)),
        );
        previous = prepared.into_iter().last();
        run.report(last_us);
    }
    Ok(Some(steps))
}

/// Frames the GPU decoder is kept ahead of the analysis by, so decoding runs while the frame
/// before is made grey (the decoder has room for 8 more than it holds itself).
const DECODE_AHEAD: usize = 3;

/// The GPU analysis: frames made grey and tracked on the GPU a batch at a time, the steps
/// fitted on the CPU. Frames decoded on the GPU are made grey there; frames decoded in software
/// are made grey by swscale on up to [`MAX_THREADS`] threads and uploaded at the analysis size.
/// The steps, and how many frames were decoded on the GPU.
#[allow(clippy::type_complexity)]
fn on_gpu(
    frames: &mut Frames,
    gpu: &Arc<SharedDevice>,
    run: &mut Run<'_>,
) -> Result<Option<(Vec<CameraStep>, bool, usize)>, MediaError> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, MAX_THREADS);
    let importer = FrameImporter::new(gpu.clone()).map_err(unsupported)?;
    let (width, height, rotation) = (run.width, run.height, run.rotation);
    let mut estimator =
        GpuMotionEstimator::new(gpu.clone(), width, height, BATCH).map_err(unsupported)?;
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let mut steps = Vec::new();
    let mut gpu_decoded = 0;
    let mut ahead: VecDeque<(Frame, i64)> = VecDeque::new();
    let mut decoded_all = false;
    // Software frames waiting to be made grey, in order, ahead of any frame pushed after them.
    let flush = |waiting: &mut Vec<Frame>, estimator: &mut GpuMotionEstimator| {
        let greys = parallel(std::mem::take(waiting), threads, |frame| {
            gray_of(&frame, width, height, rotation)
        });
        for grey in greys {
            estimator.push_gray(&grey?).map_err(unsupported)?;
        }
        Ok::<(), MediaError>(())
    };
    loop {
        if (run.stopped)() {
            return Ok(None);
        }
        let mut times = Vec::with_capacity(estimator.batch());
        let mut waiting = Vec::new();
        while times.len() < estimator.batch() {
            while ahead.len() < DECODE_AHEAD && !decoded_all {
                match frames.next()? {
                    Some(frame) => {
                        let time = run.time(&frame);
                        ahead.push_back((frame, time));
                    }
                    None => decoded_all = true,
                }
            }
            let Some((frame, time)) = ahead.pop_front() else {
                break;
            };
            times.push(time);
            if frame.is_hardware() {
                flush(&mut waiting, &mut estimator)?;
                gpu_decoded += 1;
                let picture = importer.import(frame).map_err(unsupported)?;
                estimator
                    .push_frame(picture, Some(&importer), rotation)
                    .map_err(unsupported)?;
            } else {
                waiting.push(frame);
            }
        }
        flush(&mut waiting, &mut estimator)?;
        let Some(&last) = times.last() else {
            break;
        };
        let pairs = estimator.run().map_err(unsupported)?;
        let motions = parallel(pairs, threads, |pairs| {
            pairs.and_then(|p| MotionEstimator::new().fit(&p, cx, cy))
        });
        steps.extend(
            motions
                .into_iter()
                .zip(&times)
                .map(|(m, &t)| step(t, m, width)),
        );
        run.report(last);
        if decoded_all && ahead.is_empty() {
            break;
        }
    }
    Ok(Some((steps, true, gpu_decoded)))
}

/// Kotlin's `Float.toString()` (Java's): plain from 10^-3 up to 10^7, computerized scientific
/// notation outside, always with a decimal point, the fewest digits that read back the same.
pub fn kotlin_float(value: f32) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let magnitude = value.abs();
    if magnitude == 0.0 || (1e-3..1e7).contains(&magnitude) {
        let text = format!("{value}");
        return if text.contains('.') {
            text
        } else {
            format!("{text}.0")
        };
    }
    let text = format!("{value:e}");
    let (mantissa, exponent) = text.split_once('e').expect("an exponent");
    if mantissa.contains('.') {
        format!("{mantissa}E{exponent}")
    } else {
        format!("{mantissa}.0E{exponent}")
    }
}

/// Java's `Float.parseFloat` for what Kotlin writes and reads: surrounding spaces and a type
/// suffix allowed.
fn parse_kotlin_float(text: &str) -> Option<f32> {
    let text = text.trim_matches(|c: char| c <= ' ');
    let text = text
        .strip_suffix(['f', 'F', 'd', 'D'])
        .filter(|t| !t.is_empty() && !t.ends_with(['e', 'E']))
        .unwrap_or(text);
    text.parse().ok()
}

/// Writes `motion` to `file` in the mobile format, through a temporary file.
pub fn write(file: &Path, motion: &CameraMotion) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = format!("aspect {}\n", kotlin_float(motion.aspect));
    for s in &motion.steps {
        text.push_str(&format!(
            "{} {} {} {} {}\n",
            s.time_us,
            kotlin_float(s.dx),
            kotlin_float(s.dy),
            kotlin_float(s.angle),
            kotlin_float(s.scale)
        ));
    }
    let mut part = file.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    std::fs::write(&part, text)?;
    if std::fs::rename(&part, file).is_err() {
        std::fs::remove_file(file).ok();
        std::fs::rename(&part, file)?;
    }
    Ok(())
}

/// The camera motion in `file` (mobile `readFile`); `None` when there is none or it can't be
/// read.
pub fn read(file: &Path) -> Option<CameraMotion> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut lines = text.lines();
    let first = lines.next()?;
    let aspect = parse_kotlin_float(first.strip_prefix("aspect ").unwrap_or(first))?;
    let steps = lines
        .filter(|line| !is_blank(line))
        .map(|line| {
            let v: Vec<&str> = line.split(' ').collect();
            if v.len() < 5 {
                return None;
            }
            Some(CameraStep::new(
                v[0].parse().ok()?,
                parse_kotlin_float(v[1])?,
                parse_kotlin_float(v[2])?,
                parse_kotlin_float(v[3])?,
                parse_kotlin_float(v[4])?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(CameraMotion { aspect, steps })
}

/// The camera motion in `file`, read once and shared; `None` while there is none (mobile
/// `Stabilizer.cached`).
pub fn cached(file: &Path) -> Option<Arc<CameraMotion>> {
    static READ: LazyLock<Mutex<HashMap<PathBuf, Arc<CameraMotion>>>> =
        LazyLock::new(Default::default);
    if !file.exists() {
        READ.lock().unwrap().remove(file);
        return None;
    }
    if let Some(motion) = READ.lock().unwrap().get(file) {
        return Some(motion.clone());
    }
    let motion = Arc::new(read(file)?);
    READ.lock()
        .unwrap()
        .insert(file.to_path_buf(), motion.clone());
    Some(motion)
}

#[derive(Default)]
struct State {
    working: HashMap<String, f32>,
    failed: FailedMedia<()>,
    locks: HashMap<String, Arc<Mutex<()>>>,
    stops: HashMap<String, Arc<AtomicBool>>,
}

/// Video stabilization's analysis of the project's media (mobile `Stabilizer`): once per media,
/// in the background, kept in the cache.
pub struct Stabilizer {
    cache: MediaCache,
    gpu: Option<Arc<SharedDevice>>,
    hw: Option<Arc<HwDevice>>,
    state: Mutex<State>,
}

impl Stabilizer {
    /// Analyses on `gpu` when given (decoding there with `hw`), on the CPU otherwise.
    pub fn new(
        cache: MediaCache,
        gpu: Option<Arc<SharedDevice>>,
        hw: Option<Arc<HwDevice>>,
    ) -> Self {
        Self {
            cache,
            gpu,
            hw,
            state: Mutex::default(),
        }
    }

    /// The media being analysed, with how far along (0 to 1).
    pub fn progress(&self) -> HashMap<String, f32> {
        self.state.lock().unwrap().working.clone()
    }

    /// The media whose analysis failed since the app started. [`Self::request_all`] asks for
    /// one again once there is another file to read.
    pub fn failed(&self) -> HashSet<String> {
        self.state.lock().unwrap().failed.ids()
    }

    /// The camera motion of `media_id`, once it is known.
    pub fn motion(&self, media_id: &str) -> Option<Arc<CameraMotion>> {
        cached(&self.cache.stabilize(media_id))
    }

    /// Analyses `asset` in the background on `jobs` unless that is done (once per media);
    /// whether a job was added.
    pub fn request(self: &Arc<Self>, jobs: &Jobs, asset: &MediaAsset) -> bool {
        if asset.kind != MediaKind::Video || self.cache.stabilize(&asset.id).exists() {
            return false;
        }
        let id = asset.id.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let earlier = {
            let mut state = self.state.lock().unwrap();
            state.failed.forget(&id);
            state.stops.insert(id.clone(), stop.clone())
        };
        let this = self.clone();
        let job_asset = asset.clone();
        let added = jobs.add(format!("stabilize-{id}"), Priority::Background, move || {
            this.prepare(&job_asset, &|| stop.load(Ordering::Relaxed));
        });
        if !added {
            // Already queued or running: it keeps its own stop.
            let mut state = self.state.lock().unwrap();
            match earlier {
                Some(stop) => state.stops.insert(id, stop),
                None => state.stops.remove(&id),
            };
        }
        added
    }

    /// Stops the analysis of `media_id`, if it is queued or running.
    pub fn cancel(&self, media_id: &str) {
        if let Some(stop) = self.state.lock().unwrap().stops.get(media_id) {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Requests the analysis of every stabilized video clip's media that has no camera motion,
    /// such as after the cache was cleared or for a project from the phone (mobile `requestAll`,
    /// #156); the editor asks when a project opens and with every change. A media with neither a
    /// proxy nor its original waits for one. A media whose analysis failed is left while the
    /// file to read is still the one that was tried, unless it is asked for again (Retry). The
    /// media asked for, queued now or already: the ones the editor follows.
    pub fn request_all(self: &Arc<Self>, jobs: &Jobs, project: &Project) -> Vec<String> {
        let mut asked = Vec::new();
        for asset in steadied_media(project) {
            if asset.kind != MediaKind::Video || self.cache.stabilize(&asset.id).exists() {
                continue;
            }
            let Some(file) = self.source(asset) else {
                continue;
            };
            if self.state.lock().unwrap().failed.holds(&asset.id, &file) {
                continue;
            }
            self.request(jobs, asset);
            asked.push(asset.id.clone());
        }
        asked
    }

    /// Analyses, before an export, the media of every stabilized video clip that has no camera
    /// motion yet (mobile `prepareAll`, #156), so the export is steadied as the preview is once
    /// the analysis lands. A media the background job is analysing is waited for; one that
    /// can't be read leaves its clips unsteadied, tried once however many clips play it.
    /// `stopped` is asked before each media and inside its analysis, and may block while the
    /// export is paused (#167).
    pub fn prepare_all(&self, project: &Project, stopped: &dyn Fn() -> bool) {
        for asset in steadied_media(project) {
            if stopped() {
                return;
            }
            self.prepare(asset, stopped);
        }
    }

    /// Analyses `asset` now unless that is done; false when it can't be read or `stopped` said
    /// so. Safe to call from several threads: one analysis per media at a time.
    pub fn prepare(&self, asset: &MediaAsset, stopped: &dyn Fn() -> bool) -> bool {
        let lock = {
            let mut state = self.state.lock().unwrap();
            state.locks.entry(asset.id.clone()).or_default().clone()
        };
        let _one_at_a_time = lock.lock().unwrap();
        let file = self.cache.stabilize(&asset.id);
        if file.exists() {
            self.state.lock().unwrap().failed.forget(&asset.id);
            return true;
        }
        // Looked up before the attempt: a proxy made during it has not been tried.
        let source = self.source(asset);
        self.set_progress(&asset.id, Some(0.0));
        let done = self.analyse(asset, source.as_deref(), stopped);
        self.set_progress(&asset.id, None);
        let written = match done {
            Ok(Some(analysis)) => write(&file, &analysis.motion).map_err(MediaError::from),
            Ok(None) => return false,
            Err(e) => Err(e),
        };
        match written {
            Ok(()) => {
                self.state.lock().unwrap().failed.forget(&asset.id);
                true
            }
            Err(e) => {
                log::warn!("stabilize {}: {e}", asset.id);
                if !stopped() {
                    self.state.lock().unwrap().failed.add(&asset.id, (), source);
                }
                false
            }
        }
    }

    /// The file `asset` is analysed from: its proxy, or its original; `None` when neither is
    /// there.
    fn source(&self, asset: &MediaAsset) -> Option<PathBuf> {
        let proxy = self.cache.proxy(&asset.id);
        if proxy.exists() {
            Some(proxy)
        } else {
            uri_path(&asset.uri).filter(|p| p.is_file())
        }
    }

    fn set_progress(&self, media_id: &str, progress: Option<f32>) {
        let mut state = self.state.lock().unwrap();
        match progress {
            Some(p) => state.working.insert(media_id.to_string(), p),
            None => state.working.remove(media_id),
        };
    }

    /// The analysis of `asset` from `source`, its proxy or its original ([`Self::source`]): on
    /// the GPU, or on the CPU when there is none or the GPU failed.
    fn analyse(
        &self,
        asset: &MediaAsset,
        source: Option<&Path>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<Analysis>, MediaError> {
        let source = source.ok_or_else(|| unsupported("the media is missing"))?;
        let mut progress = |p: f32| self.set_progress(&asset.id, Some(p));
        if let Some(gpu) = &self.gpu {
            let device = Device::Gpu {
                gpu,
                hw: self.hw.as_deref(),
            };
            match analyse(source, device, &mut progress, stopped) {
                Ok(done) => return Ok(done),
                Err(e) => log::warn!("stabilize {} on the GPU: {e}; on the CPU", asset.id),
            }
        }
        analyse(source, Device::Cpu, &mut progress, stopped)
    }
}

/// The media of the clips [`CameraMotion::over`] steadies (stabilized video clips), each once,
/// in the order the layers play them.
fn steadied_media(project: &Project) -> Vec<&MediaAsset> {
    let mut seen = HashSet::new();
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|clip| clip.stabilize.is_some() && clip.r#type == ClipType::Video)
        .filter_map(|clip| project.asset(&clip.source.as_ref()?.media_id))
        .filter(|asset| seen.insert(asset.id.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use clipra_model::{Clip, Layer, MediaRef, Stabilization};

    use super::*;
    use crate::export::ExportControl;

    #[test]
    fn floats_are_written_as_kotlin_writes_them() {
        // From the mobile code's own `Float.toString()` (Kotlin 2.4 on the JVM).
        let cases: [(u32, &str); 16] = [
            (0x3f10_0000, "0.5625"),
            (0x3fe3_8e39, "1.7777778"),
            (0x38d1_b717, "1.0E-4"),
            (0xb80e_9b39, "-3.4E-5"),
            (0x3f80_0000, "1.0"),
            (0x0000_0000, "0.0"),
            (0x8000_0000, "-0.0"),
            (0x47f1_205a, "123456.7"),
            (0x4b18_9680, "1.0E7"),
            (0x3a83_126f, "0.001"),
            (0x3a83_126e, "9.999999E-4"),
            (0x3c2e_147b, "0.010625"),
            (0xbc44_9ba6, "-0.012"),
            (0x3f80_0347, "1.0001"),
            (0x32d6_bf95, "2.5E-8"),
            (0x3f10_0000, "0.5625"),
        ];
        for (bits, text) in cases {
            let value = f32::from_bits(bits);
            assert_eq!(kotlin_float(value), text);
            assert_eq!(parse_kotlin_float(text).map(f32::to_bits), Some(bits));
        }
        assert_eq!(kotlin_float(f32::NAN), "NaN");
        assert_eq!(kotlin_float(f32::NEG_INFINITY), "-Infinity");
        assert_eq!(parse_kotlin_float(" 2.5f "), Some(2.5));
        assert_eq!(parse_kotlin_float("x"), None);
    }

    #[test]
    fn the_motion_file_round_trips_in_the_mobile_format() {
        let root = std::env::temp_dir().join(format!("clipra-motion-{}", crate::library::new_id()));
        let file = root.join("stabilize").join("m.motion");
        let motion = CameraMotion {
            aspect: 1080.0 / 1920.0,
            steps: vec![
                CameraStep::new(0, 0.0, 0.0, 0.0, 1.0),
                CameraStep::new(33_333, 0.010625, -3.4e-5, 0.0026, 1.0001),
                CameraStep::new(66_666, -0.0071, 0.0002, -1.0e-4, 0.99998),
            ],
        };
        write(&file, &motion).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            "aspect 0.5625\n\
             0 0.0 0.0 0.0 1.0\n\
             33333 0.010625 -3.4E-5 0.0026 1.0001\n\
             66666 -0.0071 2.0E-4 -1.0E-4 0.99998\n"
        );
        assert_eq!(read(&file), Some(motion.clone()));
        assert!(!file.with_extension("motion.part").exists());

        // A file the mobile app wrote reads the same, blank lines and Windows line ends too.
        std::fs::write(
            &file,
            "aspect 0.5625\r\n0 0.0 0.0 0.0 1.0\r\n\r\n33333 0.010625 -3.4E-5 0.0026 1.0001\n",
        )
        .unwrap();
        assert_eq!(read(&file).unwrap().steps, motion.steps[..2]);

        // Shared once read, forgotten when the file goes.
        let a = cached(&file).unwrap();
        assert!(Arc::ptr_eq(&a, &cached(&file).unwrap()));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(cached(&file), None);

        // Broken files read as none.
        for broken in [
            "",
            "aspect x\n",
            "aspect 1.0\n0 1 2 3\n",
            "aspect 1.0\nt 0 0 0 1\n",
        ] {
            std::fs::write(&file, broken).unwrap();
            assert_eq!(read(&file), None, "{broken:?}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn pictures_turn_upright() {
        // 3 x 2: a b c / d e f.
        let picture = Gray::new(3, 2, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(
            turn(picture.clone(), 90).values,
            [4.0, 1.0, 5.0, 2.0, 6.0, 3.0]
        );
        assert_eq!(
            (
                turn(picture.clone(), 90).width,
                turn(picture.clone(), 90).height
            ),
            (2, 3)
        );
        assert_eq!(
            turn(picture.clone(), 180).values,
            [6.0, 5.0, 4.0, 3.0, 2.0, 1.0]
        );
        assert_eq!(
            turn(picture.clone(), 270).values,
            [3.0, 6.0, 2.0, 5.0, 1.0, 4.0]
        );
        assert_eq!(turn(picture.clone(), 0), picture);
        assert_eq!(quarter_turns(-90), 270);
        assert_eq!(quarter_turns(45), 0);
        assert_eq!(analysis_size(1080, 1920), (320, 568));
        assert_eq!(analysis_size(1920, 1080), (320, 180));
        assert_eq!(analysis_size(4000, 10), (320, 2));
    }

    #[test]
    fn work_is_shared_between_threads_in_order() {
        let out = parallel((0..50).collect(), 6, |i: i32| i * 2);
        assert_eq!(out, (0..50).map(|i| i * 2).collect::<Vec<_>>());
        assert!(parallel(Vec::<i32>::new(), 6, |i| i).is_empty());
    }

    // The analysis an export makes first and the one the editor asks for (#156), ported from
    // the mobile `StabilizerPrepareAllTest`. No GPU: the stabilizer analyses on the CPU, and
    // every media here is missing or no video, so each analysis tried fails at once and lands in
    // `failed`: that set shows which media were tried.

    fn scratch(name: &str) -> (PathBuf, Stabilizer) {
        let root = std::env::temp_dir().join(format!(
            "clipra-stabilize-{name}-{}",
            crate::library::new_id()
        ));
        let stabilizer = Stabilizer::new(MediaCache::new(&root), None, None);
        (root, stabilizer)
    }

    fn video(id: &str) -> MediaAsset {
        MediaAsset::new(id, format!("file:///nowhere/{id}.mp4"), MediaKind::Video)
    }

    fn clip(id: &str, media_id: &str, r#type: ClipType, stabilized: bool) -> Clip {
        Clip {
            source: Some(MediaRef::new(media_id, 0, 2_000_000)),
            stabilize: stabilized.then(Stabilization::default),
            ..Clip::new(id, r#type, 0, 2_000_000)
        }
    }

    /// A stabilized clip not analysed yet ("shaky", played by a clip on each layer), one that
    /// isn't stabilized ("plain"), one whose motion is known ("known") and a stabilized photo,
    /// which nothing steadies ("photo").
    fn project(stabilizer: &Stabilizer) -> Project {
        let known = CameraMotion {
            aspect: 16.0 / 9.0,
            steps: vec![CameraStep {
                time_us: 0,
                dx: 0.0,
                dy: 0.0,
                angle: 0.0,
                scale: 1.0,
            }],
        };
        write(&stabilizer.cache.stabilize("known"), &known).unwrap();
        let mut photo = video("photo");
        photo.kind = MediaKind::Photo;
        Project {
            media: vec![video("shaky"), video("plain"), video("known"), photo],
            layers: vec![
                Layer {
                    clips: vec![
                        Arc::new(clip("shaky", "shaky", ClipType::Video, true)),
                        Arc::new(clip("plain", "plain", ClipType::Video, false)),
                        Arc::new(clip("known", "known", ClipType::Video, true)),
                    ],
                    ..Layer::new("L1")
                },
                Layer {
                    clips: vec![
                        Arc::new(clip("photo", "photo", ClipType::Photo, true)),
                        Arc::new(clip("shaky again", "shaky", ClipType::Video, true)),
                    ],
                    ..Layer::new("L2")
                },
            ],
            ..Project::new("p", "Stabilized")
        }
    }

    fn ids(failed: HashSet<String>) -> Vec<String> {
        let mut ids: Vec<String> = failed.into_iter().collect();
        ids.sort();
        ids
    }

    #[test]
    fn a_media_that_cant_be_read_is_failed() {
        let (root, stabilizer) = scratch("unreadable");
        assert!(!stabilizer.prepare(&video("shaky"), &|| false));
        assert_eq!(ids(stabilizer.failed()), ["shaky"]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn only_the_stabilized_video_clips_without_motion_are_analysed() {
        let (root, stabilizer) = scratch("prepare-all");
        let project = project(&stabilizer);
        // Each media once, however many clips play it.
        let steadied: Vec<&str> = steadied_media(&project)
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(steadied, ["shaky", "known"]);

        stabilizer.prepare_all(&project, &|| false);

        assert_eq!(ids(stabilizer.failed()), ["shaky"]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_cancelled_export_analyses_nothing() {
        let (root, stabilizer) = scratch("cancelled");
        let project = project(&stabilizer);
        let control = ExportControl::default();
        control.cancel();

        stabilizer.prepare_all(&project, &|| control.stop_check());

        assert!(stabilizer.failed().is_empty());
        assert!(stabilizer.progress().is_empty());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn an_opened_project_asks_for_the_motion_the_cache_lost() {
        let (root, stabilizer) = scratch("request-all");
        let stabilizer = Arc::new(stabilizer);
        let mut project = project(&stabilizer);
        // "shaky" is there now (but no video, so its analysis fails); "gone" is a stabilized
        // clip whose media is neither there nor has a proxy, which waits for a relink.
        let file = root.join("shaky.mp4");
        std::fs::write(&file, b"not a video").unwrap();
        project.media[0].uri = crate::import::file_uri(&file);
        project.media.push(video("gone"));
        project.layers[1]
            .clips
            .push(Arc::new(clip("gone", "gone", ClipType::Video, true)));

        // One worker, held, so what is asked for waits in the queue.
        let jobs = Jobs::new(1);
        let (hold, held) = mpsc::channel::<()>();
        jobs.add("hold", Priority::Now, move || {
            held.recv().ok();
        });
        assert_eq!(stabilizer.request_all(&jobs, &project), ["shaky"]);
        assert_eq!(jobs.pending(), 2);
        // Asked again while queued: followed still, and not queued twice.
        assert_eq!(stabilizer.request_all(&jobs, &project), ["shaky"]);
        assert_eq!(jobs.pending(), 2);

        hold.send(()).unwrap();
        jobs.wait_idle();
        assert_eq!(ids(stabilizer.failed()), ["shaky"]);
        // A failed analysis is left until it is asked for again (Retry).
        assert!(stabilizer.request_all(&jobs, &project).is_empty());
        assert_eq!(jobs.pending(), 0);
        assert!(stabilizer.request(&jobs, &project.media[0]));
        jobs.wait_idle();
        std::fs::remove_dir_all(root).ok();
    }

    /// A stabilizer with a fresh cache, a project with one stabilized clip of the media "m",
    /// and the path of its original, not written yet.
    fn one_clip(name: &str) -> (PathBuf, Arc<Stabilizer>, Project, PathBuf) {
        let (root, stabilizer) = scratch(name);
        std::fs::create_dir_all(&root).unwrap();
        let original = root.join("m.mp4");
        let mut media = video("m");
        media.uri = crate::import::file_uri(&original);
        let project = Project {
            media: vec![media],
            layers: vec![Layer {
                clips: vec![Arc::new(clip("c", "m", ClipType::Video, true))],
                ..Layer::new("L1")
            }],
            ..Project::new("p", "One clip")
        };
        (root, Arc::new(stabilizer), project, original)
    }

    /// Writes a file that is no video to `path`: an analysis of it fails.
    fn unreadable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"not a video").unwrap();
    }

    /// Whether an edit asks for the analysis of "m". The only worker is held, and the job is
    /// taken out again unrun; asking has forgotten the failure by then.
    fn asks(stabilizer: &Arc<Stabilizer>, project: &Project) -> bool {
        let jobs = Jobs::new(1);
        let (hold, held) = mpsc::channel::<()>();
        jobs.add("hold", Priority::Now, move || {
            held.recv().ok();
        });
        let asked = !stabilizer.request_all(&jobs, project).is_empty();
        assert_eq!(jobs.remove("stabilize-m"), asked);
        hold.send(()).unwrap();
        jobs.wait_idle();
        asked
    }

    #[test]
    fn a_media_that_failed_without_a_file_is_asked_for_after_a_relink() {
        let (root, stabilizer, mut project, _) = one_clip("relinked");
        assert!(!stabilizer.prepare(&project.media[0], &|| false));
        assert!(!asks(&stabilizer, &project));

        // The same file in its new place, under the same id.
        let moved = root.join("moved.mp4");
        unreadable(&moved);
        project.media[0].uri = crate::import::file_uri(&moved);
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_media_that_failed_without_a_file_is_asked_for_once_its_original_is_back() {
        let (root, stabilizer, project, original) = one_clip("put-back");
        assert!(!stabilizer.prepare(&project.media[0], &|| false));
        assert!(!asks(&stabilizer, &project));
        unreadable(&original);
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_failed_original_is_read_again_only_as_a_proxy() {
        let (root, stabilizer, project, original) = one_clip("proxy-since");
        unreadable(&original);
        assert!(!stabilizer.prepare(&project.media[0], &|| false));
        assert!(!asks(&stabilizer, &project));
        unreadable(&stabilizer.cache.proxy("m"));
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_proxy_that_failed_is_not_read_again() {
        let (root, stabilizer, project, _) = one_clip("bad-proxy");
        unreadable(&stabilizer.cache.proxy("m"));
        assert!(!stabilizer.prepare(&project.media[0], &|| false));
        assert!(!asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    // For a file that is no video the stop check is asked once, after the read has failed:
    // the two tests below change the files there, during the attempt.

    #[test]
    fn a_proxy_made_during_a_failed_analysis_is_asked_for() {
        let (root, stabilizer, project, original) = one_clip("proxy-meanwhile");
        unreadable(&original);
        let proxy = stabilizer.cache.proxy("m");
        assert!(!stabilizer.prepare(&project.media[0], &|| {
            unreadable(&proxy);
            false
        }));
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_file_gone_when_its_analysis_fails_is_asked_for_once_it_is_back() {
        let (root, stabilizer, project, original) = one_clip("unplugged");
        unreadable(&original);
        assert!(!stabilizer.prepare(&project.media[0], &|| {
            std::fs::remove_file(&original).ok();
            false
        }));
        assert!(!asks(&stabilizer, &project));
        unreadable(&original);
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn an_analysis_that_works_after_a_failure_clears_it() {
        let (root, stabilizer, project, original) = one_clip("works-after");
        unreadable(&original);
        assert!(!stabilizer.prepare(&project.media[0], &|| false));
        assert_eq!(ids(stabilizer.failed()), ["m"]);

        let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/small-h264.mp4");
        std::fs::copy(video, &original).unwrap();
        assert!(stabilizer.prepare(&project.media[0], &|| false));
        assert!(stabilizer.failed().is_empty());

        std::fs::remove_file(stabilizer.cache.stabilize("m")).unwrap();
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_motion_found_there_clears_a_failure() {
        let (root, stabilizer, project, original) = one_clip("found-there");
        unreadable(&original);
        assert!(!stabilizer.prepare(&project.media[0], &|| false));

        // Made in another process, as by `clipra --mcp`.
        let motion = CameraMotion {
            aspect: 1.0,
            steps: Vec::new(),
        };
        write(&stabilizer.cache.stabilize("m"), &motion).unwrap();
        assert!(stabilizer.prepare(&project.media[0], &|| false));
        assert!(stabilizer.failed().is_empty());

        std::fs::remove_file(stabilizer.cache.stabilize("m")).unwrap();
        assert!(asks(&stabilizer, &project));
        std::fs::remove_dir_all(root).ok();
    }
}
