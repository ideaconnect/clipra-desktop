//! The media cache (docs/architecture.md, section 6): proxies, thumbnails, filmstrips, waveforms
//! and analysis, keyed by media id, always rebuildable. The layout is the mobile `MediaCache`,
//! but for the `-2` in some names: 1.1.0 and older wrote those files without it and wrong, so
//! theirs are made again. Thumbnails, filmstrip frames and the pickers' stills of HDR videos had
//! no tone mapping (#270); waveforms, speech and beats were early where a file's sound starts
//! after its picture (#303); proxies showed many pictures early or late (#452). A voice mix's
//! waveform was right and keeps its name. The copies of reversed clips are at `-3`
//! ([`MediaCache::reversed_video`]).

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clipra_gpu::nv12::{Primaries, Transfer};
use clipra_media::{
    CHANNELS, Demuxer, Frame, MediaError, RgbaImage, SAMPLE_RATE, StreamKind, VideoDecoder, fit,
    hdr_to_rgba64, to_rgba,
};
use clipra_model::{
    HdrSignal, HdrTransfer, MediaAsset, MediaKind, ToneMapping, VoiceCleanup, VoiceEngine,
};

use crate::partial_file::{ENDINGS, PartialFile};
use crate::resolver::DesktopResolver;
use crate::sound_reader::SoundReader;
use crate::video_import::yuv_color;

/// Thumbnails fit a 320 px box (mobile `THUMBNAIL_SIZE`).
pub const THUMBNAIL_SIZE: u32 = 320;
/// Filmstrip frames are 96 px tall (mobile `FILMSTRIP_HEIGHT`).
pub const FILMSTRIP_HEIGHT: u32 = 96;
/// One filmstrip frame per second (mobile `FILMSTRIP_STEP_US`).
pub const FILMSTRIP_STEP_US: i64 = 1_000_000;
/// Waveform slices of 20 ms: 50 a second (mobile `Waveform.BUCKET_US`).
pub const WAVEFORM_BUCKET_US: i64 = 20_000;

#[derive(Clone, Debug)]
pub struct MediaCache {
    root: PathBuf,
    /// Changes each time a cleaned voice or an analysis is ready (mobile `voiceVersion`), shared
    /// by the cache's clones.
    voices: Arc<AtomicU64>,
}

