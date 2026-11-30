//! The mobile `SpeedTest` (#22): `SetSpeed` with its ripple and undo, the speed maths of
//! `SpeedCurve`, and `SplitClip`, `TrimClip` and `FreezeFrame` at a speed.

use std::collections::VecDeque;
use std::sync::Mutex;

use clipra_model::speed_curve::SpeedCurve;
use clipra_model::*;

const SEC: i64 = 1_000_000;

fn video(id: &str, start: i64, media: MediaRef) -> Clip {
    Clip {
        source: Some(media.clone()),
        ..Clip::new(
            id,
            ClipType::Video,
            start,
            media.out_point_us - media.in_point_us,
        )
    }
}

// L1: "a" (0-4 s, media 1-5 s) then "b" (4-6 s). L2: music linked to "b" at 5-7 s.
// L3: a title at 0-3 s.
fn project() -> Project {
    Project {
        media: vec![
            MediaAsset {
                duration_us: 10 * SEC,
                ..MediaAsset::new("v", "content://v", MediaKind::Video)
            },
            MediaAsset {
                duration_us: 10 * SEC,
                ..MediaAsset::new("m", "content://m", MediaKind::Audio)
            },
        ],
        layers: vec![
            Layer {
                clips: vec![
                    video("a", 0, MediaRef::new("v", SEC, 5 * SEC)),
                    video("b", 4 * SEC, MediaRef::new("v", 0, 2 * SEC)),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Clip {
                    source: Some(MediaRef::new("m", 0, 2 * SEC)),
                    ..Clip::new("song", ClipType::Audio, 5 * SEC, 2 * SEC)
                }],
                ..Layer::new("L2")
            },
            Layer {
                clips: vec![Clip {
                    text: Some(TextSpec::new("Lisbon")),
                    ..Clip::new("title", ClipType::Text, 0, 3 * SEC)
                }],
                ..Layer::new("L3")
            },
        ],
        links: vec![LinkGroup {
            id: "g".into(),
            clip_ids: vec!["b".into(), "song".into()],
        }],
        ..Project::new("p", "Speed")
    }
}

