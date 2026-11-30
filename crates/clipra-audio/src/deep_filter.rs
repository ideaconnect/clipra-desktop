//! DeepFilterNet 3's signal processing, ported from mobile `ml:voice`'s `DeepFilterNet`; the
//! network itself sits behind [`DeepFilterModel`], for the AI runtime to provide.

use std::f64::consts::PI;
use std::sync::LazyLock;

use crate::fft::Fft;
use crate::kotlin::{log10_f32, round_to_int};

/// Reads mono 48 kHz samples into `buffer`: up to its length, or `None` at the end.
pub trait SampleSource {
    fn read(&mut self, buffer: &mut [f32]) -> Option<usize>;
}

impl<F: FnMut(&mut [f32]) -> Option<usize>> SampleSource for F {
    fn read(&mut self, buffer: &mut [f32]) -> Option<usize> {
        self(buffer)
    }
}

/// Takes the processed samples in order.
pub trait SampleSink {
    fn write(&mut self, samples: &[f32]);
}

impl<F: FnMut(&[f32])> SampleSink for F {
    fn write(&mut self, samples: &[f32]) {
        self(samples)
    }
}

/// A voice cleanup engine: mono 48 kHz in, the same length out, sample for sample.
pub trait VoiceDenoiser {
    /// Why processing failed (the engine's runtime).
    type Error;

    /// Cleans `length` samples from `source` into `sink`. `on_progress` gets 0 to 1; `stopped`
    /// is asked between steps and ends the work early.
    fn process(
        &mut self,
        source: &mut dyn SampleSource,
        length: u64,
        sink: &mut dyn SampleSink,
        on_progress: &mut dyn FnMut(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), Self::Error>;
}

/// The network's answer for `frames` frames: [`gains`](Self::gains) `[frames][32]`;
/// [`coefs`](Self::coefs) `[frames][96][5][2]` (order, then real and imaginary).
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub gains: Vec<f32>,
    pub coefs: Vec<f32>,
}

/// The network of DeepFilterNet 3, in the three stages of the official ONNX export
/// (`enc.onnx`, `erb_dec.onnx`, `df_dec.onnx`), for the AI runtime to provide.
///
/// For `frames` frames of features, it gives the ERB gains and the deep filter coefficients.
/// `erb` is `[frames][32]`; `spec` is the complex features as `[2][frames][96]` (real parts,
/// then imaginary parts). On mobile the tensors go in as `[1][1][frames][32]` and
/// `[1][2][frames][96]`.
pub trait DeepFilterModel {
    /// What the encoder hands both decoders: its outputs `emb`, `e0` to `e3` and `c0`.
    type Encoding;
    /// Why the runtime failed.
    type Error;

    /// The encoder (`enc.onnx`): `feat_erb` and `feat_spec` in, the encoding out.
    fn encode(
        &mut self,
        erb: &[f32],
        spec: &[f32],
        frames: usize,
    ) -> Result<Self::Encoding, Self::Error>;

    /// The ERB decoder (`erb_dec.onnx`, from `emb`, `e3`, `e2`, `e1` and `e0`): the gains,
    /// `[frames][32]`.
    fn decode_erb(&mut self, encoding: &Self::Encoding) -> Result<Vec<f32>, Self::Error>;

    /// The deep filter decoder (`df_dec.onnx`, from `emb` and `c0`): the coefficients,
    /// `[frames][96][5][2]`.
    fn decode_df(&mut self, encoding: &Self::Encoding) -> Result<Vec<f32>, Self::Error>;

    /// The three stages in order, as mobile's `DeepFilterModel.run`.
    fn run(&mut self, erb: &[f32], spec: &[f32], frames: usize) -> Result<Estimate, Self::Error> {
        let encoding = self.encode(erb, spec, frames)?;
        let gains = self.decode_erb(&encoding)?;
        let coefs = self.decode_df(&encoding)?;
        Ok(Estimate { gains, coefs })
    }
}

pub const SAMPLE_RATE: u32 = 48_000;
pub const FFT: usize = 960;
pub const HOP: usize = 480;
pub const FREQS: usize = FFT / 2 + 1;
pub const NB_ERB: usize = 32;
pub const NB_DF: usize = 96;
pub const ORDER: usize = 5;
pub const DF_LOOKAHEAD: usize = 2;
pub const CONV_LOOKAHEAD: usize = 2;

/// Frames per network run (10 s).
pub const CHUNK: usize = 1_000;
/// The frames before a chunk for the recurrent layers to settle.
pub const WARM_UP: usize = 200;
/// The frames after a chunk.
pub const TAIL: usize = 8;

const WNORM: f64 = 1.0 / (FFT as f64 * FFT as f64 / (2 * HOP) as f64);

