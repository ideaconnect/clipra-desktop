//! Auto captions' transcription (mobile #44), ported from the mobile `Transcriber`. On the
//! machine, with whisper.cpp on the GPU (ADR 0005):
//! - each clip's stretch of sound goes to 16 kHz mono, decoded as it is heard;
//! - one whisper.cpp call per clip, or per 10 minutes of long media, split at the quietest half
//!   second near the mark so no word is cut;
//! - word edges move to the pauses around them, fillers are marked, and times are in the clip's
//!   media time.
//!
//! Each clip is heard from its cleaned voice (#39) once that is ready, else from its original
//! sound, as on the phone (`sound_of`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clipra_audio::Resampler;
use clipra_audio::deep_filter::SampleSource;
use clipra_media::{CHANNELS, MediaError};
use clipra_ml::whisper::{
    self, AUTO, Detection, LanguageChoice, LoadOptions, SAMPLE_RATE, TranscribeOptions, Whisper,
    WhisperError, WordTiming,
};
use clipra_model::{Clip, Fillers, MediaAsset, Project, Transcript, Word, WordKind};

use crate::cache::MediaCache;
use crate::resolver::DesktopResolver;
use crate::sound_reader::SoundReader;
use crate::voice_cleaner::played;

const ENGLISH: &str = "en";
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// How much of a clip's progress reading its sound takes.
const DECODE_SHARE: f32 = 0.1;
/// How much of a run's progress settling the languages takes.
const DETECT_SHARE: f32 = 0.05;
/// How far into a clip its language is listened for.
const DETECT_US: i64 = 60_000_000;
/// Ten minutes at 16 kHz (38 MB of samples), split within its last 30 s.
const CHUNK_SAMPLES: usize = 10 * 60 * SAMPLE_RATE as usize;
const SPLIT_SEARCH_SAMPLES: usize = 30 * SAMPLE_RATE as usize;

#[derive(Debug, thiserror::Error)]
pub enum TranscribeError {
    #[error(transparent)]
    Whisper(#[from] WhisperError),
    #[error(transparent)]
    Media(#[from] MediaError),
    /// The stop flag was set.
    #[error("Transcription cancelled")]
    Cancelled,
}

/// What to transcribe, and how (mobile `TranscriptionRequest`).
#[derive(Clone, Debug)]
pub struct TranscribeRequest {
    pub clip_ids: Vec<String>,
    /// The catalog id of the Whisper model, kept with the transcripts.
    pub model_id: String,
    /// Its ggml file.
    pub model_path: PathBuf,
    /// An ISO 639-1 code, or [`AUTO`].
    pub language: String,
    /// English words (Whisper's translate task).
    pub translate: bool,
    /// The "Use the GPU" setting.
    pub use_gpu: bool,
}

/// Transcribes the clips of `request` in `project`. `on_progress` gets 0 to 1; setting `stop`
/// cancels, and then this fails with [`TranscribeError::Cancelled`]. Clips without sound are
/// left out. Slow: call it off the UI thread.
pub fn transcribe(
    project: &Project,
    request: &TranscribeRequest,
    cache: &MediaCache,
    on_progress: &mut dyn FnMut(f32),
    stop: &AtomicBool,
) -> Result<Vec<Transcript>, TranscribeError> {
    let sources = sources(project, &request.clip_ids, cache);
    let total = sources
        .iter()
        .map(|(c, _)| c.duration_us)
        .sum::<i64>()
        .max(1);
    let options = LoadOptions {
        use_gpu: request.use_gpu,
        ..LoadOptions::default()
    };
    let mut whisper = Whisper::load(&request.model_path, &options)?;
    let canceller = whisper.canceller();
    let started = Instant::now();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        // Stops whisper.cpp mid-call when `stop` is set.
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if stop.load(Ordering::Relaxed) {
                    canceller.cancel();
                }
                std::thread::sleep(CANCEL_POLL);
            }
        });
        let result = run(&mut whisper, &sources, total, request, on_progress, stop);
        done.store(true, Ordering::Relaxed);
        if result.is_ok() {
            log::info!(
                "{}: {:.1} s of sound in {:.1} s",
                request.model_id,
                total as f64 / 1e6,
                started.elapsed().as_secs_f64()
            );
        }
        result
    })
}