fn clip<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn apply_and_check_inverse(command: impl EditCommand, from: &Project) -> Project {
    let mut history = EditHistory::new(from.clone());
    let edited = history.apply(command).unwrap();
    assert_eq!(*from, *history.undo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

fn ids(values: &[&str]) -> impl Fn() -> String + Send + Sync + 'static {
    let queue = Mutex::new(
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<VecDeque<_>>(),
    );
    move || queue.lock().unwrap().pop_front().expect("an id")
}

fn rate(rate: f64) -> Speed {
    Speed {
        rate,
        ..Speed::default()
    }
}

fn reversed() -> Speed {
    Speed {
        reverse: true,
        ..Speed::default()
    }
}

fn ramp(name: &str) -> Speed {
    Speed {
        ramp: Some(name.to_string()),
        ..Speed::default()
    }
}

/// The project with "a" at `speed`.
fn at_speed(speed: Speed) -> Project {
    SetSpeed::new("a", speed).apply(&project()).unwrap()
}

/// "a" at `speed`, as `SetSpeed` leaves it.
fn speed_a(speed: Speed) -> Clip {
    clip(&at_speed(speed), "a").clone()
}

/// Within a millisecond: the ramp's steps round, a frame is 33 ms.
fn assert_near(message: &str, expected: i64, actual: i64) {
    assert!(
        (expected - actual).abs() <= 1_000,
        "{message}: {expected} vs {actual}"
    );
}

#[test]
fn a_constant_speed_changes_the_length_and_ripples_later_clips() {
    let project = project();
    let fast = apply_and_check_inverse(SetSpeed::new("a", rate(2.0)), &project);
    assert_eq!(2 * SEC, clip(&fast, "a").duration_us);
    // The clip after it and its linked music move up; the title on another layer stays.
    assert_eq!(2 * SEC, clip(&fast, "b").start_us);
    assert_eq!(3 * SEC, clip(&fast, "song").start_us);
    assert_eq!(0, clip(&fast, "title").start_us);

    let slow = apply_and_check_inverse(SetSpeed::new("a", rate(0.5)), &project);
    assert_eq!(8 * SEC, clip(&slow, "a").duration_us);
    assert_eq!(8 * SEC, clip(&slow, "b").start_us);
    assert_eq!(9 * SEC, clip(&slow, "song").start_us);

    // Back to 1x gives the clip its length back.
    let back = SetSpeed::new("a", Speed::default()).apply(&fast).unwrap();
    assert_eq!(clip(&project, "a"), clip(&back, "a"));
    assert_eq!(4 * SEC, clip(&back, "b").start_us);
}

#[test]
fn the_media_plays_at_the_speed_forwards_or_reversed() {
    let fast = speed_a(rate(2.0));
    assert_eq!(Some(3 * SEC), fast.media_time_at(SEC));
    assert_eq!(Some(5 * SEC), fast.media_time_at(2 * SEC));

    let reversed = speed_a(reversed());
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

    let ramped = apply_and_check_inverse(SetSpeed::new("a", hero), &project());
    let a = clip(&ramped, "a");
    // In steps of a tenth of a second of media.
    assert_eq!(40, a.speed.ramp_steps);
    let duration = SpeedCurve::timeline_duration(&a.speed, span);
    assert_eq!(duration, a.duration_us);
    assert_eq!(duration, clip(&ramped, "b").start_us);
    // The clip plays all of its media, start to end.
    assert_eq!(Some(SEC), a.media_time_at(0));
    assert_eq!(Some(5 * SEC), a.media_time_at(duration));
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
    assert_eq!(None, SpeedCurve::next_speed_change_us(&rate(2.0), span, 0));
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
        let clip = speed_a(speed.clone());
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

#[test]
fn splitting_or_trimming_a_ramp_keeps_every_moment() {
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
        let whole = at_speed(speed.clone());
        let a = clip(&whole, "a");
        let cut = a.duration_us * 2 / 5;
        let split = SplitClip::new("a", cut)
            .ids(|| "a2".to_string())
            .apply(&whole)
            .unwrap();
        let left = clip(&split, "a");
        let right = clip(&split, "a2");
        assert_eq!(a.duration_us, left.duration_us + right.duration_us);
        for t in (0..a.duration_us).step_by(200_000) {
            let part = if t < cut { left } else { right };
            assert_near(
                &format!("{speed:?} split at {t}"),
                a.media_time_at(t).unwrap(),
                part.media_time_at(t - part.start_us).unwrap(),
            );
        }
        // Trimming the start keeps what is left playing as before.
        let trimmed = TrimClip::new("a", Edge::Start, cut).apply(&whole).unwrap();
        let trimmed = clip(&trimmed, "a");
        for t in (cut..a.duration_us).step_by(200_000) {
            assert_near(
                &format!("{speed:?} trim at {t}"),
                a.media_time_at(t).unwrap(),
                trimmed.media_time_at(t - cut).unwrap(),
            );
        }
    }
}

#[test]
fn a_freeze_frame_holds_the_frame_on_screen_at_any_speed() {
    let freeze = || {
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("a", SEC)
        }
        .ids(ids(&["a2", "still"]))
    };
    let edited = freeze().apply(&at_speed(rate(2.0))).unwrap();
    let in_point = |p: &Project| clip(p, "still").source.as_ref().unwrap().in_point_us;
    assert_eq!(3 * SEC, in_point(&edited));
    assert_eq!(Some(3 * SEC), clip(&edited, "a2").media_time_at(0));

    let held = freeze().apply(&at_speed(reversed())).unwrap();
    assert_eq!(4 * SEC, in_point(&held));
    // The rest goes on backwards from there.
    let a2 = clip(&held, "a2");
    assert_eq!(Some(4 * SEC), a2.media_time_at(0));
    assert_eq!(Some(SEC), a2.media_time_at(a2.duration_us));
}

#[test]
fn only_moving_pictures_and_sound_have_a_speed() {
    let project = project();
    assert!(SetSpeed::new("title", rate(2.0)).apply(&project).is_err());
    let locked = project
        .clone()
        .update_layer("L1", |l| Layer { locked: true, ..l });
    assert!(SetSpeed::new("a", rate(2.0)).apply(&locked).is_err());
    // Sound plays at a speed too.
    let song = SetSpeed::new("song", rate(2.0)).apply(&project).unwrap();
    assert_eq!(SEC, clip(&song, "song").duration_us);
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
        let clip = speed_a(speed);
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
