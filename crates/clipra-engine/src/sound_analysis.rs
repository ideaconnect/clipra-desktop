//! Sound analysis of a media (mobile `SoundAnalyzer`, `Loudness`): where it speaks and where its
//! beats are (#40), worked out once and kept in the cache in the mobile formats, and its loudness
//! for normalization (#37). Nothing leaves the machine. [`SoundAnalyzer`] finds them in the
//! background for the clips that need them.

use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub use clipra_audio::Beats;
use clipra_audio::{BeatDetector, LoudnessMeter, SpeechDetector};
use clipra_media::{CHANNELS, MediaError, SAMPLE_RATE};
use clipra_model::{Clip, ClipType, MediaAsset, Project};

use crate::cache::{MediaCache, remove_old};
use crate::import::uri_path;
use crate::jobs::{Jobs, Priority};
use crate::partial_file::PartialFile;
use crate::sound_reader::SoundReader;

/// Decodes the sound of `path` from `from_us` to `to_us` (media time; `None` for the end) and
/// hands it over in stereo 48 kHz blocks. `Ok(false)` when there is no sound.
fn decode(
    path: &Path,
    from_us: i64,
    to_us: Option<i64>,
    mut add: impl FnMut(&[f32]),
) -> Result<bool, MediaError> {
    let Some(reader) = SoundReader::open(path, from_us, to_us)? else {
        return Ok(false);
    };
    for chunk in reader {
        add(&chunk?.samples);
    }
    Ok(true)
}

fn mono(stereo: &[f32]) -> Vec<f32> {
    stereo
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[l, r]| 0.5 * (l + r))
        .collect()
}

/// Where `media_id` speaks, when [`speech`] has found it before; `None` until then.
pub fn cached_speech(cache: &MediaCache, media_id: &str) -> Option<Vec<RangeInclusive<i64>>> {
    let text = std::fs::read_to_string(cache.speech(media_id)).ok()?;
    Some(
        text.lines()
            .filter_map(|line| {
                let mut parts = line.split(' ').filter_map(|p| p.parse::<i64>().ok());
                Some(parts.next()?..=parts.next()?)
            })
            .collect(),
    )
}

/// Where `media_id` (at `path`) speaks, in microseconds of the media: from the cache, or found
/// now and kept. `None` without sound.
pub fn speech(
    cache: &MediaCache,
    media_id: &str,
    path: &Path,
) -> Result<Option<Vec<RangeInclusive<i64>>>, MediaError> {
    if let Some(found) = cached_speech(cache, media_id) {
        return Ok(Some(found));
    }
    let mut detector = SpeechDetector::new(SAMPLE_RATE);
    if !decode(path, 0, None, |block| detector.add(&mono(block)))? {
        return Ok(None);
    }
    // Inclusive ranges, as the mobile file has them.
    let found: Vec<RangeInclusive<i64>> = detector
        .segments()
        .into_iter()
        .map(|r| r.start..=r.end - 1)
        .collect();
    let text: Vec<String> = found
        .iter()
        .map(|r| format!("{} {}", r.start(), r.end()))
        .collect();
    write(&cache.speech(media_id), &text.join("\n"))?;
    remove_old(&cache.old_speech(media_id));
    Ok(Some(found))
}

/// The beats of `media_id`, when [`beats`] has found them before; `None` until then (mobile
/// `SoundAnalyzer.readBeats`).
pub fn cached_beats(cache: &MediaCache, media_id: &str) -> Option<Beats> {
    let text = std::fs::read_to_string(cache.beats(media_id)).ok()?;
    let mut lines = text.lines();
    let bpm = lines.next()?.parse::<f32>().ok()?;
    let times_us = lines.filter_map(|l| l.parse::<i64>().ok()).collect();
    Some(Beats { times_us, bpm })
}

