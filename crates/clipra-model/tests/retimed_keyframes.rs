//! The mobile `RetimedKeyframesTest` (#312, the phone's #514): a new speed or Reverse keeps every
//! keyframe on the picture it was set for. The last test is not in the mobile ones.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use clipra_model::*;

const SEC: i64 = 1_000_000;
const IN_POINT: i64 = SEC;
const SPAN: i64 = 10 * SEC;
// Not at 0, so a time on the timeline can't pass for a time in the clip.
const START: i64 = 3 * SEC;

fn constant(rate: f64, reverse: bool) -> Speed {
    Speed {
        rate,
        reverse,
        ..Speed::default()
    }
}

fn ramp(name: &str, reverse: bool) -> Speed {
    Speed {
        ramp: Some(name.to_string()),
        reverse,
        ..Speed::default()
    }
}

fn speeds() -> Vec<Speed> {
    vec![
        constant(2.0, false),
        constant(0.5, false),
        constant(1.0, true),
        constant(4.0, true),
        ramp("hero", false),
        ramp("flash_out", true),
    ]
}

/// A video clip playing `duration_us` of the media from `in_point_us`.
fn video(id: &str, start_us: i64, duration_us: i64, in_point_us: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("v", in_point_us, in_point_us + duration_us)),
        ..Clip::new(id, ClipType::Video, start_us, duration_us)
    }
}

