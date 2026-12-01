//! Voiceover recording (spec section 11): the default (or a chosen) input device, captured as
//! mono 48 kHz float, handed to the caller in chunks.

use std::sync::mpsc::{Receiver, Sender, channel};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::SAMPLE_RATE;
use crate::output::AudioOutputError;

/// An open microphone; samples arrive on [`AudioInput::chunks`] until it is dropped.
pub struct AudioInput {
    stream: cpal::Stream,
    chunks: Receiver<Vec<f32>>,
    pub device_name: String,
    /// The device's own rate; chunks are converted to 48 kHz.
    pub device_rate: u32,
}

impl AudioInput {
    /// The names of the input devices, the default first.
    pub fn devices() -> Vec<String> {
        let host = cpal::default_host();
        let mut names: Vec<String> = host
            .input_devices()
            .map(|d| {
                d.filter_map(|d| d.description().ok().map(|x| x.name().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(default) = host
            .default_input_device()
            .and_then(|d| d.description().ok())
        {
            let name = default.name().to_string();
            names.retain(|n| n != &name);
            names.insert(0, name);
        }
        names
    }

    /// Opens the input device called `name`, or the default one.
    pub fn open(name: Option<&str>) -> Result<Self, AudioOutputError> {
        let host = cpal::default_host();
        let device = match name {
            Some(n) => host
                .input_devices()
                .map_err(|e| AudioOutputError::Backend(e.to_string()))?
                .find(|d| d.description().is_ok_and(|x| x.name() == n)),
            None => host.default_input_device(),
        }
        .ok_or(AudioOutputError::NoDevice)?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_default();
        let config = device
            .supported_input_configs()
            .map_err(|e| AudioOutputError::Backend(e.to_string()))?
            .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
            .min_by_key(|c| {
                (
                    c.min_sample_rate() > SAMPLE_RATE || c.max_sample_rate() < SAMPLE_RATE,
                    c.channels(),
                )
            })
            .ok_or(AudioOutputError::Unsupported)?;
        let rate =
            if config.min_sample_rate() <= SAMPLE_RATE && config.max_sample_rate() >= SAMPLE_RATE {
                SAMPLE_RATE
            } else {
                config.max_sample_rate()
            };
        let config = config.with_sample_rate(rate);
        let channels = config.channels() as usize;
        let (tx, rx): (Sender<Vec<f32>>, Receiver<Vec<f32>>) = channel();
        let mut resample = Linear::new(rate, SAMPLE_RATE);
        let stream = device
            .build_input_stream(
                config.config(),
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    // Mono: the channels averaged.
                    let mono: Vec<f32> = data
                        .chunks_exact(channels)
                        .map(|f| f.iter().sum::<f32>() / channels as f32)
                        .collect();
                    tx.send(resample.process(&mono)).ok();
                },
                |e| log::error!("audio input: {e}"),
                None,
            )
            .map_err(|e| AudioOutputError::Backend(e.to_string()))?;
        stream
            .play()
            .map_err(|e| AudioOutputError::Backend(e.to_string()))?;
        log::info!("recording from {device_name} at {rate} Hz");
        Ok(Self {
            stream,
            chunks: rx,
            device_name,
            device_rate: rate,
        })
    }

    /// Recorded mono 48 kHz samples, as they come.
    pub fn chunks(&self) -> &Receiver<Vec<f32>> {
        &self.chunks
    }

    pub fn pause(&self) {
        self.stream.pause().ok();
    }
}

/// Linear resampling, for devices that cannot record at 48 kHz (rare; speech only).
struct Linear {
    step: f64,
    position: f64,
    last: f32,
}

impl Linear {
    fn new(from: u32, to: u32) -> Self {
        Self {
            step: from as f64 / to as f64,
            position: 0.0,
            last: 0.0,
        }
    }

    fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.step - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 1);
        let at = |i: isize, input: &[f32], last: f32| if i < 0 { last } else { input[i as usize] };
        while self.position < input.len() as f64 - 1.0 {
            let i = self.position.floor() as isize;
            let f = (self.position - i as f64) as f32;
            let a = at(i, input, self.last);
            let b = at(i + 1, input, self.last);
            out.push(a + (b - a) * f);
            self.position += self.step;
        }
        self.position -= input.len() as f64;
        self.last = input.last().copied().unwrap_or(self.last);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_resampling_keeps_the_length_in_proportion() {
        let mut r = Linear::new(44_100, 48_000);
        let input = vec![0.5f32; 44_100];
        let out: usize = (0..10).map(|_| r.process(&input[..4_410]).len()).sum();
        assert!((47_900..48_100).contains(&out), "{out}");
    }
}