// libDF's exponential normalization over 1 s: exp(-hop / sr), rounded as libDF does.
const ALPHA: f32 = 0.99;

/// The ERB bands' widths in bins, as libDF's `erb_fb` computes them.
pub static WIDTHS: LazyLock<[usize; NB_ERB]> = LazyLock::new(|| {
    erb_widths(SAMPLE_RATE, FFT, NB_ERB, 2)
        .try_into()
        .expect("one width per band")
});

/// The widths in bins of `bands` ERB bands over an FFT of `fft_size` at `sample_rate`, none
/// narrower than `min_width`, as libDF's `erb_fb` computes them.
///
/// # Panics
///
/// If `bands` is 0, or the settings leave a band with a negative width.
pub fn erb_widths(sample_rate: u32, fft_size: usize, bands: usize, min_width: i32) -> Vec<usize> {
    fn freq_to_erb(hz: f64) -> f64 {
        9.265 * (hz / (24.7 * 9.265)).ln_1p()
    }
    fn erb_to_freq(erb: f64) -> f64 {
        24.7 * 9.265 * ((erb / 9.265).exp() - 1.0)
    }
    let low = freq_to_erb(0.0);
    let high = freq_to_erb(f64::from(sample_rate) / 2.0);
    let step = (high - low) / bands as f64;
    let mut widths = vec![0i32; bands];
    let mut previous = 0;
    let mut over = 0;
    for i in 1..=bands {
        let bin = round_to_int(
            erb_to_freq(low + i as f64 * step) / (f64::from(sample_rate) / fft_size as f64),
        );
        let mut width = bin - previous - over;
        if width < min_width {
            over = min_width - width;
            width = min_width;
        } else {
            over = 0;
        }
        widths[i - 1] = width;
        previous = bin;
    }
    widths[bands - 1] += 1;
    let too_large = widths.iter().sum::<i32>() - (fft_size / 2 + 1) as i32;
    if too_large > 0 {
        widths[bands - 1] -= too_large;
    }
    widths
        .into_iter()
        .map(|w| usize::try_from(w).expect("a negative ERB band width"))
        .collect()
}

/// DeepFilterNet 3 speech enhancement (#39), as libDF runs it (Rikorose/DeepFilterNet at
/// v0.5.6, MIT or Apache-2.0), ported to Rust from mobile's Kotlin port: a 960-point STFT with
/// 480 hop at 48 kHz, ERB and complex features with exponential normalization, then the
/// network's ERB gains for the whole band and its deep filter (five frames, two of lookahead)
/// for the lowest 96 bins.
///
/// The official ONNX export runs whole sequences, so the sound goes through in chunks of
/// [`CHUNK`] frames, each with [`WARM_UP`] frames before it for the recurrent layers to settle,
/// and streams through: memory stays the same for any length. The output lines up with the
/// input sample for sample.
#[derive(Debug)]
pub struct DeepFilterNet<M> {
    model: M,
    fft: Fft,
    window: Vec<f32>,
}

impl<M: DeepFilterModel> DeepFilterNet<M> {
    /// Speech enhancement with the network `model`.
    pub fn new(model: M) -> Self {
        Self {
            model,
            fft: Fft::new(FFT),
            window: (0..FFT)
                .map(|i| {
                    let s = (0.5 * PI * (i as f64 + 0.5) / (FFT / 2) as f64).sin();
                    (0.5 * PI * s * s).sin() as f32
                })
                .collect(),
        }
    }

    /// The network.
    pub fn model(&self) -> &M {
        &self.model
    }

    /// Gives the network back.
    pub fn into_model(self) -> M {
        self.model
    }
}

impl<M: DeepFilterModel> VoiceDenoiser for DeepFilterNet<M> {
    type Error = M::Error;

