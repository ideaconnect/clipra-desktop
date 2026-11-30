//! Sharpens Whisper's word times at pauses (mobile #44), where captions change and Edit by
//! text cuts. Ported from the mobile `WordTiming.kt`. Whisper's token timestamps land within a
//! few tenths of a second; the sound itself shows where a pause ends and starts. A word that
//! starts near the end of a pause starts there, and a word that ends near the start of a pause
//! ends there.

use super::Word;

/// A run of quiet, from `start_us` to `end_us`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pause {
    pub start_us: i64,
    pub end_us: i64,
}

pub struct WordTiming;

const FRAMES_PER_SECOND: i64 = 100;
const ABOVE_FLOOR_DB: f32 = 15.0;
const MIN_RANGE_DB: f32 = 20.0;

impl WordTiming {
    /// Pauses as Edit by text and captions see them: 150 ms of quiet or more.
    pub const MIN_PAUSE_US: i64 = 150_000;

    /// How far from Whisper's time a pause edge may be and still be the word's edge.
    pub const REACH_US: i64 = 400_000;

    /// How long sound must last over the quiet to be speech starting.
    pub const ONSET_US: i64 = 100_000;

    /// How much quiet Whisper still gets before the speech.
    pub const LEAD_US: i64 = 100_000;

    /// The quiet stretches of `samples` at `sample_rate`: 10 ms frames under 15 dB over the
    /// recording's noise floor, for at least [`Self::MIN_PAUSE_US`].
    pub fn pauses(samples: &[f32], sample_rate: u32) -> Vec<Pause> {
        Self::pauses_with(samples, sample_rate, Self::MIN_PAUSE_US, ABOVE_FLOOR_DB)
    }

    /// The quiet stretches of `samples`: 10 ms frames under `above_floor_db` over the
    /// recording's noise floor, for at least `minimum_us`. A recording whose speech is less
    /// than 20 dB over its floor (loud noise) has no pauses to trust.
    pub fn pauses_with(
        samples: &[f32],
        sample_rate: u32,
        minimum_us: i64,
        above_floor_db: f32,
    ) -> Vec<Pause> {
        let levels = levels(samples, sample_rate);
        let Some(threshold) = threshold(&levels, above_floor_db) else {
            return Vec::new();
        };
        let frames = levels.len();
        let minimum_frames = (minimum_us * FRAMES_PER_SECOND / 1_000_000) as usize;
        let mut pauses = Vec::new();
        let mut start: Option<usize> = None;
        for f in 0..=frames {
            // One step past the last frame, to close a pause that runs to the end.
            let quiet = levels.get(f).is_some_and(|&level| level < threshold);
            match start {
                None if quiet => start = Some(f),
                Some(s) if !quiet => {
                    if f - s >= minimum_frames {
                        pauses.push(Pause {
                            start_us: frame_us(s),
                            end_us: frame_us(f),
                        });
                    }
                    start = None;
                }
                _ => {}
            }
        }
        pauses
    }

    /// The sample of `samples` where its speech starts, less [`Self::LEAD_US`]; 0 when it opens
    /// with speech or has no pauses to trust. See [`Self::speech_start_with`].
    pub fn speech_start(samples: &[f32], sample_rate: u32) -> usize {
        Self::speech_start_with(samples, sample_rate, Self::ONSET_US, Self::LEAD_US, 0)
    }

    /// The sample of `samples` where its speech starts, less `lead_us`; 0 when it opens with
    /// speech, with less than `minimum_quiet_us` of quiet, or has no pauses to trust. Speech is
    /// the first `onset_us` of sound over the quiet, so a click in the quiet doesn't count.
    /// Whisper times the first words of a recording that opens with quiet as if they started at
    /// once, up to a second early, past the reach of [`Self::refine`]; given the sound from
    /// here, it keeps them on the voice.
    pub fn speech_start_with(
        samples: &[f32],
        sample_rate: u32,
        onset_us: i64,
        lead_us: i64,
        minimum_quiet_us: i64,
    ) -> usize {
        let levels = levels(samples, sample_rate);
        let Some(threshold) = threshold(&levels, ABOVE_FLOOR_DB) else {
            return 0;
        };
        let onset_frames = (onset_us * FRAMES_PER_SECOND / 1_000_000) as usize;
        let lead_frames = (lead_us * FRAMES_PER_SECOND / 1_000_000) as usize;
        let mut run = 0usize;
        for (f, &level) in levels.iter().enumerate() {
            run = if level < threshold { 0 } else { run + 1 };
            if run == onset_frames {
                let speech = f + 1 - run;
                if frame_us(speech) < minimum_quiet_us {
                    return 0;
                }
                let start = speech.saturating_sub(lead_frames);
                return start * (sample_rate as usize / FRAMES_PER_SECOND as usize);
            }
        }
        0
    }

