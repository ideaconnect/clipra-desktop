//! The mobile `RetimedKeyframesTest` (#312, the phone's #514): a new speed or Reverse keeps every
//! keyframe on the picture it was set for. The tests from two followed clips that touch to the end
//! are not in the mobile ones: the last ones are for a linked caption's own keyframes (#338).

use std::collections::{HashMap, VecDeque};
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
            has_audio: true,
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

/// Asserts that the animation of `new` is that of `old` run backwards.
fn assert_runs_backwards(old: &Clip, new: &Clip) {
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-5;
    for time in (0..=old.duration_us).step_by(50_000) {
        let mirrored = old.duration_us - time;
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
}

#[test]
fn reversed_the_animation_runs_backwards_and_reversed_again_it_is_as_it_was() {
    let project = animated();
    let reversed = at_speed(&project, "c", constant(1.0, true));
    assert_runs_backwards(clip(&project, "c"), clip(&reversed, "c"));
    assert_eq!(project, at_speed(&reversed, "c", Speed::default()));
}

/// `keyframes` at half their times.
fn halved<T: Clone>(keyframes: &[Keyframe<T>]) -> Vec<Keyframe<T>> {
    keyframes
        .iter()
        .map(|k| Keyframe {
            time_us: k.time_us / 2,
            ..k.clone()
        })
        .collect()
}

#[test]
fn from_one_reversed_speed_to_another_the_keyframes_are_not_turned_again() {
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

// Not in the mobile tests: the keyframes of a linked caption (#338). The phone's gap is
// ideaconnect/clipra#520.

// Into the video, so that the caption's start moves by another amount than the video's.
const CAPTION_START: i64 = START + 2 * SEC;
const CAPTION_US: i64 = 4 * SEC;
// Around the second word, which starts at 1 s, and none on it.
const CAPTION_KEYS: [i64; 4] = [0, SEC / 2, 5 * SEC / 2, CAPTION_US];

/// [`four_keyframes`] at `times`.
fn keyframes_at<T>(times: [i64; 4], value: impl Fn(f32) -> T) -> Vec<Keyframe<T>> {
    four_keyframes(value)
        .into_iter()
        .zip(times)
        .map(|(k, time_us)| Keyframe { time_us, ..k })
        .collect()
}

/// `project` with a caption "t" of four words, linked to its clip `video_id`, with keyframes of
/// all three properties at `times`.
fn captioned(
    project: &Project,
    video_id: &str,
    start_us: i64,
    duration_us: i64,
    times: [i64; 4],
) -> Project {
    let words = (0..4)
        .map(|i| {
            let at = i * duration_us / 4;
            Word::new(format!("w{i}"), at, at + duration_us / 5)
        })
        .collect();
    let caption = Clip {
        caption: Some(CaptionSpec::new(words)),
        transform: Keyframed::with_keyframes(
            Transform::default(),
            keyframes_at(times, |x| Transform {
                x,
                ..Transform::default()
            }),
        ),
        opacity: Keyframed::with_keyframes(1.0, keyframes_at(times, |x| x)),
        mask: Some(oval()),
        mask_keyframes: keyframes_at(times, |x| Mask { x, ..oval() }),
        ..Clip::new("t", ClipType::Caption, start_us, duration_us)
    };
    let mut captioned = project.clone();
    captioned.layers.push(Layer {
        clips: vec![Arc::new(caption)],
        ..Layer::new("captions")
    });
    captioned.links.push(Arc::new(LinkGroup {
        id: "captioned".into(),
        clip_ids: vec![video_id.into(), "t".into()],
    }));
    captioned
}

fn captioned_video() -> Project {
    captioned(&project(), "c", CAPTION_START, CAPTION_US, CAPTION_KEYS)
}

/// The keyframes of the clip `id`, per property: each one's value, which tells it apart, and its
/// time on the timeline.
fn moments(project: &Project, id: &str) -> [Vec<(f32, i64)>; 3] {
    let clip = clip(project, id);
    let at = |time_us: i64| clip.start_us + time_us;
    [
        (clip.transform.keyframes.iter())
            .map(|k| (k.value.x, at(k.time_us)))
            .collect(),
        (clip.opacity.keyframes.iter())
            .map(|k| (k.value, at(k.time_us)))
            .collect(),
        (clip.mask_keyframes.iter())
            .map(|k| (k.value.x, at(k.time_us)))
            .collect(),
    ]
}

/// Asserts that every keyframe of the caption `caption_id` is, in `after`, on the moment of the
/// clip `video_id` it was on in `before`, to 5 us.
fn assert_on_their_moments(
    message: &str,
    before: &Project,
    after: &Project,
    video_id: &str,
    caption_id: &str,
) {
    let (old, new) = (clip(before, video_id), clip(after, video_id));
    let pairs = moments(before, caption_id)
        .into_iter()
        .zip(moments(after, caption_id));
    for (were, are) in pairs {
        assert_eq!(were.len(), are.len(), "{message}");
        assert!(
            are.is_sorted_by_key(|&(_, at_us)| at_us),
            "{message}: {are:?}"
        );
        for (value, at_us) in were {
            let media_us = old.media_time_at(at_us - old.start_us).unwrap();
            let moment = new.timeline_at(media_us).unwrap();
            let &(_, found) = are.iter().find(|(v, _)| *v == value).unwrap();
            assert!(
                (found - moment).abs() <= 5,
                "{message}: {value} is at {found}, its moment at {moment}"
            );
        }
    }
}

#[test]
fn a_captions_keyframes_stay_on_their_moments() {
    let project = captioned_video();
    for speed in speeds() {
        let mut history = EditHistory::new(project.clone());
        let edited = history.apply(SetSpeed::new("c", speed.clone())).unwrap();
        assert_on_their_moments(&format!("{speed:?}"), &project, &edited, "c", "t");
        let caption = clip(&edited, "t");
        let times = caption.keyframe_times();
        assert!(
            times.iter().all(|t| (0..=caption.duration_us).contains(t)),
            "{speed:?}: {times:?} in {}",
            caption.duration_us
        );
        assert_eq!(project, *history.undo(), "{speed:?}");
    }
}

#[test]
fn at_twice_the_speed_a_captions_keyframes_come_twice_as_soon() {
    let project = captioned_video();
    let fast = at_speed(&project, "c", constant(2.0, false));
    let (old, new) = (clip(&project, "t"), clip(&fast, "t"));
    assert_eq!(halved(&old.transform.keyframes), new.transform.keyframes);
    assert_eq!(halved(&old.opacity.keyframes), new.opacity.keyframes);
    assert_eq!(halved(&old.mask_keyframes), new.mask_keyframes);
    assert_eq!(project, at_speed(&fast, "c", Speed::default()));
}

#[test]
fn reversed_a_captions_animation_runs_backwards_and_reversed_again_it_is_as_it_was() {
    let project = captioned_video();
    let reversed = at_speed(&project, "c", constant(1.0, true));
    assert_runs_backwards(clip(&project, "t"), clip(&reversed, "t"));
    assert_eq!(project, at_speed(&reversed, "c", Speed::default()));
}

#[test]
fn from_one_reversed_speed_to_another_a_captions_animation_is_not_turned_again() {
    let reversed = at_speed(&captioned_video(), "c", constant(1.0, true));
    let faster = at_speed(&reversed, "c", constant(2.0, true));
    let (old, new) = (clip(&reversed, "t"), clip(&faster, "t"));
    assert_eq!(halved(&old.transform.keyframes), new.transform.keyframes);
    assert_eq!(halved(&old.opacity.keyframes), new.opacity.keyframes);
    assert_eq!(halved(&old.mask_keyframes), new.mask_keyframes);
}

#[test]
fn the_right_part_of_a_split_caption_keeps_the_keyframes_outside_it() {
    // The Split tool cuts the caption at its second word, and the video with it.
    let ids = Mutex::new(VecDeque::from(["right-t", "right-c", "right"]));
    let split = SplitClip::new("t", CAPTION_START + SEC)
        .ids(move || ids.lock().unwrap().pop_front().unwrap().to_string())
        .apply(&captioned_video())
        .unwrap();
    assert!(clip(&split, "right-t").transform.keyframes[1].time_us < 0);
    for speed in speeds() {
        let changed = at_speed(&split, "right-c", speed.clone());
        let message = format!("{speed:?}");
        assert_on_their_moments(&message, &split, &changed, "right-c", "right-t");
        let back = at_speed(&changed, "right-c", Speed::default());
        let message = format!("back from {speed:?}");
        assert_on_their_moments(&message, &split, &back, "right-c", "right-t");
    }
}

#[test]
fn the_speed_the_clip_has_already_leaves_its_caption_alone() {
    // Odd times, and put in after the speed, so they are not rounded to it already.
    let odd = |project: &Project| {
        captioned(
            project,
            "c",
            START + 123_457,
            1_999_999,
            [1, 333_333, 1_234_567, 1_999_997],
        )
    };
    let mut all = speeds();
    all.extend([constant(0.25, false), ramp("bullet", false)]);
    for speed in all {
        let alone = odd(&at_speed(&project(), "c", speed.clone()));
        let mut history = EditHistory::new(alone);
        history.apply(SetSpeed::new("c", speed.clone())).unwrap();
        assert!(!history.can_undo(), "{speed:?}");

        // A detached sound cut shorter than its picture: after a ramp it has a part of it.
        let ids = Mutex::new(VecDeque::from(["s", "sounds", "detached"]));
        let extracted = ExtractAudio::new("c")
            .ids(move || ids.lock().unwrap().pop_front().unwrap().to_string())
            .apply(&project())
            .unwrap();
        let fast = at_speed(&extracted, "c", speed.clone());
        let end_us = clip(&fast, "s").end_us();
        let cut = TrimClip::new("s", Edge::End, end_us - 345_679)
            .apply(&fast)
            .unwrap();
        let mut history = EditHistory::new(odd(&cut));
        history
            .apply(SetSpeeds::new(vec![
                ("c".to_string(), speed.clone()),
                ("s".to_string(), speed.clone()),
            ]))
            .unwrap();
        assert!(!history.can_undo(), "{speed:?} with a sound");
    }
}

#[test]
fn a_caption_that_moves_at_the_same_speed_keeps_its_animation() {
    let two = project_with(vec![
        video("c", START, 4 * SEC, IN_POINT),
        video("d", START + 4 * SEC, 6 * SEC, IN_POINT + 4 * SEC),
    ]);
    let project = captioned(&two, "d", START + 5 * SEC, CAPTION_US, CAPTION_KEYS);
    let edited = SetSpeeds::new(vec![
        ("c".to_string(), constant(2.0, false)),
        ("d".to_string(), Speed::default()),
    ])
    .apply(&project)
    .unwrap();
    let old = clip(&project, "t");
    let moved = Clip {
        start_us: old.start_us - 2 * SEC,
        ..old.clone()
    };
    assert_eq!(&moved, clip(&edited, "t"));
}

#[test]
fn a_translations_keyframes_move_as_the_originals_do() {
    let ids = Mutex::new(VecDeque::from(["t-pl", "polish"]));
    let texts = HashMap::from([("t".to_string(), "raz dwa trzy cztery".to_string())]);
    let translated = TranslateCaptions::new("pl", texts)
        .ids(move || ids.lock().unwrap().pop_front().unwrap().to_string())
        .apply(&captioned_video())
        .unwrap();
    for speed in speeds() {
        let edited = at_speed(&translated, "c", speed.clone());
        assert_on_their_moments(&format!("{speed:?}"), &translated, &edited, "c", "t-pl");
        let (original, copy) = (clip(&edited, "t"), clip(&edited, "t-pl"));
        assert_eq!(original.transform, copy.transform, "{speed:?}");
        assert_eq!(original.opacity, copy.opacity, "{speed:?}");
        assert_eq!(original.mask_keyframes, copy.mask_keyframes, "{speed:?}");
    }
}
