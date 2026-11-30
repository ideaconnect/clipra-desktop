//! `SpeedCurve` (#22), from the mobile `SpeedTest`: the speed maths. Clips at a speed are made
//! here as `SetSpeed` makes them (its new speed and length), without the command. The tests of
//! `SetSpeed` itself (ripple, undo, refusals), `SplitClip`, `TrimClip` and `FreezeFrame` at a
//! speed are ported with the edit commands.

use clipra_model::speed_curve::SpeedCurve;
use clipra_model::*;

const SEC: i64 = 1_000_000;

/// "a" of the `SpeedTest` project: 0-4 s on the timeline, media 1-5 s, at `speed` as
/// `SetSpeed` sets it (a new ramp over the whole clip, in steps for its length).
fn a_at(speed: Speed) -> Clip {
    let mut clip = Clip::new("a", ClipType::Video, 0, 4 * SEC);
    clip.source = Some(MediaRef::new("v", SEC, 5 * SEC));
    let span = 4 * SEC;
    let speed = if speed.ramp.is_some() {
        Speed {
            ramp_from: 0.0,
            ramp_to: 1.0,
            ramp_steps: SpeedCurve::steps_for(span),
            ..speed
        }
    } else {
        speed
    };
    clip.duration_us = SpeedCurve::timeline_duration(&speed, span).max(1);
    clip.speed = speed;
    clip
}

fn ramp(name: &str) -> Speed {
    Speed {
        ramp: Some(name.to_string()),
        ..Speed::default()
    }
}

/// Within a millisecond: the ramp's steps round, a frame is 33 ms.
fn assert_near(message: &str, expected: i64, actual: i64) {
    assert!(
        (expected - actual).abs() <= 1_000,
        "{message}: {expected} vs {actual}"
    );
}

#[test]
fn the_media_plays_at_the_speed_forwards_or_reversed() {
    let fast = a_at(Speed {
        rate: 2.0,
        ..Speed::default()
    });
    assert_eq!(2 * SEC, fast.duration_us);
    assert_eq!(Some(3 * SEC), fast.media_time_at(SEC));
    assert_eq!(Some(5 * SEC), fast.media_time_at(2 * SEC));

    let reversed = a_at(Speed {
        reverse: true,
        ..Speed::default()
    });
    assert_eq!(4 * SEC, reversed.duration_us);
    assert_eq!(Some(5 * SEC), reversed.media_time_at(0));
    assert_eq!(Some(4 * SEC), reversed.media_time_at(SEC));
    assert_eq!(Some(SEC), reversed.media_time_at(4 * SEC));
    // And back: the moment a frame plays.
    assert_eq!(Some(SEC), reversed.timeline_at(4 * SEC));
}

#[test]
fn ramps_change_the_speed_along_the_clip() {
    let span = 4 * SEC;
    let hero = ramp("hero");
    // Slow in the middle: longer than the media; Flash in starts fast: shorter.
    assert!(SpeedCurve::timeline_duration(&hero, span) > span);
    assert!(SpeedCurve::timeline_duration(&ramp("flash_in"), span) < span);
    assert!((1.0 - SpeedCurve::media_speed_at(&hero, span, 0)).abs() <= 0.05);
    assert!((0.25 - SpeedCurve::media_speed_at(&hero, span, span / 2)).abs() <= 0.05);
    assert!((0.1 - SpeedCurve::media_speed_at(&ramp("bullet"), span, span / 2)).abs() <= 0.01);

    // A Custom ramp plays its own speeds.
    let custom = Speed {
        custom: Some(vec![2.0, 2.0, 2.0]),
        ..ramp(SpeedCurve::CUSTOM)
    };
    assert_eq!(span / 2, SpeedCurve::timeline_duration(&custom, span));

    // In steps of a tenth of a second of media.
    assert_eq!(40, SpeedCurve::steps_for(span));
    let ramped = a_at(hero);
    assert_eq!(40, ramped.speed.ramp_steps);
    let duration = SpeedCurve::timeline_duration(&ramped.speed, span);
    assert_eq!(duration, ramped.duration_us);
    // The clip plays all of its media, start to end.
    assert_eq!(Some(SEC), ramped.media_time_at(0));
    assert_eq!(Some(5 * SEC), ramped.media_time_at(duration));
}