impl MediaCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            voices: Arc::default(),
        }
    }

    /// Changes each time a cleaned voice (#39), a noise reduction (#38), an analysis (#40) or a
    /// reversed clip's sound or picture (#22, #229) is ready, or the cache is cleared, so the
    /// preview can pick them up.
    pub fn voice_version(&self) -> u64 {
        self.voices.load(Ordering::Relaxed)
    }

    pub(crate) fn voice_ready(&self) {
        self.voices.fetch_add(1, Ordering::Relaxed);
    }

    /// AI voice cleanup (#39): the media's sound as recorded, mono at 48 kHz.
    pub fn voice_recorded(&self, media_id: &str) -> PathBuf {
        self.root.join("voice").join(format!("{media_id}.wav"))
    }

    /// The same sound as `engine` cleaned it, sample for sample.
    pub fn voice_cleaned(&self, media_id: &str, engine: VoiceEngine) -> PathBuf {
        self.root
            .join("voice")
            .join(format!("{media_id}-{}.wav", engine_name(engine)))
    }

    /// The cleaned sound mixed with the recorded one at a strength: what plays and exports.
    pub fn voice_mix(&self, media_id: &str, cleanup: VoiceCleanup) -> PathBuf {
        self.root.join("voice").join(format!(
            "{media_id}-{}-{}.wav",
            engine_name(cleanup.engine),
            cleanup.percent()
        ))
    }

    /// What plays with noise reduction (#38): the recorded sound, or its `cleanup` mix, through
    /// the spectral gate at `percent` strength.
    pub fn voice_gated(
        &self,
        media_id: &str,
        cleanup: Option<VoiceCleanup>,
        percent: i32,
    ) -> PathBuf {
        let cleaned = cleanup.map_or(String::new(), |c| {
            format!("-{}-{}", engine_name(c.engine), c.percent())
        });
        self.root
            .join("voice")
            .join(format!("{media_id}{cleaned}-gate{percent}.wav"))
    }

    /// A reversed clip's sound (#22): `key`'s sound (`reversed::ReversedSounds::key`) from
    /// `from_us` to `to_us` of the media, back to front.
    pub fn reversed_sound(&self, key: &str, from_us: i64, to_us: i64) -> PathBuf {
        self.root
            .join("reversed")
            .join(format!("{key}-{from_us}-{to_us}.wav"))
    }

    /// A reversed clip's picture for the preview (#229): `media_id` from `from_us` to `to_us` at
    /// proxy size, laid out back to front (`reversed::ReversedVideos`). `-2` was the name of copies
    /// on a clock of whole frames (#446), which no release made: where a part is cut between two
    /// pictures, they would show each one too early.
    pub fn reversed_video(&self, media_id: &str, from_us: i64, to_us: i64) -> PathBuf {
        self.root
            .join("reversed")
            .join(format!("{media_id}-{from_us}-{to_us}-3.mp4"))
    }

    /// Where 1.1.0 kept [`reversed_video`](Self::reversed_video), which is never played: where
    /// Vulkan Video decoded it, its picture is squeezed (#422). Making the new one deletes it.
    pub(crate) fn old_reversed_video(&self, media_id: &str, from_us: i64, to_us: i64) -> PathBuf {
        self.root
            .join("reversed")
            .join(format!("{media_id}-{from_us}-{to_us}.mp4"))
    }

    /// The waveform of a voice `mix`.
    pub fn voice_waveform(mix: &Path) -> PathBuf {
        mix.with_extension("peaks")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where `media_id`'s proxy is written, for the code that makes one (and tests). Whatever
    /// reads a proxy asks [`proxy_of`](Self::proxy_of), as only a video has one.
    pub fn proxy(&self, media_id: &str) -> PathBuf {
        self.root.join("proxies").join(format!("{media_id}-2.mp4"))
    }

    /// Where 1.1.0 and older kept [`proxy`](Self::proxy). Many of its pictures show early or late
    /// (#452), so it is read only where nothing else is left ([`proxy_of`](Self::proxy_of)).
    fn old_proxy(&self, media_id: &str) -> PathBuf {
        self.root.join("proxies").join(format!("{media_id}.mp4"))
    }

    /// Deletes the proxy that 1.1.0 or older made of `media_id`, if it is there: once the new one
    /// is, whichever Clipra made that.
    pub fn remove_old_proxy(&self, media_id: &str) {
        remove_old(&self.old_proxy(media_id));
    }

    /// The proxy of `asset`, once it is made. Until then an old one stands in only while the
    /// original is gone: masks, camera motion and faces are made from what this gives, and would
    /// stay in the cache as wrong as the old one's times. Only a video has a proxy: a photo can
    /// have an old one, as 1.1.0 took some photos for videos (#398), and that isn't its picture
    /// (#418).
    pub fn proxy_of(&self, asset: &MediaAsset) -> Option<PathBuf> {
        if asset.kind != MediaKind::Video {
            return None;
        }
        let proxy = self.proxy(&asset.id);
        if proxy.is_file() {
            return Some(proxy);
        }
        let old = self.old_proxy(&asset.id);
        (old.is_file() && DesktopResolver::is_missing(asset)).then_some(old)
    }

    pub fn thumbnail(&self, media_id: &str) -> PathBuf {
        self.root
            .join("thumbnails")
            .join(format!("{media_id}-2.jpg"))
    }

    /// Where 1.1.0 and older kept [`thumbnail`](Self::thumbnail): what to show until that one is
    /// made, which deletes this.
    pub fn old_thumbnail(&self, media_id: &str) -> PathBuf {
        self.root.join("thumbnails").join(format!("{media_id}.jpg"))
    }

    pub fn waveform(&self, media_id: &str) -> PathBuf {
        self.root
            .join("waveforms")
            .join(format!("{media_id}-2.peaks"))
    }

    /// Where 1.1.0 and older kept [`waveform`](Self::waveform), which is never read: making the
    /// new one deletes it. The same goes for [`old_speech`](Self::old_speech) and
    /// [`old_beats`](Self::old_beats).
    pub(crate) fn old_waveform(&self, media_id: &str) -> PathBuf {
        self.root
            .join("waveforms")
            .join(format!("{media_id}.peaks"))
    }

    pub fn filmstrip_frame(&self, media_id: &str, index: u32) -> PathBuf {
        self.root
            .join("filmstrips")
            .join(media_id)
            .join(format!("{index}-2.jpg"))
    }

    /// Where 1.1.0 and older kept [`filmstrip_frame`](Self::filmstrip_frame): what to show until
    /// that one is made, which deletes this.
    pub fn old_filmstrip_frame(&self, media_id: &str, index: u32) -> PathBuf {
        self.root
            .join("filmstrips")
            .join(media_id)
            .join(format!("{index}.jpg"))
    }

    pub fn speech(&self, media_id: &str) -> PathBuf {
        self.root
            .join("analysis")
            .join(format!("{media_id}-2.speech"))
    }

    pub(crate) fn old_speech(&self, media_id: &str) -> PathBuf {
        self.root
            .join("analysis")
            .join(format!("{media_id}.speech"))
    }

    pub fn beats(&self, media_id: &str) -> PathBuf {
        self.root
            .join("analysis")
            .join(format!("{media_id}-2.beats"))
    }

    pub(crate) fn old_beats(&self, media_id: &str) -> PathBuf {
        self.root.join("analysis").join(format!("{media_id}.beats"))
    }

    pub fn stabilize(&self, media_id: &str) -> PathBuf {
        self.root
            .join("stabilize")
            .join(format!("{media_id}.motion"))
    }

    pub fn cutout(&self, media_id: &str) -> PathBuf {
        self.root.join("cutout").join(format!("{media_id}.masks"))
    }

    /// The faces found in a media's frames by the face detector at `range` (#52, #182).
    pub fn faces(&self, media_id: &str, range: clipra_ml::vision::Range) -> PathBuf {
        let range = match range {
            clipra_ml::vision::Range::Short => "short",
            clipra_ml::vision::Range::Full => "full",
        };
        self.root
            .join("faces")
            .join(format!("{media_id}.{range}.faces"))
    }

    /// Bytes on disk (Settings, Storage).
    pub fn size_bytes(&self) -> u64 {
        fn walk(dir: &Path) -> u64 {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|e| match e.file_type() {
                            Ok(t) if t.is_dir() => walk(&e.path()),
                            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
                            Err(_) => 0,
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        walk(&self.root)
    }

    /// Deletes what a crash left (#308): the unfinished files ([`ENDINGS`]) last written more
    /// than a day ago. A younger one may be another Clipra's, being made now.
    pub fn remove_unfinished(&self) {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        fn walk(dir: &Path) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.filter_map(Result::ok) {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    walk(&entry.path());
                    continue;
                }
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !ENDINGS.iter().any(|ending| name.ends_with(ending)) {
                    continue;
                }
                let written = entry.metadata().and_then(|m| m.modified());
                if written.is_ok_and(|t| t.elapsed().is_ok_and(|age| age > DAY)) {
                    remove_old(&entry.path());
                }
            }
        }
        walk(&self.root);
    }

    /// Settings, Storage, "Clear proxies and caches": everything goes; it is rebuilt on demand.
    pub fn clear(&self) -> std::io::Result<()> {
        if self.root.exists() {
            std::fs::remove_dir_all(&self.root)?;
        }
        self.voice_ready();
        Ok(())
    }
}

