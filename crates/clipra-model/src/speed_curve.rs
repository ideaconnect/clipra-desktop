//! Speed (#22): how the timeline time of a clip maps to the time of its media. A constant speed
//! plays [`Speed::rate`] seconds of media per second. A ramp changes the speed along the media,
//! through the speeds of its preset (or the clip's custom ones), evenly spaced over it and joined
//! by straight lines. It plays in [`Speed::ramp_steps`] even steps, each at one speed, so picture
//! and sound agree and each step is long enough for the sound to keep its pitch.
//!
//! A clip plays its window of the ramp ([`Speed::ramp_from`] to [`Speed::ramp_to`]), and the steps
//! sit at fixed places in the whole ramp, so the parts of a split or trimmed clip play every
//! moment at the same speed as before. A window can reach past the ramp, in a clip trimmed outwards
//! or a sound longer than its picture (#282): the ramp goes on there at its first or last speed, in
//! one step. Reversed clips play their media from the end.

use std::ops::RangeInclusive;

use crate::clip::{Clip, Speed};
use crate::kotlin::{coerce_in, round_to_long};

pub struct SpeedCurve;

impl SpeedCurve {
    /// The constant speeds offered (spec section 5).
    pub const CONSTANTS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];

    /// The ramp presets and their speeds, start to end (spec section 5).
    pub const RAMPS: [(&'static str, &'static [f32]); 5] = [
        ("montage", &[1.0, 2.0, 0.5, 2.0, 1.0]),
        ("hero", &[1.0, 1.0, 0.25, 1.0, 1.0]),
        ("bullet", &[1.0, 0.1, 0.1, 0.1, 1.0]),
        ("flash_in", &[4.0, 2.0, 1.0, 1.0, 1.0]),
        ("flash_out", &[1.0, 1.0, 1.0, 2.0, 4.0]),
    ];

    /// A Custom ramp starts slow in the middle; its three speeds are the user's to change.
    pub const CUSTOM: &'static str = "custom";
    pub const CUSTOM_DEFAULT: [f32; 3] = [1.0, 0.5, 1.0];
    pub const MIN_SPEED: f32 = 0.1;
    pub const MAX_SPEED: f32 = 4.0;

    /// Played backwards, the picture due at a moment of the media is the one that shows up to it,
    /// not the one that begins there (#446): it is looked up this long before the moment. That is
    /// more than files round their pictures' times by (Matroska to whole milliseconds), and less
    /// than a picture lasts at 240 a second.
    pub const BACKWARDS_US: i64 = 1_000;

    /// About a tenth of a second of media per step, between these counts.
    const STEP_US: i64 = 100_000;
    const MIN_STEPS: i32 = 4;
    const MAX_STEPS: i32 = 256;

    /// The speeds of the ramp preset `name`.
    pub fn ramp(name: &str) -> Option<&'static [f32]> {
        Self::RAMPS
            .iter()
            .find(|(ramp, _)| *ramp == name)
            .map(|(_, points)| *points)
    }

    /// How many steps a ramp over `source_span_us` of media plays in: about a tenth of a second
    /// of media each, longer than the stretch the pitch keeping needs to find the sound's pitch.
    pub fn steps_for(source_span_us: i64) -> i32 {
        ((source_span_us / Self::STEP_US) as i32).clamp(Self::MIN_STEPS, Self::MAX_STEPS)
    }

    /// The ramp's speeds, or `None` for a constant speed.
    pub fn points(speed: &Speed) -> Option<&[f32]> {
        match speed.ramp.as_deref() {
            None => None,
            Some(Self::CUSTOM) => Some(speed.custom.as_deref().unwrap_or(&Self::CUSTOM_DEFAULT)),
            Some(name) => Self::ramp(name),
        }
    }

    /// The speed at `u`, a fraction of the whole ramp (0 at its start, 1 at its end).
    pub fn speed_at(speed: &Speed, u: f32) -> f64 {
        let Some(points) = Self::points(speed) else {
            return speed.rate;
        };
        if points.len() == 1 {
            return points[0] as f64;
        }
        let last = points.len() as i32 - 1;
        let position = coerce_in(u, 0.0, 1.0) * last as f32;
        let i = (position as i32).min(last - 1);
        let t = position - i as f32;
        let i = i as usize;
        (points[i] + (points[i + 1] - points[i]) * t) as f64
    }

    /// How long `source_span_us` of media plays on the timeline.
    pub fn timeline_duration(speed: &Speed, source_span_us: i64) -> i64 {
        if speed.ramp.is_none() {
            if speed.rate <= 0.0 {
                0
            } else {
                round_to_long(source_span_us as f64 / speed.rate)
            }
        } else {
            round_to_long(
                Self::steps(speed, source_span_us)
                    .iter()
                    .map(Step::timeline_us)
                    .sum(),
            )
        }
    }

    /// The media offset (from the clip's in point, in media time) that plays `timeline_us` into
    /// a clip playing `source_span_us` of media; for a reversed clip, counted from its out point.
    pub fn source_offset(speed: &Speed, source_span_us: i64, timeline_us: i64) -> i64 {
        let forward = Self::forward_offset(speed, source_span_us, timeline_us);
        if speed.reverse {
            source_span_us - forward
        } else {
            forward
        }
    }

    /// The media offset `timeline_us` into the clip plays, in playing order (reverse ignored).
    /// Outside the clip (a trim outwards, a transition) the media goes on along the steps the ramp
    /// has there, and past the ramp's ends at its first or last speed (#291).
    pub fn forward_offset(speed: &Speed, source_span_us: i64, timeline_us: i64) -> i64 {
        if speed.ramp.is_none() {
            return round_to_long(timeline_us as f64 * speed.rate);
        }
        let steps = Self::steps(speed, source_span_us);
        if steps.is_empty() {
            return 0;
        }
        if timeline_us <= 0 {
            let before = Self::beside(speed, source_span_us, true);
            return round_to_long(-media_in(&before, -timeline_us as f64));
        }
        let mut at = 0.0;
        for step in &steps {
            if (timeline_us as f64) < at + step.timeline_us() {
                return round_to_long(step.from_us + (timeline_us as f64 - at) * step.speed);
            }
            at += step.timeline_us();
        }
        let after = Self::beside(speed, source_span_us, false);
        round_to_long(source_span_us as f64 + media_in(&after, timeline_us as f64 - at))
    }

    /// The timeline offset into the clip at which `source_us` of its media (forward) plays.
    /// Media outside the clip counts as in [`Self::forward_offset`], which this undoes.
    pub fn timeline_offset(speed: &Speed, source_span_us: i64, source_us: i64) -> i64 {
        if speed.ramp.is_none() {
            return if speed.rate <= 0.0 {
                0
            } else {
                round_to_long(source_us as f64 / speed.rate)
            };
        }
        let steps = Self::steps(speed, source_span_us);
        if steps.is_empty() {
            return 0;
        }
        if source_us <= 0 {
            let before = Self::beside(speed, source_span_us, true);
            return round_to_long(-timeline_of(&before, -source_us as f64));
        }
        let mut at = 0.0;
        for step in &steps {
            if (source_us as f64) < step.to_us {
                return round_to_long(at + (source_us as f64 - step.from_us) / step.speed);
            }
            at += step.timeline_us();
        }
        let after = Self::beside(speed, source_span_us, false);
        round_to_long(at + timeline_of(&after, (source_us - source_span_us) as f64))
    }

    /// How long the media from `from_source_us` to `to_source_us` plays at a clip's ramp, before it
    /// is rounded. Both count as in [`Self::window`].
    pub(crate) fn window_duration(
        speed: &Speed,
        source_span_us: i64,
        from_source_us: i64,
        to_source_us: i64,
    ) -> f64 {
        let part = Self::window(speed, source_span_us, from_source_us, to_source_us);
        Self::steps(&part, to_source_us - from_source_us)
            .iter()
            .map(Step::timeline_us)
            .sum()
    }

    /// The part of the ramp from `from_source_us` to `to_source_us` of a clip's media, in playing
    /// order from where the clip starts. Both can lie outside the clip. The part from its start to
    /// its end is exactly the clip's own, so a sound in step with it stays so (#282).
    pub fn window(
        speed: &Speed,
        source_span_us: i64,
        from_source_us: i64,
        to_source_us: i64,
    ) -> Speed {
        if speed.ramp.is_none() || source_span_us <= 0 {
            return speed.clone();
        }
        // Weighted, so that both ends come out exact: `from + width * part` can miss `to` in
        // the last digit.
        let at = |us: i64| {
            let part = us as f64 / source_span_us as f64;
            speed.ramp_from * (1.0 - part) + speed.ramp_to * part
        };
        Speed {
            ramp_from: at(from_source_us),
            ramp_to: at(to_source_us),
            ..speed.clone()
        }
    }

    /// The speed `source_us` of the clip's media (forward, from its in point) plays at.
    pub fn media_speed_at(speed: &Speed, source_span_us: i64, source_us: i64) -> f64 {
        if speed.ramp.is_none() {
            return speed.rate;
        }
        let steps = Self::steps(speed, source_span_us);
        steps
            .iter()
            .find(|s| (source_us as f64) < s.to_us)
            .or(steps.last())
            .map_or(1.0, |s| s.speed)
    }

    /// Where in the media (as [`SpeedCurve::media_speed_at`] counts) the speed next changes, or
    /// `None`.
    pub fn next_speed_change_us(speed: &Speed, source_span_us: i64, source_us: i64) -> Option<i64> {
        speed.ramp.as_ref()?;
        let steps = Self::steps(speed, source_span_us);
        let current = steps.iter().position(|s| (source_us as f64) < s.to_us)?;
        if current == steps.len() - 1 {
            return None;
        }
        // Rounded up, so the moment it gives already plays at the next speed.
        Some((steps[current].to_us.ceil() as i64).max(source_us + 1))
    }

    /// The steps of the ramp before the clip's window or after it, in order from the clip
    /// outwards: those the ramp has there, then its first or last speed without an end. A clip
    /// trimmed outwards gets these steps ([`Self::window`]), so its length has to be counted with
    /// them (#291).
    fn beside(speed: &Speed, source_span_us: i64, before: bool) -> Vec<Step> {
        let (from, to) = (speed.ramp_from, speed.ramp_to);
        let (ramp_from, ramp_to) = if before { (0.0, from) } else { (to, 1.0) };
        let part = Speed {
            ramp_from,
            ramp_to,
            ..speed.clone()
        };
        let scale = source_span_us as f64 / (to - from);
        let part_us = round_to_long((ramp_to - ramp_from) * scale);
        let mut steps = Self::steps(&part, part_us);
        if before {
            steps.reverse();
        }
        let end = Self::speed_at(speed, if before { 0.0 } else { 1.0 });
        steps.push(Step {
            from_us: 0.0,
            to_us: f64::INFINITY,
            speed: end.max(Self::MIN_SPEED as f64),
        });
        steps
    }

    /// The steps of the ramp in the clip's window, over its `source_span_us` of media. What is
    /// before the ramp and what is after it is one step each: in steps of a tenth of a second, an
    /// hour of sound under a short scene would have tens of thousands (#282).
    fn steps(speed: &Speed, source_span_us: i64) -> Vec<Step> {
        let from = speed.ramp_from;
        let to = speed.ramp_to;
        if source_span_us <= 0 || to <= from {
            return Vec::new();
        }
        let count = speed.ramp_steps.clamp(1, Self::MAX_STEPS);
        let scale = source_span_us as f64 / (to - from);
        let mut steps = Vec::new();
        let first = ((from * count as f64).floor() as i32).clamp(-1, count);
        let end = ((to * count as f64).ceil() as i32).clamp(0, count + 1);
        for k in first..end {
            let u0 = if k < 0 {
                from
            } else {
                from.max(k as f64 / count as f64)
            };
            let u1 = if k == count {
                to
            } else {
                to.min((k + 1) as f64 / count as f64)
            };
            let start = (u0 - from) * scale;
            let end = if u1 >= to {
                source_span_us as f64
            } else {
                (u1 - from) * scale
            };
            // A sliver left by rounding the window's ends plays nothing.
            if end - start < 0.5 {
                continue;
            }
            let middle = ((k as f64 + 0.5) / count as f64) as f32;
            let at_middle = Self::speed_at(speed, middle);
            let min = Self::MIN_SPEED as f64;
            steps.push(Step {
                from_us: start,
                to_us: end,
                speed: if at_middle < min { min } else { at_middle },
            });
        }
        steps
    }
}

