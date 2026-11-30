//! The media cache (docs/architecture.md, section 6): proxies, thumbnails, filmstrips, waveforms
//! and analysis, keyed by media id, always rebuildable. The layout is the mobile `MediaCache`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clipra_media::{
    AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind, VideoDecoder, fit,
    to_rgba,
};
use clipra_model::{VoiceCleanup, VoiceEngine};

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
    /// proxy size, laid out back to front (`reversed::ReversedVideos`).
    pub fn reversed_video(&self, media_id: &str, from_us: i64, to_us: i64) -> PathBuf {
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

    pub fn proxy(&self, media_id: &str) -> PathBuf {
        self.root.join("proxies").join(format!("{media_id}.mp4"))
    }

    pub fn thumbnail(&self, media_id: &str) -> PathBuf {
        self.root.join("thumbnails").join(format!("{media_id}.jpg"))
    }

    pub fn waveform(&self, media_id: &str) -> PathBuf {
        self.root
            .join("waveforms")
            .join(format!("{media_id}.peaks"))
    }

    pub fn filmstrip_frame(&self, media_id: &str, index: u32) -> PathBuf {
        self.root
            .join("filmstrips")
            .join(media_id)
            .join(format!("{index}.jpg"))
    }

    pub fn speech(&self, media_id: &str) -> PathBuf {
        self.root
            .join("analysis")
            .join(format!("{media_id}.speech"))
    }

    pub fn beats(&self, media_id: &str) -> PathBuf {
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

    /// Settings, "Clear cache": everything goes; it is rebuilt on demand.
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

/// Writes `pixels` as a JPEG at `path`, through a temporary file.
pub(crate) fn write_jpeg(path: &Path, image: &clipra_media::RgbaImage) -> Result<(), MediaError> {
    std::fs::create_dir_all(path.parent().expect("a cache folder"))?;
    let rgb: Vec<u8> = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let tmp = path.with_extension("tmp");
    let file = std::fs::File::create(&tmp)?;
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 85);
    encoder
        .encode(
            &rgb,
            image.width,
            image.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| MediaError::Unsupported(e.to_string()))?;
    drop(encoder);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The frame of `path` at `time_us` (or the first after it), decoded in software.
pub(crate) fn frame_at(path: &Path, time_us: i64) -> Result<clipra_media::Frame, MediaError> {
    let mut demuxer = Demuxer::open(path)?;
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

/// The picture of `path` at `time_us` (a photo's only one), fitting a `max_side` box: what
/// Color's Auto looks at (#28; mobile `Thumbnails.still`). Not cached.
pub fn still(
    path: &Path,
    time_us: i64,
    max_side: u32,
) -> Result<clipra_media::RgbaImage, MediaError> {
    let frame = frame_at(path, time_us.max(0))?;
    let (w, h) = fit(frame.width() as u32, frame.height() as u32, max_side);
    to_rgba(&frame, w, h)
}

/// The thumbnail of a video or photo (a frame near the start), made once.
pub fn thumbnail(cache: &MediaCache, media_id: &str, path: &Path) -> Result<PathBuf, MediaError> {
    let out = cache.thumbnail(media_id);
    if out.exists() {
        return Ok(out);
    }
    let frame = frame_at(path, 0)?;
    let (w, h) = fit(frame.width() as u32, frame.height() as u32, THUMBNAIL_SIZE);
    write_jpeg(&out, &to_rgba(&frame, w, h)?)?;
    Ok(out)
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
    write_jpeg(&out, &to_rgba(&frame, w, h)?)?;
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
    let out = cache.waveform(media_id);
    if let Ok(bytes) = std::fs::read(&out) {
        return Ok(Some(Waveform(bytes)));
    }
    let mut demuxer = Demuxer::open(path)?;
    let Some(stream) = demuxer.best_stream(StreamKind::Audio) else {
        return Ok(None);
    };
    let mut decoder = AudioDecoder::new(&demuxer, stream)?;
    let per_bucket = (SAMPLE_RATE as i64 * WAVEFORM_BUCKET_US / 1_000_000) as usize;
    let (mut peaks, mut peak, mut count) = (Vec::new(), 0f32, 0usize);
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
            Ok(Some(chunk)) => {
                for frame in chunk.samples.as_chunks::<CHANNELS>().0 {
                    peak = frame.iter().fold(peak, |m, s| m.max(s.abs()));
                    count += 1;
                    if count == per_bucket {
                        peaks.push((peak.min(1.0) * 255.0).round() as u8);
                        peak = 0.0;
                        count = 0;
                    }
                }
            }
            Ok(None) => {}
            Err(MediaError::Eof) => break,
            Err(e) => return Err(e),
        }
    }
    if count > 0 {
        peaks.push((peak.min(1.0) * 255.0).round() as u8);
    }
    std::fs::create_dir_all(out.parent().expect("a cache folder"))?;
    std::fs::write(&out, &peaks)?;
    Ok(Some(Waveform(peaks)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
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
}
