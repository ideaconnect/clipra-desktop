//! Voiceover recording (#41, spec section 11; the desktop version of the mobile
//! `VoiceRecorder`): the system's default input device, or one the user picked, recorded as AAC
//! into an `.m4a`, with the loudest level since the meter last looked.
//!
//! The microphone is opened and read on a thread of its own (an input stream stays on the
//! thread that made it); the caller keeps a [`Recording`] and stops or cancels it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use clipra_audio::AudioInput;
use clipra_media::{AudioEncoder, CHANNELS, MediaError, Muxer, SAMPLE_RATE};

/// The meter's floor: silence, in dBFS (mobile `Recording.SILENCE_DB`).
pub const SILENCE_DB: f32 = -60.0;

/// The voiceover's AAC bitrate: speech, in stereo as the engine's encoder writes it.
const BITRATE: i64 = 128_000;

/// A peak amplitude (0 to 1 of full scale) in dBFS, no lower than [`SILENCE_DB`] (mobile
/// `Recording.levelDb`, which takes 16-bit amplitudes).
pub fn level_db(amplitude: f32) -> f32 {
    if amplitude <= 0.0 || amplitude.is_nan() {
        return SILENCE_DB;
    }
    (20.0 * amplitude.log10()).clamp(SILENCE_DB, 0.0)
}

/// Why a recording couldn't start.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// No input device, or it couldn't be opened.
    #[error("the microphone can't be opened: {0}")]
    Microphone(String),
    #[error("the recording can't be written: {0}")]
    File(#[from] MediaError),
}

/// A voiceover being recorded into its file.
pub struct Recording {
    file: PathBuf,
    stop: Arc<AtomicBool>,
    /// The loudest sample since the meter last looked, as `f32` bits (non-negative floats order
    /// as their bits do, so `fetch_max` keeps the loudest).
    peak: Arc<AtomicU32>,
    samples: Arc<AtomicI64>,
    thread: Option<JoinHandle<Result<i64, MediaError>>>,
    /// The input device recording.
    pub device_name: String,
}

impl Recording {
    /// The names of the input devices, the system's default first.
    pub fn devices() -> Vec<String> {
        AudioInput::devices()
    }

    /// Starts recording into `file` (an `.m4a`; its folder is made) from the input device
    /// called `device`, or the default one.
    pub fn start(file: PathBuf, device: Option<String>) -> Result<Self, RecordError> {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU32::new(0));
        let samples = Arc::new(AtomicI64::new(0));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String, RecordError>>();
        let thread = {
            let (file, stop, peak, samples) =
                (file.clone(), stop.clone(), peak.clone(), samples.clone());
            std::thread::Builder::new()
                .name("voiceover".into())
                .spawn(move || {
                    let input = match AudioInput::open(device.as_deref()) {
                        Ok(input) => input,
                        Err(e) => {
                            ready_tx
                                .send(Err(RecordError::Microphone(e.to_string())))
                                .ok();
                            return Ok(0);
                        }
                    };
                    let mut sink = match Sink::create(&file) {
                        Ok(sink) => sink,
                        Err(e) => {
                            ready_tx.send(Err(RecordError::File(e))).ok();
                            return Ok(0);
                        }
                    };
                    ready_tx.send(Ok(input.device_name.clone())).ok();
                    let mut take = |chunk: Vec<f32>| -> Result<(), MediaError> {
                        let loudest = chunk.iter().fold(0f32, |m, s| m.max(s.abs()));
                        peak.fetch_max(loudest.to_bits(), Ordering::Relaxed);
                        samples.fetch_add(chunk.len() as i64, Ordering::Relaxed);
                        sink.push(&chunk)
                    };
                    while !stop.load(Ordering::Relaxed) {
                        match input.chunks().recv_timeout(Duration::from_millis(20)) {
                            Ok(chunk) => take(chunk)?,
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    // What the device delivered before it stopped is kept.
                    input.pause();
                    while let Ok(chunk) = input.chunks().try_recv() {
                        take(chunk)?;
                    }
                    drop(input);
                    sink.finish()?;
                    Ok(samples.load(Ordering::Relaxed))
                })
                .map_err(|e| RecordError::Microphone(e.to_string()))?
        };
        match ready_rx.recv() {
            Ok(Ok(device_name)) => Ok(Self {
                file,
                stop,
                peak,
                samples,
                thread: Some(thread),
                device_name,
            }),
            Ok(Err(e)) => {
                thread.join().ok();
                std::fs::remove_file(&file).ok();
                Err(e)
            }
            Err(_) => {
                thread.join().ok();
                std::fs::remove_file(&file).ok();
                Err(RecordError::Microphone("the recording stopped".into()))
            }
        }
    }

    /// The loudest moment since the last call, in dBFS; [`SILENCE_DB`] for silence.
    pub fn peak_db(&self) -> f32 {
        level_db(f32::from_bits(self.peak.swap(0, Ordering::Relaxed)))
    }

    /// How long has been recorded.
    pub fn elapsed_us(&self) -> i64 {
        self.samples.load(Ordering::Relaxed) * 1_000_000 / SAMPLE_RATE as i64
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Stops and finishes the file: the file, or `None` when nothing was recorded or it
    /// couldn't be written (it is deleted then).
    pub fn stop(mut self) -> Option<PathBuf> {
        let recorded = self.finish();
        match recorded {
            Ok(samples) if samples > 0 => Some(self.file.clone()),
            other => {
                if let Err(e) = other {
                    log::warn!("voiceover {}: {e}", self.file.display());
                }
                std::fs::remove_file(&self.file).ok();
                None
            }
        }
    }

    /// Stops and throws the recording away.
    pub fn cancel(mut self) {
        self.finish().ok();
        std::fs::remove_file(&self.file).ok();
    }

    fn finish(&mut self) -> Result<i64, MediaError> {
        self.stop.store(true, Ordering::Relaxed);
        match self.thread.take() {
            Some(thread) => thread
                .join()
                .unwrap_or_else(|_| Err(MediaError::Unsupported("the recorder failed".into()))),
            None => Ok(0),
        }
    }
}

impl Drop for Recording {
    /// A recording neither stopped nor cancelled is thrown away.
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.finish().ok();
            std::fs::remove_file(&self.file).ok();
        }
    }
}