/// One step of a clip's ramp: media from `from_us` to `to_us` at `speed`.
struct Step {
    from_us: f64,
    to_us: f64,
    speed: f64,
}

impl Step {
    fn timeline_us(&self) -> f64 {
        (self.to_us - self.from_us) / self.speed
    }
}

/// How much media plays in the first `timeline_us` of `steps`.
fn media_in(steps: &[Step], timeline_us: f64) -> f64 {
    let (mut left_us, mut media_us) = (timeline_us, 0.0);
    for step in steps {
        if left_us < step.timeline_us() {
            return media_us + left_us * step.speed;
        }
        left_us -= step.timeline_us();
        media_us += step.to_us - step.from_us;
    }
    media_us
}

/// How long the first `media_us` of `steps` play.
fn timeline_of(steps: &[Step], media_us: f64) -> f64 {
    let (mut left_us, mut at_us) = (media_us, 0.0);
    for step in steps {
        let width_us = step.to_us - step.from_us;
        if left_us < width_us {
            return at_us + left_us / step.speed;
        }
        left_us -= width_us;
        at_us += step.timeline_us();
    }
    at_us
}

impl Speed {
    /// Whether media plays back to front at it (#22): reversed, at a speed or on a ramp (a held
    /// frame holds its frame whichever way).
    pub fn plays_backwards(&self) -> bool {
        self.reverse && (self.rate > 0.0 || self.ramp.is_some())
    }