/// The engine's name in the cache's file names, as mobile's enum names it.
pub fn engine_name(engine: VoiceEngine) -> &'static str {
    match engine {
        VoiceEngine::DeepFilterNet => "DeepFilterNet",
        VoiceEngine::RnNoise => "RNNoise",
    }
}

/// Writes `image` into `out` as a JPEG of `quality`. `Ok` only once all of it is written (#330).
pub(crate) fn encode_jpeg(
    out: impl Write,
    image: &RgbaImage,
    quality: u8,
) -> Result<(), MediaError> {
    let rgb: Vec<u8> = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    // The encoder writes a few bytes at a time.
    let mut out = BufWriter::new(out);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            &rgb,
            image.width,
            image.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| MediaError::Unsupported(e.to_string()))?;
    // A drop writes what is left too, but keeps quiet when that fails.
    out.flush()?;
    Ok(())
}

/// Writes `image` as a JPEG at `path`, through a temporary file.
fn write_jpeg(path: &Path, image: &RgbaImage) -> Result<(), MediaError> {
    let part = PartialFile::beside(path)?;
    encode_jpeg(std::fs::File::create(part.path())?, image, 85)?;
    part.keep()?;
    Ok(())
}

/// Writes `image` at `path` and then deletes `old`, the picture an older Clipra kept under
/// another name, if it is there.
pub(crate) fn replace_jpeg(path: &Path, old: &Path, image: &RgbaImage) -> Result<(), MediaError> {
    write_jpeg(path, image)?;
    remove_old(old);
    Ok(())
}

/// Deletes `old`, what an older Clipra kept under another name, if it is there: once the new file
/// is written.
pub(crate) fn remove_old(old: &Path) {
    match std::fs::remove_file(old) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            log::warn!("{} stays in the cache: {e}", old.display());
        }
        _ => {}
    }
}

