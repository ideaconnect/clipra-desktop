//! 16-bit PCM WAV: mono, the format of Clipra's cleaned voices (#39) and sound as the AI
//! features read it, one channel at 48 kHz (mobile `WavFile` and `MonoAudio`); and stereo, the
//! file a project that is only sound is exported to (#326).

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use clipra_audio::{SampleSink, SampleSource};
use clipra_media::{CHANNELS, MediaError, SAMPLE_RATE};

use crate::partial_file::PartialFile;
use crate::reversed::wav_header;
use crate::sound_reader::SoundReader;

const HEADER: usize = 44;
/// The header's bytes that its RIFF length counts besides the samples'.
const RIFF_REST: u32 = HEADER as u32 - 8;
const BUFFER: usize = 64 * 1024;

/// The bytes of `frames` frames of `channels` 16-bit samples, or an error when a WAV can't say
/// how long that is: its lengths, the header's part included, have 32 bits (6 h 12 min of stereo
/// at 48 kHz).
pub fn data_size(frames: u64, channels: u16) -> std::io::Result<u32> {
    frames
        .checked_mul(u64::from(channels) * 2)
        .and_then(|bytes| u32::try_from(bytes).ok())
        .filter(|bytes| bytes.checked_add(RIFF_REST).is_some())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "too long for a WAV file (4 GB)",
            )
        })
}

/// Writes 16-bit PCM WAV; the header is completed by [`WavWriter::finish`].
pub struct WavWriter {
    out: BufWriter<File>,
    sample_rate: u32,
    channels: u16,
    bytes: Vec<u8>,
    frames: u64,
}

impl WavWriter {
    /// A mono file.
    pub fn create(path: &Path, sample_rate: u32) -> std::io::Result<Self> {
        Self::with_channels(path, sample_rate, 1)
    }

    /// A stereo file, whose samples are interleaved (#326).
    pub fn create_stereo(path: &Path, sample_rate: u32) -> std::io::Result<Self> {
        Self::with_channels(path, sample_rate, 2)
    }

    fn with_channels(path: &Path, sample_rate: u32, channels: u16) -> std::io::Result<Self> {
        let mut out = BufWriter::with_capacity(BUFFER, File::create(path)?);
        out.write_all(&[0; HEADER])?;
        Ok(Self {
            out,
            sample_rate,
            channels,
            bytes: Vec::new(),
            frames: 0,
        })
    }