    /// Brings the speeds a project file has within [`SpeedCurve::MIN_SPEED`] and
    /// [`SpeedCurve::MAX_SPEED`] (#389): a rate near 0 fills the mixer's memory, and one too
    /// large for a number stops it. An empty custom ramp counts as a missing one. A rate of 0 or
    /// below holds a frame and stays. The rate is compared as an `f32`, like the limits, so that a
    /// rate of 0.1 stays 0.1.
    pub(crate) fn hold_to_limits(&mut self) {
        let (min, max) = (SpeedCurve::MIN_SPEED, SpeedCurve::MAX_SPEED);
        let rate = self.rate as f32;
        if self.rate > 0.0 && !(min..=max).contains(&rate) {
            self.rate = f64::from(rate.clamp(min, max));
        }
        if self.custom.as_ref().is_some_and(Vec::is_empty) {
            self.custom = None;
        }
        for speed in self.custom.iter_mut().flatten() {
            *speed = speed.clamp(min, max);
        }
    }
}

impl Clip {
    /// The time in its media asset that plays `offset_us` into the clip (#22), at its speed,
    /// forwards or reversed; `None` without media.
    pub fn media_time_at(&self, offset_us: i64) -> Option<i64> {
        let media = self.source.as_ref()?;
        let span = media.out_point_us - media.in_point_us;
        Some(media.in_point_us + SpeedCurve::source_offset(&self.speed, span, offset_us))
    }

