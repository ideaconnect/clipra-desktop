//! Audio mixing, time stretch, DSP and audio I/O (docs/architecture.md, section 7).
//!
//! The engine's format is 32-bit float, interleaved stereo, 48 kHz. [`AudioOutput`] plays it on
//! the system's default device, and its [`AudioClock`] is the master clock of the preview: the
//! picture follows the sound, never the other way round (ADR 0004).

mod input;
mod output;
pub mod sonic;

pub use input::AudioInput;
pub use output::{AudioClock, AudioOutput, AudioOutputError};
pub use sonic::Sonic;

/// The engine's sample rate.
pub const SAMPLE_RATE: u32 = 48_000;
/// The engine's channel count.
pub const CHANNELS: usize = 2;
