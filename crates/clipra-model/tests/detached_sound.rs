//! The mobile `DetachedSoundTest`: a video's sound detached onto its own clip (#41) stays in
//! sync through moves, splits, deletes, trims, speed changes and freeze frames.

use std::collections::VecDeque;
use std::sync::Mutex;

use clipra_model::*;

const SEC: i64 = 1_000_000;

fn ids(values: &[&str]) -> impl Fn() -> String + Send + Sync + 'static {
    let queue = Mutex::new(
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<VecDeque<_>>(),
    );
    move || queue.lock().unwrap().pop_front().expect("an id")
}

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

fn music(id: &str, start: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 0, SEC)),
        ..Clip::new(id, ClipType::Audio, start, SEC)
    }
}

fn asset(id: &str, kind: MediaKind, duration_us: i64, has_audio: bool) -> MediaAsset {
    MediaAsset {
        duration_us,
        has_audio,
        ..MediaAsset::new(id, format!("content://{id}"), kind)
    }
}

// L1: "intro" (0-2 s) then "street" (2-8 s, media 1-7 s). L2: music at 0-1 s and 9-10 s.
fn project() -> Project {
    Project {
        media: vec![
            asset("i", MediaKind::Video, 2 * SEC, true),
            asset("s", MediaKind::Video, 10 * SEC, true),
            asset("m", MediaKind::Audio, 10 * SEC, false),
        ],
        layers: vec![
            Layer {
                clips: vec![
                    video("intro", 0, MediaRef::new("i", 0, 2 * SEC)),
                    video("street", 2 * SEC, MediaRef::new("s", SEC, 7 * SEC)),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![music("song", 0), music("outro", 9 * SEC)],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "Detach")
    }
}

/// "street" with its sound detached onto L2 as "sound".
fn detached() -> Project {
    ExtractAudio::new("street")
        .ids(ids(&["sound", "g"]))
        .apply(&project())
        .unwrap()
}

fn clip<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn layer_of<'a>(project: &'a Project, id: &str) -> &'a str {
    &project.find_clip(id).unwrap().0.id
}

fn without(project: &Project, id: &str) -> Project {
    let mut edited = project.clone();
    for layer in &mut edited.layers {
        layer.clips.retain(|c| c.id != id);
    }
    edited
}

