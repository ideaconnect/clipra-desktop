//! Playback on the default output device through cpal.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::{CHANNELS, SAMPLE_RATE};

#[derive(Debug, thiserror::Error)]
pub enum AudioOutputError {
    #[error("no audio output device")]
    NoDevice,
    #[error("the output device cannot play {SAMPLE_RATE} Hz float audio")]
    Unsupported,
    #[error("audio output: {0}")]
    Backend(String),
}

/// Where playback is: the frames the device has played, minus its latency. Shared with the
/// player thread; updated by the audio callback.
#[derive(Debug, Default)]
pub struct AudioClock {
    /// Frames handed to the device since the last reset.
    written: AtomicU64,
    /// How far behind the written position the speakers are, in frames.
    latency: AtomicU64,
}

impl AudioClock {
    /// The playback position since the last reset, in microseconds.
    pub fn position_us(&self) -> i64 {
        let written = self.written.load(Ordering::Acquire);
        let latency = self.latency.load(Ordering::Relaxed);
        (written.saturating_sub(latency) as i64) * 1_000_000 / SAMPLE_RATE as i64
    }

    fn reset(&self) {
        self.written.store(0, Ordering::Release);
    }
}

/// The default output device, playing what is pushed into it.
pub struct AudioOutput {
    stream: cpal::Stream,
    producer: rtrb::Producer<f32>,
    clock: Arc<AudioClock>,
    flush: Arc<AtomicBool>,
    pub device_name: String,
}

impl AudioOutput {
    /// Opens the default output device at 48 kHz with `buffer_ms` of queue.
    pub fn open(buffer_ms: u32) -> Result<Self, AudioOutputError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(AudioOutputError::NoDevice)?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "output".into());
        let config = device
            .supported_output_configs()
            .map_err(|e| AudioOutputError::Backend(e.to_string()))?
            .filter(|c| c.sample_format() == cpal::SampleFormat::F32 && c.channels() >= 1)
            .filter(|c| c.min_sample_rate() <= SAMPLE_RATE && c.max_sample_rate() >= SAMPLE_RATE)
            .min_by_key(|c| (c.channels() as i32 - CHANNELS as i32).abs())
            .ok_or(AudioOutputError::Unsupported)?
            .with_sample_rate(SAMPLE_RATE);
        let device_channels = config.channels() as usize;

        let capacity = (SAMPLE_RATE * buffer_ms / 1000) as usize * CHANNELS;
        let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(capacity);
        let clock = Arc::new(AudioClock::default());
        let flush = Arc::new(AtomicBool::new(false));
        let (cb_clock, cb_flush) = (clock.clone(), flush.clone());

        let stream = device
            .build_output_stream(
                config.config(),
                move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    if cb_flush.swap(false, Ordering::AcqRel) {
                        let n = consumer.slots();
                        if let Ok(chunk) = consumer.read_chunk(n) {
                            chunk.commit_all();
                        }
                    }
                    let frames = out.len() / device_channels;
                    for frame in out.chunks_exact_mut(device_channels) {
                        let l = consumer.pop().unwrap_or(0.0);
                        let r = consumer.pop().unwrap_or(0.0);
                        match device_channels {
                            1 => frame[0] = 0.5 * (l + r),
                            _ => {
                                frame[0] = l;
                                frame[1] = r;
                                for extra in &mut frame[2..] {
                                    *extra = 0.0;
                                }
                            }
                        }
                    }
                    let ts = info.timestamp();
                    let latency = ts.playback.duration_since(ts.callback);
                    let frames_late = latency.as_micros() as u64 * SAMPLE_RATE as u64 / 1_000_000;
                    cb_clock.latency.store(frames_late, Ordering::Relaxed);
                    cb_clock.written.fetch_add(frames as u64, Ordering::AcqRel);
                },
                |e| log::error!("audio output: {e}"),
                None,
            )
            .map_err(|e| AudioOutputError::Backend(e.to_string()))?;
        stream.pause().ok();
        log::info!("audio output: {device_name}, {device_channels} channels at {SAMPLE_RATE} Hz");
        Ok(Self {
            stream,
            producer,
            clock,
            flush,
            device_name,
        })
    }

    /// Queues interleaved stereo samples; returns how many were taken (the rest did not fit).
    pub fn push(&mut self, samples: &[f32]) -> usize {
        let n = self.producer.slots().min(samples.len()) / CHANNELS * CHANNELS;
        if let Ok(mut chunk) = self.producer.write_chunk(n) {
            let (a, b) = chunk.as_mut_slices();
            a.copy_from_slice(&samples[..a.len()]);
            b.copy_from_slice(&samples[a.len()..a.len() + b.len()]);
            chunk.commit_all();
        }
        n
    }

    /// Free room in the queue, in samples.
    pub fn free(&self) -> usize {
        self.producer.slots()
    }

    pub fn clock(&self) -> Arc<AudioClock> {
        self.clock.clone()
    }

    pub fn play(&self) -> Result<(), AudioOutputError> {
        self.stream
            .play()
            .map_err(|e| AudioOutputError::Backend(e.to_string()))
    }

    pub fn pause(&self) -> Result<(), AudioOutputError> {
        self.stream
            .pause()
            .map_err(|e| AudioOutputError::Backend(e.to_string()))
    }

    /// Drops what is queued and restarts the clock at zero (after a seek).
    pub fn reset(&self) {
        self.flush.store(true, Ordering::Release);
        self.clock.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_follows_playback() {
        // CI machines have no sound card, and opening ALSA's default device there can block.
        if std::env::var_os("CI").is_some() {
            return eprintln!("no audio output on CI");
        }
        let mut output = match AudioOutput::open(500) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("no audio output to test with: {e}");
                return;
            }
        };
        let silence = vec![0.0f32; SAMPLE_RATE as usize / 4 * CHANNELS];
        assert_eq!(output.push(&silence), silence.len());
        output.play().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let position = output.clock().position_us();
        assert!(
            (100_000..800_000).contains(&position),
            "position {position} us after 400 ms"
        );
    }
}
