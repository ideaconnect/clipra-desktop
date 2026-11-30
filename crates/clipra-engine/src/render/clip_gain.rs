//! A clip's level over time (#36, #37, #40), as the mixer applies it.
//!
//! Ported from the mobile `ClipGain.kt` without its Media3 audio processor: the mixer hands it
//! one frame of float samples at a time with the frame's time, and reads and writes the samples
//! in whatever format it decodes.

use clipra_model::Ducking;
use clipra_model::kotlin::coerce_in;

use super::timeline::RenderDuck;

/// A clip's level (#36): its `volume` (0 to 2) with a fade in over the first `fade_in_us` and a
/// fade out over the last `fade_out_us` of the clip's `duration_us`, plus `normalize_db` of
/// loudness normalization (#37). With normalization, a limiter keeps peaks under the
/// -1 dBTP ceiling: it pulls the level down at once and lets it back over
/// [`ClipGain::RELEASE_US`]. The media item may start `offset_us` into the clip (when a
/// transition gives the earlier clip the overlap). It goes down while the voices it `ducks` under
/// speak (#40).
#[derive(Clone, Debug, PartialEq)]
pub struct ClipGain {
    volume: f32,
    fade_in_us: i64,
    fade_out_us: i64,
    duration_us: i64,
    offset_us: i64,
    /// Voices the clip ducks under (#40).
    ducks: Vec<RenderDuck>,
    normalize: f32,
    limit: bool,
    envelope: f32,
    release: f32,
}

impl ClipGain {
    /// How long the limiter takes to let the level back.
    pub const RELEASE_US: i64 = 80_000;

    /// A clip's level with no offset, normalization or ducking.
    pub fn new(volume: f32, fade_in_us: i64, fade_out_us: i64, duration_us: i64) -> Self {
        Self {
            volume,
            fade_in_us,
            fade_out_us,
            duration_us,
            offset_us: 0,
            ducks: Vec::new(),
            normalize: 1.0,
            limit: false,
            envelope: 1.0,
            release: 0.0,
        }
    }

    /// The media item starts `offset_us` into the clip.
    pub fn with_offset(mut self, offset_us: i64) -> Self {
        self.offset_us = offset_us;
        self
    }

    /// `normalize_db` of loudness normalization (#37), with the limiter on when it isn't 0.
    pub fn with_normalize_db(mut self, normalize_db: f32) -> Self {
        self.normalize = 10f64.powf(normalize_db as f64 / 20.0) as f32;
        self.limit = normalize_db != 0.0;
        self
    }

    /// The voices the clip ducks under (#40).
    pub fn with_ducks(mut self, ducks: Vec<RenderDuck>) -> Self {
        self.ducks = ducks;
        self
    }

    /// Samples stay half a decibel under -1 dBTP, room for peaks between them.
    pub fn ceiling() -> f32 {
        10f64.powf(-1.5 / 20.0) as f32
    }

    /// The gain `time_us` into the clip.
    pub fn gain_at(&self, time_us: i64) -> f32 {
        let fading_in = if self.fade_in_us > 0 {
            coerce_in(time_us as f32 / self.fade_in_us as f32, 0.0, 1.0)
        } else {
            1.0
        };
        let left = self.duration_us - time_us;
        let fading_out = if self.fade_out_us > 0 {
            coerce_in(left as f32 / self.fade_out_us as f32, 0.0, 1.0)
        } else {
            1.0
        };
        // The voice that takes it furthest down decides.
        let mut ducked = 1.0f32;
        for duck in &self.ducks {
            ducked = ducked.min(Ducking::gain(time_us, &duck.speech, duck.depth_db));
        }
        self.volume * fading_in * fading_out * ducked
    }

    /// Whether it changes the sound at all; a clip it leaves alone needs no pass.
    pub fn is_active(&self) -> bool {
        self.volume != 1.0
            || self.fade_in_us > 0
            || self.fade_out_us > 0
            || self.limit
            || !self.ducks.is_empty()
    }

    /// Sets the limiter's release for sound at `sample_rate` and starts it afresh.
    pub fn configure(&mut self, sample_rate: i32) {
        self.release =
            1.0 - (-1.0 / (Self::RELEASE_US as f64 / 1e6 * sample_rate as f64)).exp() as f32;
        self.reset();
    }

    /// Lets the limiter go back to full level, as after a seek.
    pub fn reset(&mut self) {
        self.envelope = 1.0;
    }

    /// Applies the gain to `frame` (one sample per channel, -1 to 1) at `time_us` into the media
    /// item, the limiter included.
    pub fn apply(&mut self, frame: &mut [f32], time_us: i64) {
        let mut gain = self.gain_at(self.offset_us + time_us) * self.normalize;
        if self.limit {
            gain *= self.limiter(frame, gain);
        }
        for sample in frame {
            *sample *= gain;
        }
    }

    /// The limiter's gain for this frame: down at once to the ceiling, back up slowly.
    fn limiter(&mut self, frame: &[f32], gain: f32) -> f32 {
        let ceiling = Self::ceiling();
        let mut peak = 0.0f32;
        for sample in frame {
            peak = peak.max((sample * gain).abs());
        }
        let needed = if peak > ceiling { ceiling / peak } else { 1.0 };
        self.envelope = if needed < self.envelope {
            needed
        } else {
            self.envelope + (1.0 - self.envelope) * self.release
        };
        self.envelope
    }
}
