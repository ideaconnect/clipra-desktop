//! Integrated loudness and true peak, ported from mobile `core:audio`'s `LoudnessMeter`.

use std::f64::consts::PI;
use std::sync::LazyLock;

use crate::kotlin::max_f64;

const BLOCK_STEPS: usize = 4;
const ABSOLUTE_GATE: f64 = -70.0;
const RELATIVE_GATE: f64 = 10.0;

/// Integrated loudness and true peak (#37), as ITU-R BS.1770-4 and EBU R128 define them: the
/// sound is K-weighted, cut into 400 ms blocks overlapping by 75%, gated at -70 LUFS and then
/// 10 LU below the ungated level, and averaged. True peak is measured on the sound oversampled
/// four times. Our own implementation; feed it 16-bit interleaved samples as they decode.
#[derive(Debug, Clone)]
pub struct LoudnessMeter {
    channels: usize,
    shelf: Vec<Biquad>,
    high_pass: Vec<Biquad>,
    oversampler: Vec<Oversampler>,

    // Sums of squares per 100 ms step; a block is four steps.
    step_frames: usize,
    step_sums: Vec<f64>,
    step_sum: f64,
    step_fill: usize,
    channel: usize,
    peak: f64,
}

impl LoudnessMeter {
    /// A meter for `channels` interleaved channels at `sample_rate` hertz.
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            channels,
            shelf: (0..channels).map(|_| Biquad::shelf(sample_rate)).collect(),
            high_pass: (0..channels)
                .map(|_| Biquad::high_pass(sample_rate))
                .collect(),
            oversampler: (0..channels).map(|_| Oversampler::new()).collect(),
            step_frames: (sample_rate / 10) as usize,
            step_sums: Vec::new(),
            step_sum: 0.0,
            step_fill: 0,
            channel: 0,
            peak: 0.0,
        }
    }

    /// Adds interleaved samples.
    pub fn add(&mut self, samples: &[i16]) {
        for &sample in samples {
            let x = f64::from(sample) / 32768.0;
            let channel = self.channel;
            self.peak = max_f64(self.peak, self.oversampler[channel].peak(x));
            let weighted = self.high_pass[channel].process(self.shelf[channel].process(x));
            // Left, right and centre all weigh 1; surrounds are rare on phones.
            self.step_sum += weighted * weighted;
            self.channel += 1;
            if self.channel == self.channels {
                self.channel = 0;
                self.step_fill += 1;
                if self.step_fill == self.step_frames {
                    self.step_sums.push(self.step_sum / self.step_frames as f64);
                    self.step_sum = 0.0;
                    self.step_fill = 0;
                }
            }
        }
    }

    /// Integrated loudness in LUFS, or `None` when everything is below the -70 LUFS gate.
    pub fn integrated_lufs(&self) -> Option<f64> {
        let blocks: Vec<f64> = if self.step_sums.len() >= BLOCK_STEPS {
            (0..=self.step_sums.len() - BLOCK_STEPS)
                .map(|start| sum(&self.step_sums[start..start + BLOCK_STEPS]) / BLOCK_STEPS as f64)
                .collect()
        } else {
            Vec::new()
        };
        let loud: Vec<f64> = blocks
            .into_iter()
            .filter(|&block| lufs(block) > ABSOLUTE_GATE)
            .collect();
        if loud.is_empty() {
            return None;
        }
        let relative_gate = lufs(average(&loud)) - RELATIVE_GATE;
        let kept: Vec<f64> = loud
            .into_iter()
            .filter(|&block| lufs(block) > relative_gate)
            .collect();
        if kept.is_empty() {
            return None;
        }
        Some(lufs(average(&kept)))
    }

    /// The true peak in dBTP (0 is full scale).
    pub fn true_peak_db(&self) -> f64 {
        if self.peak > 0.0 {
            20.0 * self.peak.log10()
        } else {
            f64::NEG_INFINITY
        }
    }
}

fn lufs(mean_square: f64) -> f64 {
    -0.691 + 10.0 * max_f64(mean_square, 1e-12).log10()
}

/// Kotlin's `sumOf`: from 0, in order.
fn sum(values: &[f64]) -> f64 {
    let mut total = 0.0;
    for &v in values {
        total += v;
    }
    total
}

/// Kotlin's `average()`.
fn average(values: &[f64]) -> f64 {
    sum(values) / values.len() as f64
}

/// A two-pole filter, direct form I.
#[derive(Debug, Clone)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    // BS.1770's stage-one shelf and stage-two high-pass, for any sample rate.
    fn shelf(rate: u32) -> Self {
        let f0 = 1681.974450955533;
        let gain = 3.999843853973347;
        let q = 0.7071752369554196;
        let k = (PI * f0 / f64::from(rate)).tan();
        let vh = 10f64.powf(gain / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        Self::new(
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / q + k * k) / a0,
        )
    }

    fn high_pass(rate: u32) -> Self {
        let f0 = 38.13547087602444;
        let q = 0.5003270373238773;
        let k = (PI * f0 / f64::from(rate)).tan();
        let a0 = 1.0 + k / q + k * k;
        Self::new(
            1.0,
            -2.0,
            1.0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / q + k * k) / a0,
        )
    }
}

const FACTOR: usize = 4;
const TAPS_PER_PHASE: usize = 12;

// h(n) = sinc((n - centre) / 4) × Hann, 48 taps.
static KERNEL: LazyLock<[f64; FACTOR * TAPS_PER_PHASE]> = LazyLock::new(|| {
    let taps = FACTOR * TAPS_PER_PHASE;
    std::array::from_fn(|n| {
        let centre = (taps - 1) as f64 / 2.0 + 0.5;
        let t = (n as f64 - centre) / FACTOR as f64;
        let sinc = if t == 0.0 {
            1.0
        } else {
            (PI * t).sin() / (PI * t)
        };
        let window = 0.5 - 0.5 * (2.0 * PI * n as f64 / (taps - 1) as f64).cos();
        sinc * window
    })
});

/// Four times oversampling with a windowed sinc, for the peaks between samples.
#[derive(Debug, Clone)]
struct Oversampler {
    history: [f64; TAPS_PER_PHASE],
    position: usize,
}

impl Oversampler {
    fn new() -> Self {
        Self {
            history: [0.0; TAPS_PER_PHASE],
            position: 0,
        }
    }

    fn peak(&mut self, x: f64) -> f64 {
        let kernel = &*KERNEL;
        self.history[self.position] = x;
        let mut highest = x.abs();
        for phase in 1..FACTOR {
            let mut sum = 0.0;
            for t in 0..TAPS_PER_PHASE {
                let sample = self.history[(self.position + TAPS_PER_PHASE - t) % TAPS_PER_PHASE];
                sum += sample * kernel[t * FACTOR + phase];
            }
            highest = max_f64(highest, sum.abs());
        }
        self.position = (self.position + 1) % TAPS_PER_PHASE;
        highest
    }
}
