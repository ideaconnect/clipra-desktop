//! Mono 16-bit PCM WAV, the format of Clipra's cleaned voices (#39), and sound as the AI
//! features read it: one channel at 48 kHz (mobile `WavFile` and `MonoAudio`).

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use clipra_audio::{SampleSink, SampleSource};
use clipra_media::{AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind};

use crate::partial_file::PartialFile;

const HEADER: usize = 44;
const BUFFER: usize = 64 * 1024;

/// Writes mono 16-bit PCM WAV; the header is completed by [`WavWriter::finish`].
pub struct WavWriter {
    out: BufWriter<File>,
    sample_rate: u32,
    bytes: Vec<u8>,
    frames: u64,
}

impl WavWriter {
    pub fn create(path: &Path, sample_rate: u32) -> std::io::Result<Self> {
        let mut out = BufWriter::with_capacity(BUFFER, File::create(path)?);
        out.write_all(&[0; HEADER])?;
        Ok(Self {
            out,
            sample_rate,
            bytes: Vec::new(),
            frames: 0,
        })
    }

    /// The samples written so far.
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
        self.frames += samples.len() as u64;
        Ok(())
    }

    /// Writes the header with the length and closes the file.
    pub fn finish(self) -> std::io::Result<()> {
        let mut file = self.out.into_inner().map_err(|e| e.into_error())?;
        let data = (self.frames * 2) as u32;
        let rate = self.sample_rate;
        let mut header = Vec::with_capacity(HEADER);
        header.extend_from_slice(b"RIFF");
        header.extend_from_slice(&(36 + data).to_le_bytes());
        header.extend_from_slice(b"WAVE");
        header.extend_from_slice(b"fmt ");
        header.extend_from_slice(&16u32.to_le_bytes());
        header.extend_from_slice(&1u16.to_le_bytes());
        header.extend_from_slice(&1u16.to_le_bytes());
        header.extend_from_slice(&rate.to_le_bytes());
        header.extend_from_slice(&(rate * 2).to_le_bytes());
        header.extend_from_slice(&2u16.to_le_bytes());
        header.extend_from_slice(&16u16.to_le_bytes());
        header.extend_from_slice(b"data");
        header.extend_from_slice(&data.to_le_bytes());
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

/// Reads mono 16-bit PCM WAV as written by [`WavWriter`].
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
/// into `target` as WAV at 48 kHz (mobile `MonoAudio.write`). Gaps in the track stay silent, so
/// time lines up with the media from `from_us`. `on_progress` gets 0 to 1 of `length_us` (the
/// media's length, 0 when unknown). `Ok(false)` when the media has no sound or `stopped` said so.
pub fn write_mono(
    source: &Path,
    from_us: i64,
    to_us: Option<i64>,
    length_us: i64,
    target: &Path,
    on_progress: &mut dyn FnMut(f32),
    stopped: &dyn Fn() -> bool,
) -> Result<bool, MediaError> {
    std::fs::create_dir_all(target.parent().expect("a cache folder"))?;
    let mut demuxer = Demuxer::open(source)?;
    let Some(stream) = demuxer.best_stream(StreamKind::Audio) else {
        return Ok(false);
    };
    let mut decoder = AudioDecoder::new(&demuxer, stream)?;
    if from_us > 0 {
        demuxer.seek(stream, from_us)?;
    }
    let part = PartialFile::beside(target)?;
    let mut writer = WavWriter::create(part.path(), SAMPLE_RATE)?;
    let rate = SAMPLE_RATE as i64;
    let span_us = to_us.unwrap_or(length_us) - from_us;
    let mut mono = Vec::new();
    let mut eof = false;
    let finished = loop {
        if stopped() {
            break false;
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
        let chunk = match decoder.receive() {
            Ok(Some(chunk)) => chunk,
            Ok(None) => continue,
            Err(MediaError::Eof) => break true,
            Err(e) => return Err(e),
        };
        let start = chunk.pts_us;
        let end = start + chunk.duration_us();
        if end <= from_us {
            continue;
        }
        if to_us.is_some_and(|t| start >= t) {
            break true;
        }
        let frames = chunk.frames();
        let first = ((from_us - start).max(0) * rate / 1_000_000) as usize;
        let last = to_us.map_or(frames, |t| {
            (((t - start) * rate / 1_000_000) as usize).min(frames)
        });
        if last <= first {
            continue;
        }
        // A gap of more than 10 ms in the track: silence, so time keeps lining up.
        let expected = ((start - from_us).max(0) * rate / 1_000_000) as u64;
        let written = writer.frames();
        if expected > written + (rate / 100) as u64 {
            let silence = vec![0f32; (expected - written) as usize];
            writer.write_samples(&silence)?;
        }
        mono.clear();
        mono.extend(
            chunk.samples[first * CHANNELS..last * CHANNELS]
                .as_chunks::<CHANNELS>()
                .0
                .iter()
                .map(|frame| frame.iter().sum::<f32>() / CHANNELS as f32),
        );
        writer.write_samples(&mono)?;
        if span_us > 0 {
            on_progress((((end - from_us) as f32) / span_us as f32).clamp(0.0, 1.0));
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
    use crate::sound_reader::tests::{assert_whole, media};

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

    /// The WAV that voice cleanup starts from begins with an MP3's first sound, not with the
    /// encoder's padding (#305).
    #[test]
    fn an_mp3_is_written_from_its_first_sound() {
        let dir = std::env::temp_dir().join(format!("clipra-mono-{}", crate::library::new_id()));
        let target = dir.join("tone.wav");
        let file = media("tone-32k.mp3");
        assert!(write_mono(&file, 0, None, 0, &target, &mut |_| {}, &|| false).unwrap());
        assert_whole("the WAV", &WavReader::read_all(&target).unwrap());
        std::fs::remove_dir_all(dir).ok();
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