    /// `words` with their edges moved to the `pauses` within [`Self::REACH_US`] of them.
    pub fn refine(words: &[Word], pauses: &[Pause]) -> Vec<Word> {
        Self::refine_with(words, pauses, Self::REACH_US)
    }

    /// `words` with their edges moved to the `pauses` within `reach_us` of them.
    pub fn refine_with(words: &[Word], pauses: &[Pause], reach_us: i64) -> Vec<Word> {
        if words.is_empty() || pauses.is_empty() {
            return words.to_vec();
        }
        let mut starts: Vec<i64> = words.iter().map(|w| w.start_us).collect();
        let mut ends: Vec<i64> = words.iter().map(|w| w.end_us).collect();
        let last = words.len() - 1;
        for pause in pauses {
            // Speech starts again where the pause ends.
            if let Some(i) = nearest(&starts, pause.end_us, reach_us) {
                let floor = if i > 0 { ends[i - 1] } else { 0 };
                if (floor..ends[i]).contains(&pause.end_us) {
                    starts[i] = pause.end_us;
                }
            }
            // And stops where it starts.
            if let Some(i) = nearest(&ends, pause.start_us, reach_us) {
                let ceiling = if i < last { starts[i + 1] } else { i64::MAX };
                if pause.start_us > starts[i] && pause.start_us <= ceiling {
                    ends[i] = pause.start_us;
                }
            }
        }
        words
            .iter()
            .enumerate()
            .map(|(i, word)| Word {
                start_us: starts[i],
                end_us: ends[i],
                ..word.clone()
            })
            .collect()
    }
}

/// The level of each 10 ms frame of `samples`, in dB.
fn levels(samples: &[f32], sample_rate: u32) -> Vec<f32> {
    let hop = (sample_rate as usize / FRAMES_PER_SECOND as usize).max(1);
    samples
        .chunks_exact(hop)
        .map(|frame| {
            let sum: f64 = frame.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
            (20.0 * ((sum / hop as f64).sqrt() + 1e-9).log10()) as f32
        })
        .collect()
}

/// The level under which a frame is quiet, or `None` when the speech doesn't stand out.
fn threshold(levels: &[f32], above_floor_db: f32) -> Option<f32> {
    if levels.is_empty() {
        return None;
    }
    // Quiet is relative to the recording: the floor is its quietest tenth.
    let mut sorted = levels.to_vec();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[levels.len() / 10];
    let speech = sorted[levels.len() * 9 / 10];
    if speech - floor < MIN_RANGE_DB {
        return None;
    }
    Some(floor + above_floor_db.min((speech - floor) / 2.0))
}

fn nearest(times: &[i64], target: i64, reach_us: i64) -> Option<usize> {
    let mut best = None;
    let mut distance = i64::MAX;
    for (i, &time) in times.iter().enumerate() {
        let d = (time - target).abs();
        if d < distance {
            best = Some(i);
            distance = d;
        }
    }
    best.filter(|_| distance <= reach_us)
}

fn frame_us(frame: usize) -> i64 {
    frame as i64 * 1_000_000 / FRAMES_PER_SECOND
}

#[cfg(test)]
mod tests {
    //! Word edges snap to the pauses around them; noisy sound and far pauses leave them alone.
    use super::*;

    const RATE: u32 = 16_000;

    /// Repeatable noise from -1 to 1 (xorshift).
    struct Noise(u64);

