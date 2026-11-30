//! Speech and beat detection, ported from mobile `core:audio`'s `AudioAnalysis`.

use std::f64::consts::PI;
use std::ops::Range;

use crate::fft;
use crate::kotlin::{ln_f32, max_f32, max_f64};

const LOW_HZ: f64 = 300.0;
const HIGH_HZ: f64 = 3400.0;
const FRAME_US: i64 = 10_000;
const FLOOR_PERCENTILE: f32 = 0.1;
const ABOVE_FLOOR_DB: f32 = 12.0;
const BELOW_PEAK_DB: f32 = 30.0;
const HANGOVER_FRAMES: i64 = 25;
const MIN_FRAMES: i64 = 12;

/// Where a voice speaks (#40), for ducking: the sound is measured in 10 ms frames for its energy
/// in the speech band (300 Hz to 3.4 kHz) against a floor that follows the quietest stretches.
/// Frames well above the floor are speech; a short hangover bridges the gaps between words, and
/// stretches too short to be words are dropped. Mono at the rate given to
/// [`new`](Self::new); [`add`](Self::add) streams any length.
#[derive(Debug, Clone)]
pub struct SpeechDetector {
    frame_size: usize,
    low: Biquad,
    high: Biquad,
    levels: Vec<f32>,
    sum: f64,
    count: usize,
}

impl SpeechDetector {
    /// A detector for mono sound at `rate` hertz.
    pub fn new(rate: u32) -> Self {
        Self {
            frame_size: (rate / 100) as usize,
            low: Biquad::high_pass(rate, LOW_HZ),
            high: Biquad::low_pass(rate, HIGH_HZ),
            levels: Vec::new(),
            sum: 0.0,
            count: 0,
        }
    }

    /// Adds mono samples.
    pub fn add(&mut self, input: &[f32]) {
        for &sample in input {
            // Kotlin's `Biquad.process(Double)` takes the value back to a `Float` first.
            let x = self.high.process(self.low.process(sample) as f32);
            self.sum += x * x;
            self.count += 1;
            if self.count == self.frame_size {
                self.levels
                    .push((10.0 * max_f64(self.sum / self.count as f64, 1e-12).log10()) as f32);
                self.sum = 0.0;
                self.count = 0;
            }
        }
    }

    /// The speech, as microsecond ranges of the sound.
    pub fn segments(&self) -> Vec<Range<i64>> {
        if self.levels.is_empty() {
            return Vec::new();
        }
        // The floor: a low percentile of the levels, so pauses and room tone set it.
        let mut sorted = self.levels.clone();
        sorted.sort_by(f32::total_cmp);
        let floor_index =
            ((sorted.len() as f32 * FLOOR_PERCENTILE) as i32).min(sorted.len() as i32 - 1) as usize;
        let floor = sorted[floor_index];
        let loudest = sorted[sorted.len() - 1];
        let threshold = max_f32(floor + ABOVE_FLOOR_DB, loudest - BELOW_PEAK_DB);
        let speech: Vec<bool> = self.levels.iter().map(|&l| l > threshold).collect();
        // Bridge the gaps between words, then drop what is too short to be speech.
        let mut ranges: Vec<(i64, i64)> = Vec::new();
        let mut start = -1i64;
        let mut last_on = -HANGOVER_FRAMES;
        for (i, &on) in speech.iter().enumerate() {
            let i = i as i64;
            if on {
                if start < 0 {
                    start = i;
                }
                last_on = i;
            } else if start >= 0 && i - last_on > HANGOVER_FRAMES {
                ranges.push((start, last_on));
                start = -1;
            }
        }
        if start >= 0 {
            ranges.push((start, last_on));
        }
        ranges
            .into_iter()
            .filter(|&(first, last)| last - first + 1 >= MIN_FRAMES)
            .map(|(first, last)| first * FRAME_US..(last + 1) * FRAME_US)
            .collect()
    }
}

/// A beat grid (#40): the beats, in microseconds of the sound, and its tempo.
#[derive(Debug, Clone, PartialEq)]
pub struct Beats {
    pub times_us: Vec<i64>,
    pub bpm: f32,
}

const SIZE: usize = 1024;
const BINS: usize = SIZE / 2 + 1;
const MAX_HZ: f64 = 8000.0;
const COMPRESSION: f32 = 100.0;
const LOCAL_FRAMES: usize = 50;
const MIN_BEAT_FRAMES: usize = 300;
const MIN_BPM: f64 = 60.0;
const MAX_BPM: f64 = 180.0;
const PREFERRED_LAG: f64 = 50.0;
const PRIOR_OCTAVES: f64 = 1.0;
const TIGHTNESS: f64 = 100.0;
const BAND_EDGES_HZ: [f64; 7] = [30.0, 150.0, 400.0, 1000.0, 2500.0, 5000.0, 8000.0];
const LOW_BANDS: usize = 2;