    /// The media time the clip's picture is looked up at: it shows the last one at or before that.
    pub fn picture_time_at(&self, offset_us: i64) -> Option<i64> {
        let moment = self.media_time_at(offset_us)?;
        if !self.speed.plays_backwards() {
            return Some(moment);
        }
        let from = self.source.as_ref()?.in_point_us;
        Some((moment - SpeedCurve::BACKWARDS_US).max(from))
    }

    /// When `media_us` of the clip's media asset plays on the timeline (#22), or `None` when the
    /// clip has no media or holds a frame. Times outside the clip's media fall outside the clip.
    pub fn timeline_at(&self, media_us: i64) -> Option<i64> {
        let media = self.source.as_ref()?;
        if self.speed.ramp.is_none() && self.speed.rate <= 0.0 {
            return None;
        }
        let span = media.out_point_us - media.in_point_us;
        let forward = if self.speed.reverse {
            media.out_point_us - media_us
        } else {
            media_us - media.in_point_us
        };
        Some(self.start_us + SpeedCurve::timeline_offset(&self.speed, span, forward))
    }

    /// The stretch of its media asset the clip plays from `from_us` to `to_us` of it (#22),
    /// earliest first whichever way it plays; `None` without media.
    pub fn media_range_of(&self, from_us: i64, to_us: i64) -> Option<RangeInclusive<i64>> {
        let a = self.media_time_at(from_us)?;
        let b = self.media_time_at(to_us)?;
        Some(a.min(b)..=a.max(b))
    }
}
