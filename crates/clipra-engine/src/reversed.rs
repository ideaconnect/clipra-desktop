//! Reversed clips (#22): their sound played back to front, and their picture laid out back to
//! front for the preview (#229), made in the background and kept in the media cache under the
//! mobile names (`reversed/<key>-<from>-<to>.wav` and `reversed/<media>-<from>-<to>.mp4`).
//! Ported from the mobile `ReversedSounds.kt` and `ReversedVideos.kt`. Nothing leaves the
//! machine.
//!
//! Where the port differs from mobile, on purpose:
//!
//! - The reversed sound is in the engine's format, 48 kHz stereo, which the decoder gives every
//!   sound in (mobile keeps the source's channels and rate).
//! - A copy is made at most at the desktop's proxy size, 1080 on the short side (mobile's
//!   proxies are 720).
//! - A copy holds the media's pictures, each where it begins, not one for each tick of a clock of
//!   whole frames a second (#446).
//! - A copy that failed is made once there is another file to read, or once its file is back
//!   if it was gone by then (mobile leaves it until the app is started again).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use clipra_gpu::SharedDevice;
use clipra_media::{
    CHANNELS, Demuxer, HwDevice, MediaError, Muxer, SAMPLE_RATE, StreamKind, VideoCodecKind,
    VideoEncoder, VideoEncoderConfig,
};
use clipra_model::{Clip, ClipType, MediaAsset, Project, Speed};

use crate::cache::{MediaCache, remove_old};
use crate::encode_frame::EncodeBridge;
use crate::export::ExportError;
use crate::frame_builder::{clip_read, video_time_us};
use crate::jobs::{Jobs, Priority};
use crate::partial_file::PartialFile;
use crate::player::{Compositor, FrameRequest};
use crate::proxy::{PROXY_SHORT_SIDE, proxy_size};
use crate::render::project_render::MediaResolver;
use crate::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use crate::resolver::DesktopResolver;
use crate::sound_reader::{Gaps, SoundReader};
use crate::source::{MIRROR_ROUNDING_US, VideoSource};
use crate::timeline_compositor::TimelineCompositor;
use crate::video_import::FrameImporter;

const BUFFER: usize = 64 * 1024;
const BLOCK_FRAMES: usize = 16 * 1024;

/// A copy's frame rate when the file doesn't say, and the most it is made at.
const DEFAULT_FPS: i32 = 30;
const MAX_FPS: i32 = 120;

/// How far apart the pictures of a copy are at least: [`MAX_FPS`], with a millisecond to spare, so
/// that a file of 120 a second with rounded times keeps them all.
const CLOSEST_US: i64 = 1_000_000 / MAX_FPS as i64 - 1_000;

/// Bits per second of a copy, as proxies have.
const COPY_BITRATE: i64 = 8_000_000;

/// How long a copy waits for a frame of its media.
const FRAME_WAIT: Duration = Duration::from_secs(20);

/// One piece of work per file at a time, shared by every maker: the editor's and an export's,
/// or a test's, may make the same file (the mobile `LOCKS`).
fn lock_of(file: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(file.to_path_buf())
        .or_default()
        .clone()
}

fn clips(project: &Project) -> impl Iterator<Item = &Clip> {
    project
        .layers
        .iter()
        .flat_map(|l| l.clips.iter().map(Arc::as_ref))
}

/// Whether `clip` plays its media back to front: reversed, at a speed or on a ramp (a held
/// frame plays none of it).
fn plays_backwards(clip: &Clip) -> bool {
    clip.speed.plays_backwards()
}

/// The sound of reversed clips (#22), played back to front: the stretch of media a clip plays,
/// decoded and written in reverse as 16-bit PCM WAV in the media cache. A cleaned voice (#38,
/// #39) is reversed instead of the source's own sound once it is ready.
pub struct ReversedSounds;