    impl Noise {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        }
    }

    /// Tone bursts (speech) at `bursts` (start to end, in seconds) over faint noise.
    fn sound(seconds: f64, bursts: &[(f64, f64)], noise: f32) -> Vec<f32> {
        let mut random = Noise(0x2545_F491_4F6C_DD1D);
        (0..(seconds * f64::from(RATE)) as usize)
            .map(|i| {
                let t = i as f64 / f64::from(RATE);
                let speaking = bursts.iter().any(|&(a, b)| t >= a && t < b);
                let voice = if speaking {
                    0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()
                } else {
                    0.0
                };
                (voice + f64::from(noise) * random.next()) as f32
            })
            .collect()
    }

    fn word(text: &str, start: f64, end: f64) -> Word {
        Word::new(text, (start * 1e6) as i64, (end * 1e6) as i64, 0.9)
    }

    fn near(expected: f64, actual: i64, tolerance: f64) {
        assert!(
            (expected - actual as f64).abs() <= tolerance,
            "{actual} is not within {tolerance} of {expected}"
        );
    }

    #[test]
    fn finds_the_pauses_between_words() {
        let samples = sound(3.0, &[(0.5, 1.2), (1.6, 2.4)], 0.001);
        let pauses = WordTiming::pauses(&samples, RATE);
        assert_eq!(3, pauses.len());
        near(1_200_000.0, pauses[1].start_us, 10_000.0);
        near(1_600_000.0, pauses[1].end_us, 10_000.0);
    }

    #[test]
    fn word_edges_snap_to_nearby_pauses() {
        let samples = sound(3.0, &[(0.5, 1.2), (1.6, 2.4)], 0.001);
        // Whisper's times, a little off.
        let words = [
            word("one", 0.3, 0.9),
            word("two", 0.9, 1.4),
            word("three", 1.8, 2.2),
        ];
        let refined = WordTiming::refine(&words, &WordTiming::pauses(&samples, RATE));
        near(500_000.0, refined[0].start_us, 10_000.0);
        assert_eq!(900_000, refined[0].end_us); // inside speech: unchanged
        near(1_200_000.0, refined[1].end_us, 10_000.0);
        near(1_600_000.0, refined[2].start_us, 10_000.0);
        near(2_400_000.0, refined[2].end_us, 10_000.0);
    }

    #[test]
    fn speech_starts_after_the_opening_quiet_and_its_clicks() {
        // Quiet with two 20 ms clicks, then speech from 0.8 s.
        let samples = sound(
            3.0,
            &[(0.15, 0.17), (0.7, 0.72), (0.8, 1.5), (1.9, 2.6)],
            0.001,
        );
        let start = WordTiming::speech_start(&samples, RATE);
        assert!(
            (start as f64 / f64::from(RATE) - 0.7).abs() <= 0.011,
            "{start}"
        );

        let opening = sound(3.0, &[(0.0, 1.2), (1.6, 2.4)], 0.001);
        assert_eq!(0, WordTiming::speech_start(&opening, RATE));

        let noisy = sound(3.0, &[(0.8, 1.5)], 0.2);
        assert_eq!(0, WordTiming::speech_start(&noisy, RATE));
    }

    #[test]
    fn a_short_opening_quiet_is_left_for_refine_to_reach() {
        // Speech from 0.17 s, as in the test reading, and from 0.8 s.
        let short = sound(3.0, &[(0.17, 1.2), (1.6, 2.4)], 0.001);
        let start = WordTiming::speech_start(&short, RATE);
        assert!(
            (start as f64 / f64::from(RATE) - 0.07).abs() <= 0.011,
            "{start}"
        );
        let reach = WordTiming::REACH_US;
        let lead = WordTiming::LEAD_US;
        let onset = WordTiming::ONSET_US;
        assert_eq!(
            0,
            WordTiming::speech_start_with(&short, RATE, onset, lead, reach)
        );

        let long = sound(3.0, &[(0.8, 1.5), (1.9, 2.6)], 0.001);
        let start = WordTiming::speech_start_with(&long, RATE, onset, lead, reach);
        assert!(
            (start as f64 / f64::from(RATE) - 0.7).abs() <= 0.011,
            "{start}"
        );
    }

    #[test]
    fn far_pauses_and_noisy_sound_leave_words_alone() {
        let samples = sound(3.0, &[(0.5, 1.2), (1.6, 2.4)], 0.001);
        let words = [word("far", 2.9, 2.95)];
        assert_eq!(
            words.to_vec(),
            WordTiming::refine(&words, &WordTiming::pauses(&samples, RATE))
        );

        let noisy = sound(3.0, &[(0.5, 1.2), (1.6, 2.4)], 0.2);
        assert!(WordTiming::pauses(&noisy, RATE).is_empty());
    }
}