fn project_with(clips: Vec<Clip>) -> Project {
    Project {
        media: vec![MediaAsset {
            duration_us: 20 * SEC,
            ..MediaAsset::new("v", "content://v", MediaKind::Video)
        }],
        layers: vec![Layer {
            clips: clips.into_iter().map(Arc::new).collect(),
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Retimed")
    }
}

fn project_of(media_span: i64) -> Project {
    project_with(vec![video("c", START, media_span, IN_POINT)])
}

fn project() -> Project {
    project_of(SPAN)
}

fn clip<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn at_speed(project: &Project, id: &str, speed: Speed) -> Project {
    SetSpeed::new(id, speed).apply(project).unwrap()
}

/// Where the middle of the face is, across the picture, at `media_us` of the media.
fn face_at(media_us: i64) -> f32 {
    0.1 + 0.8 * (media_us - IN_POINT) as f32 / SPAN as f32
}

/// The clip `id` following a face that walks across the picture, as Follow face does it.
fn follow(project: &Project, id: &str) -> Project {
    let clip = clip(project, id);
    let in_point_us = clip.source.as_ref().unwrap().in_point_us;
    let path = (0..=clip.duration_us)
        .step_by(200_000)
        .map(|time| {
            let face = FaceBox {
                x: face_at(in_point_us + time),
                y: 0.5,
                width: 0.2,
                height: 0.2,
            };
            (time, face)
        })
        .collect();
    FollowFace::new(id, Some(path), clip.start_us)
        .adding("mosaic")
        .apply(project)
        .unwrap()
}

fn followed() -> Project {
    follow(&project(), "c")
}

fn assert_mask_on_face(message: &str, clip: &Clip) {
    for frame in 0..clip.duration_us * 30 / SEC {
        let time = frame * SEC / 30;
        let face = face_at(clip.media_time_at(time).unwrap());
        let mask = clip.mask_at(time).unwrap().x;
        assert!(
            (face - mask).abs() <= 0.002,
            "{message} at {time}: the face is at {face}, the mask at {mask}"
        );
    }
}

fn oval() -> Mask {
    Mask {
        shape: MaskShape::Oval,
        ..Mask::default()
    }
}

fn four_keyframes<T>(value: impl Fn(f32) -> T) -> Vec<Keyframe<T>> {
    [
        (0, Easing::EaseInOut, 0.1),
        (SEC, Easing::EaseInOut, 0.3),
        (4 * SEC, Easing::Linear, 0.9),
        (10 * SEC, Easing::Linear, 0.5),
    ]
    .into_iter()
    .map(|(time, easing, v)| Keyframe::with_easing(time, value(v), easing))
    .collect()
}

/// Four keyframes on all three properties, their easings not the same read backwards.
fn animated() -> Project {
    let animated = Clip {
        transform: Keyframed::with_keyframes(
            Transform::default(),
            four_keyframes(|x| Transform {
                x,
                ..Transform::default()
            }),
        ),
        opacity: Keyframed::with_keyframes(1.0, four_keyframes(|x| x)),
        mask: Some(oval()),
        mask_keyframes: four_keyframes(|x| Mask { x, ..oval() }),
        ..clip(&project(), "c").clone()
    };
    project().replace_clip(&animated)
}

/// `project` with keyframes of all three properties on its clip at `times`.
fn keyed_at(project: &Project, times: &[i64]) -> Project {
    let keyed = Clip {
        transform: Keyframed::with_keyframes(
            Transform::default(),
            times
                .iter()
                .map(|&t| Keyframe::new(t, Transform::default()))
                .collect(),
        ),
        opacity: Keyframed::with_keyframes(
            1.0,
            times.iter().map(|&t| Keyframe::new(t, 1.0)).collect(),
        ),
        mask: Some(oval()),
        mask_keyframes: times.iter().map(|&t| Keyframe::new(t, oval())).collect(),
        ..clip(project, "c").clone()
    };
    project.clone().replace_clip(&keyed)
}

#[test]
fn a_followed_mask_stays_on_the_face() {
    let followed = followed();
    for speed in speeds() {
        let mut history = EditHistory::new(followed.clone());
        let edited = history.apply(SetSpeed::new("c", speed.clone())).unwrap();
        assert_mask_on_face(&format!("{speed:?}"), clip(&edited, "c"));
        assert_eq!(followed, *history.undo());
    }
}

#[test]
fn a_followed_mask_stays_on_the_face_in_both_parts_of_a_split() {
    let split = SplitClip::new("c", START + 4 * SEC)
        .ids(|| "r".to_string())
        .apply(&followed())
        .unwrap();
    let before = &clip(&split, "r").mask_keyframes;
    assert!(before[0].time_us < 0);
    for speed in speeds() {
        for part in ["c", "r"] {
            let changed = at_speed(&split, part, speed.clone());
            assert_mask_on_face(&format!("{speed:?} {part}"), clip(&changed, part));
        }
        // Back at 1x the right part has all its keyframes, those before its start too.
        let changed = at_speed(&split, "r", speed.clone());
        let back = at_speed(&changed, "r", Speed::default());
        let after = &clip(&back, "r").mask_keyframes;
        assert_eq!(
            before.iter().map(|k| &k.value).collect::<Vec<_>>(),
            after.iter().map(|k| &k.value).collect::<Vec<_>>(),
            "{speed:?}"
        );
        for (old, new) in before.iter().zip(after) {
            assert!(
                (old.time_us - new.time_us).abs() <= 5,
                "{speed:?}: {old:?} vs {new:?}"
            );
        }
    }
}

#[test]
fn reversed_the_animation_runs_backwards_and_reversed_again_it_is_as_it_was() {
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-5;
    let project = animated();
    let old = clip(&project, "c");
    let reversed = at_speed(&project, "c", constant(1.0, true));
    let new = clip(&reversed, "c");
    for time in (0..=SPAN).step_by(50_000) {
        let mirrored = SPAN - time;
        assert!(
            near(old.transform_at(mirrored).x, new.transform_at(time).x),
            "transform at {time}"
        );
        assert!(
            near(old.opacity_at(mirrored), new.opacity_at(time)),
            "opacity at {time}"
        );
        assert!(
            near(
                old.mask_at(mirrored).unwrap().x,
                new.mask_at(time).unwrap().x
            ),
            "mask at {time}"
        );
    }
    assert_eq!(project, at_speed(&reversed, "c", Speed::default()));
}

#[test]
fn from_one_reversed_speed_to_another_the_keyframes_are_not_turned_again() {
    fn halved<T: Clone>(keyframes: &[Keyframe<T>]) -> Vec<Keyframe<T>> {
        keyframes
            .iter()
            .map(|k| Keyframe {
                time_us: k.time_us / 2,
                ..k.clone()
            })
            .collect()
    }

    let reversed = at_speed(&animated(), "c", constant(1.0, true));
    let old = clip(&reversed, "c");
    let faster = at_speed(&reversed, "c", constant(2.0, true));
    let fast = clip(&faster, "c");
    assert_eq!(halved(&old.transform.keyframes), fast.transform.keyframes);
    assert_eq!(halved(&old.opacity.keyframes), fast.opacity.keyframes);
    assert_eq!(halved(&old.mask_keyframes), fast.mask_keyframes);
}

#[test]
fn keyframes_stay_on_their_pictures_at_a_new_speed() {
    let project = animated();
    let fast = at_speed(&project, "c", constant(2.0, false));
    assert_eq!(
        vec![0, SEC / 2, 2 * SEC, 5 * SEC],
        clip(&fast, "c").keyframe_times()
    );
    assert_eq!(project, at_speed(&fast, "c", Speed::default()));
    for speed in speeds() {
        let times = clip(&at_speed(&project, "c", speed.clone()), "c").keyframe_times();
        assert_eq!(4, times.len(), "{speed:?}: {times:?}");
    }
}

#[test]
fn a_detached_sounds_speed_moves_the_videos_keyframes_too() {
    let ids = Mutex::new(VecDeque::from(["s", "L2", "g"]));
    let extracted = ExtractAudio::new("c")
        .ids(move || ids.lock().unwrap().pop_front().unwrap().to_string())
        .apply(&followed())
        .unwrap();
    for speed in speeds() {
        for picked in ["s", "c"] {
            let edited = at_speed(&extracted, picked, speed.clone());
            assert_mask_on_face(&format!("{speed:?} on {picked}"), clip(&edited, "c"));
        }
    }
}

#[test]
fn the_speed_the_clip_has_already_changes_nothing() {
    let mut all = speeds();
    all.extend([constant(0.25, false), ramp("bullet", false)]);
    for speed in all {
        let at = at_speed(&project(), "c", speed.clone());
        // Put in after the speed, so they are not rounded to it already.
        let mut history = EditHistory::new(keyed_at(&at, &[1_234_567, 2_333_335]));
        history.apply(SetSpeed::new("c", speed.clone())).unwrap();
        assert!(!history.can_undo(), "{speed:?}");
    }
}

#[test]
fn a_keyframe_at_the_clips_end_stays_in_the_clip() {
    let mut all = speeds();
    all.extend([
        Speed::default(),
        constant(4.0, false),
        constant(0.25, false),
        ramp("flash_out", false),
        ramp("bullet", false),
    ]);
    for media_span in 5 * SEC - 5..=5 * SEC + 5 {
        for from in &all {
            let at = at_speed(&project_of(media_span), "c", from.clone());
            let keyed = keyed_at(&at, &[0, clip(&at, "c").duration_us]);
            for to in &all {
                let edited = at_speed(&keyed, "c", to.clone());
                let clip = clip(&edited, "c");
                let times = clip.keyframe_times();
                assert!(
                    times.len() == 2 && times.iter().all(|t| (0..=clip.duration_us).contains(t)),
                    "{media_span} us, {from:?} to {to:?}: {times:?} in {}",
                    clip.duration_us
                );
            }
        }
    }
}

// Not in the mobile tests: two followed clips that touch, so the second one moves.
#[test]
fn followed_masks_stay_on_their_faces_when_clips_change_speed_together() {
    let two = project_with(vec![
        video("c", START, 4 * SEC, IN_POINT),
        video("d", START + 4 * SEC, 6 * SEC, IN_POINT + 4 * SEC),
    ]);
    let followed = follow(&follow(&two, "c"), "d");
    for first in speeds() {
        for second in speeds() {
            let edited = SetSpeeds::new(vec![
                ("c".to_string(), first.clone()),
                ("d".to_string(), second.clone()),
            ])
            .apply(&followed)
            .unwrap();
            let message = format!("{first:?} for c, {second:?} for d");
            assert_eq!(clip(&edited, "c").end_us(), clip(&edited, "d").start_us);
            assert_mask_on_face(&format!("{message}, c"), clip(&edited, "c"));
            assert_mask_on_face(&format!("{message}, d"), clip(&edited, "d"));
        }
    }
}
