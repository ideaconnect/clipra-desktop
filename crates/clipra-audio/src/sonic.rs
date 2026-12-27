// Copyright (C) 2017 The Android Open Source Project
// Copyright (C) 2010 Bill Cox, Sonic Library
// Copyright (C) 2026 IDCT Bartosz Pachołek (Rust port)
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//      http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// Modified: ported to Rust from AndroidX Media3 1.11.0,
// libraries/common/src/main/java/androidx/media3/common/audio/Sonic.java (its float sample path,
// `SonicFloatImpl`), which is based on https://github.com/waywardgeek/sonic. The algorithm,
// constants, arithmetic and buffer handling are kept; the API is shaped for Rust slices and
// speed, pitch and rate can be changed between calls (see `Sonic`).

//! Sonic, the time stretcher and resampler Media3 uses (ADR 0004, point 9).
//!
//! Speed changes keep the pitch: Sonic finds the pitch period of the sound (AMDF) and removes or
//! repeats whole periods with an overlap-add, so a clip played at 2x keeps its voices at their
//! own pitch, as on mobile, where Media3 runs this same algorithm.

/// The lowest pitch the period search looks for (its longest period), in hertz.
const MINIMUM_PITCH: u32 = 65;
/// The highest pitch the period search looks for (its shortest period), in hertz.
const MAXIMUM_PITCH: u32 = 400;
/// The pitch search first works on the input downsampled to about this rate, in hertz.
const AMDF_FREQUENCY: u32 = 4000;

/// Speeds within `MINIMUM_SLOWDOWN_RATE..=MINIMUM_SPEEDUP_RATE` copy the input unchanged.
const MINIMUM_SPEEDUP_RATE: f32 = 1.00001;
const MINIMUM_SLOWDOWN_RATE: f32 = 0.99999;

/// Changes the speed of interleaved `f32` audio while keeping its pitch, changes its pitch
/// while keeping its speed, and resamples it.
///
/// A port of Media3's `Sonic` (float samples). It is a stream processor: queue input with
/// [`queue_input`](Self::queue_input), read what is ready with
/// [`read_output`](Self::read_output), and call [`flush`](Self::flush) at the end of the stream
/// to get the tail. [`reset`](Self::reset) starts a new stream.
///
/// | Here | Media3 `Sonic` |
/// |---|---|
/// | `queue_input` | `queueInput` |
/// | `read_output`, `read_output_into` | `getOutput` |
/// | `flush` | `queueEndOfStream` |
/// | `reset` | `flush` |
/// | `samples_available` | `getOutputSize` (in samples, not bytes) |
/// | `pending_input_frames` | `getPendingInputBytes` (in frames, not bytes) |
///
/// Media3 fixes speed, pitch and rate when it builds a `Sonic`. Here they can be changed at any
/// time and apply to the input processed after the change, the
/// [`pending_input_frames`](Self::pending_input_frames) included.
///
/// Media3's `SpeedChangingAudioProcessor` changes speed by ending the stream at the change:
/// [`flush`](Self::flush), read the output, set the new speed, then [`reset`](Self::reset) and
/// queue the rest. Every change is then a cut in the wave, and a ramp has dozens. On the desktop a
/// speed ramp differs from the phone here on purpose (#290): the engine changes the speed inside
/// one stream, so the wave stays whole, and keeps the sound in step with the picture by choosing
/// each step's speed (`RampSound` in `clipra-engine`'s `audio_mix.rs`).
#[derive(Clone)]
pub struct Sonic {
    input_sample_rate: u32,
    channels: usize,
    speed: f32,
    pitch: f32,
    rate: f32,
    min_period: usize,
    max_period: usize,
    max_required_frame_count: usize,

    down_sample_buffer: Vec<f32>,
    input_buffer: Vec<f32>,
    output_buffer: Vec<f32>,
    pitch_buffer: Vec<f32>,

    input_frame_count: usize,
    output_frame_count: usize,
    pitch_frame_count: usize,
    old_rate_position: i64,
    new_rate_position: i64,