    /// Enhances `length` samples from `source` into `sink`. `on_progress` gets 0 to 1.
    fn process(
        &mut self,
        source: &mut dyn SampleSource,
        length: u64,
        sink: &mut dyn SampleSink,
        on_progress: &mut dyn FnMut(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), M::Error> {
        let Self { model, fft, window } = self;
        let frames = ((length + FFT as u64) / HOP as u64) as usize;
        let mut analysis = Analysis::new();
        let mut history = FrameHistory::new(WARM_UP + CHUNK + TAIL + CONV_LOOKAHEAD + ORDER + 2);
        let mut synthesis = Synthesis::new(FFT - HOP, length);
        let mut produced = 0;
        let mut start = 0;
        while start < frames && !stopped() {
            let end = frames.min(start + CHUNK);
            // The network needs features up to its tail plus its lookahead; the deep filter
            // needs spectra two frames ahead.
            let need = frames.min(end + TAIL + CONV_LOOKAHEAD);
            while produced < need {
                analysis.next(source, fft, window, history.add(produced));
                produced += 1;
            }
            let from = start.saturating_sub(WARM_UP);
            let to = frames.min(end + TAIL);
            let estimate = run_model(model, &history, from, to, frames)?;
            for t in start..end {
                history.enhance(t, frames, &estimate, t - from);
                synthesis.add(sink, fft, window, &history.output_re, &history.output_im);
            }
            on_progress(end as f32 / frames as f32);
            start = end;
        }
        Ok(())
    }
}

/// Runs the network on frames `from` to `to`, with the features shifted by its lookahead.
fn run_model<M: DeepFilterModel>(
    model: &mut M,
    history: &FrameHistory,
    from: usize,
    to: usize,
    frames: usize,
) -> Result<Estimate, M::Error> {
    let count = to - from;
    let mut erb = vec![0f32; count * NB_ERB];
    let mut spec = vec![0f32; 2 * count * NB_DF];
    for i in 0..count {
        let t = from + i + CONV_LOOKAHEAD;
        if t >= frames {
            continue;
        }
        let frame = history.get(t);
        erb[i * NB_ERB..(i + 1) * NB_ERB].copy_from_slice(&frame.erb);
        for f in 0..NB_DF {
            spec[i * NB_DF + f] = frame.feat_re[f];
            spec[count * NB_DF + i * NB_DF + f] = frame.feat_im[f];
        }
    }
    let estimate = model.run(&erb, &spec, count)?;
    assert!(
        estimate.gains.len() >= count * NB_ERB && estimate.coefs.len() >= count * NB_DF * ORDER * 2,
        "the network gave {} gains and {} coefficients for {count} frames",
        estimate.gains.len(),
        estimate.coefs.len()
    );
    Ok(estimate)
}

/// One frame: its spectrum and its two feature sets.
#[derive(Debug, Clone)]
struct Frame {
    re: [f32; FREQS],
    im: [f32; FREQS],
    erb: [f32; NB_ERB],
    feat_re: [f32; NB_DF],
    feat_im: [f32; NB_DF],
}

impl Frame {
    fn new() -> Self {
        Self {
            re: [0.0; FREQS],
            im: [0.0; FREQS],
            erb: [0.0; NB_ERB],
            feat_re: [0.0; NB_DF],
            feat_im: [0.0; NB_DF],
        }
    }
}

/// The last `capacity` frames, by absolute index, and the output spectrum.
#[derive(Debug)]
struct FrameHistory {
    frames: Vec<Frame>,
    output_re: Vec<f32>,
    output_im: Vec<f32>,
}

impl FrameHistory {
    fn new(capacity: usize) -> Self {
        Self {
            frames: (0..capacity).map(|_| Frame::new()).collect(),
            output_re: vec![0.0; FREQS],
            output_im: vec![0.0; FREQS],
        }
    }

    fn add(&mut self, index: usize) -> &mut Frame {
        let capacity = self.frames.len();
        &mut self.frames[index % capacity]
    }

    fn get(&self, index: usize) -> &Frame {
        &self.frames[index % self.frames.len()]
    }

    /// Frame `t`'s enhanced spectrum: ERB gains above the deep filter, the deep filter below.
    fn enhance(&mut self, t: usize, frames: usize, estimate: &Estimate, row: usize) {
        let capacity = self.frames.len();
        let frame = &self.frames[t % capacity];
        let out_re = &mut self.output_re;
        let out_im = &mut self.output_im;
        let widths = &*WIDTHS;
        let mut bin = 0;
        for band in 0..NB_ERB {
            let gain = estimate.gains[row * NB_ERB + band];
            for _ in 0..widths[band] {
                out_re[bin] = frame.re[bin] * gain;
                out_im[bin] = frame.im[bin] * gain;
                bin += 1;
            }
        }
        for f in 0..NB_DF {
            let mut re = 0f32;
            let mut im = 0f32;
            for k in 0..ORDER {
                let source = t as i64 - (ORDER - 1 - DF_LOOKAHEAD) as i64 + k as i64;
                if source < 0 || source >= frames as i64 {
                    continue;
                }
                let s = &self.frames[source as usize % capacity];
                let c = ((row * NB_DF + f) * ORDER + k) * 2;
                let cr = estimate.coefs[c];
                let ci = estimate.coefs[c + 1];
                re += s.re[f] * cr - s.im[f] * ci;
                im += s.re[f] * ci + s.im[f] * cr;
            }
            out_re[f] = re;
            out_im[f] = im;
        }
    }
}

/// libDF's frame analysis and features: windowed FFT, ERB energies and unit-normed bins.
#[derive(Debug)]
struct Analysis {
    memory: Vec<f32>,
    input: Vec<f32>,
    re: Vec<f64>,
    im: Vec<f64>,
    mean_norm: Vec<f32>,
    unit_norm: Vec<f32>,
    ended: bool,
}

impl Analysis {
    fn new() -> Self {
        Self {
            memory: vec![0.0; FFT - HOP],
            input: vec![0.0; HOP],
            re: vec![0.0; FFT],
            im: vec![0.0; FFT],
            mean_norm: (0..NB_ERB)
                .map(|i| -60.0 + i as f32 * (-90.0 + 60.0) / (NB_ERB - 1) as f32)
                .collect(),
            unit_norm: (0..NB_DF)
                .map(|i| 0.001 + i as f32 * (0.0001 - 0.001) / (NB_DF - 1) as f32)
                .collect(),
            ended: false,
        }
    }

