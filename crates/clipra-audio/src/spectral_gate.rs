//! Noise reduction, ported from mobile `core:audio`'s `SpectralGate` and `NoiseProfile`.

use std::f64::consts::PI;

use crate::fft;
use crate::kotlin::{coerce_in_f32, ln_f32, log10_f32, max_f32, pow_f32};

/// The noise level times this is where the gate starts to open; [`KNEE`] times more, fully.
const OPEN: f32 = 3.0;
const KNEE: f32 = 2.0;
const SPREAD: isize = 2;
const RELEASE: f32 = 0.25;

/// A Hann window squared, a quarter apart, sums to 1.5.
const OVERLAP_GAIN: f32 = 1.5;

/// Noise reduction (#38): a spectral gate for steady hum and hiss. The sound is cut into
/// overlapping windows (2048 samples, a quarter apart) and taken to frequencies. A
/// [`NoiseProfile`] learns, for each frequency, the level it keeps falling back to (a low
/// percentile over the whole clip): steady hum and hiss sit there, speech and music rise above
/// it. The gate lowers each frequency that stays near its floor by up to
/// [`MAX_REDUCTION_DB`](Self::MAX_REDUCTION_DB) times the strength, opening at once when the
/// sound rises and closing smoothly, with gains smoothed across neighbouring frequencies so the
/// remaining noise doesn't warble.
///
/// Mono; [`process`](Self::process) streams any length through, with
/// [`finish`](Self::finish) to flush the end. The output is as long as the input and lined up
/// with it.
#[derive(Debug, Clone)]
pub struct SpectralGate {
    reduction: f32,
    threshold: Vec<f32>,
    window: Vec<f32>,
    frame: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    gains: Vec<f32>,
    raw: Vec<f32>,
    overlap: Vec<f32>,
    out: Vec<f32>,
    filled: usize,
    latency: usize,
    taken: i64,
    given: i64,
}

impl SpectralGate {
    /// The window, in samples.
    pub const SIZE: usize = 2048;
    /// The step between windows, in samples.
    pub const HOP: usize = Self::SIZE / 4;
    /// The frequencies of a window.
    pub const BINS: usize = Self::SIZE / 2 + 1;
    /// The most a frequency is lowered, at full strength.
    pub const MAX_REDUCTION_DB: f32 = 36.0;

    /// A gate for the noise floor `noise_floor` (from [`NoiseProfile::floor`],
    /// [`BINS`](Self::BINS) magnitudes) at `strength` (0 to 1).
    ///
    /// # Panics
    ///
    /// If `noise_floor` has fewer than [`BINS`](Self::BINS) values.
    pub fn new(noise_floor: &[f32], strength: f32) -> Self {
        let reduction = pow_f32(
            10.0,
            -coerce_in_f32(strength, 0.0, 1.0) * Self::MAX_REDUCTION_DB / 20.0,
        );
        Self {
            reduction,
            threshold: (0..Self::BINS).map(|k| noise_floor[k] * OPEN).collect(),
            window: window(),
            frame: vec![0.0; Self::SIZE],
            re: vec![0.0; Self::SIZE],
            im: vec![0.0; Self::SIZE],
            gains: vec![1.0; Self::BINS],
            raw: vec![0.0; Self::BINS],
            overlap: vec![0.0; Self::SIZE],
            out: vec![0.0; Self::HOP],
            filled: Self::SIZE - Self::HOP,
            latency: Self::SIZE - Self::HOP,
            taken: 0,
            given: 0,
        }
    }

    /// Feeds `input`; `emit` receives gated samples as they are ready.
    pub fn process(&mut self, input: &[f32], mut emit: impl FnMut(&[f32])) {
        let count = input.len();
        let mut i = 0;
        while i < count {
            let n = (Self::SIZE - self.filled).min(count - i);
            self.frame[self.filled..self.filled + n].copy_from_slice(&input[i..i + n]);
            self.filled += n;
            i += n;
            self.taken += n as i64;
            if self.filled == Self::SIZE {
                self.step(&mut emit, i64::MAX);
            }
        }
    }

    /// Flushes the last samples, so the output is as long as the input.
    pub fn finish(&mut self, mut emit: impl FnMut(&[f32])) {
        let wanted = self.taken;
        self.taken = i64::MAX; // what follows is padding: emit only up to `wanted`
        let mut left = Self::SIZE;
        while self.given < wanted && left > 0 {
            let n = (Self::SIZE - self.filled).min(left);
            self.frame[self.filled..self.filled + n].fill(0.0);
            self.filled += n;
            left -= n;
            if self.filled == Self::SIZE {
                self.step(&mut emit, wanted);
            }
        }
    }

