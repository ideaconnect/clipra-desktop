//! A clip's level (#36, #37): fades, volume and the limiter. Ported from the mobile
//! `ClipGainTest`; the limiter test is new, since the mobile one runs inside Media3.

use clipra_engine::render::ClipGain;

fn assert_close(expected: f32, actual: f32, delta: f32) {
    assert!(
        (expected - actual).abs() <= delta,
        "expected {expected}, got {actual} (delta {delta})"
    );
}

#[test]
fn fades_shape_the_volume() {
    // 4 s at 150%, fading in over 1 s and out over 2 s.
    let gain = ClipGain::new(1.5, 1_000_000, 2_000_000, 4_000_000);
    assert_close(0.0, gain.gain_at(0), 1e-6);
    assert_close(0.75, gain.gain_at(500_000), 1e-6);
    assert_close(1.5, gain.gain_at(1_500_000), 1e-6);
    assert_close(1.5, gain.gain_at(2_000_000), 1e-6);
    assert_close(0.75, gain.gain_at(3_000_000), 1e-6);
    assert_close(0.0, gain.gain_at(4_000_000), 1e-6);
}

#[test]
fn without_fades_the_volume_holds() {
    let flat = ClipGain::new(0.5, 0, 0, 4_000_000);
    assert_close(0.5, flat.gain_at(0), 1e-6);
    assert_close(0.5, flat.gain_at(3_999_999), 1e-6);
}

#[test]
fn the_limiter_keeps_normalized_peaks_under_the_ceiling() {
    // 12 dB up: a sample at 0.5 would reach about 2.
    let mut gain = ClipGain::new(1.0, 0, 0, 4_000_000).with_normalize_db(12.0);
    assert!(gain.is_active());
    gain.configure(48_000);
    let mut loud = [0.5f32, -0.5];
    gain.apply(&mut loud, 0);
    assert!(loud.iter().all(|s| s.abs() <= ClipGain::ceiling() + 1e-6));
    // Quiet sound after it comes back up towards the full 12 dB, slowly.
    let mut quiet = [0.01f32, 0.01];
    gain.apply(&mut quiet, 21);
    let full = 0.01 * 10f32.powf(12.0 / 20.0);
    assert!(quiet[0] < full);
    for i in 0..48_000 {
        quiet = [0.01, 0.01];
        gain.apply(&mut quiet, 42 + i * 21);
    }
    assert_close(full, quiet[0], 1e-4);
    // A clip at its own level needs no pass.
    assert!(!ClipGain::new(1.0, 0, 0, 4_000_000).is_active());
}