/// The clips of `clip_ids` that have sound, each with the file it is heard from ([`sound_of`]):
/// `None` when that file is missing.
fn sources<'a>(
    project: &'a Project,
    clip_ids: &[String],
    cache: &MediaCache,
) -> Vec<(&'a Clip, Option<PathBuf>)> {
    clip_ids
        .iter()
        .filter_map(|id| {
            let (_, clip) = project.find_clip(id)?;
            let asset = project.asset(&clip.source.as_ref()?.media_id)?;
            asset
                .has_audio
                .then(|| (clip, sound_of(clip, asset, cache)))
        })
        .collect()
}

/// The file `clip` is transcribed from (mobile `Transcriber.decode`): its cleaned voice (#39)
/// once that is ready, else its original media. Noise reduction is not heard, as on the phone.
/// A cleaned voice covers the whole media from its start, so the clip's in and out points hold
/// in either file.
fn sound_of(clip: &Clip, asset: &MediaAsset, cache: &MediaCache) -> Option<PathBuf> {
    played(cache, &asset.id, clip.audio.voice_cleanup, None)
        .or_else(|| DesktopResolver::original(asset))
}

fn run(
    whisper: &mut Whisper,
    sources: &[(&Clip, Option<PathBuf>)],
    total: i64,
    request: &TranscribeRequest,
    on_progress: &mut dyn FnMut(f32),
    stop: &AtomicBool,
) -> Result<Vec<Transcript>, TranscribeError> {
    let stopped = || stop.load(Ordering::Relaxed);
    let cancelled = |e: WhisperError| match e {
        WhisperError::Cancelled => TranscribeError::Cancelled,
        e => TranscribeError::Whisper(e),
    };
    // Auto-detect settles every clip's language first, so a guess on faint voices takes the
    // language heard clearly in the run (mobile #188).
    let detecting = request.language == AUTO && sources.len() > 1;
    let languages = if detecting {
        let mut heard: Vec<(String, Detection)> = Vec::new();
        for (i, (clip, sound)) in sources.iter().enumerate() {
            if stopped() {
                return Err(TranscribeError::Cancelled);
            }
            on_progress(DETECT_SHARE * i as f32 / sources.len() as f32);
            if let Some(found) = detect(whisper, clip, sound.as_deref()).map_err(cancelled)? {
                heard.push((clip.id.clone(), found));
            }
        }
        log::info!("Languages heard: {heard:?}");
        LanguageChoice::pick(&heard)
    } else {
        Default::default()
    };
    let first = if detecting { DETECT_SHARE } else { 0.0 };
    let mut before = 0i64;
    let mut transcripts = Vec::new();
    for (clip, sound) in sources {
        if stopped() {
            return Err(TranscribeError::Cancelled);
        }
        let share = clip.duration_us as f32 / total as f32;
        let offset = before as f32 / total as f32;
        before += clip.duration_us;
        let language = languages.get(&clip.id).unwrap_or(&request.language);
        let mut transcript = transcribe_clip(
            whisper,
            clip,
            sound.as_deref(),
            language,
            request.translate,
            &mut |p| on_progress(first + (1.0 - first) * (offset + share * p)),
        )
        .map_err(|e| match e {
            TranscribeError::Whisper(e) => cancelled(e),
            e => e,
        })?;
        transcript.model = request.model_id.clone();
        transcript.detected = request.language == AUTO && !request.translate;
        transcripts.push(transcript);
    }
    Ok(transcripts)
}