    fn next(
        &mut self,
        source: &mut dyn SampleSource,
        fft: &mut Fft,
        window: &[f32],
        frame: &mut Frame,
    ) {
        self.fill(source);
        for i in 0..FFT - HOP {
            self.re[i] = f64::from(self.memory[i] * window[i]);
        }
        for i in 0..HOP {
            self.re[FFT - HOP + i] = f64::from(self.input[i] * window[FFT - HOP + i]);
        }
        self.im.fill(0.0);
        self.memory[..HOP].copy_from_slice(&self.input);
        fft.transform(&mut self.re, &mut self.im, false);
        for f in 0..FREQS {
            frame.re[f] = (self.re[f] * WNORM) as f32;
            frame.im[f] = (self.im[f] * WNORM) as f32;
        }
        let widths = &*WIDTHS;
        let mut bin = 0;
        for band in 0..NB_ERB {
            let mut energy = 0f32;
            let width = widths[band];
            for _ in 0..width {
                energy += frame.re[bin] * frame.re[bin] + frame.im[bin] * frame.im[bin];
                bin += 1;
            }
            let db = log10_f32(energy / width as f32 + 1e-10) * 10.0;
            self.mean_norm[band] = db * (1.0 - ALPHA) + self.mean_norm[band] * ALPHA;
            frame.erb[band] = (db - self.mean_norm[band]) / 40.0;
        }
        for f in 0..NB_DF {
            let r = frame.re[f];
            let i = frame.im[f];
            self.unit_norm[f] = (r * r + i * i).sqrt() * (1.0 - ALPHA) + self.unit_norm[f] * ALPHA;
            let scale = 1.0 / self.unit_norm[f].sqrt();
            frame.feat_re[f] = r * scale;
            frame.feat_im[f] = i * scale;
        }
    }

    /// The next hop of input, padded with silence after the end.
    fn fill(&mut self, source: &mut dyn SampleSource) {
        let mut filled = 0;
        while filled < HOP && !self.ended {
            match source.read(&mut self.input[filled..HOP]) {
                None => self.ended = true,
                Some(n) => filled += n,
            }
        }
        self.input[filled..HOP].fill(0.0);
    }
}

/// Inverse FFT, window and overlap-add; drops the STFT's delay and stops at the length.
#[derive(Debug)]
struct Synthesis {
    skip: usize,
    left: u64,
    memory: Vec<f32>,
    re: Vec<f64>,
    im: Vec<f64>,
    out: Vec<f32>,
}

impl Synthesis {
    fn new(skip: usize, left: u64) -> Self {
        Self {
            skip,
            left,
            memory: vec![0.0; FFT - HOP],
            re: vec![0.0; FFT],
            im: vec![0.0; FFT],
            out: vec![0.0; HOP],
        }
    }

    fn add(
        &mut self,
        sink: &mut dyn SampleSink,
        fft: &mut Fft,
        window: &[f32],
        s_re: &[f32],
        s_im: &[f32],
    ) {
        // The full spectrum from the half one, then the unnormalized inverse as realfft does.
        for f in 0..FREQS {
            self.re[f] = f64::from(s_re[f]);
            self.im[f] = f64::from(s_im[f]);
        }
        for f in FREQS..FFT {
            self.re[f] = f64::from(s_re[FFT - f]);
            self.im[f] = -f64::from(s_im[FFT - f]);
        }
        fft.transform(&mut self.re, &mut self.im, true);
        for i in 0..HOP {
            self.out[i] = (self.re[i] * f64::from(window[i])) as f32 + self.memory[i];
        }
        for i in 0..FFT - HOP {
            self.memory[i] = (self.re[HOP + i] * f64::from(window[HOP + i])) as f32;
        }
        self.emit(sink, HOP);
    }

    fn emit(&mut self, sink: &mut dyn SampleSink, count: usize) {
        let mut from = 0;
        if self.skip > 0 {
            from = self.skip.min(count);
            self.skip -= from;
        }
        let n = ((count - from) as u64).min(self.left) as usize;
        if n == 0 {
            return;
        }
        sink.write(&self.out[from..from + n]);
        self.left -= n as u64;
    }
}