/// Mono 48 kHz samples into an AAC `.m4a` (the engine's stereo encoder, both sides the same).
pub struct Sink {
    encoder: AudioEncoder,
    muxer: Option<Muxer>,
    stream: usize,
    stereo: Vec<f32>,
}

impl Sink {
    pub fn create(path: &Path) -> Result<Self, MediaError> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let encoder = AudioEncoder::open(BITRATE)?;
        let mut muxer = Muxer::create(path)?;
        let stream = muxer.add_audio(&encoder)?;
        muxer.start()?;
        Ok(Self {
            encoder,
            muxer: Some(muxer),
            stream,
            stereo: Vec::new(),
        })
    }

    /// Adds mono samples.
    pub fn push(&mut self, mono: &[f32]) -> Result<(), MediaError> {
        self.stereo.clear();
        self.stereo
            .extend(mono.iter().flat_map(|&s| std::iter::repeat_n(s, CHANNELS)));
        self.encoder.push(&self.stereo)?;
        self.write_ready()
    }

    /// Writes what the encoder has ready.
    fn write_ready(&mut self) -> Result<(), MediaError> {
        let muxer = self.muxer.as_mut().expect("open until finished");
        loop {
            match self.encoder.receive() {
                Ok(Some(packet)) => muxer.write(self.stream, packet)?,
                Ok(None) | Err(MediaError::Eof) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    /// Writes the rest and closes the file.
    pub fn finish(mut self) -> Result<(), MediaError> {
        self.encoder.finish()?;
        self.write_ready()?;
        self.muxer.take().expect("open until finished").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mobile `Recording.levelDb`: full scale is 0 dB, half is about -6, silence the floor.
    #[test]
    fn levels() {
        assert_eq!(level_db(1.0), 0.0);
        assert!((level_db(0.5) + 6.02).abs() < 0.01);
        assert_eq!(level_db(0.0), SILENCE_DB);
        assert_eq!(level_db(0.000_01), SILENCE_DB);
        assert_eq!(level_db(1.5), 0.0);
    }

    #[test]
    fn peaks_keep_the_loudest() {
        let peak = AtomicU32::new(0);
        for s in [0.25f32, 0.75, 0.5] {
            peak.fetch_max(s.to_bits(), Ordering::Relaxed);
        }
        assert_eq!(f32::from_bits(peak.load(Ordering::Relaxed)), 0.75);
    }
}