impl ReversedSounds {
    /// What a reversed sound is named after: the cleaned voice it reverses, or the media.
    pub fn key(asset: &MediaAsset, voice: Option<&Path>) -> String {
        voice
            .and_then(Path::file_stem)
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| asset.id.clone())
    }

    /// Queues the reversed sound of every reversed clip in `project` that has none yet; the
    /// preview picks each one up when it is written (`MediaCache::voice_version`). Without a
    /// file to read there is nothing to queue. One that couldn't be made in this run of the app
    /// is not asked for again while its sound is read from the same file (the export tries
    /// again).
    pub fn request_all(jobs: &Jobs, project: &Arc<Project>, cache: &MediaCache) {
        for clip in clips(project) {
            let Some((file, Some(sound))) = Self::files_of(project, clip, cache) else {
                continue;
            };
            let tried = (file.clone(), sound);
            if file.is_file() || failed_sounds().lock().unwrap().contains(&tried) {
                continue;
            }
            let (project, clip, cache) = (project.clone(), clip.clone(), cache.clone());
            jobs.add(
                format!("reversed sound {}", file.display()),
                Priority::Background,
                move || {
                    // A sound that is gone by now was not tried: it is read again once
                    // it is back.
                    if !Self::prepare(&project, &clip, &cache) && tried.1.is_file() {
                        failed_sounds().lock().unwrap().insert(tried);
                    }
                },
            );
        }
    }

    /// Makes the reversed sound of every heard reversed clip in `project` that has none yet, now
    /// (the export, before it renders: mobile `ExportRenderer`). `stopped` ends it early. It
    /// fails where a file can't be read to where its clip needs it, or the cache can't be written
    /// (#432).
    pub fn prepare_all(
        project: &Project,
        cache: &MediaCache,
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), ExportError> {
        for clip in project.heard_clips() {
            if stopped() {
                break;
            }
            match Self::make(project, clip, cache) {
                Err((file, e)) if e.unreadable() => {
                    let error = e.to_string();
                    return Err(ExportError::Clip { file, error });
                }
                // The cache can't be written: its disk is full.
                Err((_, e @ MediaError::Io(_))) => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// Makes `clip`'s reversed sound now unless it is there; false when the sound can't be read.
    /// Clips playing forwards, held frames and clips without sound need none.
    pub fn prepare(project: &Project, clip: &Clip, cache: &MediaCache) -> bool {
        Self::make(project, clip, cache).unwrap_or(false)
    }

    /// [`Self::prepare`], which gives the file the sound was read from with what went wrong.
    fn make(
        project: &Project,
        clip: &Clip,
        cache: &MediaCache,
    ) -> Result<bool, (PathBuf, MediaError)> {
        let Some((asset, voice)) = Self::sound_of(project, clip, cache) else {
            return Ok(true);
        };
        let Some(media) = &clip.source else {
            return Ok(true);
        };
        let file = cache.reversed_sound(
            &Self::key(asset, voice.as_deref()),
            media.in_point_us,
            media.out_point_us,
        );
        let Some(sound) = voice.or_else(|| original_sound(asset, cache)) else {
            return Ok(false);
        };
        let lock = lock_of(&file);
        let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
        if file.is_file() {
            return Ok(true);
        }
        match reverse_sound(&sound, media.in_point_us, media.out_point_us, &file) {
            Ok(made) => {
                if made {
                    cache.voice_ready();
                }
                Ok(made)
            }
            Err(e) => {
                log::warn!("no reversed sound {}: {e}", file.display());
                Err((sound, e))
            }
        }
    }

    /// The file `clip`'s reversed sound goes to, if it needs one, and the file it is made from,
    /// `None` while there is none to read.
    fn files_of(
        project: &Project,
        clip: &Clip,
        cache: &MediaCache,
    ) -> Option<(PathBuf, Option<PathBuf>)> {
        let (asset, voice) = Self::sound_of(project, clip, cache)?;
        let media = clip.source.as_ref()?;
        let file = cache.reversed_sound(
            &Self::key(asset, voice.as_deref()),
            media.in_point_us,
            media.out_point_us,
        );
        Some((file, voice.or_else(|| original_sound(asset, cache))))
    }

    /// The asset whose sound `clip` reverses, and the cleaned voice it plays, if any.
    fn sound_of<'a>(
        project: &'a Project,
        clip: &Clip,
        cache: &MediaCache,
    ) -> Option<(&'a MediaAsset, Option<PathBuf>)> {
        if !plays_backwards(clip) {
            return None;
        }
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))?;
        if !asset.has_audio && clip.r#type != ClipType::Audio {
            return None;
        }
        let audio = &clip.audio;
        let voice = if audio.voice_cleanup.is_some() || audio.noise_reduction.is_some() {
            crate::voice_cleaner::played(
                cache,
                &asset.id,
                audio.voice_cleanup,
                audio.noise_reduction,
            )
        } else {
            None
        };
        Some((asset, voice))
    }
}

/// Reversed sounds that couldn't be made in this run of the app: the file to make and the
/// sound tried.
fn failed_sounds() -> &'static Mutex<HashSet<(PathBuf, PathBuf)>> {
    static FAILED: OnceLock<Mutex<HashSet<(PathBuf, PathBuf)>>> = OnceLock::new();
    FAILED.get_or_init(Mutex::default)
}

/// The original's sound, or the proxy's when the original is gone.
fn original_sound(asset: &MediaAsset, cache: &MediaCache) -> Option<PathBuf> {
    DesktopResolver::original(asset).or_else(|| cache.proxy_of(asset))
}