fn transcribe_clip(
    whisper: &mut Whisper,
    clip: &Clip,
    sound: Option<&Path>,
    language: &str,
    translate: bool,
    on_progress: &mut dyn FnMut(f32),
) -> Result<Transcript, TranscribeError> {
    let source = clip
        .source
        .as_ref()
        .expect("a clip with sound has a source");
    let from_us = source.in_point_us;
    let to_us = source.out_point_us;
    let told = (language != AUTO).then(|| language.to_owned());
    let Some(sound) = sound.and_then(|p| ClipSound::open(p, from_us, to_us).ok()?) else {
        return Ok(Transcript::new(
            clip.id.clone(),
            told.unwrap_or_default(),
            Vec::new(),
        ));
    };
    let length = ((to_us - from_us).max(0) * SAMPLE_RATE as i64 / 1_000_000).max(1);
    let sound = RefCell::new(sound);
    let mut reader = Resampler::new(
        |buffer: &mut [f32]| sound.borrow_mut().read(buffer),
        clipra_media::SAMPLE_RATE,
        SAMPLE_RATE,
    );
    let mut detected = told;
    let mut words = Vec::new();
    let mut start = 0usize;
    let mut carry: Vec<f32> = Vec::new();
    let threads = whisper::default_threads();
    loop {
        let chunk = next_chunk(&mut reader, std::mem::take(&mut carry));
        if let Some(e) = sound.borrow_mut().error.take() {
            return Err(e.into());
        }
        if chunk.is_empty() {
            break;
        }
        let read = (start + chunk.len()) as f32 / length as f32;
        let cut = if chunk.len() < CHUNK_SAMPLES {
            chunk.len()
        } else {
            quietest_cut(&chunk)
        };
        carry = chunk[cut..].to_vec();
        // Whisper hears the chunk from where its speech starts, so the first words after an
        // opening quiet aren't timed early. Only after more quiet than refine reaches: any other
        // start re-times the words, often worse (mobile #195).
        let lead = WordTiming::speech_start_with(
            &chunk[..cut],
            SAMPLE_RATE,
            WordTiming::ONSET_US,
            WordTiming::LEAD_US,
            WordTiming::REACH_US,
        );
        let samples = &chunk[lead..cut];
        let options = TranscribeOptions {
            language: detected.clone().unwrap_or_else(|| AUTO.to_owned()),
            translate,
            threads,
        };
        let result = whisper.transcribe(samples, &options, &mut |percent| {
            let heard = (start + lead) as f32 + (cut - lead) as f32 * f32::from(percent) / 100.0;
            on_progress(
                DECODE_SHARE * read.min(1.0)
                    + (1.0 - DECODE_SHARE) * (heard / length as f32).min(1.0),
            );
        })?;
        if detected.is_none() {
            detected = Some(result.language.clone());
        }
        let refined = WordTiming::refine(&result.words, &WordTiming::pauses(samples, SAMPLE_RATE));
        let chunk_us = (start + lead) as i64 * 1_000_000 / SAMPLE_RATE as i64;
        let spoken = if translate {
            ENGLISH.to_owned()
        } else {
            detected.clone().unwrap_or_default()
        };
        words.extend(refined.into_iter().map(|w| {
            let kind = if Fillers::is_filler(&w.text, &spoken) {
                WordKind::Filler
            } else {
                WordKind::Word
            };
            Word::with(
                w.text,
                from_us + chunk_us + w.start_us,
                from_us + chunk_us + w.end_us,
                w.probability,
                kind,
            )
        }));
        start += cut;
        if carry.is_empty() && chunk.len() < CHUNK_SAMPLES {
            break;
        }
    }
    let language = if translate {
        ENGLISH.to_owned()
    } else {
        detected.unwrap_or_default()
    };
    let words = Fillers::with_phrases(&words, &language);
    Ok(Transcript::new(clip.id.clone(), language, words))
}