#[test]
fn sound_and_picture_agree_on_a_ramp() {
    // The steps the sound plays in add up to the clip's length on the timeline.
    let span = 4 * SEC;
    for (name, _) in SpeedCurve::RAMPS {
        let speed = ramp(name);
        let mut at = 0i64;
        let mut played = 0.0f64;
        loop {
            let next = SpeedCurve::next_speed_change_us(&speed, span, at).unwrap_or(span);
            assert!(next > at);
            played += (next - at) as f64 / SpeedCurve::media_speed_at(&speed, span, at);
            if next >= span {
                break;
            }
            at = next;
        }
        let duration = SpeedCurve::timeline_duration(&speed, span) as f64;
        assert!((duration - played).abs() <= 1000.0, "{name}");
    }
    assert_eq!(
        None,
        SpeedCurve::next_speed_change_us(
            &Speed {
                rate: 2.0,
                ..Speed::default()
            },
            span,
            0
        )
    );
}

#[test]
fn timeline_at_undoes_media_time_at() {
    for speed in [
        ramp("montage"),
        Speed {
            reverse: true,
            ..ramp("bullet")
        },
    ] {
        let clip = a_at(speed.clone());
        for t in (0..=clip.duration_us).step_by(250_000) {
            let media = clip.media_time_at(t).unwrap();
            assert_near(
                &format!("{speed:?} at {t}"),
                t,
                clip.timeline_at(media).unwrap(),
            );
        }
    }
}

// Not in the mobile tests, which check this through `SplitClip` and `TrimClip`.

/// The clip cut down to what plays from `from_us` to `to_us` of it, as the edit commands' own
/// `Clip.played` cuts it: its media and its window of the ramp.
fn played(clip: &Clip, from_us: i64, to_us: i64) -> Clip {
    let media = clip.source.as_ref().unwrap();
    let span = media.out_point_us - media.in_point_us;
    let from = SpeedCurve::forward_offset(&clip.speed, span, from_us);
    let to = SpeedCurve::forward_offset(&clip.speed, span, to_us);
    let cut = if clip.speed.reverse {
        MediaRef::new("v", media.out_point_us - to, media.out_point_us - from)
    } else {
        MediaRef::new("v", media.in_point_us + from, media.in_point_us + to)
    };
    Clip {
        duration_us: to_us - from_us,
        source: Some(cut),
        speed: SpeedCurve::window(&clip.speed, span, from, to),
        ..clip.clone()
    }
}

#[test]
fn a_window_of_a_ramp_plays_every_moment_as_the_whole_did() {
    for speed in [
        ramp("montage"),
        Speed {
            reverse: true,
            ..ramp("flash_out")
        },
        Speed {
            rate: 1.5,
            reverse: true,
            ..Speed::default()
        },
    ] {
        let clip = a_at(speed);
        // Split at 40 %: each part plays every moment as the whole did.
        let cut = clip.duration_us * 2 / 5;
        let left = played(&clip, 0, cut);
        let right = Clip {
            start_us: cut,
            ..played(&clip, cut, clip.duration_us)
        };
        assert_eq!(clip.duration_us, left.duration_us + right.duration_us);
        for t in (0..clip.duration_us).step_by(200_000) {
            let part = if t < cut { &left } else { &right };
            assert_near(
                &format!("{:?} split at {t}", clip.speed),
                clip.media_time_at(t).unwrap(),
                part.media_time_at(t - part.start_us).unwrap(),
            );
        }
        let range = clip.media_range_of(0, clip.duration_us).unwrap();
        assert_near("start", SEC, *range.start());
        assert_near("end", 5 * SEC, *range.end());
    }
}
