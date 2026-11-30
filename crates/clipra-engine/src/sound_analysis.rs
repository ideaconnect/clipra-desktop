//! Sound analysis of a media (mobile `SoundAnalyzer`, `Loudness`): where it speaks and where its
//! beats are (#40), worked out once and kept in the cache in the mobile formats, and its loudness
//! for normalization (#37). Nothing leaves the machine.

use std::ops::RangeInclusive;
use std::path::Path;

use clipra_audio::{BeatDetector, Beats, LoudnessMeter, SpeechDetector};
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind};

use crate::cache::MediaCache;

/// Decodes the sound of `path` from `from_us` to `to_us` (media time; `None` for the end) and
/// hands it over in stereo 48 kHz blocks. `Ok(false)` when there is no sound.
fn decode(
    path: &Path,
    from_us: i64,
    to_us: Option<i64>,
    mut add: impl FnMut(&[f32]),
) -> Result<bool, MediaError> {
    let mut demuxer = Demuxer::open(path)?;
    let Some(stream) = demuxer.best_stream(StreamKind::Audio) else {
        return Ok(false);
    };
    let mut decoder = AudioDecoder::new(&demuxer, stream)?;
    if from_us > 0 {
        demuxer.seek(stream, from_us)?;
    }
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
                let start = chunk.pts_us;
                let end = start + chunk.duration_us();
                if end <= from_us {
                    continue;
                }
                if to_us.is_some_and(|t| start >= t) {
                    return Ok(true);
                }
                let frames = chunk.frames();
                let rate = SAMPLE_RATE as i64;
                let first = ((from_us - start).max(0) * rate / 1_000_000) as usize;
                let last = to_us.map_or(frames, |t| {
                    (((t - start) * rate / 1_000_000) as usize).min(frames)
                });
                if last > first {
                    add(&chunk.samples[first * CHANNELS..last * CHANNELS]);
                }
            }
            Ok(None) => {}
            Err(MediaError::Eof) => return Ok(true),
            Err(e) => return Err(e),
        }
    }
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
    let file = cache.speech(media_id);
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
    write(&file, &text.join("\n"))?;
    Ok(Some(found))
}

/// The beats of `media_id` (at `path`): from the cache, or found now and kept. `None` without
/// sound; no beats (and 0 BPM) without a steady pulse.
pub fn beats(cache: &MediaCache, media_id: &str, path: &Path) -> Result<Option<Beats>, MediaError> {
    let file = cache.beats(media_id);
    if let Ok(text) = std::fs::read_to_string(&file) {
        let mut lines = text.lines();
        let bpm = lines
            .next()
            .and_then(|l| l.parse::<f32>().ok())
            .unwrap_or(0.0);
        let times_us = lines.filter_map(|l| l.parse::<i64>().ok()).collect();
        return Ok(Some(Beats { times_us, bpm }));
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
    write(&file, &lines.join("\n"))?;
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
    std::fs::create_dir_all(file.parent().expect("a cache folder"))?;
    let mut part = file.as_os_str().to_owned();
    part.push(".part");
    std::fs::write(&part, text)?;
    std::fs::rename(&part, file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_tone_is_loud_and_steady_and_cached() {
        let tone =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/tone-440-44k.m4a");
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