/// Beats on music (#40): onsets from the spectral flux (how much each frequency's level rises)
/// in 10 ms steps, the tempo from the flux's autocorrelation (60 to 180 BPM, leaning towards
/// 120 so half and double tempos lose), then the beats by dynamic programming: the line of
/// onsets that keeps closest to the tempo. Mono at the rate given to [`new`](Self::new);
/// [`add`](Self::add) streams any length.
#[derive(Debug, Clone)]
pub struct BeatDetector {
    rate: u32,
    hop: usize,
    window: Vec<f32>,
    frame: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    previous: Vec<f32>,
    current: Vec<f32>,
    filled: usize,
    frames: usize,
    flux: Vec<f32>,
    top_bin: usize,
    bands: Vec<(usize, usize)>,
}

impl BeatDetector {
    /// A detector for mono sound at `rate` hertz.
    pub fn new(rate: u32) -> Self {
        let rate_f = f64::from(rate);
        let top_bin = ((MAX_HZ * SIZE as f64 / rate_f) as i32).min(BINS as i32 - 1) as usize;
        let bands = BAND_EDGES_HZ
            .windows(2)
            .map(|edges| {
                let first = ((edges[0] * SIZE as f64 / rate_f) as i32).max(1) as usize;
                let last =
                    ((edges[1] * SIZE as f64 / rate_f) as i32 as usize).clamp(first, top_bin);
                (first, last)
            })
            .collect();
        Self {
            rate,
            hop: (rate / 100) as usize,
            window: (0..SIZE)
                .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / SIZE as f64).cos()) as f32)
                .collect(),
            frame: vec![0.0; SIZE],
            re: vec![0.0; SIZE],
            im: vec![0.0; SIZE],
            previous: vec![0.0; BINS],
            current: vec![0.0; BINS],
            filled: 0,
            frames: 0,
            flux: Vec::new(),
            top_bin,
            bands,
        }
    }

    /// Adds mono samples.
    pub fn add(&mut self, input: &[f32]) {
        let n = input.len();
        let mut i = 0;
        while i < n {
            let take = (SIZE - self.filled).min(n - i);
            self.frame[self.filled..self.filled + take].copy_from_slice(&input[i..i + take]);
            self.filled += take;
            i += take;
            if self.filled == SIZE {
                self.measure();
                self.frame.copy_within(self.hop..SIZE, 0);
                self.filled = SIZE - self.hop;
            }
        }
    }

    /// The beats, or `None` when the sound is too short or has no steady pulse.
    pub fn beats(&self) -> Option<Beats> {
        if self.flux.len() < MIN_BEAT_FRAMES {
            return None;
        }
        let onset = normalized(&self.flux);
        let period = tempo(&onset)?;
        let beats = track(&onset, period);
        if beats.len() < 2 {
            return None;
        }
        // Frame k is the window from k * hop; an onset rises most once it reaches the window's
        // middle.
        let rate = f64::from(self.rate);
        let shift = SIZE as f64 / 2.0 / rate;
        let times = beats
            .iter()
            .map(|&k| ((k as f64 * self.hop as f64 / rate + shift) * 1e6) as i64)
            .collect();
        Some(Beats {
            times_us: times,
            bpm: (60.0 * 100.0 / period) as f32,
        })
    }

    fn measure(&mut self) {
        for k in 0..SIZE {
            self.re[k] = self.frame[k] * self.window[k];
            self.im[k] = 0.0;
        }
        fft::transform(&mut self.re, &mut self.im, false);
        // Bins 1 to top_bin are written every frame; the others stay 0, as in a new array.
        let current = &mut self.current;
        for k in 1..=self.top_bin {
            current[k] = ln_f32(
                1.0 + COMPRESSION * (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt(),
            );
        }
        // Each band's average rise counts alike, the lowest (kicks) twice: a broadband hi-hat
        // has many more bins than a kick but shouldn't decide the beat on its own.
        let mut rise = 0f32;
        if self.frames > 0 {
            for (band, &(first, last)) in self.bands.iter().enumerate() {
                let mut sum = 0f32;
                for k in first..=last {
                    sum += max_f32(0.0, current[k] - self.previous[k]);
                }
                let count = (last - first + 1) as f32;
                rise += sum / count * if band < LOW_BANDS { 2.0 } else { 1.0 };
            }
        }
        std::mem::swap(&mut self.previous, &mut self.current);
        self.flux.push(rise);
        self.frames += 1;
    }
}

/// The flux less its local average, never below zero, and scaled to its spread.
fn normalized(raw: &[f32]) -> Vec<f32> {
    let mut out = vec![0f32; raw.len()];
    let half = (LOCAL_FRAMES / 2) as i64;
    let mut sum = 0.0f64;
    let mut lo = 0i64;
    let mut hi = -1i64;
    let len = raw.len() as i64;
    for i in 0..len {
        while hi < (len - 1).min(i + half) {
            hi += 1;
            sum += f64::from(raw[hi as usize]);
        }
        while lo < i - half {
            sum -= f64::from(raw[lo as usize]);
            lo += 1;
        }
        out[i as usize] = max_f32(0.0, raw[i as usize] - (sum / (hi - lo + 1) as f64) as f32);
    }
    let mut squares = 0.0f64;
    for &v in &out {
        squares += f64::from(v * v);
    }
    let spread = (squares / out.len() as f64).sqrt() as f32;
    if spread > 0.0 {
        for v in &mut out {
            *v /= spread;
        }
    }
    out
}