/// A video's frame scaled to `width` x `height`, RGBA. PQ and HLG frames are tone-mapped to SDR,
/// as the compositor draws them, after the scaling.
fn frame_to_rgba(frame: &Frame, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
    // What the compositor reads from the frame's tags; the depth changes nothing here.
    let color = yuv_color(&frame.color(), frame.height().max(0) as u32, true);
    let transfer = match color.transfer {
        Transfer::Sdr => return to_rgba(frame, width, height),
        Transfer::Pq => HdrTransfer::Pq,
        Transfer::Hlg => HdrTransfer::Hlg,
    };
    let hdr = HdrSignal {
        transfer,
        bt2020: color.primaries == Primaries::Bt2020,
    };
    let signal = hdr_to_rgba64(frame, width, height)?;
    let share = |value: u16| f32::from(value) / f32::from(u16::MAX);
    let level = |share: f32| (share * 255.0).round() as u8;
    let mut pixels = Vec::with_capacity(signal.pixels.len());
    for &[r, g, b, a] in signal.pixels.as_chunks::<4>().0 {
        let [r, g, b] = ToneMapping::to_sdr([r, g, b].map(share), hdr);
        pixels.extend([r, g, b, share(a)].map(level));
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

/// The frame of `path` at `time_us` (or the first after it), decoded in software.
pub(crate) fn frame_at(path: &Path, time_us: i64) -> Result<clipra_media::Frame, MediaError> {
    frame_in(Demuxer::open(path)?, time_us)
}

/// The frame of the open file at `time_us` (or the first after it), decoded in software.
fn frame_in(mut demuxer: Demuxer, time_us: i64) -> Result<clipra_media::Frame, MediaError> {
    let stream = demuxer
        .best_stream(StreamKind::Video)
        .ok_or_else(|| MediaError::Unsupported("no picture".into()))?;
    if time_us > 0 {
        demuxer.seek(stream, time_us)?;
    }
    let mut decoder = VideoDecoder::new(&demuxer, stream, None)?;
    let mut last = None;
    let mut eof = false;
    loop {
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
        match decoder.receive() {
            Ok(Some(f)) => {
                if f.pts_us().unwrap_or(0) >= time_us {
                    return Ok(f);
                }
                last = Some(f);
            }
            Ok(None) => {}
            Err(MediaError::Eof) => {
                return last.ok_or_else(|| MediaError::Unsupported("no frame".into()));
            }
            Err(e) => return Err(e),
        }
    }
}

/// What a file shows at a time, decoded in software: a video's frame, or a photo's whole
/// picture, upright and in sRGB, read as for drawing
/// ([`decode_photo`](crate::timeline_compositor::decode_photo)), so that a thumbnail or still
/// can't differ from what is drawn.
pub(crate) enum Decoded {
    Frame(clipra_media::Frame),
    Photo(RgbaImage),
}

impl Decoded {
    /// The picture's width and height.
    pub(crate) fn size(&self) -> (u32, u32) {
        match self {
            Self::Frame(frame) => (frame.width() as u32, frame.height() as u32),
            Self::Photo(photo) => (photo.width, photo.height),
        }
    }

    /// The picture scaled to `width` x `height`, RGBA; an HDR video's frame tone-mapped to SDR.
    pub(crate) fn to_rgba(&self, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
        match self {
            Self::Frame(frame) => frame_to_rgba(frame, width, height),
            Self::Photo(photo) => photo.scaled(width, height),
        }
    }
}

/// What `path` shows at `time_us`: a photo's one picture whatever the time, or a video's frame
/// at `time_us` (or the first after it).
pub(crate) fn decoded_at(path: &Path, time_us: i64) -> Result<Decoded, MediaError> {
    let demuxer = Demuxer::open(path)?;
    if crate::import::kind_of(&demuxer)? == MediaKind::Photo {
        // No size limit: the caller scales to what it needs.
        let photo = crate::timeline_compositor::decode_photo(path, u32::MAX, u32::MAX)?;
        let (width, height) = photo.dimensions();
        return Ok(Decoded::Photo(RgbaImage {
            width,
            height,
            pixels: photo.into_raw(),
        }));
    }
    frame_in(demuxer, time_us).map(Decoded::Frame)
}

/// The picture of `path` at `time_us` (a photo's only one), fitting a `max_side` box: what
/// Color's Auto looks at (#28; mobile `Thumbnails.still`). Not cached.
pub fn still(
    path: &Path,
    time_us: i64,
    max_side: u32,
) -> Result<clipra_media::RgbaImage, MediaError> {
    let picture = decoded_at(path, time_us.max(0))?;
    let (width, height) = picture.size();
    let (w, h) = fit(width, height, max_side);
    picture.to_rgba(w, h)
}

/// Where a video's thumbnail is taken, in order, until one is not dark: the start, then a little
/// way in. A film that fades in from black would otherwise show a black tile.
const THUMBNAIL_TRIES_US: [i64; 4] = [0, 1_000_000, 3_000_000, 10_000_000];
/// A picture whose mean level (0 to 1) is below this counts as dark.
const DARK_LEVEL: f32 = 0.06;

/// The thumbnail of a video or photo (a frame near the start that is not dark), made once.
pub fn thumbnail(cache: &MediaCache, media_id: &str, path: &Path) -> Result<PathBuf, MediaError> {
    let out = cache.thumbnail(media_id);
    if out.exists() {
        return Ok(out);
    }
    let mut tries = Vec::new();
    for at in THUMBNAIL_TRIES_US {
        let Ok(decoded) = decoded_at(path, at) else {
            break;
        };
        let (width, height) = decoded.size();
        let (w, h) = fit(width, height, THUMBNAIL_SIZE);
        let picture = decoded.to_rgba(w, h)?;
        let level = mean_level(&picture);
        tries.push((level, picture));
        // A photo has one picture: the first try is all there is.
        if level >= DARK_LEVEL || matches!(decoded, Decoded::Photo(_)) {
            break;
        }
    }
    let picture = first_lit(tries).ok_or_else(|| MediaError::Unsupported("no frame".into()))?;
    replace_jpeg(&out, &cache.old_thumbnail(media_id), &picture)?;
    Ok(out)
}

/// The mean of a picture's colour channels, 0 to 1.
fn mean_level(picture: &clipra_media::RgbaImage) -> f32 {
    let (sum, count) = picture
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .fold((0u64, 0u64), |(s, n), [r, g, b, _]| {
            (s + *r as u64 + *g as u64 + *b as u64, n + 3)
        });
    sum as f32 / count.max(1) as f32 / 255.0
}

/// The first of `tries` (a level and a picture) that is not dark, or else the brightest.
fn first_lit<T>(tries: Vec<(f32, T)>) -> Option<T> {
    let lit = tries.iter().position(|(level, _)| *level >= DARK_LEVEL);
    let pick = lit.or_else(|| {
        tries
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.0.total_cmp(&b.1.0))
            .map(|(i, _)| i)
    })?;
    tries.into_iter().nth(pick).map(|(_, picture)| picture)
}

/// Filmstrip frame `index` (at `index` seconds) of a video, 96 px tall, made once.
pub fn filmstrip_frame(
    cache: &MediaCache,
    media_id: &str,
    path: &Path,
    index: u32,
) -> Result<PathBuf, MediaError> {
    let out = cache.filmstrip_frame(media_id, index);
    if out.exists() {
        return Ok(out);
    }
    let frame = frame_at(path, index as i64 * FILMSTRIP_STEP_US)?;
    let h = FILMSTRIP_HEIGHT;
    let w = ((frame.width() as u32 * h / frame.height().max(1) as u32) / 2 * 2).max(2);
    let picture = frame_to_rgba(&frame, w, h)?;
    replace_jpeg(&out, &cache.old_filmstrip_frame(media_id, index), &picture)?;
    Ok(out)
}

/// A sound's outline: the loudest sample of every 20 ms slice, 0 to 255 (mobile `Waveform`).
#[derive(Clone, Debug, PartialEq)]
pub struct Waveform(pub Vec<u8>);

impl Waveform {
    /// The peak, 0 to 1, of the slice at `time_us` (media time).
    pub fn peak_at(&self, time_us: i64) -> f32 {
        let i = (time_us / WAVEFORM_BUCKET_US) as usize;
        self.0.get(i).map_or(0.0, |&p| p as f32 / 255.0)
    }

    /// The highest peak, 0 to 1, from `from_us` to `to_us`.
    pub fn peak_between(&self, from_us: i64, to_us: i64) -> f32 {
        let first = (from_us / WAVEFORM_BUCKET_US).max(0) as usize;
        let last = ((to_us / WAVEFORM_BUCKET_US) as usize).min(self.0.len().saturating_sub(1));
        if self.0.is_empty() || first > last {
            return 0.0;
        }
        self.0[first..=last].iter().copied().max().unwrap_or(0) as f32 / 255.0
    }
}

/// The waveform of the sound in `path`, made once; `None` without sound.
pub fn waveform(
    cache: &MediaCache,
    media_id: &str,
    path: &Path,
) -> Result<Option<Waveform>, MediaError> {
    let old = cache.old_waveform(media_id);
    waveform_into(&cache.waveform(media_id), Some(&old), path)
}

/// The waveform of a voice `mix` (what a clip with voice cleanup or noise reduction plays,
/// `voice_cleaner::played`), made once and kept next to it at [`MediaCache::voice_waveform`]
/// (mobile `Waveforms.waveform(context, mix.path, durationUs, cache.voiceWaveform(mix))`); `None`
/// without sound. Never the original's: [`waveform`] reads the media's own peaks first.
pub fn voice_waveform(mix: &Path) -> Result<Option<Waveform>, MediaError> {
    waveform_into(&MediaCache::voice_waveform(mix), None, mix)
}

/// The waveform of the sound in `path`, read from `out` or made there; `old` is deleted once it is
/// made.
fn waveform_into(
    out: &Path,
    old: Option<&Path>,
    path: &Path,
) -> Result<Option<Waveform>, MediaError> {
    if let Ok(bytes) = std::fs::read(out) {
        return Ok(Some(Waveform(bytes)));
    }
    let Some(reader) = SoundReader::open(path, 0, None)? else {
        return Ok(None);
    };
    let per_bucket = (SAMPLE_RATE as i64 * WAVEFORM_BUCKET_US / 1_000_000) as usize;
    let (mut peaks, mut peak, mut count) = (Vec::new(), 0f32, 0usize);
    for chunk in reader {
        for frame in chunk?.samples.as_chunks::<CHANNELS>().0 {
            peak = frame.iter().fold(peak, |m, s| m.max(s.abs()));
            count += 1;
            if count == per_bucket {
                peaks.push((peak.min(1.0) * 255.0).round() as u8);
                peak = 0.0;
                count = 0;
            }
        }
    }
    if count > 0 {
        peaks.push((peak.min(1.0) * 255.0).round() as u8);
    }
    let part = PartialFile::beside(out)?;
    std::fs::write(part.path(), &peaks)?;
    part.keep()?;
    if let Some(old) = old {
        remove_old(old);
    }
    Ok(Some(Waveform(peaks)))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::partial_file::tests::names_in;

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
    }

    /// The waveform of the sound in `path`, in a cache of its own, and whether it was kept there.
    fn drawn(path: &Path) -> (Result<Option<Waveform>, MediaError>, bool) {
        let root = std::env::temp_dir().join(format!("clipra-wave-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        let made = waveform(&cache, "m", path);
        let kept = cache.waveform("m").exists();
        std::fs::remove_dir_all(root).ok();
        (made, kept)
    }

    /// Slices of 20 ms: the bursts at 0, 0.5, 1.5, 2 and 2.5 s, with a gap in the file's sound
    /// between the second and the third (#307).
    #[test]
    fn a_waveform_is_in_step_after_a_gap() {
        let peaks = drawn(&media("bursts-gap.mp4")).0.unwrap().unwrap().0;
        let loud = |i: usize| peaks[i] > 40;
        let starts: Vec<usize> = (0..peaks.len())
            .filter(|&i| loud(i) && (i == 0 || !loud(i - 1)))
            .collect();
        assert_eq!(starts, [0, 25, 75, 100, 125]);
    }

    /// A time after the file's end makes the waveform no longer (#333).
    #[test]
    fn a_stretch_with_a_wrong_time_is_drawn_where_it_belongs() {
        use crate::sound_reader::wrong_time::{LATE_CLUSTERS, late_stretch, written};
        let peaks = |file: &Path| drawn(file).0.unwrap().unwrap().0;
        let whole = peaks(&media("bursts-gap.mkv"));
        for cluster in LATE_CLUSTERS {
            let file = written(late_stretch(&media("bursts-gap.mkv"), cluster));
            assert_eq!(peaks(&file), whole, "cluster {cluster}");
            std::fs::remove_file(file).ok();
        }
    }

    #[test]
    fn a_damaged_sound_has_a_waveform_to_its_end() {
        let (whole, damaged) = crate::sound_reader::tests::speech();
        let [whole, heard] = [&whole, &damaged].map(|file| drawn(file).0.unwrap().unwrap().0);
        assert_eq!(heard.len(), whole.len());
        let loudest = |peaks: &[u8]| peaks[450..].iter().copied().max();
        assert_eq!(loudest(&heard), loudest(&whole));
        std::fs::remove_file(damaged).ok();
    }

    /// An empty waveform would be kept for good.
    #[test]
    fn a_sound_that_cant_be_decoded_at_all_has_no_waveform() {
        let tone = media("tone-440-44k.m4a");
        let bytes = std::fs::read(&tone).unwrap();
        let data = bytes.windows(4).position(|name| name == b"mdat").unwrap();
        let size = u32::from_be_bytes(bytes[data - 4..data].try_into().unwrap()) as usize;
        let file = crate::sound_reader::tests::overwritten(&tone, data + 4, size - 8);
        let (made, kept) = drawn(&file);
        assert!(made.is_err(), "{made:?}");
        assert!(!kept);
        std::fs::remove_file(file).ok();
    }

    #[test]
    fn a_thumbnail_passes_over_a_dark_opening() {
        // The start is black: the first lit try is taken.
        assert_eq!(
            Some("1 s"),
            first_lit(vec![(0.0, "0 s"), (0.4, "1 s"), (0.5, "3 s")])
        );
        // A dim film all along: the brightest of the tries.
        assert_eq!(
            Some("3 s"),
            first_lit(vec![(0.01, "0 s"), (0.02, "1 s"), (0.05, "3 s")])
        );
        assert_eq!(None, first_lit::<&str>(vec![]));
        let picture = |level: u8| clipra_media::RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![level, level, level, 255, level, level, level, 255],
        };
        assert!(mean_level(&picture(0)) < DARK_LEVEL);
        assert!((mean_level(&picture(255)) - 1.0).abs() < 1e-6);
    }

    /// The first frame of the HLG test card (`tests/hdr_golden.rs`): 160 x 96, in patches of 16.
    fn hlg_card() -> Frame {
        frame_at(&media("../golden/hdr/hlg.mp4"), 0).unwrap()
    }

    #[test]
    fn an_sdr_frame_is_read_as_before() {
        use clipra_media::sys;
        let frame = frame_at(&media("small-h264.mp4"), 0).unwrap();
        let tagged = frame.clone();
        // SAFETY: the clone's own description; the picture it shares is only read.
        unsafe {
            let f = tagged.raw();
            (*f).colorspace = sys::AVColorSpace::AVCOL_SPC_BT709;
            (*f).color_primaries = sys::AVColorPrimaries::AVCOL_PRI_BT709;
            (*f).color_trc = sys::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        }
        for (what, frame) in [("as decoded", frame), ("tagged BT.709", tagged)] {
            let got = frame_to_rgba(&frame, 160, 120).unwrap();
            let want = to_rgba(&frame, 160, 120).unwrap();
            assert_eq!((got.width, got.height), (160, 120), "{what}");
            assert!(got.pixels == want.pixels, "{what}: not the same picture");
        }
    }

    #[test]
    fn an_hdr_frame_is_read_as_its_tags_say() {
        use clipra_media::sys;
        let card = hlg_card();
        let drawn = |frame: &Frame| frame_to_rgba(frame, 160, 96).unwrap();
        // The middle of a patch of the card.
        let patch = |picture: &RgbaImage, column: usize, row: usize| {
            let at = ((row * 16 + 8) * 160 + column * 16 + 8) * 4;
            [0, 1, 2].map(|i| f32::from(picture.pixels[at + i]))
        };
        let off = |got: [f32; 3], want: [f32; 3]| {
            (0..3).map(|i| (got[i] - want[i]).abs()).fold(0.0, f32::max)
        };

        // An HDR frame whose matrix and primaries are not tagged is BT.2020's.
        let untagged = card.clone();
        // SAFETY: here and below, the clone's own description; the picture it shares is only read.
        unsafe {
            (*untagged.raw()).colorspace = sys::AVColorSpace::AVCOL_SPC_UNSPECIFIED;
            (*untagged.raw()).color_primaries = sys::AVColorPrimaries::AVCOL_PRI_UNSPECIFIED;
        }
        assert!(
            drawn(&untagged).pixels == drawn(&card).pixels,
            "untagged, the card is another picture"
        );

        // Tagged BT.709, its primaries are not converted: the last columns of the table that
        // `clipra-model` checks `ToneMapping` with, whose patches are in the card's order.
        let bt709 = card.clone();
        unsafe { (*bt709.raw()).color_primaries = sys::AVColorPrimaries::AVCOL_PRI_BT709 };
        let picture = drawn(&bt709);
        let table = include_str!("../../clipra-model/tests/fixtures/hdr-to-sdr.tsv");
        let patches = table.lines().filter(|l| l.starts_with("hlg\tpatch\t"));
        let mut worst = Vec::new();
        for (i, line) in patches.enumerate() {
            let cells: Vec<&str> = line.split('\t').collect();
            let want = [8, 9, 10].map(|c| cells[c].parse().unwrap());
            let (column, row) = (i % 10, [0, 1, 4, 5][i / 10]);
            let got = patch(&picture, column, row);
            let d = off(got, want);
            assert!(
                d <= 12.0,
                "row {row}, patch {column}: {got:?} for {want:?} in BT.709"
            );
            worst.push(d);
        }
        assert_eq!(worst.len(), 40);
        let mean = worst.iter().sum::<f32>() / 40.0;
        println!("BT.709 primaries: {mean} levels off on average, {worst:?}");
        assert!(mean <= 2.0, "{mean} levels off on average in BT.709");

        // Limited range's black (64 of 1023) is a dark grey in full range.
        let full = card.clone();
        unsafe { (*full.raw()).color_range = sys::AVColorRange::AVCOL_RANGE_JPEG };
        let hlg = HdrSignal {
            transfer: HdrTransfer::Hlg,
            bt2020: true,
        };
        let grey = ToneMapping::to_sdr([64.0 / 1023.0; 3], hlg).map(|c| c * 255.0);
        assert!(grey[0] > 15.0, "{grey:?}");
        assert_eq!(patch(&drawn(&card), 0, 0), [0.0; 3]);
        let black = patch(&drawn(&full), 0, 0);
        assert!(off(black, grey) <= 2.0, "{black:?} for {grey:?}");
    }

    /// What a crash left goes at a later start, after a day (#308).
    #[test]
    fn unfinished_files_older_than_a_day_are_removed() {
        let root = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        // Nothing to do before the cache is there.
        cache.remove_unfinished();

        let file = |path: PathBuf, age: Duration| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
            path
        };
        let named = |target: PathBuf, ending: &str| {
            let part = PartialFile::with_ending(&target, ending).unwrap();
            part.path().to_path_buf()
        };
        let day = Duration::from_secs(24 * 60 * 60);
        let gone = [
            // As 1.1.0 and older named them, one per ending...
            file(root.join("voice/m.wav.part"), 2 * day),
            file(root.join("reversed/m-0-1.wav.forward.pcm"), 2 * day),
            file(root.join("proxies/m.part.mp4"), 2 * day),
            file(root.join("filmstrips/m/0-2.tmp"), 2 * day),
            // ...and as they are named now.
            file(named(cache.proxy("m"), ".part"), 2 * day),
            file(
                named(cache.reversed_sound("m", 0, 1), ".forward.pcm"),
                2 * day,
            ),
        ];
        let minute = Duration::from_secs(60);
        let kept = [
            file(cache.proxy("m"), 400 * day),
            file(cache.thumbnail("m"), 400 * day),
            // Another Clipra may be writing it now.
            file(named(cache.proxy("n"), ".part"), minute),
        ];
        cache.remove_unfinished();
        for path in gone {
            assert!(!path.exists(), "{} stayed", path.display());
        }
        for path in kept {
            assert!(path.exists(), "{} went", path.display());
        }
        cache.clear().unwrap();
    }

    /// A disk with `room` bytes left.
    struct Disk {
        written: Vec<u8>,
        room: usize,
    }

    impl Write for Disk {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let fits = bytes.len().min(self.room - self.written.len());
            if fits == 0 && !bytes.is_empty() {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            self.written.extend_from_slice(&bytes[..fits]);
            Ok(fits)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The last of a small picture is written at the very end (#330).
    #[test]
    fn a_jpeg_whose_last_write_fails_is_an_error() {
        let picture = RgbaImage {
            width: 16,
            height: 16,
            pixels: vec![128; 16 * 16 * 4],
        };
        let disk = |room| Disk {
            written: Vec::new(),
            room,
        };
        let mut roomy = disk(usize::MAX);
        encode_jpeg(&mut roomy, &picture, 85).unwrap();
        let whole = roomy.written;
        image::load_from_memory_with_format(&whole, image::ImageFormat::Jpeg).unwrap();
        // Less than a `BufWriter` holds, so nothing is written before the end.
        assert!(whole.len() < 8 * 1024, "{} bytes", whole.len());

        let made = encode_jpeg(&mut disk(whole.len() - 1), &picture, 85);
        assert!(
            matches!(&made, Err(MediaError::Io(e)) if e.kind() == std::io::ErrorKind::StorageFull),
            "{made:?}"
        );
    }

    /// A picture that can't be written leaves the folder as it was (#330).
    #[test]
    fn a_picture_that_cant_be_written_keeps_the_older_one() {
        let dir = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (new, old) = (dir.join("m-2.jpg"), dir.join("m.jpg"));
        std::fs::write(&old, "older").unwrap();
        // No JPEG is 0 x 0.
        let picture = RgbaImage {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        };
        let made = replace_jpeg(&new, &old, &picture);
        assert!(made.is_err(), "{made:?}");
        assert_eq!(names_in(&dir), ["m.jpg"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_heic_still_is_whole_and_upright() {
        let reference = image::open(media("photo-grid-reference.png"))
            .unwrap()
            .into_rgba8();
        // What Color's Auto looks at: the grid put together and turned by its `irot` (a quarter
        // anticlockwise), so the picture's bottom-left (red) is at the bottom-right, where a
        // clockwise turn would show its top-right (cyan).
        let picture = still(&media("photo-grid-rot.heic"), 0, 400).unwrap();
        assert_eq!((picture.width, picture.height), (96, 128));
        let i = ((125 * picture.width + 93) * 4) as usize;
        let (got, want) = (&picture.pixels[i..i + 4], reference.get_pixel(2, 93).0);
        assert!(
            got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 16),
            "{got:?} for {want:?}"
        );
    }

    #[test]
    fn a_photo_turned_by_its_exif_is_upright_in_stills_and_thumbnails() {
        // photo.png's picture as an EXIF orientation shows it: a quarter turn clockwise (6), and
        // for 5 mirrored left to right after it. photo.png's two right corners are both cyan, so
        // the whole picture is compared, not a corner that both shapes would get right.
        let png = image::open(media("photo.png")).unwrap().into_rgba8();
        let six = image::imageops::rotate90(&png);
        let five = image::imageops::flip_horizontal(&six);
        let off = |got: &image::RgbaImage, want: &image::RgbaImage| {
            assert_eq!(got.dimensions(), want.dimensions());
            let sum: u64 = got
                .as_raw()
                .iter()
                .zip(want.as_raw())
                .map(|(a, b)| a.abs_diff(*b) as u64)
                .sum();
            sum as f32 / got.as_raw().len() as f32
        };
        // What Color's Auto and the library pickers look at.
        for (name, want) in [("photo-exif6.jpg", &six), ("photo-exif5.jpg", &five)] {
            let still = still(&media(name), 0, 400).unwrap();
            assert_eq!((still.width, still.height), (48, 64), "{name}");
            let still =
                image::RgbaImage::from_raw(still.width, still.height, still.pixels).unwrap();
            let d = off(&still, want);
            assert!(d < 10.0, "{name}: {d}");
        }
        // The library's and the timeline's thumbnail, written as a JPEG.
        let root = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        let thumb = thumbnail(&cache, "e", &media("photo-exif5.jpg")).unwrap();
        let thumb = image::open(&thumb).unwrap().into_rgba8();
        assert_eq!(thumb.dimensions(), (48, 64));
        let d = off(&thumb, &five);
        assert!(d < 10.0, "thumbnail: {d}");
        cache.clear().unwrap();
    }

    #[test]
    fn thumbnails_filmstrips_and_waveforms_are_made_once() {
        let root = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        let thumb = thumbnail(&cache, "v", &media("small-h264.mp4")).unwrap();
        let img = image::open(&thumb).unwrap();
        assert_eq!((img.width(), img.height()), (320, 240));
        let strip = filmstrip_frame(&cache, "v", &media("small-h264.mp4"), 0).unwrap();
        assert_eq!(image::open(&strip).unwrap().height(), FILMSTRIP_HEIGHT);
        // A photo's thumbnail keeps it small (64 x 48 fits the box already).
        let photo = thumbnail(&cache, "p", &media("photo.png")).unwrap();
        assert_eq!(image::open(&photo).unwrap().width(), 64);
        // A HEIC grid's thumbnail is its whole picture, not its first tile (#84): the top-right
        // corner is in the second tile.
        let reference = image::open(media("photo-grid-reference.png"))
            .unwrap()
            .into_rgba8();
        let grid = thumbnail(&cache, "g", &media("photo-grid.heic")).unwrap();
        let grid = image::open(&grid).unwrap().into_rgba8();
        assert_eq!(grid.dimensions(), (128, 96));
        let (got, want) = (grid.get_pixel(125, 2), reference.get_pixel(125, 2));
        assert!(
            got.0.iter().zip(want.0).all(|(a, b)| a.abs_diff(b) <= 16),
            "{got:?} for {want:?}"
        );

        let wave = waveform(&cache, "t", &media("tone-440-44k.m4a"))
            .unwrap()
            .unwrap();
        assert!(
            (48..=52).contains(&wave.0.len()),
            "{} slices for 1 s",
            wave.0.len()
        );
        // The tone's amplitude is 1/8: peaks about 32 of 255 in the middle.
        assert!(
            (wave.peak_at(500_000) - 0.125).abs() < 0.02,
            "{}",
            wave.peak_at(500_000)
        );
        assert_eq!(
            waveform(&cache, "t", &media("tone-440-44k.m4a"))
                .unwrap()
                .unwrap(),
            wave
        );
        assert!(
            waveform(&cache, "v", &media("small-h264.mp4"))
                .unwrap()
                .is_none()
        );
        assert!(cache.size_bytes() > 0);
        cache.clear().unwrap();
        assert_eq!(cache.size_bytes(), 0);
    }

    /// The first slice of `name`'s waveform with a tone of 0.3 in it, and how many follow it
    /// without a quiet one.
    fn tone_slices(name: &str) -> (usize, usize) {
        let root = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        let wave = waveform(&cache, "m", &media(name)).unwrap().unwrap();
        cache.clear().unwrap();
        let loud = |peak: &u8| *peak > 38;
        let first = wave.0.iter().position(loud).expect("a tone");
        let slices = wave.0[first..].iter().take_while(|p| loud(p)).count();
        (first, slices)
    }

    /// Sound that starts after its file's picture is drawn where the mixer plays it (#303).
    #[test]
    fn the_waveform_of_a_late_sound_is_late() {
        // 0.3 s in.
        assert_eq!(tone_slices("tone-late.mp4").0, 15);
        // An MP3's times count from before the encoder's padding (#305), which is no late start.
        let (first, slices) = tone_slices("tone-32k.mp3");
        assert_eq!(first, 0);
        assert!(slices >= 99, "a hole after {slices} slices");
    }

    /// A sound file whose own times start at 5 s is drawn from its first sound on (#305).
    #[test]
    fn the_waveform_of_a_sound_file_starts_with_its_sound() {
        let root = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        let wave = waveform(&cache, "m", &media("bursts-from-5s.ogg"));
        let wave = wave.unwrap().unwrap().0;
        cache.clear().unwrap();
        // 2 s, with a burst at its beginning.
        assert!(wave[0] > 40, "the first slice is {}", wave[0]);
        assert!(wave.len() <= 101, "{} slices", wave.len());
    }

    #[test]
    fn a_voice_mix_has_its_own_waveform() {
        let root = std::env::temp_dir().join(format!("clipra-cache-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        // The media's own peaks are there already, loud all along.
        std::fs::create_dir_all(cache.waveform("t").parent().unwrap()).unwrap();
        std::fs::write(cache.waveform("t"), [255u8; 50]).unwrap();
        // Its cleaned voice: here the tone, at 1/8 of full scale.
        let mix = cache.voice_mix("t", VoiceCleanup::default());
        std::fs::create_dir_all(mix.parent().unwrap()).unwrap();
        std::fs::copy(media("tone-440-44k.m4a"), &mix).unwrap();

        let wave = voice_waveform(&mix).unwrap().unwrap();
        assert!(
            (wave.peak_at(500_000) - 0.125).abs() < 0.02,
            "the mix's peaks, not the media's: {}",
            wave.peak_at(500_000)
        );
        assert_eq!(
            std::fs::read(MediaCache::voice_waveform(&mix)).unwrap(),
            wave.0
        );
        // The media's own waveform is the one its peaks file holds.
        assert_eq!(waveform(&cache, "t", &mix).unwrap().unwrap().0, [255u8; 50]);
        // Made once: read back from next to the mix.
        std::fs::remove_file(&mix).unwrap();
        assert_eq!(voice_waveform(&mix).unwrap().unwrap(), wave);
        cache.clear().unwrap();
    }
}
