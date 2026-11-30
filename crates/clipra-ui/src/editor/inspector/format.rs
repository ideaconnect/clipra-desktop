//! How the inspector shows its numbers (mobile `Inspector.kt` and `SpeedScreen.kt`: `signed`,
//! `decibels`, `seconds`, `speedLabel`), with the language's decimal separator, and how it
//! reads the numbers people type over them (desktop: typed values).

use crate::tr;

/// Whether the interface language writes decimals with a comma (Polish).
fn decimal_comma() -> bool {
    tr::locale() == "pl"
}

/// `value` with `places` decimals, in the interface language ("0.5", Polish "0,5").
pub fn decimal(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    if decimal_comma() {
        text.replace('.', ",")
    } else {
        text
    }
}

/// "+10", "0" or "-8": a grade value as the board shows it.
pub fn signed(value: i32) -> String {
    if value > 0 {
        format!("+{value}")
    } else {
        value.to_string()
    }
}

/// A volume (1 is as recorded) in dB: "0.0 dB", "-6.0 dB", "-∞ dB" for silence.
pub fn decibels(volume: f32) -> String {
    if volume <= 0.001 {
        "-∞ dB".to_string()
    } else {
        format!("{} dB", decimal(20.0 * (volume as f64).log10(), 1))
    }
}

/// "0.5": seconds with one decimal.
pub fn seconds(us: i64) -> String {
    decimal(us as f64 / 1e6, 1)
}

/// "100%": a fraction in whole percent.
pub fn percent(fraction: f32) -> String {
    format!("{}%", (fraction * 100.0).round() as i32)
}

/// "0.25×", "2×": a speed with up to two decimals (Java's `DecimalFormat("0.##")`).
pub fn speed(rate: f64) -> String {
    let text = format!("{rate:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    let text = if decimal_comma() {
        text.replace('.', ",")
    } else {
        text.to_string()
    };
    format!("{text}×")
}

/// The number in what was typed ("80", "+10", "-6,5 dB", "0.5×", "80 %"), units and spaces
/// left out; a comma counts as the decimal point. "-∞" is minus infinity (silence).
pub fn parse_number(text: &str) -> Option<f32> {
    let text = text.trim();
    if text.contains('∞') {
        return text.starts_with(['-', '−']).then_some(f32::NEG_INFINITY);
    }
    let number: String = text
        .chars()
        .map(|c| match c {
            ',' => '.',
            '−' => '-',
            c => c,
        })
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
        .collect();
    number.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The volume (0 to 2) of a level typed in dB.
pub fn volume_of_decibels(db: f32) -> f32 {
    if db == f32::NEG_INFINITY {
        0.0
    } else {
        10f32.powf(db / 20.0).clamp(0.0, 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The interface is English in tests (`tr::select` is never called), as on the boards.

    #[test]
    fn grades_read_as_the_board_shows_them() {
        assert_eq!(signed(10), "+10");
        assert_eq!(signed(0), "0");
        assert_eq!(signed(-8), "-8");
    }

    #[test]
    fn volumes_read_in_decibels() {
        assert_eq!(decibels(1.0), "0.0 dB");
        assert_eq!(decibels(0.5), "-6.0 dB");
        assert_eq!(decibels(2.0), "6.0 dB");
        assert_eq!(decibels(0.0), "-∞ dB");
        assert_eq!(decibels(0.0005), "-∞ dB");
    }

    #[test]
    fn seconds_speeds_and_percent() {
        assert_eq!(seconds(500_000), "0.5");
        assert_eq!(seconds(1_000_000), "1.0");
        assert_eq!(seconds(0), "0.0");
        assert_eq!(speed(0.25), "0.25×");
        assert_eq!(speed(0.5), "0.5×");
        assert_eq!(speed(1.0), "1×");
        assert_eq!(speed(1.5), "1.5×");
        assert_eq!(speed(4.0), "4×");
        assert_eq!(speed(0.1), "0.1×");
        assert_eq!(speed(3.333), "3.33×");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(0.704), "70%");
    }

    #[test]
    fn typed_numbers_drop_their_units() {
        assert_eq!(parse_number("80"), Some(80.0));
        assert_eq!(parse_number("80 %"), Some(80.0));
        assert_eq!(parse_number("+10"), Some(10.0));
        assert_eq!(parse_number("-6,5 dB"), Some(-6.5));
        assert_eq!(parse_number("−3 dB"), Some(-3.0));
        assert_eq!(parse_number("0.5×"), Some(0.5));
        assert_eq!(parse_number(" 1,25 s "), Some(1.25));
        assert_eq!(parse_number("-∞ dB"), Some(f32::NEG_INFINITY));
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("loud"), None);
        assert_eq!(parse_number("1.2.3"), None);
    }

    #[test]
    fn decibels_turn_into_volumes() {
        assert_eq!(volume_of_decibels(0.0), 1.0);
        assert!((volume_of_decibels(-6.0) - 0.501).abs() < 0.001);
        assert_eq!(volume_of_decibels(f32::NEG_INFINITY), 0.0);
        // Above +6 dB is past 200%.
        assert_eq!(volume_of_decibels(12.0), 2.0);
    }
}