/// Writes `source`'s sound from `from_us` to `to_us` to `out`, last sample first, as 16-bit PCM
/// WAV, 48 kHz stereo. The samples go to a forward file first, then are copied back to front
/// block by block, so a long clip never has to fit in memory. Where the sound track doesn't
/// cover the stretch (it may start after the picture or end before it), silence fills in, so
/// the file always starts at `to_us` and lasts the whole stretch. `Ok(false)` when `source`
/// has no sound. The file appears only when it is complete.
pub fn reverse_sound(
    source: &Path,
    from_us: i64,
    to_us: i64,
    out: &Path,
) -> Result<bool, MediaError> {
    let forward = PartialFile::with_ending(out, ".forward.pcm")?;
    let part = PartialFile::beside(out)?;
    let made = write_reversed(source, (from_us, to_us), forward.path(), part.path())?;
    if made {
        part.keep()?;
    }
    Ok(made)
}

fn write_reversed(
    source: &Path,
    (from_us, to_us): (i64, i64),
    forward: &Path,
    part: &Path,
) -> Result<bool, MediaError> {
    let Some(mut reader) = SoundReader::open(source, from_us, Some(to_us))? else {
        return Ok(false);
    };
    let rate = SAMPLE_RATE as f64;
    let frame_bytes = CHANNELS * 2;
    let mut pcm = BufWriter::with_capacity(BUFFER, File::create(forward)?);
    // Where the first sound is, and the gaps from there on.
    let mut heard: Option<(i64, Gaps)> = None;
    let mut frames = 0usize;
    let mut bytes = Vec::new();
    // Trimmed here, to the frames inside the stretch: it is their last one that comes first.
    while let Some(chunk) = reader.decoded()? {
        if chunk.pts_us >= to_us {
            break;
        }
        let count = chunk.frames();
        let frame_at = |us: i64| {
            let frame = ((us - chunk.pts_us) as f64 * rate / 1e6).ceil();
            frame.clamp(0.0, count as f64) as usize
        };
        let (first, last) = (frame_at(from_us), frame_at(to_us));
        if last <= first {
            continue;
        }
        let at_us = chunk.pts_us + first as i64 * 1_000_000 / SAMPLE_RATE as i64;
        let (_, gaps) = heard.get_or_insert_with(|| (at_us, Gaps::new(at_us)));
        for silent in gaps.silence_before(at_us, last - first) {
            silence(&mut pcm, silent.frames() * frame_bytes)?;
            frames += silent.frames();
        }
        bytes.clear();
        for &sample in &chunk.samples[first * CHANNELS..last * CHANNELS] {
            bytes.extend_from_slice(&to_pcm16(sample).to_le_bytes());
        }
        pcm.write_all(&bytes)?;
        frames += last - first;
    }
    pcm.flush()?;
    drop(pcm);
    let frames_in = |us: i64| (us as f64 * rate / 1e6).round().max(0.0) as usize;
    let head = heard.map_or(0, |(first_us, _)| frames_in(first_us - from_us));
    let tail = frames_in(to_us - from_us).saturating_sub(head + frames);
    let mut input = File::open(forward)?;
    let mut output = BufWriter::with_capacity(BUFFER, File::create(part)?);
    output.write_all(&wav_header(
        SAMPLE_RATE,
        CHANNELS as u16,
        tail + frames + head,
    ))?;
    silence(&mut output, tail * frame_bytes)?;
    let mut block = vec![0u8; BLOCK_FRAMES * frame_bytes];
    let mut backwards = vec![0u8; block.len()];
    let mut end = frames;
    while end > 0 {
        let count = BLOCK_FRAMES.min(end);
        end -= count;
        input.seek(SeekFrom::Start((end * frame_bytes) as u64))?;
        input.read_exact(&mut block[..count * frame_bytes])?;
        for i in 0..count {
            let to = (count - 1 - i) * frame_bytes;
            backwards[to..to + frame_bytes]
                .copy_from_slice(&block[i * frame_bytes..(i + 1) * frame_bytes]);
        }
        output.write_all(&backwards[..count * frame_bytes])?;
    }
    silence(&mut output, head * frame_bytes)?;
    output.flush()?;
    Ok(true)
}

