//! The mobile `SpeedTest` (#22): `SetSpeed` with its ripple and undo, the speed maths of
//! `SpeedCurve`, and `SplitClip`, `TrimClip` and `FreezeFrame` at a speed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use clipra_model::speed_curve::SpeedCurve;
use clipra_model::text_cuts::TokenKind;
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
                    Arc::new(video("a", 0, MediaRef::new("v", SEC, 5 * SEC))),
                    Arc::new(video("b", 4 * SEC, MediaRef::new("v", 0, 2 * SEC))),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(Clip {
                    source: Some(MediaRef::new("m", 0, 2 * SEC)),
                    ..Clip::new("song", ClipType::Audio, 5 * SEC, 2 * SEC)
                })],
                ..Layer::new("L2")
            },
            Layer {
                clips: vec![Arc::new(Clip {
                    text: Some(TextSpec::new("Lisbon")),
                    ..Clip::new("title", ClipType::Text, 0, 3 * SEC)
                })],
                ..Layer::new("L3")
            },
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["b".into(), "song".into()],
        })],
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

/// An hour of sound under a scene of 10 s: before the ramp and after it one step each, not one for
/// every tenth of a second.
#[test]
fn a_ramp_goes_on_in_one_step() {
    let hour_us = 3600 * SEC;
    let long = Speed {
        ramp_from: -180.0,
        ramp_to: 180.0,
        ramp_steps: 100,
        ..ramp("flash_in")
    };
    let next_change = |at_us| SpeedCurve::next_speed_change_us(&long, hour_us, at_us);
    assert_eq!(Some(1800 * SEC), next_change(0));
    assert_eq!(None, next_change(1811 * SEC));
    let speed_at = |at_us| SpeedCurve::media_speed_at(&long, hour_us, at_us);
    assert_eq!((4.0, 1.0), (speed_at(0), speed_at(1811 * SEC)));
    let scene = Speed {
        ramp_steps: 100,
        ..ramp("flash_in")
    };
    assert_eq!(
        450 * SEC + SpeedCurve::timeline_duration(&scene, 10 * SEC) + 1790 * SEC,
        SpeedCurve::timeline_duration(&long, hour_us)
    );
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

    // Backwards it is the one that shows up to the cut, looked up 1 ms before it (#446).
    let held = freeze().apply(&at_speed(reversed())).unwrap();
    assert_eq!(4 * SEC - 1_000, in_point(&held));
    // The rest goes on backwards from there.
    let a2 = clip(&held, "a2");
    assert_eq!(Some(4 * SEC), a2.media_time_at(0));
    assert_eq!(Some(SEC), a2.media_time_at(a2.duration_us));

    // A still holds its frame whichever way, also frozen again.
    let mut still = clip(&held, "still").clone();
    still.speed.reverse = true;
    let again = FreezeFrame::new("still", still.start_us + SEC / 2)
        .ids(ids(&["still2", "again"]))
        .apply(&held.replace_clip(&still))
        .unwrap();
    assert_eq!(
        4 * SEC - 1_000,
        clip(&again, "again").source.as_ref().unwrap().in_point_us
    );

    // Not before the file's start, where a project file has a clip longer than its media.
    let project = at_speed(reversed());
    let long = Clip {
        source: Some(MediaRef::new("v", 0, SEC)),
        ..clip(&project, "a").clone()
    };
    let held = freeze().apply(&project.replace_clip(&long)).unwrap();
    assert_eq!(0, in_point(&held));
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

/// The five presets and a Custom ramp with three speeds of its own.
fn every_ramp() -> Vec<Speed> {
    let custom = Speed {
        custom: Some(vec![3.0, 0.3, 2.0]),
        ..ramp(SpeedCurve::CUSTOM)
    };
    SpeedCurve::RAMPS
        .iter()
        .map(|(name, _)| ramp(name))
        .chain([custom])
        .collect()
}

/// Outside a part of a ramp its media goes on along the steps the whole clip has there, and past
/// the ramp's ends at its first and last speed (#291).
#[test]
fn a_ramp_goes_on_outside_a_clip() {
    for ramped in every_ramp() {
        for reverse in [false, true] {
            let speed = Speed {
                reverse,
                ..ramped.clone()
            };
            let whole = speed_a(speed.clone());
            let fifth = |n: i64| whole.duration_us * n / 5;
            for (from, to) in [(0, 2), (2, 5), (1, 3), (3, 5)] {
                let part = Clip {
                    start_us: fifth(from),
                    ..played(&whole, fifth(from), fifth(to))
                };
                for t in (-2 * SEC..=whole.duration_us + 2 * SEC).step_by(50_000) {
                    let what = format!("{speed:?}, part {from}-{to} at {t}");
                    let media = whole.media_time_at(t).unwrap();
                    let seen = part.media_time_at(t - part.start_us).unwrap();
                    assert!((media - seen).abs() <= 5, "{what}: {media} vs {seen}");
                    let back = part.timeline_at(seen).unwrap();
                    assert!((t - back).abs() <= 10, "{what}: back at {back}");
                }
            }
            let points = SpeedCurve::points(&speed).unwrap();
            let a_second_from = |t: i64| {
                let at = |t| whole.media_time_at(t).unwrap();
                (at(t + SEC) - at(t)).abs()
            };
            for (from_us, point) in [
                (-2 * SEC, points[0]),
                (whole.duration_us + SEC, points[points.len() - 1]),
            ] {
                let expected_us = (point as f64 * SEC as f64).round() as i64;
                let off_us = a_second_from(from_us) - expected_us;
                assert!(off_us.abs() <= 1, "{speed:?} from {from_us}: {off_us} us");
            }
        }
    }
}

/// "a" playing all of a file of `file_us`, from 20 s on, alone on its layer.
fn whole_file(file_us: i64) -> Project {
    Project {
        media: vec![MediaAsset {
            duration_us: file_us,
            ..MediaAsset::new("v", "content://v", MediaKind::Video)
        }],
        layers: vec![Layer {
            clips: vec![Arc::new(video(
                "a",
                20 * SEC,
                MediaRef::new("v", 0, file_us),
            ))],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Trim")
    }
}

/// A clip that plays its whole file, trimmed and dragged back to where it was, gets all of it
/// again: a rounding past the file's ends is no reason to refuse that, 10 ms are (#291).
#[test]
fn a_clip_trimmed_back_gets_all_of_its_file() {
    let constants = [0.5, 1.5, 2.0, 4.0].map(rate);
    let files = (5_000_000..=5_000_007).chain([1_234_567, 9_876_543]);
    for file_us in files {
        for picked in constants.iter().cloned().chain(every_ramp()) {
            for reverse in [false, true] {
                let speed = Speed {
                    reverse,
                    ..picked.clone()
                };
                let sped = SetSpeed::new("a", speed.clone())
                    .apply(&whole_file(file_us))
                    .unwrap();
                let old = clip(&sped, "a");
                for (edge, old_us, inwards) in [
                    (Edge::Start, old.start_us, 1),
                    (Edge::End, old.end_us(), -1),
                ] {
                    for percent in [10, 30, 70] {
                        let what = format!("{speed:?}, {file_us} us, {edge:?} in by {percent} %");
                        let trim =
                            |from: &Project, to_us| TrimClip::new("a", edge, to_us).apply(from);
                        let cut_us = old_us + inwards * old.duration_us * percent / 100;
                        let trimmed = trim(&sped, cut_us).expect(&what);

                        let back = trim(&trimmed, old_us).expect(&what);
                        let a = clip(&back, "a");
                        assert_eq!(
                            (old.start_us, old.duration_us),
                            (a.start_us, a.duration_us),
                            "{what}"
                        );
                        let media = a.source.as_ref().unwrap();
                        assert!((0..=5).contains(&media.in_point_us), "{what}: {media:?}");
                        assert!(
                            (file_us - 5..=file_us).contains(&media.out_point_us),
                            "{what}: {media:?}"
                        );

                        let past = trim(&trimmed, old_us - inwards * 10_000).expect_err(&what);
                        assert_eq!(Reason::OutOfRange, past.reason, "{what}");
                    }
                }
            }
        }
    }
}

// Ported from mobile's `SpeedTest` (#148): `SetSpeed` retimes the clip's linked captions, and
// `CreateCaptions` sorts a reversed clip's words.

// L1: talk (10-20 s, media 0-10 s), then tram (20-22 s). L2: talk's Auto captions, one link
// group: c0 (10-11.5 s), c1 (11.5-13 s; "it" at 12.7 s, shown until 13 s), c2 (13-15 s).
// talk's transcript (#148) carries the same six words, in media time.
fn captioned() -> Project {
    Project {
        media: vec![
            MediaAsset {
                duration_us: 30 * SEC,
                has_audio: true,
                ..MediaAsset::new("talk", "content://4", MediaKind::Video)
            },
            MediaAsset {
                duration_us: 3 * SEC,
                ..MediaAsset::new("tram", "content://2", MediaKind::Video)
            },
        ],
        layers: vec![
            Layer {
                clips: vec![
                    Arc::new(video("talk", 10 * SEC, MediaRef::new("talk", 0, 10 * SEC))),
                    Arc::new(video("tram", 20 * SEC, MediaRef::new("tram", 0, 2 * SEC))),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(caption("c0", 10.0, 11.5, &[word("Hi", 0.0, 0.5)])),
                    Arc::new(caption(
                        "c1",
                        11.5,
                        13.0,
                        &[
                            word("We", 0.0, 0.4),
                            word("made", 0.4, 0.8),
                            word("it", 1.2, 1.4),
                        ],
                    )),
                    Arc::new(caption(
                        "c2",
                        13.0,
                        15.0,
                        &[word("Finally", 0.0, 0.9), word("here", 0.9, 1.6)],
                    )),
                ],
                ..Layer::new("L2")
            },
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["talk".into(), "c0".into(), "c1".into(), "c2".into()],
        })],
        transcripts: vec![Arc::new(Transcript::new(
            "talk",
            "en",
            vec![
                word("Hi", 0.0, 0.5),
                word("We", 1.5, 1.9),
                word("made", 1.9, 2.3),
                word("it", 2.7, 2.9),
                word("Finally", 3.0, 3.9),
                word("here", 3.9, 4.6),
            ],
        ))],
        ..Project::new("c", "Interview")
    }
}

/// `text` said from `from_s` to `to_s` seconds, after a caption's start or in media time.
fn word(text: &str, from_s: f64, to_s: f64) -> Word {
    Word::new(
        text,
        (from_s * SEC as f64).round() as i64,
        (to_s * SEC as f64).round() as i64,
    )
}

fn caption(id: &str, start_s: f64, end_s: f64, words: &[Word]) -> Clip {
    let start = (start_s * SEC as f64).round() as i64;
    let end = (end_s * SEC as f64).round() as i64;
    Clip {
        caption: Some(CaptionSpec::new(words.to_vec())),
        ..Clip::new(id, ClipType::Caption, start, (end - start).max(1))
    }
}

/// The clips of layer `layer_id`, so the tests can compare them without borrowing `project`.
fn layer_clips(project: &Project, layer_id: &str) -> Vec<Clip> {
    project
        .layer(layer_id)
        .unwrap()
        .clips
        .iter()
        .map(|c| Clip::clone(c))
        .collect()
}

/// Each caption word's text to its start and end on the timeline, in every layer.
fn shown_words(project: &Project) -> HashMap<String, (i64, i64)> {
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .flat_map(|clip| {
            clip.caption
                .iter()
                .flat_map(|c| c.words.iter())
                .map(move |w| {
                    (
                        w.text.clone(),
                        (clip.start_us + w.start_us, clip.start_us + w.end_us),
                    )
                })
        })
        .collect()
}

/// The same map, built from what `TextCuts::sources` says the transcripts are heard at.
fn heard_words(project: &Project) -> HashMap<String, (i64, i64)> {
    TextCuts::sources(project)
        .into_iter()
        .flat_map(|s| s.tokens)
        .filter(|t| t.kind != TokenKind::Pause)
        .map(|t| (t.text, (t.start_us, t.end_us)))
        .collect()
}

fn assert_shown_equals_heard(project: &Project) {
    assert_eq!(heard_words(project), shown_words(project));
}

/// Within a millisecond of each other (`assert_near`'s tolerance): a ramp's steps round.
fn assert_shown_near_heard(project: &Project) {
    let heard = heard_words(project);
    let shown = shown_words(project);
    let heard_keys: HashSet<&String> = heard.keys().collect();
    let shown_keys: HashSet<&String> = shown.keys().collect();
    assert_eq!(heard_keys, shown_keys);
    for (text, at_heard) in &heard {
        let at_shown = shown[text];
        assert_near(&format!("{text} start"), at_heard.0, at_shown.0);
        assert_near(&format!("{text} end"), at_heard.1, at_shown.1);
    }
}

/// talk's captions (hand-checked, not derived) after it plays at 2x; see the fixture above.
fn fast_captions() -> Vec<Clip> {
    vec![
        caption("c0", 10.0, 10.75, &[word("Hi", 0.0, 0.25)]),
        caption(
            "c1",
            10.75,
            11.5,
            &[
                word("We", 0.0, 0.2),
                word("made", 0.2, 0.4),
                word("it", 0.6, 0.7),
            ],
        ),
        caption(
            "c2",
            11.5,
            12.5,
            &[word("Finally", 0.0, 0.45), word("here", 0.45, 0.8)],
        ),
    ]
}

#[test]
fn constant_speeds_retime_captions_through_the_mapping() {
    let slow = apply_and_check_inverse(SetSpeed::new("talk", rate(0.5)), &captioned());
    assert_eq!(
        vec![
            caption("c0", 10.0, 13.0, &[word("Hi", 0.0, 1.0)]),
            caption(
                "c1",
                13.0,
                16.0,
                &[
                    word("We", 0.0, 0.8),
                    word("made", 0.8, 1.6),
                    word("it", 2.4, 2.8)
                ],
            ),
            caption(
                "c2",
                16.0,
                20.0,
                &[word("Finally", 0.0, 1.8), word("here", 1.8, 3.2)],
            ),
        ],
        layer_clips(&slow, "L2"),
    );
    assert_eq!(30 * SEC, clip(&slow, "tram").start_us);
    assert_shown_equals_heard(&slow);

    let fast = apply_and_check_inverse(SetSpeed::new("talk", rate(2.0)), &captioned());
    assert_eq!(fast_captions(), layer_clips(&fast, "L2"));
    assert_eq!(15 * SEC, clip(&fast, "tram").start_us);
    assert_eq!(captioned().links, fast.links);
    assert_shown_equals_heard(&fast);

    assert_eq!(
        layer_clips(&captioned(), "L2"),
        layer_clips(
            &SetSpeed::new("talk", Speed::default())
                .apply(&fast)
                .unwrap(),
            "L2",
        ),
    );
}

#[test]
fn a_ramp_moves_captions_within_a_rounding_tolerance() {
    let ramped = apply_and_check_inverse(SetSpeed::new("talk", ramp("hero")), &captioned());
    assert_shown_near_heard(&ramped);
}

#[test]
fn reverse_lists_caption_words_in_play_order() {
    let reversed_project = apply_and_check_inverse(SetSpeed::new("talk", reversed()), &captioned());
    assert_eq!(
        vec![
            caption(
                "c2",
                15.0,
                17.0,
                &[word("here", 0.4, 1.1), word("Finally", 1.1, 2.0)],
            ),
            caption(
                "c1",
                17.0,
                18.5,
                &[
                    word("it", 0.1, 0.3),
                    word("made", 0.7, 1.1),
                    word("We", 1.1, 1.5)
                ],
            ),
            caption("c0", 18.5, 20.0, &[word("Hi", 1.0, 1.5)]),
        ],
        layer_clips(&reversed_project, "L2"),
    );
    for caption_clip in layer_clips(&reversed_project, "L2") {
        let words = caption_clip.caption.unwrap().words;
        let mut sorted = words.clone();
        sorted.sort_by_key(|w| w.start_us);
        assert_eq!(sorted, words);
    }
    assert_shown_equals_heard(&reversed_project);

    let forward = SetSpeed::new("talk", Speed::default())
        .apply(&reversed_project)
        .unwrap();
    assert_eq!(layer_clips(&captioned(), "L2"), layer_clips(&forward, "L2"));
}

#[test]
fn a_detached_sound_of_the_same_media_keeps_captions_with_the_sound_after_a_j_or_l_cut() {
    let extracted = ExtractAudio::new("talk")
        .ids(ids(&["S", "L3", "gS"]))
        .apply(&captioned())
        .unwrap();
    assert_eq!(
        fast_captions(),
        layer_clips(
            &SetSpeed::new("S", rate(2.0)).apply(&extracted).unwrap(),
            "L2"
        ),
    );
    assert_eq!(
        fast_captions(),
        layer_clips(
            &SetSpeed::new("talk", rate(2.0)).apply(&extracted).unwrap(),
            "L2",
        ),
    );

    let trimmed = TrimClip::new("S", Edge::Start, 11 * SEC)
        .apply(&extracted)
        .unwrap();
    let before = layer_clips(&captioned(), "L2");
    assert_eq!(
        before,
        layer_clips(
            &SetSpeed::new("S", rate(2.0)).apply(&trimmed).unwrap(),
            "L2"
        ),
    );
    assert_eq!(
        before,
        layer_clips(
            &SetSpeed::new("talk", rate(2.0)).apply(&trimmed).unwrap(),
            "L2",
        ),
    );
}

#[test]
fn the_linked_tool_shifts_another_clips_captions_instead() {
    let d0 = caption("d0", 20.0, 21.5, &[word("Tram", 0.0, 0.5)]);
    let with_d0 = {
        let mut p = captioned()
            .try_update_layer("L2", |l| l.with_clip(d0.clone()))
            .unwrap();
        p.links.push(Arc::new(LinkGroup {
            id: "gd".into(),
            clip_ids: vec!["tram".into(), "d0".into()],
        }));
        p
    };
    let linked = LinkClips::new("talk", "tram").apply(&with_d0).unwrap();

    let fast = SetSpeed::new("talk", rate(2.0)).apply(&linked).unwrap();
    let without_d0: Vec<Clip> = layer_clips(&fast, "L2")
        .into_iter()
        .filter(|c| c.id != "d0")
        .collect();
    assert_eq!(fast_captions(), without_d0);
    assert_eq!(
        caption("d0", 15.0, 16.5, &[word("Tram", 0.0, 0.5)]),
        clip(&fast, "d0").clone(),
    );
    assert_eq!(15 * SEC, clip(&fast, "tram").start_us);

    let slow = SetSpeed::new("talk", rate(0.5)).apply(&linked).unwrap();
    assert_eq!(30 * SEC, clip(&slow, "d0").start_us);
}

#[test]
fn a_locked_captions_layer_refuses_the_speed_change() {
    let locked = captioned().update_layer("L2", |l| Layer { locked: true, ..l });
    let rejected = SetSpeed::new("talk", rate(2.0)).apply(&locked).unwrap_err();
    assert_eq!(Reason::LayerLocked, rejected.reason);
}

#[test]
fn a_clip_in_the_way_refuses_an_overlap_at_placement() {
    let x = caption("x", 15.0, 15.5, &[]);
    let with_x = captioned()
        .try_update_layer("L2", |l| l.with_clip(x.clone()))
        .unwrap();

    let rejected = SetSpeed::new("talk", rate(0.5)).apply(&with_x).unwrap_err();
    assert_eq!(Reason::Overlap, rejected.reason);

    let fast = SetSpeed::new("talk", rate(2.0)).apply(&with_x).unwrap();
    assert_eq!(x, *clip(&fast, "x"));
}

#[test]
fn auto_captions_on_a_reversed_clip_lists_words_in_play_order() {
    let reversed_project = SetSpeed::new("talk", reversed())
        .apply(&captioned())
        .unwrap();
    let recaptioned = CreateCaptions::new(["talk"])
        .apply(&reversed_project)
        .unwrap();

    let caption_clips: Vec<Clip> = recaptioned
        .layers
        .iter()
        .flat_map(|l| l.clips.iter())
        .filter(|c| c.r#type == ClipType::Caption)
        .map(|c| Clip::clone(c))
        .collect();
    assert!(!caption_clips.is_empty());
    for caption_clip in caption_clips {
        let duration = caption_clip.duration_us;
        let words = caption_clip.caption.unwrap().words;
        let mut sorted = words.clone();
        sorted.sort_by_key(|w| w.start_us);
        assert_eq!(sorted, words);
        for w in &words {
            assert!(w.start_us >= 0);
            assert!(w.end_us <= duration);
        }
    }
    assert_shown_equals_heard(&recaptioned);
}

#[test]
fn translated_captions_stay_in_step_with_the_captions_as_heard() {
    let mut texts = HashMap::new();
    texts.insert("c0".to_string(), "Hej".to_string());
    texts.insert("c1".to_string(), "Zrobiliśmy to".to_string());
    texts.insert("c2".to_string(), "Nareszcie tutaj".to_string());
    let translated = TranslateCaptions::new("pl", texts)
        .ids(ids(&["t0", "t1", "t2", "TL"]))
        .apply(&captioned())
        .unwrap();

    for speed in [rate(2.0), rate(0.5), ramp("hero"), reversed()] {
        let moved = SetSpeed::new("talk", speed).apply(&translated).unwrap();
        for (original_id, copy_id) in [("c0", "t0"), ("c1", "t1"), ("c2", "t2")] {
            let original = clip(&moved, original_id);
            let copy = clip(&moved, copy_id);
            assert_eq!(original.start_us, copy.start_us, "{copy_id}");
            assert_eq!(original.duration_us, copy.duration_us, "{copy_id}");
        }
    }
}

#[test]
fn a_slow_down_that_would_start_a_caption_before_zero_is_refused() {
    let project = Project {
        media: vec![MediaAsset {
            duration_us: 10 * SEC,
            ..MediaAsset::new("v", "content://v", MediaKind::Video)
        }],
        layers: vec![
            Layer {
                clips: vec![Arc::new(video("talk", 0, MediaRef::new("v", 0, 10 * SEC)))],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(caption("c0", 0.0, 1.5, &[]))],
                ..Layer::new("L2")
            },
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["talk".into(), "c0".into()],
        })],
        ..Project::new("p2", "Trim")
    };
    let trimmed = TrimClip::new("talk", Edge::Start, SEC)
        .apply(&project)
        .unwrap();

    let rejected = SetSpeed::new("talk", rate(0.5))
        .apply(&trimmed)
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, rejected.reason);

    let fast = SetSpeed::new("talk", rate(2.0)).apply(&trimmed).unwrap();
    assert_eq!(caption("c0", 0.5, 1.25, &[]), clip(&fast, "c0").clone());
}