/// The language spoken in `clip` and how sure Whisper is of it (mobile #188): from 30 s of its
/// sound after any opening quiet, within its first [`DETECT_US`].
fn detect(
    whisper: &mut Whisper,
    clip: &Clip,
    sound: Option<&Path>,
) -> Result<Option<Detection>, WhisperError> {
    let Some(source) = clip.source.as_ref() else {
        return Ok(None);
    };
    let to_us = source.out_point_us.min(source.in_point_us + DETECT_US);
    let Some(sound) = sound.and_then(|p| ClipSound::open(p, source.in_point_us, to_us).ok()?)
    else {
        return Ok(None);
    };
    let mut reader = Resampler::new(sound, clipra_media::SAMPLE_RATE, SAMPLE_RATE);
    let samples = next_chunk(&mut reader, Vec::new());
    let lead = WordTiming::speech_start(&samples, SAMPLE_RATE);
    if lead >= samples.len() {
        return Ok(None);
    }
    whisper.detect_language(&samples[lead..], whisper::default_threads())
}

/// Up to [`CHUNK_SAMPLES`]: what was left over from the last chunk, then fresh sound.
fn next_chunk(reader: &mut impl SampleSource, carry: Vec<f32>) -> Vec<f32> {
    let mut chunk = carry;
    let mut filled = chunk.len();
    chunk.resize(CHUNK_SAMPLES, 0.0);
    while filled < CHUNK_SAMPLES {
        match reader.read(&mut chunk[filled..]) {
            Some(n) => filled += n,
            None => break,
        }
    }
    chunk.truncate(filled);
    chunk
}

/// Where to end a full chunk: the middle of the quietest half second in its last 30 s.
fn quietest_cut(chunk: &[f32]) -> usize {
    let window = SAMPLE_RATE as usize / 2;
    let step = SAMPLE_RATE as usize / 100;
    let mut best = chunk.len();
    let mut quietest = f64::MAX;
    let mut from = chunk.len().saturating_sub(SPLIT_SEARCH_SAMPLES);
    while from + window <= chunk.len() {
        let energy: f64 = chunk[from..from + window]
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        if energy < quietest {
            quietest = energy;
            best = from + window / 2;
        }
        from += step;
    }
    log::debug!(
        "Chunk cut at {} s, {:.0} dB",
        best / SAMPLE_RATE as usize,
        10.0 * (quietest / window as f64 + 1e-12).log10()
    );
    best
}

/// A clip's sound from `from_us` to `to_us` of its media, as mono 48 kHz, decoded as it is
/// read (mobile `MonoAudio`).
struct ClipSound {
    reader: SoundReader,
    pending: Vec<f32>,
    at: usize,
    error: Option<MediaError>,
}

impl ClipSound {
    /// The sound of the media at `path`, or `None` when it has none.
    fn open(path: &Path, from_us: i64, to_us: i64) -> Result<Option<Self>, MediaError> {
        let reader = SoundReader::open(path, from_us, Some(to_us))?;
        Ok(reader.map(|reader| Self {
            reader,
            pending: Vec::new(),
            at: 0,
            error: None,
        }))
    }
}