fn apply_and_check_inverse(command: impl EditCommand, from: &Project) -> Project {
    let mut history = EditHistory::new(from.clone());
    let edited = history.apply(command).unwrap();
    assert_eq!(*from, *history.undo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

/// At `at_us` on the timeline, the picture and the sound play the same moment of the media.
fn assert_in_sync(project: &Project, video_id: &str, sound_id: &str, at_us: i64) {
    let video = clip(project, video_id);
    let sound = clip(project, sound_id);
    assert!(video.contains(at_us), "{video_id} plays at {at_us}");
    assert!(sound.contains(at_us), "{sound_id} plays at {at_us}");
    assert_eq!(
        video.media_time_at(at_us - video.start_us),
        sound.media_time_at(at_us - sound.start_us)
    );
}

fn rate(rate: f64) -> Speed {
    Speed {
        rate,
        ..Speed::default()
    }
}

#[test]
fn the_sound_lands_on_a_free_layer_linked() {
    let detached = detached();
    assert_eq!("L2", layer_of(&detached, "sound"));
    assert_eq!(vec!["sound"], detached.linked_partners("street"));
    assert_eq!(0.0, clip(&detached, "street").audio.volume);
    for at in [2 * SEC, 5 * SEC, 8 * SEC - 1] {
        assert_in_sync(&detached, "street", "sound", at);
    }
}

#[test]
fn moves_splits_and_ripple_deletes_take_the_sound_along() {
    let detached = detached();
    let moved = apply_and_check_inverse(MoveClip::new("street", 2_500_000), &detached);
    assert_eq!(2_500_000, clip(&moved, "sound").start_us);
    assert_in_sync(&moved, "street", "sound", 4 * SEC);

    let split = apply_and_check_inverse(
        SplitClip::new("street", 5 * SEC).ids(ids(&["street-2", "sound-2", "g2"])),
        &detached,
    );
    assert_eq!(vec!["sound-2"], split.linked_partners("street-2"));
    assert_in_sync(&split, "street", "sound", 4 * SEC);
    assert_in_sync(&split, "street-2", "sound-2", 6 * SEC);

    // With the music at 0-1 s out of the way, as the sound moves there.
    assert!(DeleteClip::new("intro").apply(&split).is_err());
    let closed = apply_and_check_inverse(DeleteClip::new("intro"), &without(&split, "song"));
    assert_eq!(0, clip(&closed, "street").start_us);
    assert_eq!(0, clip(&closed, "sound").start_us);
    assert_in_sync(&closed, "street-2", "sound-2", 4 * SEC);
}

#[test]
fn trims_keep_the_sound_in_sync() {
    let detached = detached();
    let trimmed = apply_and_check_inverse(TrimClip::new("street", Edge::Start, 3 * SEC), &detached);
    // The sound keeps playing from 2 s: an L cut, still in sync where both play.
    assert_eq!(2 * SEC, clip(&trimmed, "sound").start_us);
    assert_in_sync(&trimmed, "street", "sound", 4 * SEC);

    let longer = apply_and_check_inverse(TrimClip::new("sound", Edge::Start, 1_500_000), &detached);
    assert_eq!(2 * SEC, clip(&longer, "street").start_us);
    assert_in_sync(&longer, "street", "sound", 3 * SEC);
}

#[test]
fn a_speed_change_keeps_the_sound_in_step() {
    let detached = detached();
    let fast = apply_and_check_inverse(SetSpeed::new("street", rate(2.0)), &detached);
    assert_eq!(rate(2.0), clip(&fast, "sound").speed);
    assert_eq!(3 * SEC, clip(&fast, "sound").duration_us);
    for at in [2 * SEC, 3 * SEC, 5 * SEC - 1] {
        assert_in_sync(&fast, "street", "sound", at);
    }
    // The music after the sound closes up with it.
    assert_eq!(6 * SEC, clip(&fast, "outro").start_us);

    // Slower from the sound's side: the picture follows, and the music makes room.
    let slow = apply_and_check_inverse(SetSpeed::new("sound", rate(0.5)), &detached);
    assert_eq!(12 * SEC, clip(&slow, "street").duration_us);
    assert_eq!(15 * SEC, clip(&slow, "outro").start_us);
    for at in [3 * SEC, 9 * SEC, 13 * SEC] {
        assert_in_sync(&slow, "street", "sound", at);
    }

    let ramp = apply_and_check_inverse(
        SetSpeed::new(
            "street",
            Speed {
                ramp: Some("hero".into()),
                ..Speed::default()
            },
        ),
        &detached,
    );
    assert_eq!(
        clip(&ramp, "street").duration_us,
        clip(&ramp, "sound").duration_us
    );
    for at in [3 * SEC, 4 * SEC, 6 * SEC] {
        assert_in_sync(&ramp, "street", "sound", at);
    }
}

#[test]
fn a_sound_trimmed_apart_keeps_its_own_speed() {
    let l_cut = TrimClip::new("sound", Edge::End, 9 * SEC)
        .apply(&without(&detached(), "outro"))
        .unwrap();
    let fast = SetSpeed::new("street", rate(2.0)).apply(&l_cut).unwrap();
    assert_eq!(Speed::default(), clip(&fast, "sound").speed);
    assert_eq!(7 * SEC, clip(&fast, "sound").duration_us);
}

#[test]
fn a_freeze_frame_holds_the_sound_too() {
    let frozen = apply_and_check_inverse(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("street", 4 * SEC)
        }
        .ids(ids(&["street-2", "sound-2", "g2", "still"])),
        &detached(),
    );
    // Silent while the frame holds, then the rest of the sound with the rest of the picture.
    assert_eq!(2 * SEC, clip(&frozen, "sound").duration_us);
    assert_eq!(5 * SEC, clip(&frozen, "sound-2").start_us);
    assert_eq!(vec!["sound-2"], frozen.linked_partners("street-2"));
    assert_in_sync(&frozen, "street", "sound", 3 * SEC);
    assert_in_sync(&frozen, "street-2", "sound-2", 7 * SEC);
    assert_eq!(10 * SEC, clip(&frozen, "outro").start_us);
}

#[test]
fn a_sound_takes_the_first_free_layer_at_its_time() {
    let voice = Clip {
        duration_us: 2 * SEC,
        ..music("voice", 500_000)
    };
    // L2 has music at 0-1 s, so the voiceover goes on a new layer on top.
    let added = apply_and_check_inverse(AddSound::new(voice.clone()).ids(ids(&["L3"])), &project());
    assert_eq!("L3", layer_of(&added, "voice"));

    // At 1-3 s, L2 is free.
    let later = AddSound::new(Clip {
        id: "later".into(),
        start_us: SEC,
        ..voice.clone()
    })
    .ids(ids(&["L4"]))
    .apply(&added)
    .unwrap();
    assert_eq!("L2", layer_of(&later, "later"));

    // A locked layer is passed over.
    let locked = SetLayerLocked::new("L2", true).apply(&added).unwrap();
    let skipped = AddSound::new(Clip {
        id: "later".into(),
        start_us: 9 * SEC,
        ..voice
    })
    .ids(ids(&["L4"]))
    .apply(&locked)
    .unwrap();
    assert_eq!("L3", layer_of(&skipped, "later"));
}

/// #87: Ctrl+A then Delete on the repo's own detached-sound project takes every clip as one
/// undo step, ripple on or off. Ripple on refuses under the naive "order given" rule (deleting
/// "intro" first ripples "street" and its sound onto the music), which is why `DeleteClips`
/// takes the latest start first instead.
#[test]
fn ctrl_a_then_delete_takes_every_clip_ripple_on_or_off() {
    for ripple in [true, false] {
        let deleted = apply_and_check_inverse(
            DeleteClips {
                clip_ids: ["intro", "street", "song", "sound", "outro"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                ripple,
            },
            &detached(),
        );
        assert!(deleted.layers.iter().all(|l| l.clips.is_empty()));
        assert!(deleted.links.is_empty());
    }
}

/// Clips that start together keep the order given: whichever one is processed first gives up
/// its own layer's ripple (`DeleteClip` only ripples the layer of the id it was given).
#[test]
fn tied_starts_keep_the_order_given() {
    let detached = detached();

    let sound_first = apply_and_check_inverse(
        DeleteClips {
            clip_ids: vec!["sound".into(), "street".into()],
            ripple: true,
        },
        &detached,
    );
    assert_eq!(
        DeleteClip::new("sound").apply(&detached).unwrap(),
        sound_first
    );
    assert_eq!(3 * SEC, clip(&sound_first, "outro").start_us);

    let street_first = apply_and_check_inverse(
        DeleteClips {
            clip_ids: vec!["street".into(), "sound".into()],
            ripple: true,
        },
        &detached,
    );
    assert_eq!(
        DeleteClip::new("street").apply(&detached).unwrap(),
        street_first
    );
    assert_eq!(9 * SEC, clip(&street_first, "outro").start_us);

    // Ripple off: neither order moves anything.
    for order in [["sound", "street"], ["street", "sound"]] {
        let deleted = apply_and_check_inverse(
            DeleteClips {
                clip_ids: order.into_iter().map(String::from).collect(),
                ripple: false,
            },
            &detached,
        );
        assert_eq!(9 * SEC, clip(&deleted, "outro").start_us);
    }
}

#[test]
fn an_id_the_project_does_not_hold_refuses_the_whole_delete() {
    let detached = detached();
    let refused = DeleteClips {
        clip_ids: vec!["street".into(), "sound".into(), "nope".into()],
        ripple: true,
    }
    .apply(&detached)
    .unwrap_err();
    assert_eq!(Reason::ClipNotFound, refused.reason);
    // Nothing was deleted: the check runs before any clip is removed.
    assert!(detached.find_clip("street").is_some());
    assert!(detached.find_clip("sound").is_some());
}
