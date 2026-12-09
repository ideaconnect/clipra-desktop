//! How much rendering work each moment of a project is (#183), and the export's time left from
//! it.
//!
//! Ported from the mobile `export/ExportWork.kt`.

use std::time::{Duration, Instant};

use crate::clip::ClipType;
use crate::format::Size;
use crate::kotlin::round_to_int;
use crate::project::Project;

/// How much rendering work each moment of a project is (#183), so the export's time left can
/// follow work instead of time. Every frame is drawn and encoded (1). Each video on it is decoded
/// as well, from the original: as much more as its picture is bigger than the output, and
/// faster or slower with its speed. Photos, text and adjustments are drawn from what was decoded
/// once, so they add little. Hidden layers add nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportWork {
    duration_us: i64,
    steps: i32,
    /// The work done by the end of each step, the last one 1.
    done: Vec<f32>,
}

impl ExportWork {
    const STEP_US: i64 = 100_000;
    const FRAME: f64 = 1.0;
    const STILL: f64 = 0.1;
    const TEXT: f64 = 0.05;
    const ADJUSTMENT: f64 = 0.3;
    const MIN_VIDEO: f64 = 0.25;
    const MAX_VIDEO: f64 = 8.0;

    /// The work of exporting `project` at `output` size.
    pub fn new(project: &Project, output: Size) -> Self {
        let duration_us = project.duration_us().max(1);
        let steps = (((duration_us + Self::STEP_US - 1) / Self::STEP_US) as i32).max(1);
        let mut done = vec![0.0f32; steps as usize];
        let output_pixels = (output.width as i64 * output.height as i64).max(1);
        let layers: Vec<_> = project.layers.iter().filter(|l| !l.hidden).collect();
        let mut total = 0.0f64;
        for step in 0..steps {
            let time_us = step as i64 * Self::STEP_US + Self::STEP_US / 2;
            let mut work = Self::FRAME;
            for layer in &layers {
                let Some(clip) = layer
                    .clips
                    .iter()
                    .find(|c| time_us >= c.start_us && time_us < c.end_us())
                else {
                    continue;
                };
                work += match clip.r#type {
                    ClipType::Video => {
                        let asset = clip
                            .source
                            .as_ref()
                            .and_then(|s| project.asset(&s.media_id));
                        let pixels = asset.map_or(0, |a| a.width as i64 * a.height as i64);
                        let size = if pixels > 0 {
                            pixels as f64 / output_pixels as f64
                        } else {
                            1.0
                        };
                        size.clamp(Self::MIN_VIDEO, Self::MAX_VIDEO)
                            * clip.speed.rate.clamp(0.25, 4.0)
                    }
                    ClipType::Photo => Self::STILL,
                    ClipType::Adjustment => Self::ADJUSTMENT,
                    ClipType::Text | ClipType::TextCard | ClipType::Caption => Self::TEXT,
                    ClipType::Audio => 0.0,
                };
            }
            total += work;
            done[step as usize] = total as f32;
        }
        for d in &mut done {
            *d /= total as f32;
        }
        Self {
            duration_us,
            steps,
            done,
        }
    }

    /// The share of the work done when the export's `progress` (its share of the time) is in.
    pub fn share(&self, progress: f32) -> f32 {
        let at = progress.clamp(0.0, 1.0) * self.duration_us as f32 / Self::STEP_US as f32;
        let step = (at as i32).min(self.steps - 1);
        let before = if step == 0 {
            0.0
        } else {
            self.done[step as usize - 1]
        };
        before + (self.done[step as usize] - before) * (at - step as f32).clamp(0.0, 1.0)
    }
}

/// The seconds left of an export (#183): the work still to do ([`ExportWork`]) at the pace of the
/// work done so far. Replayed on an export of the demo project (4K video, photos and overlays, on
/// the emulator) this was within 27% of the truth from 30 s in, 9% at the median; time alone was
/// off by up to 113%. A pace over the last seconds was worse: a decoder starting at a clip change
/// held the frames for ten seconds, and the estimate shot up to hours.
pub struct TimeLeft<F: Fn(f32) -> f32> {
    work: F,
}

impl<F: Fn(f32) -> f32> TimeLeft<F> {
    const MIN_PROGRESS: f32 = 0.02;

    /// `work` gives the share of the work done at a progress, as [`ExportWork::share`] does.
    pub fn new(work: F) -> Self {
        Self { work }
    }

    /// The seconds left at `elapsed_ms` of running with `progress` done; `None` until known.
    pub fn update(&self, elapsed_ms: i64, progress: f32) -> Option<i32> {
        if progress < Self::MIN_PROGRESS || elapsed_ms <= 0 {
            return None;
        }
        let done = (self.work)(progress) as f64;
        if done <= 0.0 {
            return None;
        }
        Some(round_to_int(
            elapsed_ms as f64 * (1.0 - done) / done / 1000.0,
        ))
    }
}

/// The clock of an export's time left (#167, mobile #319): it runs from the render's first
/// progress, so the preparation before it (cleaned voices, reversed sounds, speech, loudness) is
/// not render time, and pauses do not count. The caller passes the times, so it stays pure.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExportClock {
    /// Whether the first progress came.
    started: bool,
    paused: bool,
    /// The time it ran before the last pause.
    ran: Duration,
    /// Since when it runs: `None` before the first progress and while paused.
    since: Option<Instant>,
}

impl ExportClock {
    pub fn pause(&mut self, now: Instant) {
        if let Some(since) = self.since.take() {
            self.ran += now.saturating_duration_since(since);
        }
        self.paused = true;
    }

    pub fn resume(&mut self, now: Instant) {
        if !self.paused {
            return;
        }
        self.paused = false;
        if self.started {
            self.since = Some(now);
        }
    }

    /// The time it has run at a progress at `now`. The first progress starts it, or the resume
    /// after it when the export is paused then.
    pub fn progressed(&mut self, now: Instant) -> Duration {
        if !self.started {
            self.started = true;
            self.since = (!self.paused).then_some(now);
        }
        self.ran
            + self
                .since
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }
}