    /// The samples written so far, of each channel.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Writes `samples` (-1 to 1, clipped).
    pub fn write_samples(&mut self, samples: &[f32]) -> std::io::Result<()> {
        self.bytes.clear();
        for &s in samples {
            let v = (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            self.bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.out.write_all(&self.bytes)?;
        self.frames += (samples.len() / usize::from(self.channels)) as u64;
        Ok(())
    }

    /// Writes the header with the length and closes the file.
    pub fn finish(self) -> std::io::Result<()> {
        let mut file = self.out.into_inner().map_err(|e| e.into_error())?;
        // Longer than the header can say?
        data_size(self.frames, self.channels)?;
        let header = wav_header(self.sample_rate, self.channels, self.frames as usize);
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header)?;
        file.sync_all()
    }
}

/// A sink that keeps the first error and ignores what comes after it.
pub(crate) struct WavSink {
    pub writer: WavWriter,
    pub error: Option<std::io::Error>,
}

impl SampleSink for WavSink {
    fn write(&mut self, samples: &[f32]) {
        if self.error.is_none()
            && let Err(e) = self.writer.write_samples(samples)
        {
            self.error = Some(e);
        }
    }
}

/// Reads mono 16-bit PCM WAV as written by [`WavWriter::create`].
pub struct WavReader {
    input: BufReader<File>,
    sample_rate: u32,
    frames: u64,
    left: u64,
    bytes: Vec<u8>,
}

impl WavReader {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let invalid = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
        let mut input = BufReader::with_capacity(BUFFER, File::open(path)?);
        let mut riff = [0u8; 12];
        input.read_exact(&mut riff)?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return Err(invalid("not a WAV file"));
        }
        let mut rate = 0;
        loop {
            let mut chunk = [0u8; 8];
            input.read_exact(&mut chunk)?;
            let size = u32::from_le_bytes(chunk[4..8].try_into().expect("4 bytes")) as u64;
            match &chunk[0..4] {
                b"fmt " => {
                    let mut fmt = vec![0u8; size as usize];
                    input.read_exact(&mut fmt)?;
                    if fmt.len() < 16 {
                        return Err(invalid("a short fmt chunk"));
                    }
                    let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                    rate = u32::from_le_bytes(fmt[4..8].try_into().expect("4 bytes"));
                    let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                    if channels != 1 || bits != 16 {
                        return Err(invalid("expected mono 16-bit"));
                    }
                }
                b"data" => {
                    return Ok(Self {
                        input,
                        sample_rate: rate,
                        frames: size / 2,
                        left: size / 2,
                        bytes: Vec::new(),
                    });
                }
                _ => {
                    input.seek_relative(size as i64)?;
                }
            }
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Its length in samples.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// All of `path`'s samples.
    pub fn read_all(path: &Path) -> std::io::Result<Vec<f32>> {
        let mut reader = Self::open(path)?;
        let mut out = vec![0f32; reader.frames as usize];
        let mut n = 0;
        while n < out.len() {
            match reader.read(&mut out[n..]) {
                Some(r) => n += r,
                None => break,
            }
        }
        out.truncate(n);
        Ok(out)
    }
}

impl SampleSource for WavReader {
    fn read(&mut self, buffer: &mut [f32]) -> Option<usize> {
        if self.left == 0 || buffer.is_empty() {
            return (self.left > 0).then_some(0);
        }
        let n = (buffer.len() as u64).min(self.left) as usize;
        self.bytes.resize(n * 2, 0);
        if self.input.read_exact(&mut self.bytes).is_err() {
            self.left = 0;
            return None;
        }
        for (out, pair) in buffer.iter_mut().zip(self.bytes.as_chunks::<2>().0) {
            *out = f32::from(i16::from_le_bytes(*pair)) / 32768.0;
        }
        self.left -= n as u64;
        Some(n)
    }
}

/// Decodes `from_us` to `to_us` (`None`: the end) of the sound in `source`, mixed down to mono,
/// into `target` as WAV at 48 kHz (mobile `MonoAudio.write`). `on_progress` gets 0 to 1 of
/// `length_us` (the media's length, 0 when unknown). `Ok(false)` when the media has no sound or
/// `stopped` said so.
///
/// Gaps in the track are silent, so time lines up with the media from `from_us`. On purpose not as
/// on mobile, which fills them from 10 ms on: the mixer plays what is made of this file in place of
/// the media's own sound, so both take their gaps from [`SoundReader`] (#307).
pub fn write_mono(
    source: &Path,
    from_us: i64,
    to_us: Option<i64>,
    length_us: i64,
    target: &Path,
    on_progress: &mut dyn FnMut(f32),
    stopped: &dyn Fn() -> bool,
) -> Result<bool, MediaError> {
    let Some(mut reader) = SoundReader::open(source, from_us, to_us)? else {
        return Ok(false);
    };
    let part = PartialFile::beside(target)?;
    let mut writer = WavWriter::create(part.path(), SAMPLE_RATE)?;
    let span_us = to_us.unwrap_or(length_us) - from_us;
    let mut mono = Vec::new();
    let finished = loop {
        if stopped() {
            break false;
        }
        let Some(chunk) = reader.next().transpose()? else {
            break true;
        };
        let frames = chunk.samples.as_chunks::<CHANNELS>().0;
        mono.clear();
        mono.extend(
            frames
                .iter()
                .map(|frame| frame.iter().sum::<f32>() / CHANNELS as f32),
        );
        writer.write_samples(&mono)?;
        if span_us > 0 {
            let done_us = chunk.pts_us + chunk.duration_us() - from_us;
            on_progress((done_us as f32 / span_us as f32).clamp(0.0, 1.0));
        }
    };
    let any = writer.frames() > 0;
    writer.finish()?;
    if !finished || !any {
        return Ok(false);
    }
    part.keep()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::partial_file::tests::names_in;
    use crate::sound_reader::bursts::{GAP_MS, assert_bursts};
    use crate::sound_reader::tests::{assert_same_end, assert_whole, media, speech};
    use clipra_media::{Demuxer, StreamKind};

    #[test]
    fn writes_and_reads_back_mono_16_bit() {
        let dir = std::env::temp_dir().join(format!("clipra-wav-{}", crate::library::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.wav");
        let samples: Vec<f32> = (0..1000).map(|i| (i as f32 / 999.0) * 2.0 - 1.0).collect();
        let mut writer = WavWriter::create(&file, 48_000).unwrap();
        writer.write_samples(&samples[..400]).unwrap();
        writer.write_samples(&samples[400..]).unwrap();
        writer.finish().unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), 44 + 2000);
        let reader = WavReader::open(&file).unwrap();
        assert_eq!((reader.sample_rate(), reader.frames()), (48_000, 1000));
        let back = WavReader::read_all(&file).unwrap();
        assert_eq!(back.len(), 1000);
        for (a, b) in samples.iter().zip(&back) {
            assert!((a - b).abs() < 1e-4, "{a} came back as {b}");
        }
        // FFmpeg reads it as the same sound.
        let demuxer = Demuxer::open(&file).unwrap();
        assert!(demuxer.best_stream(StreamKind::Audio).is_some());
        std::fs::remove_dir_all(dir).ok();
    }

    /// A WAV's lengths have 32 bits: the longest sound that fits is refused one frame later.
    #[test]
    fn a_sound_too_long_for_a_wav_is_refused() {
        let most = u64::from(u32::MAX - 36);
        assert_eq!(data_size(most / 2, 1).unwrap(), (most / 2 * 2) as u32);
        assert!(data_size(most / 2 + 1, 1).is_err());
        assert_eq!(data_size(most / 4, 2).unwrap(), (most / 4 * 4) as u32);
        assert!(data_size(most / 4 + 1, 2).is_err());
        assert!(data_size(u64::MAX, 2).is_err());
        // 6 h 12 min of stereo at 48 kHz fit, 6 h 13 min don't.
        assert!(data_size(48_000 * 60 * 372, 2).is_ok());
        assert!(data_size(48_000 * 60 * 373, 2).is_err());
    }

    /// The WAV that voice cleanup starts from, made of the sound of `file`.
    fn written(file: &Path) -> Vec<f32> {
        let dir = std::env::temp_dir().join(format!("clipra-mono-{}", crate::library::new_id()));
        let target = dir.join("mono.wav");
        assert!(write_mono(file, 0, None, 0, &target, &mut |_| {}, &|| false).unwrap());
        let samples = WavReader::read_all(&target).unwrap();
        std::fs::remove_dir_all(dir).ok();
        samples
    }

    /// It begins with an MP3's first sound, not with the encoder's padding (#305).
    #[test]
    fn an_mp3_is_written_from_its_first_sound() {
        assert_whole("the WAV", &written(&media("tone-32k.mp3")));
    }

    /// The mixer plays it in place of the media's sound, so a gap is as long in both (#307).
    #[test]
    fn a_gap_is_written_as_silence() {
        let heard = written(&media("bursts-gap.mp4"));
        assert_bursts("the WAV", &heard, &GAP_MS);
    }

    #[test]
    fn a_damaged_sound_is_written_to_its_end() {
        let (whole, damaged) = speech();
        assert_same_end("the WAV", &written(&damaged), &written(&whole));
        std::fs::remove_file(damaged).ok();
    }

    #[test]
    fn the_tone_decodes_to_mono_at_48_khz() {
        let tone =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/tone-440-44k.m4a");
        let dir = std::env::temp_dir().join(format!("clipra-mono-{}", crate::library::new_id()));
        let target = dir.join("tone.wav");
        let mut last = 0.0;
        assert!(
            write_mono(
                &tone,
                0,
                None,
                1_000_000,
                &target,
                &mut |p| last = p,
                &|| false
            )
            .unwrap()
        );
        let reader = WavReader::open(&target).unwrap();
        assert_eq!(reader.sample_rate(), 48_000);
        // About a second, as the media is.
        assert!(
            (46_000..50_000).contains(&reader.frames()),
            "{}",
            reader.frames()
        );
        assert!(last > 0.9);
        let samples = WavReader::read_all(&target).unwrap();
        let peak = samples[10_000..30_000]
            .iter()
            .fold(0f32, |p, s| p.max(s.abs()));
        // The sine of amplitude 1/8.
        assert!((peak - 0.125).abs() < 0.01, "{peak}");
        assert_eq!(names_in(&dir), ["tone.wav"]);
        std::fs::remove_dir_all(dir).ok();
    }

    /// Two Clipra windows can write one media's sound at once (#308): here the second starts and
    /// ends while the first is writing.
    #[test]
    fn a_sound_written_while_another_writes_it_leaves_both_whole() {
        let tone =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/tone-440-44k.m4a");
        let dir = std::env::temp_dir().join(format!("clipra-mono-{}", crate::library::new_id()));
        let write = |target: &Path, on_progress: &mut dyn FnMut(f32)| {
            write_mono(&tone, 0, None, 1_000_000, target, on_progress, &|| false)
        };
        let alone = dir.join("alone.wav");
        assert!(write(&alone, &mut |_| {}).unwrap());

        let target = dir.join("tone.wav");
        let mut second = None;
        let first = write(&target, &mut |_| {
            second.get_or_insert_with(|| write(&target, &mut |_| {}).unwrap());
        });
        assert_eq!(second, Some(true));
        assert!(first.unwrap());
        let (got, want) = (std::fs::read(&target), std::fs::read(&alone));
        assert!(got.unwrap() == want.unwrap(), "not the sound made alone");
        assert_eq!(names_in(&dir), ["alone.wav", "tone.wav"]);
        std::fs::remove_dir_all(dir).ok();
    }
}
