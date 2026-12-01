//! Audio mixing, time stretch, DSP and audio I/O (docs/architecture.md, section 7).
//!
//! The engine's format is 32-bit float, interleaved stereo, 48 kHz. [`AudioOutput`] plays it on
//! the system's default device, and its [`AudioClock`] is the master clock of the preview: the
//! picture follows the sound, never the other way round (ADR 0004).

pub mod analysis;
pub mod deep_filter;
pub mod fft;
mod input;
mod kotlin;
pub mod loudness;
mod output;
pub mod resampler;
pub mod sonic;
pub mod spectral_gate;

pub use analysis::{BeatDetector, Beats, SpeechDetector};
pub use deep_filter::{
    DeepFilterModel, DeepFilterNet, Estimate, SampleSink, SampleSource, VoiceDenoiser,
};
pub use fft::Fft;
pub use input::AudioInput;
pub use loudness::LoudnessMeter;
pub use output::{AudioClock, AudioOutput, AudioOutputError};
pub use resampler::Resampler;
pub use sonic::Sonic;
pub use spectral_gate::{NoiseProfile, SpectralGate};

/// The engine's sample rate.
pub const SAMPLE_RATE: u32 = 48_000;
/// The engine's channel count.
pub const CHANNELS: usize = 2;
