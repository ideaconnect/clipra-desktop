//! How long the preview is drawn while the playhead stands still (#364). It has no clock of its
//! own: the editor's tick gives it the time.

use std::time::{Duration, Instant};

/// Once the playhead stands at a new place, and after an edit, the preview is drawn for this long,
/// as decoders catch up...
const SETTLE: Duration = Duration::from_millis(400);
/// ...and while a frame is not complete, until no decoder has put out a picture for this long. So a
/// slow file is drawn until its picture is there, and media that never comes, such as a missing
/// file, doesn't keep the preview busy.
const SETTLE_CAP: Duration = Duration::from_secs(5);

/// When the preview is drawn: while it plays, and after that as long as something can still change
/// in it.
pub(super) struct Settle {
    playing: bool,
    /// Drawn until then at least.
    until: Instant,
    /// When a frame that is not complete is given up, unless a decoder puts out a picture first.
    limit: Instant,
    /// Whether another frame is to be drawn whatever the time is: the last one was not complete, or
    /// none was drawn since the start.
    waiting: bool,
    /// How many pictures the decoders had put out at the last frame.
    decoded: u64,
}

impl Settle {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            playing: false,
            until: now + SETTLE,
            limit: now + SETTLE_CAP,
            waiting: true,
            decoded: 0,
        }
    }

    /// Starts anew: something in the frame changed at `now`.
    pub(super) fn restart(&mut self, now: Instant) {
        self.until = now + SETTLE;
        self.limit = now + SETTLE_CAP;
        self.waiting = true;
    }

    /// Whether to draw at `now`. A pause starts anew, however long ago the last jump was: the
    /// decoders can be behind the playhead then. `moved`: the playhead is not where the last frame
    /// had it, so a stop counts as well that came right after its start, with no call between.
    pub(super) fn draws(&mut self, now: Instant, playing: bool, moved: bool) -> bool {
        if !playing && (self.playing || moved) {
            self.restart(now);
        }
        self.playing = playing;
        playing || self.waiting || now < self.until
    }

    /// A frame was drawn at `now`: whether it is `complete`
    /// ([`Player::render`](clipra_engine::player::Player::render)), and how many pictures the
    /// decoders have put out.
    pub(super) fn drawn(&mut self, now: Instant, complete: bool, decoded: u64) {
        if decoded != self.decoded {
            self.decoded = decoded;
            self.limit = now + SETTLE_CAP;
        }
        self.waiting = !complete && now < self.limit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The editor's timer.
    const TICK_MS: u64 = 8;

    /// A preview whose playhead stands still, on a clock of its own.
    struct Preview {
        settle: Settle,
        started: Instant,
        now_ms: u64,
    }

    impl Preview {
        fn new() -> Self {
            let started = Instant::now();
            Self {
                settle: Settle::new(started),
                started,
                now_ms: 0,
            }
        }

        fn now(&self) -> Instant {
            self.started + Duration::from_millis(self.now_ms)
        }

        /// Ticks until `end_ms`: when it drew last. `frame` says of each time drawn whether the
        /// frame is complete and how many pictures are decoded.
        fn tick_until(
            &mut self,
            end_ms: u64,
            playing: bool,
            frame: impl Fn(u64) -> (bool, u64),
        ) -> Option<u64> {
            let mut last = None;
            while self.now_ms < end_ms {
                if self.settle.draws(self.now(), playing, false) {
                    let (complete, decoded) = frame(self.now_ms);
                    self.settle.drawn(self.now(), complete, decoded);
                    last = Some(self.now_ms);
                }
                self.now_ms += TICK_MS;
            }
            last
        }
    }

    /// The last tick before `ms`, and the first one from it on.
    fn before(ms: u64) -> Option<u64> {
        Some((ms - 1) / TICK_MS * TICK_MS)
    }
    fn from(ms: u64) -> Option<u64> {
        Some(ms.div_ceil(TICK_MS) * TICK_MS)
    }

    #[test]
    fn a_complete_frame_is_drawn_for_0_4_s() {
        let mut preview = Preview::new();
        assert_eq!(
            preview.tick_until(20_000, false, |_| (true, 7)),
            before(400)
        );
        // An edit starts it anew.
        preview.settle.restart(preview.now());
        let last = preview.tick_until(40_000, false, |_| (true, 7));
        assert_eq!(last, before(20_400));
    }

    #[test]
    fn a_missing_file_is_drawn_for_5_s() {
        let last = Preview::new().tick_until(20_000, false, |_| (false, 0));
        assert_eq!(last, from(5_000));
    }

    #[test]
    fn a_frame_on_its_way_for_12_s_is_drawn_until_it_is_there() {
        // A picture every 40 ms, and the one due after 12 s.
        let last = Preview::new().tick_until(30_000, false, |ms| (ms >= 12_000, ms / 40));
        assert_eq!(last, from(12_000));
    }

    #[test]
    fn a_decoder_that_stands_still_is_given_up_after_5_s() {
        let last = Preview::new().tick_until(30_000, false, |ms| (false, ms.min(3_000) / 40));
        assert_eq!(last, from(8_000));
    }

    #[test]
    fn a_pause_long_after_the_last_jump_starts_anew() {
        let mut preview = Preview::new();
        // It played for 20 s with the decoder behind, and nothing decoded in the last ten.
        let played = preview.tick_until(20_000, true, |ms| (false, ms.min(10_000) / 40));
        assert_eq!(played, before(20_000));
        // Complete one second after the pause.
        let last = preview.tick_until(40_000, false, |ms| (ms >= 21_000, 250));
        assert_eq!(last, from(21_000));

        // Complete at once.
        preview.tick_until(60_000, true, |_| (true, 250));
        let last = preview.tick_until(80_000, false, |_| (true, 250));
        assert_eq!(last, before(60_400));
    }

    #[test]
    fn a_pause_right_after_the_start_starts_anew() {
        let mut preview = Preview::new();
        preview.tick_until(20_000, false, |_| (true, 7));
        // Played and paused between two ticks: the playhead moved, and no tick saw it play.
        assert!(preview.settle.draws(preview.now(), false, true));
        preview.settle.drawn(preview.now(), false, 7);
        let last = preview.tick_until(40_000, false, |ms| (ms >= 21_000, 7));
        assert_eq!(last, from(21_000));
    }

    /// The window can be busy with other work for longer than the limits.
    #[test]
    fn a_late_tick_draws_what_came_meanwhile() {
        let mut preview = Preview::new();
        preview.tick_until(1_000, false, |_| (true, 0));
        // An edit and no tick for 6 s, though a picture was decoded.
        preview.settle.restart(preview.now());
        preview.now_ms += 6_000;
        let last = preview.tick_until(30_000, false, |ms| (ms >= 8_000, 1));
        assert_eq!(last, from(8_000));
        // The same while a frame is on its way.
        preview.settle.restart(preview.now());
        assert!(preview.settle.draws(preview.now(), false, false));
        preview.settle.drawn(preview.now(), false, 1);
        preview.now_ms += 6_000;
        let last = preview.tick_until(60_000, false, |ms| (ms >= 37_000, 2));
        assert_eq!(last, from(37_000));
    }
}
