//! Helpers that reproduce Kotlin's numeric and string behaviour, so ported code gives the mobile
//! numbers and splits text as the mobile app does.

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

/// Kotlin's `Float.pow`, which works in `Double`.
pub fn pow(x: f32, y: f32) -> f32 {
    (x as f64).powf(y as f64) as f32
}

/// Kotlin's `sin(Float)`, worked out in doubles.
pub fn sin(x: f32) -> f32 {
    (x as f64).sin() as f32
}

/// Kotlin's `cos(Float)`, worked out in doubles.
pub fn cos(x: f32) -> f32 {
    (x as f64).cos() as f32
}

/// Kotlin's `exp(Float)`, worked out in doubles.
pub fn exp(x: f32) -> f32 {
    (x as f64).exp() as f32
}

/// Kotlin's `ln(Float)`, worked out in doubles.
pub fn ln(x: f32) -> f32 {
    (x as f64).ln() as f32
}

/// Kotlin's `log2(Float)`, worked out in doubles as `ln(x) / ln(2)`.
pub fn log2(x: f32) -> f32 {
    ((x as f64).ln() / 2f64.ln()) as f32
}

/// Kotlin's `hypot(Float, Float)`, worked out in doubles.
pub fn hypot(x: f32, y: f32) -> f32 {
    (x as f64).hypot(y as f64) as f32
}

/// Kotlin's `String.length`: UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Kotlin's `Char.isWhitespace()` on the JVM: Unicode space, line and paragraph separators, and
/// the ASCII controls `\t` to `\r` and `\x1C` to `\x1F`.
pub fn is_kotlin_whitespace(c: char) -> bool {
    matches!(c, '\t'..='\r' | '\x1C'..='\x1F') || (c.is_whitespace() && c != '\u{85}')
}

/// Kotlin's `isBlank()`: empty or only whitespace.
pub fn is_blank(text: &str) -> bool {
    text.chars().all(is_kotlin_whitespace)
}

/// Kotlin's `trim()`.
pub fn kotlin_trim(text: &str) -> &str {
    text.trim_matches(is_kotlin_whitespace)
}

/// Kotlin's `trimEnd()`.
pub fn kotlin_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_kotlin_whitespace)
}

/// Java's regex `\s`: ASCII whitespace only, vertical tab included.
pub fn is_java_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

/// `text.split(Regex("\\s+")).filter { it.isNotEmpty() }`.
pub fn split_java_whitespace(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_java_space).filter(|t| !t.is_empty())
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