    fn step(&mut self, emit: &mut impl FnMut(&[f32]), limit: i64) {
        const SIZE: usize = SpectralGate::SIZE;
        const HOP: usize = SpectralGate::HOP;
        const BINS: usize = SpectralGate::BINS;
        for k in 0..SIZE {
            self.re[k] = self.frame[k] * self.window[k];
            self.im[k] = 0.0;
        }
        fft::transform(&mut self.re, &mut self.im, false);
        // Each frequency's gain: closed near the floor, open well above it.
        let reduction = self.reduction;
        for k in 0..BINS {
            let magnitude = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt();
            let t = self.threshold[k];
            self.raw[k] = if magnitude <= t {
                reduction
            } else if magnitude >= t * KNEE {
                1.0
            } else {
                let x = ln_f32(magnitude / t) / ln_f32(KNEE);
                reduction + (1.0 - reduction) * x * x * (3.0 - 2.0 * x)
            };
        }
        for k in 0..BINS {
            let mut sum = 0f32;
            let mut weight = 0f32;
            for d in -SPREAD..=SPREAD {
                let j = k as isize + d;
                if (0..BINS as isize).contains(&j) {
                    sum += self.raw[j as usize];
                    weight += 1.0;
                }
            }
            let target = sum / weight;
            // Open at once, close smoothly.
            self.gains[k] = if target > self.gains[k] {
                target
            } else {
                self.gains[k] + (target - self.gains[k]) * RELEASE
            };
        }
        for k in 0..BINS {
            self.re[k] *= self.gains[k];
            self.im[k] *= self.gains[k];
            if (1..SIZE - BINS + 1).contains(&k) {
                self.re[SIZE - k] = self.re[k];
                self.im[SIZE - k] = -self.im[k];
            }
        }
        fft::transform(&mut self.re, &mut self.im, true);
        for k in 0..SIZE {
            self.overlap[k] += self.re[k] * self.window[k] / OVERLAP_GAIN;
        }
        self.out.copy_from_slice(&self.overlap[..HOP]);
        self.overlap.copy_within(HOP..SIZE, 0);
        self.overlap[SIZE - HOP..SIZE].fill(0.0);
        self.frame.copy_within(HOP..SIZE, 0);
        self.filled = SIZE - HOP;
        // The first windows only fill the overlap: skip that much, once.
        let mut start = 0;
        if self.latency > 0 {
            start = self.latency.min(HOP);
            self.latency -= start;
        }
        // Kotlin's `limit - given + start` wraps past Long.MAX_VALUE while the latency is
        // skipped (where the answer is 0 samples either way); saturating gives the same counts.
        let n = (HOP as i64).min(
            limit
                .saturating_sub(self.given)
                .saturating_add(start as i64),
        ) - start as i64;
        if n > 0 {
            let n = n as usize;
            if start > 0 {
                self.out.copy_within(start..start + n, 0);
            }
            emit(&self.out[..n]);
            self.given += n as i64;
        }
    }
}

const FLOOR_DB: i32 = -140;
const LEVELS: usize = 200;

/// The noise floor of a sound, for [`SpectralGate`]: for each frequency, the level the sound
/// falls back to most of the time, the percentile of its levels over every window, kept in 1 dB
/// steps.
#[derive(Debug, Clone)]
pub struct NoiseProfile {
    percentile: f32,
    /// [`SpectralGate::BINS`] histograms of [`LEVELS`] counts, one after the other.
    histograms: Vec<i32>,
    window: Vec<f32>,
    frame: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    filled: usize,
    frames: i32,
}

impl Default for NoiseProfile {
    /// The 30th percentile, as the mobile app uses.
    fn default() -> Self {
        Self::new(0.3)
    }
}

impl NoiseProfile {
    /// A profile that keeps the `percentile` (0 to 1) of each frequency's levels.
    pub fn new(percentile: f32) -> Self {
        Self {
            percentile,
            histograms: vec![0; SpectralGate::BINS * LEVELS],
            window: window(),
            frame: vec![0.0; SpectralGate::SIZE],
            re: vec![0.0; SpectralGate::SIZE],
            im: vec![0.0; SpectralGate::SIZE],
            filled: 0,
            frames: 0,
        }
    }

    /// Adds mono samples.
    pub fn add(&mut self, input: &[f32]) {
        const SIZE: usize = SpectralGate::SIZE;
        const HOP: usize = SpectralGate::HOP;
        let count = input.len();
        let mut i = 0;
        while i < count {
            let n = (SIZE - self.filled).min(count - i);
            self.frame[self.filled..self.filled + n].copy_from_slice(&input[i..i + n]);
            self.filled += n;
            i += n;
            if self.filled == SIZE {
                self.measure();
                self.frame.copy_within(HOP..SIZE, 0);
                self.filled = SIZE - HOP;
            }
        }
    }

    /// The floor per frequency, as magnitudes; silence when nothing was added.
    pub fn floor(&self) -> Vec<f32> {
        (0..SpectralGate::BINS)
            .map(|k| {
                let histogram = &self.histograms[k * LEVELS..(k + 1) * LEVELS];
                let wanted = 1.max((self.frames as f32 * self.percentile) as i32);
                let mut seen = 0;
                let mut level = 0;
                for (i, &count) in histogram.iter().enumerate() {
                    seen += count;
                    if seen >= wanted {
                        level = i as i32;
                        break;
                    }
                }
                if self.frames == 0 {
                    0.0
                } else {
                    pow_f32(10.0, (level + FLOOR_DB) as f32 / 20.0)
                }
            })
            .collect()
    }

    fn measure(&mut self) {
        for k in 0..SpectralGate::SIZE {
            self.re[k] = self.frame[k] * self.window[k];
            self.im[k] = 0.0;
        }
        fft::transform(&mut self.re, &mut self.im, false);
        for k in 0..SpectralGate::BINS {
            let magnitude = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt();
            let db = 20.0 * log10_f32(max_f32(magnitude, 1e-12));
            let level = ((db - FLOOR_DB as f32) as i32).clamp(0, LEVELS as i32 - 1) as usize;
            self.histograms[k * LEVELS + level] += 1;
        }
        self.frames += 1;
    }
}

/// A periodic Hann window of [`SpectralGate::SIZE`] (`Stft.window`).
fn window() -> Vec<f32> {
    (0..SpectralGate::SIZE)
        .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / SpectralGate::SIZE as f64).cos()) as f32)
        .collect()
}