/// A sample, -1 to 1, as 16-bit PCM: the decoder's samples of 16-bit sound come back exactly.
fn to_pcm16(sample: f32) -> i16 {
    (sample * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

fn silence(out: &mut impl Write, mut bytes: usize) -> std::io::Result<()> {
    let zeros = [0u8; BUFFER];
    while bytes > 0 {
        let count = bytes.min(zeros.len());
        out.write_all(&zeros[..count])?;
        bytes -= count;
    }
    Ok(())
}

/// The header of a 16-bit PCM WAV file of any channel count (the mobile `PcmWav.header`).
pub fn wav_header(sample_rate: u32, channels: u16, frames: usize) -> [u8; 44] {
    let data = (frames * channels as usize * 2) as u32;
    let mut header = [0u8; 44];
    let fields: [&[u8]; 13] = [
        b"RIFF",
        &(36 + data).to_le_bytes(),
        b"WAVE",
        b"fmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &channels.to_le_bytes(),
        &sample_rate.to_le_bytes(),
        &(sample_rate * channels as u32 * 2).to_le_bytes(),
        &(channels * 2).to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &data.to_le_bytes(),
    ];
    let mut at = 0;
    for field in fields {
        header[at..at + field.len()].copy_from_slice(field);
        at += field.len();
    }
    header
}

/// The picture of reversed clips for the preview (#229): the stretch of media a clip plays,
/// laid out back to front in the media cache, so the preview plays it forwards like any other
/// clip, in real time. Read back to front, the media costs more decoding than playing it
/// forwards (`backwards`); the copy costs the same.
///
/// Each copy is made from the proxy (or from the original when it needs none) at proxy size at
/// most, with the media's own pictures at their own times ([`CopyPictures`]), so speeds and ramps
/// keep every frame and the preview shows what the export does (#446): the timeline compositor
/// draws the media read back to front, and the encoder (Vulkan Video first) writes it as H.264
/// with a key frame for every second's worth of pictures, as proxies are. One is made at a time,
/// in the background; [`MediaCache::voice_version`] changes when it is ready. The export reads the
/// original instead.
pub struct ReversedVideos {
    maker: Arc<Maker>,
    /// One copy at a time: each holds a decoder, an encoder and its kept frames.
    worker: Jobs,
    /// Copies this maker couldn't make: the file to make and the file tried.
    failed: Arc<Mutex<HashSet<(PathBuf, PathBuf)>>>,
}

/// What a copy is made with.
struct Maker {
    cache: MediaCache,
    gpu: Arc<SharedDevice>,
    hw: Option<Arc<HwDevice>>,
    importer: Arc<FrameImporter>,
    /// How far each copy being made is, 0 to 1.
    making: Mutex<HashMap<PathBuf, f32>>,
    cancel: AtomicBool,
}

/// What one copy is made of: `to_us` - `from_us` of `path`, whose media lasts `media_us`.
#[derive(Clone)]
struct Job {
    file: PathBuf,
    /// Where 1.1.0 kept the copy, deleted once the new one is made.
    old: PathBuf,
    path: PathBuf,
    from_us: i64,
    to_us: i64,
    media_us: i64,
}

impl ReversedVideos {
    pub fn new(
        cache: MediaCache,
        gpu: Arc<SharedDevice>,
        hw: Option<Arc<HwDevice>>,
        importer: Arc<FrameImporter>,
    ) -> Self {
        Self {
            maker: Arc::new(Maker {
                cache,
                gpu,
                hw,
                importer,
                making: Mutex::default(),
                cancel: AtomicBool::new(false),
            }),
            worker: Jobs::new(1),
            failed: Arc::default(),
        }
    }

    /// Whether `clip` needs a copy: a video played back to front.
    pub fn needs_copy(clip: &Clip) -> bool {
        clip.r#type == ClipType::Video && plays_backwards(clip)
    }

    /// Queues the copy of every reversed video clip in `project` that has none yet, and
    /// returns. `media` finds the file a copy is made from (the preview's: the proxy where there
    /// is one); media whose proxy is still being made (`waiting`) waits for it: ask again once
    /// it is ready. A copy that couldn't be made is not asked for again while it is read from
    /// the same file; a file that was gone by then counts as not tried.
    pub fn request_all(
        &self,
        project: &Project,
        media: &dyn MediaResolver,
        waiting: &dyn Fn(&MediaAsset) -> bool,
    ) {
        for clip in clips(project) {
            let Some(job) = job_of(&self.maker.cache, project, clip, media, waiting) else {
                continue;
            };
            let tried = (job.file.clone(), job.path.clone());
            if job.file.is_file() || self.failed.lock().unwrap().contains(&tried) {
                continue;
            }
            let (maker, failed) = (self.maker.clone(), self.failed.clone());
            let key = format!("reversed video {}", job.file.display());
            self.worker.add(key, Priority::Background, move || {
                // A file that is gone by now was not tried: it is read again once it is back.
                if !make(&job, &maker)
                    && !maker.cancel.load(Ordering::Relaxed)
                    && job.path.is_file()
                {
                    failed.lock().unwrap().insert(tried);
                }
            });
        }
    }

    /// Makes `clip`'s copy now unless it is there, blocking; not on the UI thread. True when it
    /// is there or none is needed (clips playing forwards, held frames, photos), false when it
    /// can't be made yet.
    pub fn prepare(
        &self,
        project: &Project,
        clip: &Clip,
        media: &dyn MediaResolver,
        waiting: &dyn Fn(&MediaAsset) -> bool,
    ) -> bool {
        if !Self::needs_copy(clip) {
            return true;
        }
        match job_of(&self.maker.cache, project, clip, media, waiting) {
            Some(job) => make(&job, &self.maker),
            None => false,
        }
    }

    /// How far each copy being made is (0 to 1), by file.
    pub fn making(&self) -> HashMap<PathBuf, f32> {
        self.maker.making.lock().unwrap().clone()
    }

    /// Copies queued or being made.
    pub fn pending(&self) -> usize {
        self.worker.pending()
    }
}

impl Drop for ReversedVideos {
    /// The copy being made stops; the worker then ends.
    fn drop(&mut self) {
        self.maker.cancel.store(true, Ordering::Relaxed);
    }
}

fn job_of(
    cache: &MediaCache,
    project: &Project,
    clip: &Clip,
    media: &dyn MediaResolver,
    waiting: &dyn Fn(&MediaAsset) -> bool,
) -> Option<Job> {
    if !ReversedVideos::needs_copy(clip) {
        return None;
    }
    let source = clip.source.as_ref()?;
    if source.out_point_us <= source.in_point_us {
        return None;
    }
    let asset = project.asset(&source.media_id)?;
    // Made from the original, a 4K copy would decode at full size for minutes.
    if waiting(asset) {
        return None;
    }
    let path = media.source(asset)?;
    Some(Job {
        file: cache.reversed_video(&asset.id, source.in_point_us, source.out_point_us),
        old: cache.old_reversed_video(&asset.id, source.in_point_us, source.out_point_us),
        path,
        from_us: source.in_point_us,
        to_us: source.out_point_us,
        media_us: asset.duration_us,
    })
}

fn make(job: &Job, maker: &Maker) -> bool {
    let lock = lock_of(&job.file);
    let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
    if job.file.is_file() {
        return true;
    }
    let made = make_reversed_video(
        &maker.gpu,
        maker.hw.as_ref(),
        &maker.importer,
        &job.path,
        (job.from_us, job.to_us),
        job.media_us,
        &job.file,
        &maker.cancel,
        &mut |done| {
            maker.making.lock().unwrap().insert(job.file.clone(), done);
        },
    );
    maker.making.lock().unwrap().remove(&job.file);
    match made {
        Ok(encoder) => {
            log::info!("made {} with {encoder}", job.file.display());
            remove_old(&job.old);
            maker.cache.voice_ready();
            true
        }
        Err(e) => {
            log::warn!("no reversed copy {}: {e}", job.file.display());
            false
        }
    }
}

/// The size and frame rate of a copy of `path`: upright, its own size, at most proxy size (and
/// the width a multiple of 4, for the encoder), at its own frame rate, rounded.
fn shape_of(path: &Path) -> Result<(u32, u32, i32), MediaError> {
    let demuxer = Demuxer::open(path)?;
    let stream = demuxer
        .best_stream(StreamKind::Video)
        .ok_or_else(|| MediaError::Unsupported("no picture".into()))?;
    let info = demuxer.stream_info(stream);
    let (width, height) = if info.rotation.rem_euclid(180) == 0 {
        (info.width, info.height)
    } else {
        (info.height, info.width)
    };
    let (width, height) = proxy_size(width.max(1) as u32, height.max(1) as u32, PROXY_SHORT_SIDE);
    let (num, den) = info.frame_rate;
    let fps = if num > 0 && den > 0 {
        (num as f64 / den as f64).round() as i32
    } else {
        DEFAULT_FPS
    };
    Ok((width, height, fps.clamp(1, MAX_FPS)))
}

/// Makes the copy of `source` from `from_us` to `to_us` laid out back to front at `out`
/// (`media_us`: how long the media is, 0 when unknown): the picture at `to_us`, then every picture
/// of the stretch, last first, each as long after the start as it begins before `to_us`
/// ([`CopyPictures`]), drawn upright by the timeline compositor from the media read back to front
/// and encoded as H.264 (Vulkan Video first) with a key frame for every second's worth of pictures,
/// without sound.
/// `progress` hears how far it is (0 to 1); it stops early when `cancel` is set. Returns the
/// encoder used. The file appears only when it is complete; a failed or stopped copy leaves
/// nothing behind.
#[allow(clippy::too_many_arguments)]
pub fn make_reversed_video(
    gpu: &Arc<SharedDevice>,
    hw: Option<&Arc<HwDevice>>,
    importer: &Arc<FrameImporter>,
    source: &Path,
    (from_us, to_us): (i64, i64),
    media_us: i64,
    out: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<&'static str, MediaError> {
    let span = to_us - from_us;
    if span <= 0 {
        return Err(MediaError::Unsupported("nothing to reverse".into()));
    }
    let (width, height, fps) = shape_of(source)?;
    let clip = RenderClip {
        speed: Speed {
            reverse: true,
            ..Speed::default()
        },
        source_span_us: span,
        ..RenderClip::new(
            "reversed",
            0,
            span,
            RenderSource::Video {
                path: source.to_path_buf(),
                in_point_us: from_us,
                duration_us: if media_us > 0 { media_us } else { i64::MAX },
                has_audio: false,
            },
        )
    };
    let timeline = RenderTimeline {
        width: width as i32,
        height: height as i32,
        frame_rate: fps,
        duration_us: span,
        background: 0xFF00_0000,
        blurred_fill: false,
        layers: vec![RenderLayer::new(vec![clip])],
    };
    let config = VideoEncoderConfig {
        codec: VideoCodecKind::H264,
        width: width as i32,
        height: height as i32,
        fps,
        bitrate: COPY_BITRATE,
        gop: fps,
    };
    let mut encoder = VideoEncoder::open(config, hw.map(|h| h.as_ref()))?;
    let partial = PartialFile::beside(out)?;
    write_copy(
        gpu,
        hw,
        importer,
        &timeline,
        &mut encoder,
        partial.path(),
        cancel,
        progress,
    )?;
    partial.keep()?;
    Ok(encoder.name)
}

/// Which pictures a copy of a part holds, and when each shows (#446). It goes back over the part by
/// the media's own pictures: on a clock, a file of 29.97 a second or a part cut between two pictures
/// would show others than the export, and a slow file each one many times.
///
/// At 0 stands the picture at the out point. It isn't the part's, and no clip asks for it while it
/// plays, but a file counts from its first picture, so without it every time would be off. Then come
/// the part's pictures, last first, each at the out point less the time it begins. So a source that
/// plays the copy forwards gives each picture its own media time, by which stabilization and person
/// masks go, and shows it exactly as long as the media read back to front would. The last one is
/// the picture that shows at the in point, which can begin before it.
struct CopyPictures {
    in_us: i64,
    out_us: i64,
    /// The media time to ask for the next picture; `None` once the in point is reached.
    ask_us: Option<i64>,
    /// The media time to ask for the part's last picture.
    part_us: i64,
    /// When the last picture of the part taken begins; `None` before the one at the out point.
    last_us: Option<i64>,
}

impl CopyPictures {
    /// The pictures of a copy of `clip`, a video played back to front at its own speed.
    fn of(clip: &RenderClip, fps: i32) -> Option<Self> {
        let RenderSource::Video {
            in_point_us,
            duration_us,
            ..
        } = clip.source
        else {
            return None;
        };
        let out_us = in_point_us + clip.source_span_us;
        Some(Self {
            in_us: in_point_us,
            out_us,
            ask_us: Some(out_us.min(duration_us)),
            part_us: video_time_us(clip, fps, clip.start_us)?,
            last_us: None,
        })
    }

    /// Takes the picture the media shows at `ask_us`, which begins at `begins_us`: when it shows
    /// in the copy, or `None` where it is passed over. Then `ask_us` is the time for the next one.
    fn take(&mut self, begins_us: i64) -> Option<i64> {
        let asked_us = self.ask_us?;
        let Some(last_us) = self.last_us else {
            self.last_us = Some(self.out_us);
            self.ask_us = Some(self.part_us);
            return Some(0);
        };
        // The same picture can come again, or a later one: the media has none so early, or none
        // came in time. Going on from the time asked for, this ends there too.
        let reached_us = begins_us.min(asked_us);
        self.ask_us = (reached_us > self.in_us).then(|| (reached_us - CLOSEST_US).max(self.in_us));
        // A source takes times this close for one.
        if last_us - begins_us <= MIRROR_ROUNDING_US {
            return None;
        }
        self.last_us = Some(begins_us);
        Some(self.out_us - begins_us)
    }
}

#[allow(clippy::too_many_arguments)]
fn write_copy(
    gpu: &Arc<SharedDevice>,
    hw: Option<&Arc<HwDevice>>,
    importer: &Arc<FrameImporter>,
    timeline: &RenderTimeline,
    encoder: &mut VideoEncoder,
    partial: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<(), MediaError> {
    let gpu_error = |e: String| MediaError::Unsupported(e);
    let (width, height) = (timeline.width as u32, timeline.height as u32);
    let fps = timeline.frame_rate;
    let clip = &timeline.layers[0].clips[0];
    let mut pictures = CopyPictures::of(clip, fps).expect("a video clip");
    let mut muxer = Muxer::create(partial)?;
    let stream = muxer.add_video(encoder)?;
    muxer.start()?;
    let mut bridge = EncodeBridge::new(gpu.clone()).map_err(|e| gpu_error(e.to_string()))?;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("reversed frame"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut compositor = TimelineCompositor::new(width.max(height));
    let read = clip_read(clip, width.max(height)).expect("a video clip");
    let start = pictures.ask_us.unwrap_or(0);
    let video = VideoSource::open_read(&read, start, gpu.clone(), hw.cloned(), importer.clone())?;
    // When each picture of the copy shows, in the encoder's count.
    let mut times_us: Vec<i64> = Vec::new();
    while let Some(ask_us) = pictures.ask_us {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Unsupported("cancelled".into()));
        }
        let Some(frame) = video.frame_for(ask_us, FRAME_WAIT) else {
            let error = video.error().unwrap_or_else(|| "no picture came".into());
            return Err(MediaError::Unsupported(error));
        };
        let Some(time_us) = pictures.take(frame.pts_us.unwrap_or(ask_us)) else {
            continue;
        };
        let request = FrameRequest {
            gpu,
            importer,
            timeline,
            // The clip looks the same all along, and past its end nothing is on screen: the picture
            // at the in point can begin before it.
            time_us: 0,
            live: None,
            target: &view,
            size: (width, height),
        };
        compositor.draw(&request, &mut [(clip, frame)]);
        let input = encoder.input_frame()?;
        bridge
            .fill(&view, (width, height), &input)
            .map_err(|e| gpu_error(e.to_string()))?;
        encoder.send(Some((&input, times_us.len() as i64)))?;
        times_us.push(time_us);
        while let Ok(Some(packet)) = encoder.receive() {
            muxer.write_at(stream, packet, &times_us)?;
        }
        progress((time_us as f32 / timeline.duration_us as f32).min(1.0));
    }
    if let Some(e) = video.error() {
        return Err(MediaError::Unsupported(e));
    }
    encoder.send(None)?;
    loop {
        match encoder.receive() {
            Ok(Some(packet)) => muxer.write_at(stream, packet, &times_us)?,
            Ok(None) => continue,
            Err(MediaError::Eof) => break,
            Err(e) => return Err(e),
        }
    }
    muxer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_reader::bursts::{GAP_MS, STILL_MS, assert_bursts};
    use crate::sound_reader::tests::{assert_same_end, media, speech};
    use crate::sound_reader::wrong_time::{LATE_CLUSTERS, late_stretch, written};

    /// The left side of `source`'s sound from `from_us` to `to_us`, reversed and turned round
    /// again.
    fn turned_back(source: &Path, from_us: i64, to_us: i64) -> Vec<f32> {
        let dir = std::env::temp_dir().join(format!("clipra-back-{}", crate::library::new_id()));
        let out = dir.join("reversed.wav");
        assert!(reverse_sound(source, from_us, to_us, &out).unwrap());
        let bytes = std::fs::read(&out).unwrap();
        std::fs::remove_dir_all(dir).ok();
        let frames = bytes[44..].as_chunks::<4>().0.iter().rev();
        frames
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0)
            .collect()
    }

    /// A gap in the sound is there reversed too (#307).
    #[test]
    fn a_reversed_sound_keeps_its_gap() {
        let heard = turned_back(&media("bursts-gap.mp4"), 0, 2_900_000);
        assert_bursts("reversed", &heard, &GAP_MS);
    }

    /// A time after the file's end does not cut the sound short (#333).
    #[test]
    fn a_stretch_with_a_wrong_time_is_reversed_where_it_belongs() {
        for cluster in LATE_CLUSTERS {
            let file = written(late_stretch(&media("bursts-gap.mkv"), cluster));
            let heard = turned_back(&file, 0, 2_900_000);
            assert_bursts(&format!("reversed, cluster {cluster}"), &heard, &GAP_MS);
            std::fs::remove_file(file).ok();
        }
    }

    /// A file whose packets all have the time 0 is reversed from its start (#334).
    #[test]
    fn a_sound_whose_times_stand_still_is_reversed() {
        let heard = turned_back(&media("bursts-still.mov"), 0, 1_400_000);
        assert_bursts("reversed", &heard, &STILL_MS);
    }

    /// And a stretch from inside it, though a seek finds nothing there (#359).
    #[test]
    fn a_stretch_from_inside_a_sound_whose_times_stand_still_is_reversed() {
        let heard = turned_back(&media("bursts-still.mov"), 600_000, 1_400_000);
        assert_bursts("reversed", &heard, &[400.0]);
    }

    #[test]
    fn a_damaged_sound_is_reversed_to_its_end() {
        let (whole, damaged) = speech();
        let heard = turned_back(&damaged, 0, 10_000_000);
        assert_same_end("reversed", &heard, &turned_back(&whole, 0, 10_000_000));
        std::fs::remove_file(damaged).ok();
    }

    /// When each picture of a copy of `in_us` to `out_us` shows, where the media's pictures begin
    /// at `begins_us`.
    fn laid_out(begins_us: &[i64], (in_us, out_us): (i64, i64)) -> Vec<i64> {
        let speed = Speed {
            reverse: true,
            ..Speed::default()
        };
        let source = RenderSource::Video {
            path: PathBuf::new(),
            in_point_us: in_us,
            duration_us: i64::MAX,
            has_audio: false,
        };
        let clip = RenderClip {
            speed,
            ..RenderClip::new("reversed", 0, out_us - in_us, source)
        };
        let mut pictures = CopyPictures::of(&clip, 30).unwrap();
        let mut times_us = Vec::new();
        let mut asked = 0;
        while let Some(ask_us) = pictures.ask_us {
            // As a source gives them: the last at or before the time, or the file's first.
            let begins = begins_us.iter().rfind(|&&b| b <= ask_us);
            times_us.extend(pictures.take(*begins.unwrap_or(&begins_us[0])));
            asked += 1;
            assert!(asked < 1_000, "it never ends");
        }
        times_us
    }

    /// A part's pictures, last first, each at the out point less its beginning, after the picture at
    /// the out point (#446).
    #[test]
    fn a_copy_goes_by_the_medias_pictures() {
        // 25 a second, cut where pictures begin: the one at the out point isn't the part's.
        let steady: Vec<i64> = (0..10).map(|n| n * 40_000).collect();
        assert_eq!(
            laid_out(&steady, (80_000, 200_000)),
            [0, 40_000, 80_000, 120_000]
        );
        // Cut between two: the last picture of the part is the one at the out point, and the first
        // begins before the in point.
        assert_eq!(
            laid_out(&steady, (90_000, 190_000)),
            [0, 30_000, 70_000, 110_000]
        );
        // Inside one picture.
        assert_eq!(laid_out(&steady, (90_000, 110_000)), [0, 30_000]);
        // One that stands for a second is there once.
        assert_eq!(
            laid_out(&[0, 40_000, 1_040_000, 1_080_000], (40_000, 1_080_000)),
            [0, 40_000, 1_040_000]
        );
    }

    /// At most 120 a second, but the clip's own first picture is always there.
    #[test]
    fn a_copy_passes_pictures_over_that_come_too_fast() {
        // 120 a second in whole milliseconds, as Matroska has them: all.
        let fast: Vec<i64> = (0..13).map(|n| (n * 25 + 1) / 3 * 1_000).collect();
        assert_eq!(
            laid_out(&fast, (0, 100_000)),
            fast.iter().map(|b| 100_000 - b).rev().collect::<Vec<_>>()
        );
        // 250 a second: every second one, and the one at the in point, not one before it.
        let faster: Vec<i64> = (0..11).map(|n| n * 4_000).collect();
        assert_eq!(
            laid_out(&faster, (8_000, 40_000)),
            [0, 4_000, 12_000, 20_000, 28_000, 32_000]
        );
        // Two that no source can tell apart are one.
        assert_eq!(laid_out(&[0, 100, 40_000], (0, 40_000)), [0, 39_900]);
    }

    /// The copy ends where the media has no picture so early: its first one goes on.
    #[test]
    fn a_copy_ends_where_its_media_has_no_earlier_picture() {
        let late = [500_000, 540_000, 580_000];
        assert_eq!(laid_out(&late, (200_000, 580_000)), [0, 40_000, 80_000]);
        // None of the part at all: the picture that holds there.
        assert_eq!(laid_out(&late, (200_000, 400_000)), [0]);
    }

    #[test]
    fn a_reversed_sound_is_named_after_its_cleaned_voice_or_its_media() {
        let asset = MediaAsset::new("m", "file:///m.mp4", clipra_model::MediaKind::Video);
        assert_eq!(ReversedSounds::key(&asset, None), "m");
        let voice = Path::new("voice").join("m-DeepFilterNet-50.wav");
        assert_eq!(
            ReversedSounds::key(&asset, Some(&voice)),
            "m-DeepFilterNet-50"
        );
        let cache = MediaCache::new("cache");
        assert_eq!(
            cache.reversed_sound("m", 250_000, 750_000),
            Path::new("cache")
                .join("reversed")
                .join("m-250000-750000.wav")
        );
        assert_eq!(
            cache.reversed_video("m", 0, 3_000_000),
            Path::new("cache")
                .join("reversed")
                .join("m-0-3000000-3.mp4")
        );
    }

    #[test]
    fn wav_headers_say_the_channels_and_the_length() {
        let header = wav_header(48_000, 2, 10);
        assert_eq!(&header[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(header[4..8].try_into().unwrap()),
            36 + 40
        );
        assert_eq!(u16::from_le_bytes(header[22..24].try_into().unwrap()), 2);
        assert_eq!(
            u32::from_le_bytes(header[24..28].try_into().unwrap()),
            48_000
        );
        assert_eq!(
            u32::from_le_bytes(header[28..32].try_into().unwrap()),
            192_000
        );
        assert_eq!(u32::from_le_bytes(header[40..44].try_into().unwrap()), 40);
        assert_eq!(to_pcm16(-1.0), -32768);
        assert_eq!(to_pcm16(1.0), 32767);
        assert_eq!(to_pcm16(10_000.0 / 32768.0), 10_000);
    }
}
