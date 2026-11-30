//! The voice cleanup's resampler, ported from mobile `ml:voice`'s `Resampler`.

use std::f64::consts::PI;

use crate::deep_filter::SampleSource;

const PHASES: i64 = 256;
const HALF_TAPS: f64 = 16.0;
const CUTOFF: f64 = 0.95;
const BLOCK: usize = 4_096;

/// Converts a mono source at one rate to another as it is read: a windowed-sinc filter
/// (Blackman window, cut a little under the lower Nyquist frequency) from a table of 256
/// fractional positions. Equal rates pass straight through.
#[derive(Debug, Clone)]
pub struct Resampler<S> {
    source: S,
    input_rate: i64,
    output_rate: i64,
    half: i64,
    taps: usize,
    table: Vec<Vec<f32>>,

    // Input samples from absolute index buffer_start on.
    buffer: Vec<f32>,
    buffer_start: i64,
    buffer_end: i64,
    ended: bool,
    produced: i64,
    end_index: i64,
    block: Vec<f32>,
}

impl<S: SampleSource> Resampler<S> {
    /// Reads `source` at `input_rate` hertz and gives it at `output_rate`.
    pub fn new(source: S, input_rate: u32, output_rate: u32) -> Self {
        let cutoff = 1f64.min(f64::from(output_rate) / f64::from(input_rate)) * CUTOFF;
        let half = (HALF_TAPS / cutoff).ceil() as i32 as i64;
        let taps = (2 * half) as usize;
        let table = (0..=PHASES)
            .map(|phase| {
                let frac = phase as f64 / PHASES as f64;
                (0..taps)
                    .map(|k| {
                        // Tap k sits at input offset k - half + 1 from the sample before the
                        // position.
                        let x = (k as i64 - half + 1) as f64 - frac;
                        let window = 0.42
                            + 0.5 * (PI * x / half as f64).cos()
                            + 0.08 * (2.0 * PI * x / half as f64).cos();
                        let arg = PI * cutoff * x;
                        let sinc = if x == 0.0 { 1.0 } else { arg.sin() / arg };
                        (cutoff * sinc * window) as f32
                    })
                    .collect()
            })
            .collect();
        let buffer_start = -half + 1;
        Self {
            source,
            input_rate: i64::from(input_rate),
            output_rate: i64::from(output_rate),
            half,
            taps,
            table,
            buffer: vec![0.0; BLOCK + taps],
            buffer_start,
            // Starts with half - 1 zeros of history.
            buffer_end: buffer_start + half - 1,
            ended: false,
            produced: 0,
            end_index: i64::MAX,
            block: vec![0.0; BLOCK],
        }
    }

    /// Loads input up to `last`; false once the input (and its silent tail) has run out.
    fn ensure(&mut self, last: i64) -> bool {
        while self.buffer_end <= last {
            if self.ended {
                // Past the end, the filter sees silence until its window has left the input.
                if self.buffer_end - self.half >= self.end_index {
                    return false;
                }
                self.append(&[0.0]);
                continue;
            }
            let mut block = std::mem::take(&mut self.block);
            match self.source.read(&mut block) {
                None => {
                    self.ended = true;
                    self.end_index = self.buffer_end;
                }
                Some(n) => self.append(&block[..n]),
            }
            self.block = block;
        }
        true
    }

    fn append(&mut self, samples: &[f32]) {
        let count = samples.len();
        // Keep the filter's history; drop what lies before it.
        let keep_from = self.produced * self.input_rate / self.output_rate - self.half + 1;
        let held = self.buffer_end - self.buffer_start;
        let drop = (keep_from - self.buffer_start).clamp(0, held) as usize;
        let kept = held as usize - drop;
        if kept + count > self.buffer.len() {
            let size = (self.buffer.len() * 2).max(kept + count);
            self.buffer.resize(size, 0.0);
        }
        self.buffer.copy_within(drop..drop + kept, 0);
        self.buffer_start += drop as i64;
        self.buffer[kept..kept + count].copy_from_slice(samples);
        self.buffer_end += count as i64;
    }
}

impl<S: SampleSource> SampleSource for Resampler<S> {
    fn read(&mut self, buffer: &mut [f32]) -> Option<usize> {
        if self.input_rate == self.output_rate {
            return self.source.read(buffer);
        }
        let count = buffer.len();
        let mut written = 0;
        while written < count {
            let numerator = self.produced * self.input_rate;
            let index = numerator / self.output_rate;
            let phase = ((numerator % self.output_rate) * PHASES / self.output_rate) as usize;
            if !self.ensure(index + self.half) {
                break;
            }
            let kernel = &self.table[phase];
            let mut sum = 0f32;
            let base = (index - self.half + 1 - self.buffer_start) as usize;
            for k in 0..self.taps {
                sum += self.buffer[base + k] * kernel[k];
            }
            buffer[written] = sum;
            written += 1;
            self.produced += 1;
        }
        if written == 0 && self.ended {
            None
        } else {
            Some(written)
        }
    }
}
