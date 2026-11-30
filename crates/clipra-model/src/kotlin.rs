//! Helpers that reproduce Kotlin's numeric behaviour, so ported maths gives the mobile numbers.

/// Kotlin's `roundToInt()` / `roundToLong()`: ties round towards positive infinity
/// (`Math.round`), unlike Rust's `round`, which rounds them away from zero.
pub fn round_half_up(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `Float.roundToInt()`.
pub fn round_to_int_f32(value: f32) -> i32 {
    round_half_up(value as f64) as i32
}

/// `Double.roundToInt()`.
pub fn round_to_int(value: f64) -> i32 {
    round_half_up(value) as i32
}

/// `Double.roundToLong()`.
pub fn round_to_long(value: f64) -> i64 {
    round_half_up(value) as i64
}

/// `Float.roundToLong()`.
pub fn round_to_long_f32(value: f32) -> i64 {
    round_half_up(value as f64) as i64
}

/// Kotlin's `coerceIn` for floats.
pub fn coerce_in(value: f32, min: f32, max: f32) -> f32 {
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
        assert_eq!(round_to_long(1.4999), 1);
    }
}
