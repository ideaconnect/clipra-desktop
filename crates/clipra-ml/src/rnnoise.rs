//! RNNoise (xiph/rnnoise v0.2, BSD-3-Clause), the lite engine of AI voice cleanup (#39), ported
//! from mobile `ml:voice`'s `RnNoise`: a small recurrent network over 480-sample frames at
//! 48 kHz, built into the app with its weights (`native/rnnoise`, built by `build.rs`). It runs
//! on the CPU in real time and more, a recorded exception to "GPU first" (ADR 0005).
//!
//! RNNoise delays its output by [`RnNoise::DELAY`] samples; this takes the delay out, so the
//! output lines up with the input.

use std::convert::Infallible;

use clipra_audio::{SampleSink, SampleSource, VoiceDenoiser};

#[cfg(clipra_rnnoise)]
mod ffi {
    use std::ffi::{c_float, c_int, c_void};

    #[repr(C)]
    pub struct DenoiseState {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        pub fn rnnoise_create(model: *mut c_void) -> *mut DenoiseState;
        pub fn rnnoise_destroy(state: *mut DenoiseState);
        pub fn rnnoise_get_frame_size() -> c_int;
        pub fn rnnoise_process_frame(
            state: *mut DenoiseState,
            out: *mut c_float,
            input: *const c_float,
        ) -> c_float;
    }
}

/// Why RNNoise can't run.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RnNoiseError {
    /// Built with `CLIPRA_NO_RNNOISE=1`.
    #[error("RNNoise is not built into this app")]
    NotAvailable,
    /// The library could not make its state (out of memory).
    #[error("RNNoise could not start")]
    NoState,
}

/// One RNNoise denoiser: its state carries over from frame to frame.
pub struct RnNoise {
    #[cfg(clipra_rnnoise)]
    state: std::ptr::NonNull<ffi::DenoiseState>,
}

// The state is only touched through `&mut self`.
unsafe impl Send for RnNoise {}

impl RnNoise {
    /// The samples RNNoise's output lags its input: one frame for its STFT, and one more, as
    /// v0.2 applies each frame's gains to the frame before it (`delayed_X`).
    pub const DELAY: usize = 960;
    /// The samples of one frame at 48 kHz.
    pub const FRAME: usize = 480;
    /// Frames handed to the library at a time.
    const FRAMES: usize = 100;
    /// RNNoise expects samples in the 16-bit range.
    const SCALE: f32 = 32768.0;

    /// Whether RNNoise is built into this app.
    pub fn is_available() -> bool {
        cfg!(clipra_rnnoise)
    }

    /// A fresh denoiser.
    pub fn new() -> Result<Self, RnNoiseError> {
        #[cfg(clipra_rnnoise)]
        {
            // SAFETY: a null model asks for the built-in weights.
            let state = unsafe { ffi::rnnoise_create(std::ptr::null_mut()) };
            let state = std::ptr::NonNull::new(state).ok_or(RnNoiseError::NoState)?;
            // SAFETY: a plain query of a constant.
            let size = unsafe { ffi::rnnoise_get_frame_size() };
            debug_assert_eq!(size as usize, Self::FRAME);
            Ok(Self { state })
        }
        #[cfg(not(clipra_rnnoise))]
        {
            Err(RnNoiseError::NotAvailable)
        }
    }

    /// Denoises `frames` whole frames of `input` into `output`.
    #[cfg_attr(not(clipra_rnnoise), allow(unused_variables))]
    fn process_frames(&mut self, input: &[f32], output: &mut [f32]) {
        debug_assert_eq!(input.len(), output.len());
        #[cfg(clipra_rnnoise)]
        for (out, frame) in output
            .as_chunks_mut::<{ Self::FRAME }>()
            .0
            .iter_mut()
            .zip(input.as_chunks::<{ Self::FRAME }>().0)
        {
            // SAFETY: both frames are FRAME samples long, the size the library reads and writes.
            unsafe {
                ffi::rnnoise_process_frame(self.state.as_ptr(), out.as_mut_ptr(), frame.as_ptr());
            }
        }
    }
}

impl Drop for RnNoise {
    fn drop(&mut self) {
        #[cfg(clipra_rnnoise)]
        // SAFETY: the state was made by rnnoise_create and is destroyed once.
        unsafe {
            ffi::rnnoise_destroy(self.state.as_ptr());
        }
    }
}

impl VoiceDenoiser for RnNoise {
    type Error = Infallible;

    fn process(
        &mut self,
        source: &mut dyn SampleSource,
        length: u64,
        sink: &mut dyn SampleSink,
        on_progress: &mut dyn FnMut(f32),
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), Infallible> {
        let mut input = vec![0f32; Self::FRAME * Self::FRAMES];
        let mut output = vec![0f32; input.len()];
        let mut skip = Self::DELAY;
        let mut left = length;
        let mut read = 0u64;
        let mut ended = false;
        while left > 0 && !stopped() {
            let mut filled = 0;
            while filled < input.len() && !ended {
                match source.read(&mut input[filled..]) {
                    Some(n) => filled += n,
                    None => ended = true,
                }
            }
            // After the end, silence pushes the last samples through the delay.
            input[filled..].fill(0.0);
            read += filled as u64;
            for s in &mut input {
                *s *= Self::SCALE;
            }
            self.process_frames(&input, &mut output);
            for s in &mut output {
                *s /= Self::SCALE;
            }
            let from = skip.min(output.len());
            skip -= from;
            let n = ((output.len() - from) as u64).min(left) as usize;
            if n > 0 {
                sink.write(&output[from..from + n]);
                left -= n as u64;
            }
            on_progress((read as f32 / length as f32).min(1.0));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As long out as in, the delay taken out and the end pushed through (the alignment is
    /// checked on speech in `tests/rnnoise.rs`).
    #[test]
    fn keeps_the_length() {
        let Ok(mut rnnoise) = RnNoise::new() else {
            return println!("Skipped: built without RNNoise");
        };
        // 1.05 s of quiet noise: not a whole block of frames.
        let length = 50_400usize;
        let samples: Vec<f32> = (0..length)
            .map(|i| 0.01 * ((i * 7919 % 1000) as f32 / 500.0 - 1.0))
            .collect();
        let mut at = 0;
        let mut source = |buffer: &mut [f32]| {
            if at >= samples.len() {
                return None;
            }
            let n = buffer.len().min(samples.len() - at);
            buffer[..n].copy_from_slice(&samples[at..at + n]);
            at += n;
            Some(n)
        };
        let mut out = Vec::new();
        let mut sink = |s: &[f32]| out.extend_from_slice(s);
        let mut last = 0.0;
        rnnoise
            .process(
                &mut source,
                length as u64,
                &mut sink,
                &mut |p| last = p,
                &|| false,
            )
            .unwrap();
        assert_eq!(out.len(), length);
        assert_eq!(last, 1.0);
        assert!(out.iter().all(|s| s.is_finite()));
    }
}
