//! Where the bursts of a test's sound are heard: 30 ms of 1 kHz at every half second, silence
//! between them.

/// When the bursts of `tests/media/bursts-gap.mp4` start, in ms. The one at 1 s is missing, with
/// all of the file's sound from 0.7 to 1.3 s.
pub const GAP_MS: [f64; 5] = [0.0, 500.0, 1_500.0, 2_000.0, 2_500.0];

/// When the bursts of `tests/media/bursts-still.mov` start in its first 1.4 s, in ms. All of its
/// packets have the time 0 (#334).
// The proxy's tests don't use it.
#[allow(dead_code)]
pub const STILL_MS: [f64; 3] = [0.0, 500.0, 1_000.0];

/// When each burst in `heard`, one side at 48 kHz, starts, in ms.
pub fn starts_ms(heard: &[f32]) -> Vec<f64> {
    let mut starts = Vec::new();
    let mut quiet = usize::MAX;
    for (i, sample) in heard.iter().enumerate() {
        if sample.abs() < 0.05 {
            quiet = quiet.saturating_add(1);
            continue;
        }
        if quiet > 3_840 {
            starts.push(i as f64 / 48.0);
        }
        quiet = 0;
    }
    starts
}

/// Asserts that the bursts in `heard`, what `who` hears, start at `want_ms`, within 1 ms.
pub fn assert_bursts(who: &str, heard: &[f32], want_ms: &[f64]) {
    let starts = starts_ms(heard);
    let on_time = starts.iter().zip(want_ms).all(|(a, b)| (a - b).abs() < 1.0);
    assert!(
        on_time && starts.len() == want_ms.len(),
        "{who}: bursts at {starts:.1?} ms, not at {want_ms:?}"
    );
}
