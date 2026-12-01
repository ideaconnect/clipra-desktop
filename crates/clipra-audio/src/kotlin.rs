//! Kotlin's and Java's numeric behaviour, so the ported DSP gives the mobile numbers (copied in
//! part from `clipra-model`'s helpers, to keep this crate free of that dependency).

/// Kotlin's `roundToInt()` on a `Double`: ties round towards positive infinity (`Math.round`).
pub(crate) fn round_to_int(value: f64) -> i32 {
    (value + 0.5).floor() as i32
}

/// Kotlin's `ln(Float)`, worked out in doubles.
pub(crate) fn ln_f32(x: f32) -> f32 {
    (x as f64).ln() as f32
}

/// Kotlin's `log10(Float)`, worked out in doubles.
pub(crate) fn log10_f32(x: f32) -> f32 {
    (x as f64).log10() as f32
}

/// Kotlin's `Float.pow`, which works in doubles.
pub(crate) fn pow_f32(x: f32, y: f32) -> f32 {
    (x as f64).powf(y as f64) as f32
}

/// Java's `Math.max(float, float)`: NaN wins, and +0 is above -0.
pub(crate) fn max_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        a
    } else if a == 0.0 && b == 0.0 && a.is_sign_negative() {
        b
    } else if a >= b {
        a
    } else {
        b
    }
}

/// Java's `Math.max(double, double)`: NaN wins, and +0 is above -0.
pub(crate) fn max_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        a
    } else if a == 0.0 && b == 0.0 && a.is_sign_negative() {
        b
    } else if a >= b {
        a
    } else {
        b
    }
}

/// Kotlin's `coerceIn` for floats (no NaN reaches it here).
pub(crate) fn coerce_in_f32(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ties_round_up_like_kotlin() {
        assert_eq!(round_to_int(2.5), 3);
        assert_eq!(round_to_int(-2.5), -2);
        assert_eq!(round_to_int(-2.6), -3);
    }

    #[test]
    fn max_puts_positive_zero_above_negative_zero() {
        assert!(max_f32(-0.0, 0.0).is_sign_positive());
        assert!(max_f32(0.0, -0.0).is_sign_positive());
        assert!(max_f64(-0.0, 0.0).is_sign_positive());
        assert!(max_f32(f32::NAN, 1.0).is_nan());
        assert!(max_f32(1.0, f32::NAN).is_nan());
    }
}
