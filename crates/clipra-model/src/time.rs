//! Times on the timeline are microseconds held in an `i64`.

use crate::kotlin::round_to_long;

pub struct Microseconds;

impl Microseconds {
    pub const PER_SECOND: i64 = 1_000_000;

    pub fn from_seconds(seconds: f64) -> i64 {
        round_to_long(seconds * Self::PER_SECOND as f64)
    }

    pub fn to_seconds(us: i64) -> f64 {
        us as f64 / Self::PER_SECOND as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_both_ways() {
        assert_eq!(Microseconds::from_seconds(1.5), 1_500_000);
        assert_eq!(Microseconds::to_seconds(250_000), 0.25);
    }
}