/// The beat period in frames (fractional), from the autocorrelation, or `None`.
fn tempo(onset: &[f32]) -> Option<f64> {
    let min_lag = (6000.0 / MAX_BPM) as usize;
    let max_lag = (6000.0 / MIN_BPM) as usize;
    if onset.len() < max_lag * 3 {
        return None;
    }
    let mut scores = vec![0.0f64; max_lag + 2];
    for lag in min_lag - 1..=max_lag + 1 {
        let mut s = 0.0f64;
        for i in lag..onset.len() {
            s += f64::from(onset[i] * onset[i - lag]);
        }
        scores[lag] = s / (onset.len() - lag) as f64;
    }
    let mut best: i64 = -1;
    let mut best_score = 0.0f64;
    for (lag, &score) in (min_lag..=max_lag).zip(&scores[min_lag..=max_lag]) {
        // A log-normal lean towards 120 BPM (50 frames), an octave wide.
        let octaves = (lag as f64 / PREFERRED_LAG).ln() / 2f64.ln();
        let weighted = score * (-0.5 * (octaves / PRIOR_OCTAVES) * (octaves / PRIOR_OCTAVES)).exp();
        if weighted > best_score {
            best_score = weighted;
            best = lag as i64;
        }
    }
    if best < 0 || best_score <= 0.0 {
        return None;
    }
    let best = best as usize;
    // Between frames: the peak of a parabola through the best lag and its neighbours.
    let a = scores[best - 1];
    let b = scores[best];
    let c = scores[best + 1];
    let bend = a - 2.0 * b + c;
    let offset = if bend < 0.0 {
        (0.5 * (a - c) / bend).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    Some(best as f64 + offset)
}

/// The beats as frames: the best line of onsets about `period` apart (Ellis, 2007).
fn track(onset: &[f32], period: f64) -> Vec<usize> {
    let n = onset.len();
    let mut score = vec![0.0f64; n];
    let mut from = vec![-1i64; n];
    let lo = ((period / 2.0) as i32).max(1) as usize;
    // The period is at least 32.5 frames (`tempo`), so `hi` is never below `lo`.
    let hi = (period * 2.0) as i32 as usize;
    for t in 0..n {
        let mut best = 0.0f64;
        let mut best_from: i64 = -1;
        for gap in lo..=hi {
            if gap > t {
                break;
            }
            let p = t - gap;
            let stretch = (gap as f64 / period).ln();
            let s = score[p] - TIGHTNESS * stretch * stretch;
            if best_from < 0 || s > best {
                best = s;
                best_from = p as i64;
            }
        }
        score[t] = f64::from(onset[t])
            + if best_from >= 0 {
                max_f64(0.0, best)
            } else {
                0.0
            };
        from[t] = if best_from >= 0 && best > 0.0 {
            best_from
        } else {
            -1
        };
    }
    // From the best of the last period back (the first of equals, as `maxByOrNull`).
    let first = n.saturating_sub(period as i32 as usize);
    let mut last_best: Option<usize> = None;
    for i in first..n {
        if last_best.is_none_or(|b| score[b].total_cmp(&score[i]).is_lt()) {
            last_best = Some(i);
        }
    }
    let Some(mut t) = last_best.map(|b| b as i64) else {
        return Vec::new();
    };
    let mut beats = Vec::new();
    while t >= 0 {
        beats.push(t as usize);
        t = from[t as usize];
    }
    beats.reverse();
    beats
}

/// A second-order filter (RBJ's cookbook), for the speech band.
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

// Mobile's rounded value, not 1/sqrt(2): it sets the filter's numbers.
#[allow(clippy::approx_constant)]
const Q: f64 = 0.7071;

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

    fn process(&mut self, x: f32) -> f64 {
        let x = f64::from(x);
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    fn high_pass(rate: u32, hz: f64) -> Self {
        let w = 2.0 * PI * hz / f64::from(rate);
        let alpha = w.sin() / (2.0 * Q);
        let c = w.cos();
        let a0 = 1.0 + alpha;
        Self::new(
            (1.0 + c) / 2.0 / a0,
            -(1.0 + c) / a0,
            (1.0 + c) / 2.0 / a0,
            -2.0 * c / a0,
            (1.0 - alpha) / a0,
        )
    }

    fn low_pass(rate: u32, hz: f64) -> Self {
        let w = 2.0 * PI * hz / f64::from(rate);
        let alpha = w.sin() / (2.0 * Q);
        let c = w.cos();
        let a0 = 1.0 + alpha;
        Self::new(
            (1.0 - c) / 2.0 / a0,
            (1.0 - c) / a0,
            (1.0 - c) / 2.0 / a0,
            -2.0 * c / a0,
            (1.0 - alpha) / a0,
        )
    }
}