    /// Frames still to be copied from the input buffer directly to the output buffer.
    ///
    /// Only relevant to time stretching in `change_speed`, when more frames need to be copied to
    /// the output buffer than the input buffer holds, and Sonic must wait for more input (or
    /// the end of the stream).
    remaining_input_to_copy_frame_count: usize,

    prev_period: usize,
    accumulated_speed_adjustment_error: f64,

    min_diff: f64,
    max_diff: f64,
    prev_min_diff: f64,
}

impl std::fmt::Debug for Sonic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sonic")
            .field("sample_rate", &self.input_sample_rate)
            .field("channels", &self.channels)
            .field("speed", &self.speed)
            .field("pitch", &self.pitch)
            .field("rate", &self.rate)
            .field("pending_input_frames", &self.input_frame_count)
            .field("frames_available", &self.output_frame_count)
            .finish_non_exhaustive()
    }
}

impl Sonic {
    /// Creates a Sonic stream for `channels` interleaved channels at `sample_rate` hertz, with
    /// speed, pitch and rate 1 (the output equals the input).
    ///
    /// # Panics
    ///
    /// If `channels` is 0 or `sample_rate` is below 400 Hz (the pitch search needs a period of
    /// at least one frame).
    #[must_use]
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        assert!(channels > 0, "Sonic needs at least one channel");
        assert!(
            sample_rate >= MAXIMUM_PITCH,
            "Sonic needs a sample rate of at least {MAXIMUM_PITCH} Hz, got {sample_rate}"
        );
        let min_period = (sample_rate / MAXIMUM_PITCH) as usize;
        let max_period = (sample_rate / MINIMUM_PITCH) as usize;
        let max_required_frame_count = 2 * max_period;
        Self {
            input_sample_rate: sample_rate,
            channels,
            speed: 1.0,
            pitch: 1.0,
            rate: 1.0,
            min_period,
            max_period,
            max_required_frame_count,
            down_sample_buffer: vec![0.0; max_required_frame_count],
            input_buffer: vec![0.0; max_required_frame_count * channels],
            output_buffer: vec![0.0; max_required_frame_count * channels],
            pitch_buffer: vec![0.0; max_required_frame_count * channels],
            input_frame_count: 0,
            output_frame_count: 0,
            pitch_frame_count: 0,
            old_rate_position: 0,
            new_rate_position: 0,
            remaining_input_to_copy_frame_count: 0,
            prev_period: 0,
            accumulated_speed_adjustment_error: 0.0,
            min_diff: 0.0,
            max_diff: 0.0,
            prev_min_diff: 0.0,
        }
    }

    /// The input sample rate, in hertz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.input_sample_rate
    }

    /// The number of interleaved channels.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The speed factor: 2 plays twice as fast (half as long) at the same pitch.
    #[must_use]
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// The pitch factor: 2 sounds an octave higher at the same speed.
    #[must_use]
    pub fn pitch(&self) -> f32 {
        self.pitch
    }

    /// The resampling rate, input sample rate over output sample rate.
    #[must_use]
    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// Sets the speed factor (Media3's `speed`); the mobile app changes speed with pitch 1.
    ///
    /// Near 1x Sonic inserts or drops one pitch period and then copies a long stretch as it is
    /// (0.6 s of an 80 Hz hum at 0.98x). What is left of that stretch when the speed changes is
    /// played at the new speed.
    ///
    /// # Panics
    ///
    /// If `speed` is not a positive finite number.
    pub fn set_speed(&mut self, speed: f32) {
        assert!(
            speed > 0.0 && speed.is_finite(),
            "speed must be positive, got {speed}"
        );
        if self.speed != speed {
            self.speed = speed;
            self.remaining_input_to_copy_frame_count = 0;
        }
    }

    /// Sets the pitch factor (Media3's `pitch`).
    ///
    /// # Panics
    ///
    /// If `pitch` is not a positive finite number.
    pub fn set_pitch(&mut self, pitch: f32) {
        assert!(
            pitch > 0.0 && pitch.is_finite(),
            "pitch must be positive, got {pitch}"
        );
        if self.pitch != pitch {
            self.pitch = pitch;
            self.reset_rate_positions();
        }
    }

    /// Sets the resampling rate, input sample rate over output sample rate (Media3's `rate`).
    /// A rate of 2 halves the number of frames: played at the input sample rate, the sound is
    /// faster and higher, as in Bill Cox's Sonic.
    ///
    /// # Panics
    ///
    /// If `rate` is not a positive finite number.
    pub fn set_rate(&mut self, rate: f32) {
        assert!(
            rate > 0.0 && rate.is_finite(),
            "rate must be positive, got {rate}"
        );
        if self.rate != rate {
            self.rate = rate;
            self.reset_rate_positions();
        }
    }

    /// Sets the rate so that the output is at `output_sample_rate` hertz, as Media3's
    /// `SonicAudioProcessor.setOutputSampleRateHz` does (`rate = input / output`, in `f32`).
    ///
    /// # Panics
    ///
    /// If `output_sample_rate` is 0.
    pub fn set_output_sample_rate(&mut self, output_sample_rate: u32) {
        assert!(
            output_sample_rate > 0,
            "the output sample rate must be positive"
        );
        self.set_rate(self.input_sample_rate as f32 / output_sample_rate as f32);
    }

    /// Frames queued but not processed yet; they wait for more input or [`flush`](Self::flush).
    #[must_use]
    pub fn pending_input_frames(&self) -> usize {
        self.input_frame_count
    }

    /// The most frames that can be [pending](Self::pending_input_frames): with one more, Sonic has
    /// the two longest pitch periods it needs to go on.
    #[must_use]
    pub fn max_pending_input_frames(&self) -> usize {
        self.max_required_frame_count - 1
    }

    /// Output frames ready to read.
    #[must_use]
    pub fn frames_available(&self) -> usize {
        self.output_frame_count
    }

    /// Output samples ready to read (frames times channels).
    #[must_use]
    pub fn samples_available(&self) -> usize {
        self.output_frame_count * self.channels
    }

    /// Queues interleaved samples and processes as much of them as possible.
    ///
    /// `samples.len()` must be a multiple of the channel count; a trailing partial frame is
    /// ignored (and is a debug assertion). NaN and infinite samples are queued as silence.
    pub fn queue_input(&mut self, samples: &[f32]) {
        debug_assert!(
            samples.len().is_multiple_of(self.channels),
            "queue_input takes whole frames: {} samples for {} channels",
            samples.len(),
            self.channels
        );
        let frames_to_write = samples.len() / self.channels;
        let sample_count = frames_to_write * self.channels;
        self.ensure_additional_frames_in_input_buffer(frames_to_write);
        let start = self.input_frame_count * self.channels;
        for (to, &from) in self.input_buffer[start..start + sample_count]
            .iter_mut()
            .zip(&samples[..sample_count])
        {
            // Not in Media3: a NaN or infinity would make the pitch search find no period and
            // never advance, so it is queued as silence. Finite samples pass unchanged.
            *to = if from.is_finite() { from } else { 0.0 };
        }
        self.input_frame_count += frames_to_write;
        self.process_stream_input();
    }

    /// Appends every available output sample to `out` and returns how many it appended.
    pub fn read_output(&mut self, out: &mut Vec<f32>) -> usize {
        let samples = self.samples_available();
        let start = out.len();
        out.resize(start + samples, 0.0);
        self.read_output_into(&mut out[start..])
    }

    /// Writes as many whole frames of output as fit in `out` and returns how many samples it
    /// wrote. The rest stays available for the next read.
    pub fn read_output_into(&mut self, out: &mut [f32]) -> usize {
        let frames_to_read = (out.len() / self.channels).min(self.output_frame_count);
        let samples = frames_to_read * self.channels;
        out[..samples].copy_from_slice(&self.output_buffer[..samples]);
        self.output_frame_count -= frames_to_read;
        self.output_buffer.copy_within(
            samples..samples + self.output_frame_count * self.channels,
            0,
        );
        samples
    }

    /// Ends the stream: processes everything queued so far, so that the tail of the sound can be
    /// read. No delay is added, but flushing in the middle of a word could distort it (Media3's
    /// `queueEndOfStream`).
    pub fn flush(&mut self) {
        let remaining_frame_count = self.input_frame_count;
        let s = f64::from(self.speed / self.pitch);
        let r = f64::from(self.rate * self.pitch);

        // Frames waiting to be copied directly to the output are not counted as input frames,
        // because Sonic does not process them.
        let adjusted_remaining_frames =
            remaining_frame_count as i64 - self.remaining_input_to_copy_frame_count as i64;

        // The frames waiting to be copied are added to the output directly; otherwise the
        // expected output would be off and Sonic would output a wrong number of frames.
        let expected_output_frames = self.output_frame_count as i64
            + ((adjusted_remaining_frames as f64 / s
                + self.remaining_input_to_copy_frame_count as f64
                + self.accumulated_speed_adjustment_error
                + self.pitch_frame_count as f64)
                / r
                + 0.5) as i32 as i64;
        self.accumulated_speed_adjustment_error = 0.0;

        // Add enough silence to flush both the input and the pitch buffers.
        let silence_frames = 2 * self.max_required_frame_count;
        self.ensure_additional_frames_in_input_buffer(remaining_frame_count + silence_frames);
        let start = remaining_frame_count * self.channels;
        self.input_buffer[start..start + silence_frames * self.channels].fill(0.0);
        self.input_frame_count += silence_frames;
        self.process_stream_input();
        // Throw away the extra frames the silence produced.
        if self.output_frame_count as i64 > expected_output_frames {
            // The expected count might be negative, so it is bounded below by 0.
            self.output_frame_count = expected_output_frames.max(0) as usize;
        }
        // Empty the input and pitch buffers.
        self.input_frame_count = 0;
        self.remaining_input_to_copy_frame_count = 0;
        self.pitch_frame_count = 0;
    }

    /// Clears the stream, queued input and unread output, to start a new stream with the
    /// current speed, pitch and rate (Media3's `flush`).
    pub fn reset(&mut self) {
        self.input_frame_count = 0;
        self.output_frame_count = 0;
        self.pitch_frame_count = 0;
        self.old_rate_position = 0;
        self.new_rate_position = 0;
        self.remaining_input_to_copy_frame_count = 0;
        self.prev_period = 0;
        self.accumulated_speed_adjustment_error = 0.0;
        self.prev_min_diff = 0.0;
        self.min_diff = 0.0;
        self.max_diff = 0.0;
    }

    // Internal methods.

    /// Restarts the resampler's position in its rate cycle, as Bill Cox's Sonic does when the
    /// rate changes, so that the cycle of the new rate starts from 0.
    fn reset_rate_positions(&mut self) {
        self.old_rate_position = 0;
        self.new_rate_position = 0;
    }

    fn copy_to_output(&mut self, position_frames: usize, frame_count: usize) {
        self.ensure_additional_frames_in_output_buffer(frame_count);
        let ch = self.channels;
        let from = position_frames * ch;
        let to = self.output_frame_count * ch;
        let len = frame_count * ch;
        self.output_buffer[to..to + len].copy_from_slice(&self.input_buffer[from..from + len]);
        self.output_frame_count += frame_count;
    }

    fn copy_input_to_output(&mut self, position_frames: usize) -> usize {
        let frame_count = self
            .max_required_frame_count
            .min(self.remaining_input_to_copy_frame_count);
        self.copy_to_output(position_frames, frame_count);
        self.remaining_input_to_copy_frame_count -= frame_count;
        frame_count
    }

    fn find_pitch_period(&mut self, position_frames: usize) -> usize {
        // Find the pitch period. This is a critical step, and we may have to try multiple ways to
        // get a good answer. This version uses AMDF. To improve speed, we down sample by an
        // integer factor to get near AMDF_FREQUENCY, and then do it again with a narrower
        // frequency range without down sampling.
        let mut period;
        let skip = if self.input_sample_rate > AMDF_FREQUENCY {
            (self.input_sample_rate / AMDF_FREQUENCY) as usize
        } else {
            1
        };
        if self.channels == 1 && skip == 1 {
            period = self.find_pitch_period_in_range_with_input_buffer(
                position_frames,
                self.min_period,
                self.max_period,
            );
        } else {
            self.down_sample_input(position_frames, skip);
            period = self.find_pitch_period_in_range_with_down_sample_buffer(
                0,
                self.min_period / skip,
                self.max_period / skip,
            );
            if skip != 1 {
                period *= skip;
                // Java's int arithmetic: `period - skip * 4` may go below 0 before the clamp.
                let min_p = (period as i64 - (skip * 4) as i64).max(self.min_period as i64);
                let max_p = (period + skip * 4).min(self.max_period);
                let min_p = min_p as usize;
                if self.channels == 1 {
                    period = self.find_pitch_period_in_range_with_input_buffer(
                        position_frames,
                        min_p,
                        max_p,
                    );
                } else {
                    self.down_sample_input(position_frames, 1);
                    period =
                        self.find_pitch_period_in_range_with_down_sample_buffer(0, min_p, max_p);
                }
            }
        }
        let ret_period = if self.is_previous_period_better() {
            self.prev_period
        } else {
            period
        };
        self.update_previous_min_diff();
        self.prev_period = period;
        ret_period
    }

    fn adjust_rate(&mut self, rate: f32, original_output_frame_count: usize) {
        if self.output_frame_count == original_output_frame_count {
            return;
        }

        // i64 avoids overflow in the products below; the values themselves stay well within
        // 32 bits. The division is in f32, as in Java (`int / float`).
        let mut new_sample_rate = (self.input_sample_rate as f32 / rate) as i64;
        let mut old_sample_rate = i64::from(self.input_sample_rate);
        // Reduce the ratio to help with the integer math.
        while new_sample_rate != 0
            && old_sample_rate != 0
            && new_sample_rate % 2 == 0
            && old_sample_rate % 2 == 0
        {
            new_sample_rate /= 2;
            old_sample_rate /= 2;
        }
        self.move_new_samples_to_pitch_buffer(original_output_frame_count);
        // Leave at least one pitch sample in the buffer.
        for position in 0..self.pitch_frame_count.saturating_sub(1) {
            while (self.old_rate_position + 1) * new_sample_rate
                > self.new_rate_position * old_sample_rate
            {
                self.ensure_additional_frames_in_output_buffer(1);
                self.interpolate_frame(position, old_sample_rate, new_sample_rate);
                self.new_rate_position += 1;
                self.output_frame_count += 1;
            }
            self.old_rate_position += 1;
            if self.old_rate_position == old_sample_rate {
                self.old_rate_position = 0;
                debug_assert_eq!(self.new_rate_position, new_sample_rate);
                self.new_rate_position = 0;
            }
        }
        self.remove_pitch_frames(self.pitch_frame_count.saturating_sub(1));
    }

    fn move_new_samples_to_pitch_buffer(&mut self, original_output_frame_count: usize) {
        let frame_count = self.output_frame_count - original_output_frame_count;
        self.ensure_additional_frames_in_pitch_buffer(frame_count);
        let ch = self.channels;
        let from = original_output_frame_count * ch;
        let to = self.pitch_frame_count * ch;
        let len = frame_count * ch;
        self.pitch_buffer[to..to + len].copy_from_slice(&self.output_buffer[from..from + len]);
        self.output_frame_count = original_output_frame_count;
        self.pitch_frame_count += frame_count;
    }

    fn remove_pitch_frames(&mut self, frame_count: usize) {
        if frame_count == 0 {
            return;
        }
        let ch = self.channels;
        self.pitch_buffer
            .copy_within(frame_count * ch..self.pitch_frame_count * ch, 0);
        self.pitch_frame_count -= frame_count;
    }

    fn skip_pitch_period(&mut self, position: usize, speed: f64, period: usize) -> usize {
        // Skip over a pitch period, and copy period/speed samples to the output.
        let new_frame_count;
        if speed >= 2.0 {
            let expected_frame_count =
                period as f64 / (speed - 1.0) + self.accumulated_speed_adjustment_error;
            let rounded = java_round(expected_frame_count);
            new_frame_count = rounded as usize;
            self.accumulated_speed_adjustment_error = expected_frame_count - rounded as f64;
        } else {
            new_frame_count = period;
            let expected_input_to_copy = period as f64 * (2.0 - speed) / (speed - 1.0)
                + self.accumulated_speed_adjustment_error;
            let rounded = java_round(expected_input_to_copy);
            self.remaining_input_to_copy_frame_count = rounded as usize;
            self.accumulated_speed_adjustment_error = expected_input_to_copy - rounded as f64;
        }
        self.ensure_additional_frames_in_output_buffer(new_frame_count);
        self.overlap_add(
            new_frame_count,
            self.output_frame_count,
            position,
            position + period,
        );
        self.output_frame_count += new_frame_count;
        new_frame_count
    }

    fn insert_pitch_period(&mut self, position: usize, speed: f64, period: usize) -> usize {
        // Insert a pitch period, and determine how much input to copy directly.
        let new_frame_count;
        if speed < 0.5 {
            let expected_frame_count =
                period as f64 * speed / (1.0 - speed) + self.accumulated_speed_adjustment_error;
            let rounded = java_round(expected_frame_count);
            new_frame_count = rounded as usize;
            self.accumulated_speed_adjustment_error = expected_frame_count - rounded as f64;
        } else {
            new_frame_count = period;
            let expected_input_to_copy = period as f64 * (2.0 * speed - 1.0) / (1.0 - speed)
                + self.accumulated_speed_adjustment_error;
            let rounded = java_round(expected_input_to_copy);
            self.remaining_input_to_copy_frame_count = rounded as usize;
            self.accumulated_speed_adjustment_error = expected_input_to_copy - rounded as f64;
        }
        self.ensure_additional_frames_in_output_buffer(period + new_frame_count);
        let ch = self.channels;
        let from = position * ch;
        let to = self.output_frame_count * ch;
        let len = period * ch;
        self.output_buffer[to..to + len].copy_from_slice(&self.input_buffer[from..from + len]);
        self.overlap_add(
            new_frame_count,
            self.output_frame_count + period,
            position + period,
            position,
        );
        self.output_frame_count += period + new_frame_count;
        new_frame_count
    }

    fn change_speed(&mut self, speed: f64) {
        if self.input_frame_count < self.max_required_frame_count {
            return;
        }
        let frame_count = self.input_frame_count;
        let mut position_frames = 0;
        loop {
            if self.remaining_input_to_copy_frame_count > 0 {
                position_frames += self.copy_input_to_output(position_frames);
            } else {
                let period = self.find_pitch_period(position_frames);
                if speed > 1.0 {
                    position_frames +=
                        period + self.skip_pitch_period(position_frames, speed, period);
                } else {
                    position_frames += self.insert_pitch_period(position_frames, speed, period);
                }
            }
            if position_frames + self.max_required_frame_count > frame_count {
                break;
            }
        }
        self.remove_processed_input_frames(position_frames);
    }

    fn remove_processed_input_frames(&mut self, position_frames: usize) {
        let remaining_frames = self.input_frame_count - position_frames;
        let ch = self.channels;
        self.input_buffer.copy_within(
            position_frames * ch..(position_frames + remaining_frames) * ch,
            0,
        );
        self.input_frame_count = remaining_frames;
    }

    fn process_stream_input(&mut self) {
        // Resample as many pitch periods as we have buffered on the input.
        let original_output_frame_count = self.output_frame_count;
        // `speed / pitch` and `rate * pitch` are computed in f32, as in Java.
        let s = self.speed / self.pitch;
        let r = self.rate * self.pitch;
        if s > MINIMUM_SPEEDUP_RATE || s < MINIMUM_SLOWDOWN_RATE {
            self.change_speed(f64::from(s));
        } else {
            self.copy_to_output(0, self.input_frame_count);
            self.input_frame_count = 0;
        }
        if r != 1.0 {
            self.adjust_rate(r, original_output_frame_count);
        }
    }

    // The sample format operations (Media3's `SonicFloatImpl`).

    fn interpolate_frame(
        &mut self,
        position_frames: usize,
        old_sample_rate: i64,
        new_sample_rate: i64,
    ) {
        let ch = self.channels;
        for i in 0..ch {
            let value =
                self.interpolate(position_frames * ch + i, old_sample_rate, new_sample_rate);
            self.output_buffer[self.output_frame_count * ch + i] = value;
        }
    }

    /// Whether the previous pitch period is a better estimate, which can happen at the abrupt
    /// end of voiced words.
    fn is_previous_period_better(&self) -> bool {
        if self.min_diff == 0.0 || self.prev_period == 0 {
            return false;
        }
        if self.max_diff > self.min_diff * 3.0 {
            // Got a reasonable match this period.
            return false;
        }
        if self.min_diff * 2.0 <= self.prev_min_diff * 3.0 {
            // Mismatch is not that much greater this period.
            return false;
        }
        true
    }

    /// Downsamples `max_required_frame_count / skip` frames of the input buffer, from
    /// `position_frames`, into the downsample buffer.
    fn down_sample_input(&mut self, position_frames: usize, skip: usize) {
        // If skip is greater than one, average skip samples together and write them to the
        // down-sample buffer. If there is more than one channel, mix the channels together as we
        // down sample.
        let frame_count = self.max_required_frame_count / skip;
        let samples_per_value = self.channels * skip;
        let position = position_frames * self.channels;
        for i in 0..frame_count {
            let start = position + i * samples_per_value;
            let mut value = 0.0_f64;
            for &sample in &self.input_buffer[start..start + samples_per_value] {
                value += f64::from(sample);
            }
            value /= samples_per_value as f64;
            self.down_sample_buffer[i] = value as f32;
        }
    }

    fn find_pitch_period_in_range_with_down_sample_buffer(
        &mut self,
        position_frames: usize,
        min_period: usize,
        max_period: usize,
    ) -> usize {
        let (period, min_diff, max_diff) = find_pitch_period_in_range(
            &self.down_sample_buffer,
            position_frames * self.channels,
            min_period,
            max_period,
        );
        self.min_diff = min_diff;
        self.max_diff = max_diff;
        period
    }

    fn find_pitch_period_in_range_with_input_buffer(
        &mut self,
        position_frames: usize,
        min_period: usize,
        max_period: usize,
    ) -> usize {
        let (period, min_diff, max_diff) = find_pitch_period_in_range(
            &self.input_buffer,
            position_frames * self.channels,
            min_period,
            max_period,
        );
        self.min_diff = min_diff;
        self.max_diff = max_diff;
        period
    }

    /// Overlap-adds `frame_count` frames into the output buffer at `out_position`, ramping down
    /// the input from `ramp_down_position` and up from `ramp_up_position`.
    fn overlap_add(
        &mut self,
        frame_count: usize,
        out_position: usize,
        ramp_down_position: usize,
        ramp_up_position: usize,
    ) {
        let ch = self.channels;
        // Java computes `float * int`, so the counts are converted to f32.
        let n = frame_count as f32;
        for i in 0..ch {
            let mut o = out_position * ch + i;
            let mut u = ramp_up_position * ch + i;
            let mut d = ramp_down_position * ch + i;
            for t in 0..frame_count {
                self.output_buffer[o] = (self.input_buffer[d] * (frame_count - t) as f32
                    + self.input_buffer[u] * t as f32)
                    / n;
                o += ch;
                d += ch;
                u += ch;
            }
        }
    }

    fn update_previous_min_diff(&mut self) {
        self.prev_min_diff = self.min_diff;
    }

    fn ensure_additional_frames_in_input_buffer(&mut self, additional_frame_count: usize) {
        ensure_space_for_additional_frames(
            &mut self.input_buffer,
            self.channels,
            self.input_frame_count,
            additional_frame_count,
        );
    }

    fn ensure_additional_frames_in_output_buffer(&mut self, additional_frame_count: usize) {
        ensure_space_for_additional_frames(
            &mut self.output_buffer,
            self.channels,
            self.output_frame_count,
            additional_frame_count,
        );
    }

    fn ensure_additional_frames_in_pitch_buffer(&mut self, additional_frame_count: usize) {
        ensure_space_for_additional_frames(
            &mut self.pitch_buffer,
            self.channels,
            self.pitch_frame_count,
            additional_frame_count,
        );
    }

    fn interpolate(&self, in_pos: usize, old_sample_rate: i64, new_sample_rate: i64) -> f32 {
        let left = self.pitch_buffer[in_pos];
        let right = self.pitch_buffer[in_pos + self.channels];
        let position = self.new_rate_position * old_sample_rate;
        let left_position = self.old_rate_position * new_sample_rate;
        let right_position = (self.old_rate_position + 1) * new_sample_rate;
        let ratio = right_position - position;
        let width = right_position - left_position;
        // Java computes `long * float`, so the integers are converted to f32.
        (ratio as f32 * left + (width - ratio) as f32 * right) / width as f32
    }
}

