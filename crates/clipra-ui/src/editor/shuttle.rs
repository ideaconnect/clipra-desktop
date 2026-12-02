//! The scan J starts, and L above 1x (spec 3.1, "press again to speed up"): seeking by hand on
//! every tick instead of playing, because the player has no rate
//! ([`clipra_engine::player::Player`]); silent, because the player stays paused while it runs.

use std::time::{Duration, Instant};

/// Which way the scan moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Forward,
    Backward,
}

/// The fastest a press reaches (spec 3.1: "press again to speed up: 2x, 4x, 8x").
const MAX_SPEED: f64 = 8.0;

/// A scan under way: which way, how many times real time, and when it last moved (to measure
/// the next tick's step).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shuttle {
    direction: Direction,
    speed: f64,
    since: Instant,
}

impl Shuttle {
    fn new(direction: Direction, speed: f64) -> Self {
        Self {
            direction,
            speed,
            since: Instant::now(),
        }
    }

    /// J pressed: doubles an existing backward scan (capped at 8x); starts a fresh one at 1x
    /// otherwise, from a stop, from playing normally, or to turn a forward scan around.
    pub(crate) fn pressed_j(current: Option<Self>) -> Self {
        match current {
            Some(Self {
                direction: Direction::Backward,
                speed,
                ..
            }) => Self::new(Direction::Backward, (speed * 2.0).min(MAX_SPEED)),
            _ => Self::new(Direction::Backward, 1.0),
        }
    }

    /// L pressed: `None` means play normally at 1x through the player instead, with sound
    /// (from a stop, or to turn a backward scan around); `Some` is a forward scan, doubled
    /// (capped at 8x) from an existing one, or fresh at 2x from the player's own 1x (`playing`).
    pub(crate) fn pressed_l(current: Option<Self>, playing: bool) -> Option<Self> {
        match current {
            Some(Self {
                direction: Direction::Backward,
                ..
            }) => None,
            Some(Self {
                direction: Direction::Forward,
                speed,
                ..
            }) => Some(Self::new(Direction::Forward, (speed * 2.0).min(MAX_SPEED))),
            None if playing => Some(Self::new(Direction::Forward, 2.0)),
            None => None,
        }
    }

    /// The playhead `dt` later, and whether the scan keeps going: it stops at the project's
    /// start (backward) or end (forward), as it always did for J.
    pub(crate) fn after(self, at: i64, dt: Duration, duration_us: i64) -> (i64, bool) {
        let moved = (dt.as_secs_f64() * self.speed * 1e6) as i64;
        match self.direction {
            Direction::Forward => {
                let at = (at + moved).min(duration_us.max(0));
                (at, at < duration_us)
            }
            Direction::Backward => {
                let at = (at - moved).max(0);
                (at, at > 0)
            }
        }
    }

    /// `self` with `since` reset to now, once a tick has read the time elapsed since it.
    pub(crate) fn ticked(self) -> Self {
        Self {
            since: Instant::now(),
            ..self
        }
    }

    pub(crate) fn since(self) -> Instant {
        self.since
    }

    /// J's way: the timeline turns its pages the other way to keep up.
    pub(crate) fn is_backward(self) -> bool {
        self.direction == Direction::Backward
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speed(shuttle: Option<Shuttle>) -> Option<f64> {
        shuttle.map(|s| s.speed)
    }

    fn is_forward(shuttle: Option<Shuttle>) -> Option<bool> {
        shuttle.map(|s| s.direction == Direction::Forward)
    }

    #[test]
    fn l_speeds_up_forward_like_j_does_backward() {
        // L L L L (and again): 1x (plays normally, no scan), 2x, 4x, 8x, 8x (capped).
        let mut shuttle = None;
        assert_eq!(None, Shuttle::pressed_l(shuttle, false)); // from a stop: play normally
        shuttle = Shuttle::pressed_l(shuttle, true); // now playing normally at 1x
        assert_eq!(Some(2.0), speed(shuttle));
        shuttle = Shuttle::pressed_l(shuttle, false);
        assert_eq!(Some(4.0), speed(shuttle));
        shuttle = Shuttle::pressed_l(shuttle, false);
        assert_eq!(Some(8.0), speed(shuttle));
        shuttle = Shuttle::pressed_l(shuttle, false);
        assert_eq!(Some(8.0), speed(shuttle)); // stays capped
    }

    #[test]
    fn j_speeds_up_backward_to_8x_and_stays_there() {
        let mut shuttle = Some(Shuttle::pressed_j(None));
        assert_eq!(Some(1.0), speed(shuttle));
        for expected in [2.0, 4.0, 8.0, 8.0] {
            shuttle = Some(Shuttle::pressed_j(shuttle));
            assert_eq!(Some(expected), speed(shuttle));
        }
    }

    #[test]
    fn l_then_l_then_j_turns_the_scan_around() {
        // L L J: a forward scan at 2x, then J turns it around to 1x backward, as from a stop.
        let shuttle = Shuttle::pressed_l(None, true);
        assert_eq!(Some(2.0), speed(shuttle));
        let shuttle = Some(Shuttle::pressed_j(shuttle));
        assert_eq!(Some(1.0), speed(shuttle));
        assert_eq!(Some(false), is_forward(shuttle));
        assert!(shuttle.is_some_and(Shuttle::is_backward));
    }

    #[test]
    fn j_then_j_then_l_plays_normally_not_a_scan() {
        // J J L: a backward scan at 2x, then L undoes it (plays normally, no scan), as from a
        // stop.
        let shuttle = Some(Shuttle::pressed_j(None));
        let shuttle = Some(Shuttle::pressed_j(shuttle));
        assert_eq!(Some(2.0), speed(shuttle));
        assert_eq!(None, Shuttle::pressed_l(shuttle, false));
    }

    #[test]
    fn after_k_l_plays_normally_and_j_starts_at_1x() {
        // K drops the scan wherever it was (#10: "stop the shuttle at the frame shown and leave
        // the next play at 1x"); from there, L plays normally and J starts fresh.
        let after_k: Option<Shuttle> = None;
        assert_eq!(None, Shuttle::pressed_l(after_k, false));
        assert_eq!(Some(1.0), speed(Some(Shuttle::pressed_j(after_k))));
    }

    #[test]
    fn the_scan_stops_at_the_projects_start_and_end() {
        let backward = Shuttle::pressed_j(None); // 1x backward
        let (at, going) = backward.after(500_000, Duration::from_secs(1), 10_000_000);
        assert_eq!((0, false), (at, going)); // overshoots 0: stops there

        let forward = Shuttle::pressed_l(None, true).unwrap(); // 2x forward
        let (at, going) = forward.after(9_500_000, Duration::from_secs(1), 10_000_000);
        assert_eq!((10_000_000, false), (at, going)); // overshoots the end: stops there

        let (at, going) = forward.after(0, Duration::from_millis(500), 10_000_000);
        assert_eq!((1_000_000, true), (at, going)); // 0.5s at 2x = 1s moved, well inside
    }
}