impl SampleSource for ClipSound {
    fn read(&mut self, buffer: &mut [f32]) -> Option<usize> {
        while self.at >= self.pending.len() {
            let chunk = match self.reader.next()? {
                Ok(chunk) => chunk,
                Err(e) => {
                    self.error = Some(e);
                    return None;
                }
            };
            let frames = chunk.samples.as_chunks::<CHANNELS>().0;
            self.pending.clear();
            self.pending
                .extend(frames.iter().map(|[l, r]| 0.5 * (l + r)));
            self.at = 0;
        }
        let n = buffer.len().min(self.pending.len() - self.at);
        buffer[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
        self.at += n;
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_reader::bursts::{GAP_MS, STILL_MS, assert_bursts};
    use crate::sound_reader::tests::{assert_late, assert_same_end, assert_whole, media, speech};
    use crate::sound_reader::wrong_time::{LATE_CLUSTERS, late_stretch, written};
    use std::sync::Arc;

    /// What captions hear of the media at `path` from `from_us` to `to_us`.
    fn heard(path: &Path, from_us: i64, to_us: i64) -> Vec<f32> {
        let mut sound = ClipSound::open(path, from_us, to_us).unwrap().unwrap();
        let mut heard = Vec::new();
        let mut buffer = [0f32; 4_096];
        while let Some(n) = sound.read(&mut buffer) {
            heard.extend_from_slice(&buffer[..n]);
        }
        assert!(sound.error.is_none(), "{:?}", sound.error);
        heard
    }

    /// Sound that starts after its file's picture is heard where the mixer plays it (#303).
    #[test]
    fn captions_hear_a_late_sound_where_it_is() {
        for from_us in [0, 60_000] {
            let heard = heard(&media("tone-late.mp4"), from_us, 1_200_000);
            assert_late("captions", &heard, from_us);
        }
    }

    /// After a gap in the sound too (#307).
    #[test]
    fn captions_hear_what_follows_a_gap_where_it_is() {
        let heard = heard(&media("bursts-gap.mp4"), 0, 2_900_000);
        assert_bursts("captions", &heard, &GAP_MS);
    }

    /// A time after the file's end does not cut the clip short (#333).
    #[test]
    fn captions_hear_a_stretch_with_a_wrong_time_where_it_belongs() {
        for cluster in LATE_CLUSTERS {
            let file = written(late_stretch(&media("bursts-gap.mkv"), cluster));
            let heard = heard(&file, 0, 2_900_000);
            assert_bursts(&format!("captions, cluster {cluster}"), &heard, &GAP_MS);
            std::fs::remove_file(file).ok();
        }
    }

    /// A file whose packets all have the time 0 is heard from its start (#334).
    #[test]
    fn captions_hear_a_sound_whose_times_stand_still() {
        let heard = heard(&media("bursts-still.mov"), 0, 1_400_000);
        assert_bursts("captions", &heard, &STILL_MS);
        assert!(heard.len().abs_diff(67_200) <= 1, "{} frames", heard.len());
    }

    /// And a clip from inside it, though a seek finds nothing there (#359).
    #[test]
    fn captions_hear_a_clip_from_inside_a_sound_whose_times_stand_still() {
        let heard = heard(&media("bursts-still.mov"), 600_000, 1_400_000);
        assert_bursts("captions", &heard, &[400.0]);
        assert!(heard.len().abs_diff(38_400) <= 1, "{} frames", heard.len());
    }

    #[test]
    fn captions_hear_a_damaged_sound_to_its_end() {
        let (whole, damaged) = speech();
        let heard_of = |file| heard(file, 0, 10_000_000);
        assert_same_end("captions", &heard_of(&damaged), &heard_of(&whole));
        std::fs::remove_file(damaged).ok();
    }

    /// Whisper makes words of silence, so it gets none.
    #[test]
    fn captions_hear_nothing_of_a_clip_that_ends_before_the_sound() {
        assert!(heard(&media("tone-late.mp4"), 0, 250_000).is_empty());
    }

    #[test]
    fn captions_hear_an_mp3_from_its_first_sound() {
        assert_whole("captions", &heard(&media("tone-32k.mp3"), 0, 2_000_000));
    }

    #[test]
    fn captions_hear_a_clip_from_inside_whole() {
        for from_us in (0..20).map(|i| 400_000 + i * 7_000) {
            let heard = heard(&media("tone-late.mp4"), from_us, from_us + 300_000);
            assert!(heard.len().abs_diff(14_400) <= 1, "{} frames", heard.len());
            assert_whole(&format!("captions from {from_us}"), &heard);
        }
    }

    #[test]
    fn a_full_chunk_is_cut_in_its_quietest_half_second_near_the_end() {
        let rate = SAMPLE_RATE as usize;
        let mut chunk = vec![0.5f32; CHUNK_SAMPLES];
        // Quiet from 9:40.0 to 9:41.0, outside the search before 9:30 louder still quiet.
        let quiet = CHUNK_SAMPLES - 20 * rate;
        chunk[quiet..quiet + rate].fill(0.0);
        chunk[CHUNK_SAMPLES - 40 * rate..CHUNK_SAMPLES - 39 * rate].fill(0.0);
        let cut = quietest_cut(&chunk);
        assert!(
            (quiet..quiet + rate).contains(&cut),
            "cut at {cut}, quiet from {quiet}"
        );
    }

    /// #210: each clip is heard from its own cleaned voice once that is ready, else from its
    /// original media (mobile `Transcriber.decode`); noise reduction is not heard, as on the
    /// phone; a clip without sound is left out, and one whose file is gone hears nothing.
    #[test]
    fn each_clip_is_heard_from_its_cleaned_voice_once_that_is_ready() {
        use clipra_model::{
            AudioSettings, ClipType, Layer, MediaKind, MediaRef, VoiceCleanup, VoiceEngine,
        };

        let root = std::env::temp_dir().join(format!("clipra-heard-{}", crate::library::new_id()));
        let cache = MediaCache::new(root.join("cache"));
        let made = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"sound").unwrap();
            path
        };
        let recorded = made(root.join("recorded.m4a"));
        let asset = |id: &str, path: &Path, has_audio: bool| MediaAsset {
            has_audio,
            ..MediaAsset::new(id, crate::import::file_uri(path), MediaKind::Video)
        };
        let half = VoiceCleanup {
            engine: VoiceEngine::RnNoise,
            strength: 0.5,
        };
        let waiting = VoiceCleanup {
            engine: VoiceEngine::RnNoise,
            strength: 0.3,
        };
        // Made for the media already: its mix at the default strength and at half, and two
        // noise reductions.
        let default_mix = made(cache.voice_mix("m", VoiceCleanup::default()));
        let half_mix = made(cache.voice_mix("m", half));
        made(cache.voice_gated("m", Some(half), 40));
        made(cache.voice_gated("m", None, 60));
        let clip = |id: &str, media: &str, voice_cleanup, noise_reduction| Clip {
            source: Some(MediaRef::new(media, 0, 1_000_000)),
            audio: AudioSettings {
                voice_cleanup,
                noise_reduction,
                ..AudioSettings::default()
            },
            ..Clip::new(id, ClipType::Video, 0, 1_000_000)
        };
        let mut project = Project::new("p", "Heard");
        project.media = vec![
            asset("m", &recorded, true),
            asset("s", &recorded, false),
            asset("g", &root.join("gone.m4a"), true),
        ];
        project.layers = vec![Layer {
            clips: vec![
                Arc::new(clip("plain", "m", None, None)),
                Arc::new(clip("cleaned", "m", Some(half), None)),
                Arc::new(clip("default", "m", Some(VoiceCleanup::default()), None)),
                Arc::new(clip("waiting", "m", Some(waiting), None)),
                Arc::new(clip("gated", "m", Some(half), Some(0.4))),
                Arc::new(clip("noise", "m", None, Some(0.6))),
                Arc::new(clip("silent", "s", Some(half), None)),
                Arc::new(clip("gone", "g", Some(half), None)),
            ],
            ..Layer::new("L1")
        }];
        let ids: Vec<String> = [
            "plain", "cleaned", "default", "waiting", "gated", "noise", "silent", "gone",
        ]
        .map(String::from)
        .to_vec();

        let heard: Vec<(&str, Option<PathBuf>)> = sources(&project, &ids, &cache)
            .into_iter()
            .map(|(clip, file)| (clip.id.as_str(), file))
            .collect();
        assert_eq!(
            heard,
            vec![
                ("plain", Some(recorded.clone())),
                ("cleaned", Some(half_mix.clone())),
                ("default", Some(default_mix)),
                ("waiting", Some(recorded.clone())),
                ("gated", Some(half_mix)),
                ("noise", Some(recorded)),
                ("gone", None),
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn chunks_take_the_carry_first() {
        let mut fed = 0usize;
        let mut source = |buffer: &mut [f32]| {
            if fed >= 5 {
                return None;
            }
            let n = buffer.len().min(2);
            buffer[..n].fill(1.0);
            fed += n;
            Some(n)
        };
        let chunk = next_chunk(&mut source, vec![7.0, 8.0]);
        assert_eq!(vec![7.0, 8.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0], chunk);
    }
}