/// The beats of `media_id` (at `path`): from the cache, or found now and kept. `None` without
/// sound; no beats (and 0 BPM) without a steady pulse.
pub fn beats(cache: &MediaCache, media_id: &str, path: &Path) -> Result<Option<Beats>, MediaError> {
    if let Some(found) = cached_beats(cache, media_id) {
        return Ok(Some(found));
    }
    let mut detector = BeatDetector::new(SAMPLE_RATE);
    if !decode(path, 0, None, |block| detector.add(&mono(block)))? {
        return Ok(None);
    }
    let found = detector.beats().unwrap_or(Beats {
        times_us: Vec::new(),
        bpm: 0.0,
    });
    let mut lines = vec![found.bpm.to_string()];
    lines.extend(found.times_us.iter().map(|t| t.to_string()));
    write(&cache.beats(media_id), &lines.join("\n"))?;
    remove_old(&cache.old_beats(media_id));
    Ok(Some(found))
}

/// Integrated loudness (LUFS) and true peak (dBTP) of `from_us` to `to_us` of the sound in
/// `path`, as the export plays it (stereo; a mono sound counts on both channels, as BS.1770 adds
/// them up). `None` when the stretch is silent or there is no sound.
pub fn loudness(path: &Path, from_us: i64, to_us: i64) -> Result<Option<(f32, f32)>, MediaError> {
    let mut meter = LoudnessMeter::new(SAMPLE_RATE, CHANNELS);
    let mut pcm = Vec::new();
    if !decode(path, from_us, Some(to_us), |block| {
        pcm.clear();
        pcm.extend(
            block
                .iter()
                .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16),
        );
        meter.add(&pcm);
    })? {
        return Ok(None);
    }
    Ok(meter
        .integrated_lufs()
        .map(|lufs| (lufs as f32, meter.true_peak_db() as f32)))
}

fn write(file: &Path, text: &str) -> Result<(), MediaError> {
    let part = PartialFile::beside(file)?;
    std::fs::write(part.path(), text)?;
    part.keep()?;
    Ok(())
}

/// Where the project's media speak and where their beats are (#40), found in the background
/// for the clips that need them and kept in the cache (mobile `SoundAnalyzer`). Each find makes
/// the cache's voice version change, so the preview picks it up.
pub struct SoundAnalyzer {
    cache: MediaCache,
    /// Media that have no sound or can't be read, since the app started: not tried again.
    unreadable: Mutex<HashSet<String>>,
}

impl SoundAnalyzer {
    pub fn new(cache: MediaCache) -> Self {
        Self {
            cache,
            unreadable: Mutex::default(),
        }
    }

    /// The speech of `asset`, in microseconds of the media, once found.
    pub fn speech(&self, asset: &MediaAsset) -> Option<Vec<RangeInclusive<i64>>> {
        cached_speech(&self.cache, &asset.id)
    }

    /// The beats of `asset`, in microseconds of the media, once found.
    pub fn beats(&self, asset: &MediaAsset) -> Option<Beats> {
        cached_beats(&self.cache, &asset.id)
    }