/// Finds the best frequency match in the range. For now, only the pitch of the first channel
/// is found (the buffers searched are mono). Returns the period and the minimum and maximum
/// differences per frame.
fn find_pitch_period_in_range(
    samples: &[f32],
    position: usize,
    min_period: usize,
    max_period: usize,
) -> (usize, f64, f64) {
    let mut best_period = 0_usize;
    let mut worst_period = 255_usize;
    let mut min_diff = 1.0_f64;
    let mut max_diff = 0.0_f64;
    for period in min_period..=max_period {
        let mut diff = 0.0_f64;
        for i in 0..period {
            let s_val = samples[position + i];
            let p_val = samples[position + period + i];
            // The difference is in f32 and summed in f64, as in Java.
            diff += f64::from((s_val - p_val).abs());
        }
        if diff * (best_period as f64) < min_diff * (period as f64) {
            min_diff = diff;
            best_period = period;
        }
        if diff * (worst_period as f64) > max_diff * (period as f64) {
            max_diff = diff;
            worst_period = period;
        }
    }
    (
        best_period,
        min_diff / best_period as f64,
        max_diff / worst_period as f64,
    )
}

/// Grows `buffer` so that it holds `frame_count + additional_frame_count` frames, by Media3's
/// rule (half again the current capacity plus what is needed); new space is zeroed.
fn ensure_space_for_additional_frames(
    buffer: &mut Vec<f32>,
    channels: usize,
    frame_count: usize,
    additional_frame_count: usize,
) {
    let current_capacity_frames = buffer.len() / channels;
    if frame_count + additional_frame_count > current_capacity_frames {
        let new_capacity_frames = 3 * current_capacity_frames / 2 + additional_frame_count;
        buffer.resize(new_capacity_frames * channels, 0.0);
    }
}

/// Java's `Math.round(double)`: the closest integer, ties toward positive infinity (Rust's
/// `f64::round` takes ties away from zero, which differs for negative halves).
fn java_round(value: f64) -> i64 {
    let floor = value.floor();
    // `value - floor` is exact for the magnitudes Sonic uses.
    if value - floor >= 0.5 {
        floor as i64 + 1
    } else {
        floor as i64
    }
}