    /// The media whose speech the project's ducking needs and that is not known: every voice
    /// that ducks the others, and, once a clip ducks under all speech, every other clip with
    /// sound (mobile `requestSpeech` and the export's `prepareVoices`). A clip at volume 0
    /// neither ducks nor asks for ducking. One on a muted layer counts, so that its speech is
    /// ready when the layer is turned on again.
    pub fn speech_wanted<'a>(&self, project: &'a Project) -> Vec<&'a MediaAsset> {
        let clips: Vec<&Clip> = project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| c.audio.volume > 0.0)
            .collect();
        let under_all = clips.iter().any(|c| c.audio.duck_under_speech.is_some());
        let mut wanted: Vec<&MediaAsset> = Vec::new();
        for clip in clips {
            let ducks_others = clip.audio.ducking.is_some();
            let heard_by_music = under_all && clip.audio.duck_under_speech.is_none();
            if !ducks_others && !heard_by_music {
                continue;
            }
            let Some(asset) = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
            else {
                continue;
            };
            if !asset.has_audio && clip.r#type != ClipType::Audio {
                continue;
            }
            if self.speech(asset).is_none() && !wanted.iter().any(|a| a.id == asset.id) {
                wanted.push(asset);
            }
        }
        wanted
    }

    /// The media of the clips with beat markers on whose beats are not known.
    pub fn beats_wanted<'a>(&self, project: &'a Project) -> Vec<&'a MediaAsset> {
        let mut wanted: Vec<&MediaAsset> = Vec::new();
        for clip in project.layers.iter().flat_map(|l| &l.clips) {
            if !clip.audio.beats {
                continue;
            }
            let Some(asset) = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
            else {
                continue;
            };
            if !asset.has_audio && clip.r#type != ClipType::Audio {
                continue;
            }
            if self.beats(asset).is_none() && !wanted.iter().any(|a| a.id == asset.id) {
                wanted.push(asset);
            }
        }
        wanted
    }

    /// Finds, on `jobs`, the speech and the beats `project` needs and doesn't have.
    pub fn request(self: &Arc<Self>, jobs: &Jobs, project: &Project) {
        for asset in self.speech_wanted(project) {
            if self.is_unreadable(&asset.id) {
                continue;
            }
            let (this, asset) = (self.clone(), asset.clone());
            jobs.add(
                format!("speech-{}", asset.id),
                Priority::Background,
                move || {
                    this.prepare_speech(&asset);
                },
            );
        }
        for asset in self.beats_wanted(project) {
            if self.is_unreadable(&asset.id) {
                continue;
            }
            let (this, asset) = (self.clone(), asset.clone());
            jobs.add(
                format!("beats-{}", asset.id),
                Priority::Background,
                move || {
                    this.prepare_beats(&asset);
                },
            );
        }
    }

    /// Finds the speech of every media `project` needs it of now (the export).
    pub fn prepare(&self, project: &Project, stopped: &dyn Fn() -> bool) {
        for asset in self.speech_wanted(project) {
            if stopped() {
                return;
            }
            self.prepare_speech(asset);
        }
    }

    /// Finds the speech now unless it is known; `None` without sound or when it can't be read.
    pub fn prepare_speech(&self, asset: &MediaAsset) -> Option<Vec<RangeInclusive<i64>>> {
        if let Some(known) = self.speech(asset) {
            return Some(known);
        }
        let path = uri_path(&asset.uri).filter(|p| p.is_file())?;
        let found = self.found(asset, speech(&self.cache, &asset.id, &path));
        if found.is_some() {
            self.cache.voice_ready();
        }
        found
    }

    /// Finds the beats now unless they are known; `None` without sound or when it can't be
    /// read.
    pub fn prepare_beats(&self, asset: &MediaAsset) -> Option<Beats> {
        if let Some(known) = self.beats(asset) {
            return Some(known);
        }
        let path = uri_path(&asset.uri).filter(|p| p.is_file())?;
        let found = self.found(asset, beats(&self.cache, &asset.id, &path));
        if found.is_some() {
            self.cache.voice_ready();
        }
        found
    }

    fn found<T>(&self, asset: &MediaAsset, result: Result<Option<T>, MediaError>) -> Option<T> {
        match result {
            Ok(Some(found)) => Some(found),
            Ok(None) => {
                self.unreadable.lock().unwrap().insert(asset.id.clone());
                None
            }
            Err(e) => {
                log::warn!("can't analyse the sound of {}: {e}", asset.id);
                self.unreadable.lock().unwrap().insert(asset.id.clone());
                None
            }
        }
    }

    fn is_unreadable(&self, media_id: &str) -> bool {
        self.unreadable.lock().unwrap().contains(media_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_reader::bursts::{GAP_MS, STILL_MS, assert_bursts};
    use crate::sound_reader::tests::{assert_late, assert_same_end, assert_whole, media};

    /// What the detectors and the loudness meter get of the media at `path`, as mono.
    fn heard(path: &Path, from_us: i64, to_us: Option<i64>) -> Vec<f32> {
        let mut heard = Vec::new();
        assert!(decode(path, from_us, to_us, |block| heard.extend(mono(block))).unwrap());
        heard
    }

    /// Sound that starts after its file's picture is found where the mixer plays it (#303).
    #[test]
    fn a_late_sound_is_analysed_where_it_is() {
        for from_us in [0, 60_000] {
            let heard = heard(&media("tone-late.mp4"), from_us, None);
            assert_late("the analysis", &heard, from_us);
        }
    }

    /// After a gap in the sound too (#307).
    #[test]
    fn what_follows_a_gap_is_analysed_where_it_is() {
        let heard = heard(&media("bursts-gap.mp4"), 0, None);
        assert_bursts("the analysis", &heard, &GAP_MS);
    }

    /// A file whose packets all have the time 0 is heard from its start (#334).
    #[test]
    fn a_sound_whose_times_stand_still_is_analysed() {
        let heard = heard(&media("bursts-still.mov"), 0, Some(1_400_000));
        assert_bursts("the analysis", &heard, &STILL_MS);
        assert!(heard.len().abs_diff(67_200) <= 1, "{} frames", heard.len());
    }

    /// And a clip from inside it, though a seek finds nothing there (#359).
    #[test]
    fn a_clip_from_inside_a_sound_whose_times_stand_still_is_analysed() {
        let heard = heard(&media("bursts-still.mov"), 600_000, Some(1_400_000));
        assert_bursts("the analysis", &heard, &[400.0]);
        assert!(heard.len().abs_diff(38_400) <= 1, "{} frames", heard.len());
    }

    #[test]
    fn a_damaged_sound_is_analysed_to_its_end() {
        let (whole, damaged) = crate::sound_reader::tests::speech();
        let heard_of = |file| heard(file, 0, None);
        assert_same_end("the analysis", &heard_of(&damaged), &heard_of(&whole));
        std::fs::remove_file(damaged).ok();
    }

    #[test]
    fn an_mp3_is_analysed_from_its_first_sound() {
        assert_whole("the analysis", &heard(&media("tone-32k.mp3"), 0, None));
    }

    #[test]
    fn a_clip_from_inside_is_analysed_whole() {
        for from_us in (0..20).map(|i| 400_000 + i * 7_000) {
            let heard = heard(&media("tone-late.mp4"), from_us, Some(from_us + 300_000));
            assert!(heard.len().abs_diff(14_400) <= 1, "{} frames", heard.len());
            assert_whole(&format!("the analysis from {from_us}"), &heard);
        }
    }

    #[test]
    fn the_tone_is_loud_and_steady_and_cached() {
        let tone = media("tone-440-44k.m4a");
        // A sine of amplitude 1/8 on both channels: mean square 1/128 per channel, summed over the
        // two (BS.1770), K-weighting about 0 dB at 440 Hz: -0.691 + 10 log10(2/128) = -18.75 LUFS.
        let (lufs, peak) = loudness(&tone, 0, 1_000_000).unwrap().unwrap();
        assert!((lufs + 18.75).abs() < 0.3, "{lufs} LUFS");
        // The peak of the whole file includes the AAC encoder's start and end transients; in the
        // middle it is the sine's own -18 dBFS.
        assert!(peak > -19.0 && peak < -10.0, "{peak} dBTP");
        let (_, middle_peak) = loudness(&tone, 200_000, 800_000).unwrap().unwrap();
        assert!(
            (middle_peak + 18.06).abs() < 1.0,
            "{middle_peak} dBTP in the middle"
        );

        let root =
            std::env::temp_dir().join(format!("clipra-analysis-{}", crate::library::new_id()));
        let cache = MediaCache::new(&root);
        let found = speech(&cache, "tone", &tone).unwrap().unwrap();
        assert!(cache.speech("tone").exists());
        assert_eq!(speech(&cache, "tone", &tone).unwrap().unwrap(), found);
        let b = beats(&cache, "tone", &tone).unwrap().unwrap();
        assert_eq!(beats(&cache, "tone", &tone).unwrap().unwrap(), b);
        std::fs::remove_dir_all(root).ok();
    }
}
