//! The mobile `DetachedSoundTest`: a video's sound detached onto its own clip (#41) stays in
//! sync through moves, splits, deletes, trims, speed changes and freeze frames.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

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
                    Arc::new(video("intro", 0, MediaRef::new("i", 0, 2 * SEC))),
                    Arc::new(video("street", 2 * SEC, MediaRef::new("s", SEC, 7 * SEC))),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(music("song", 0)),
                    Arc::new(music("outro", 9 * SEC)),
                ],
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

fn caption_clip(id: &str, start: i64, end: i64) -> Clip {
    Clip {
        caption: Some(CaptionSpec::new(vec![
            Word::new("x", 0, (end - start) / 2),
            Word::new("y", (end - start) / 2, end - start),
        ])),
        ..Clip::new(id, ClipType::Caption, start, end - start)
    }
}

/// `project` with a caption layer for `source_id`'s captions, linked to it as `CreateCaptions`
/// links them (one group, the source first): `captions` as `(id, start_us, end_us)`.
fn with_captions(
    mut project: Project,
    source_id: &str,
    layer_id: &str,
    group_id: &str,
    captions: &[(&str, i64, i64)],
) -> Project {
    let clips: Vec<Clip> = captions
        .iter()
        .map(|(id, start, end)| caption_clip(id, *start, *end))
        .collect();
    let mut clip_ids = vec![source_id.to_string()];
    clip_ids.extend(clips.iter().map(|c| c.id.clone()));
    project.layers.push(Layer {
        clips: shared(clips),
        ..Layer::new(layer_id)
    });
    project.links.push(Arc::new(LinkGroup {
        id: group_id.to_string(),
        clip_ids,
    }));
    project
}

/// A caption from `start` to `end` saying `first` in its first half and `second` in its second.
fn worded_caption(id: &str, start: i64, end: i64, first: &str, second: &str) -> Clip {
    let half = (end - start) / 2;
    Clip {
        caption: Some(CaptionSpec::new(vec![
            Word::new(first, 0, half),
            Word::new(second, half, end - start),
        ])),
        ..Clip::new(id, ClipType::Caption, start, end - start)
    }
}

/// L3 with cap1 (2-4 s, "a" and "b"), cap2 (4-6 s, "c" and "d") and cap3 (6-8 s, "e" and "f").
fn caption_layer() -> Layer {
    Layer {
        clips: vec![
            Arc::new(worded_caption("cap1", 2 * SEC, 4 * SEC, "a", "b")),
            Arc::new(worded_caption("cap2", 4 * SEC, 6 * SEC, "c", "d")),
            Arc::new(worded_caption("cap3", 6 * SEC, 8 * SEC, "e", "f")),
        ],
        ..Layer::new("L3")
    }
}

fn captions_group(source_id: &str) -> LinkGroup {
    LinkGroup {
        id: "gc".into(),
        clip_ids: [source_id, "cap1", "cap2", "cap3"]
            .into_iter()
            .map(String::from)
            .collect(),
    }
}

/// The mobile `withCaptions`: Auto captions from "sound" (Listen to: Voiceover), linked to it,
/// not to "street", on [`caption_layer`].
fn sound_captions() -> Project {
    let mut project = detached();
    project.layers.push(caption_layer());
    project.links.push(Arc::new(captions_group("sound")));
    project
}

/// The mobile `mirrorCaptions`, the mirror of [`sound_captions`]: the captions are linked to
/// "street" directly (as Auto captions from the video would be), and the sound is detached
/// afterwards, so "sound" reaches them only through "street" (#208).
fn mirror_captions() -> Project {
    let mut project = project();
    project.layers.push(caption_layer());
    project.links.push(Arc::new(captions_group("street")));
    ExtractAudio::new("street")
        .ids(ids(&["sound", "g"]))
        .apply(&project)
        .unwrap()
}

/// Every caption word's start on the timeline, by its text.
fn word_starts(project: &Project) -> BTreeMap<String, i64> {
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .flat_map(|clip| {
            clip.caption
                .iter()
                .flat_map(|c| &c.words)
                .map(|w| (w.text.clone(), clip.start_us + w.start_us))
        })
        .collect()
}

fn starts(words: &[(&str, i64)]) -> BTreeMap<String, i64> {
    words.iter().map(|(w, at)| (w.to_string(), *at)).collect()
}

fn has_captions(project: &Project) -> bool {
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .any(|c| c.r#type == ClipType::Caption)
}

fn clip_ids(project: &Project) -> BTreeSet<String> {
    project
        .layers
        .iter()
        .flat_map(|l| l.clips.iter().map(|c| c.id.clone()))
        .collect()
}

/// The clip on `left_id`'s own layer that starts at `at_us`: the right part a split made there.
fn right_of<'a>(project: &'a Project, left_id: &str, at_us: i64) -> &'a Clip {
    let layer_id = layer_of(project, left_id).to_string();
    project
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .unwrap()
        .clips
        .iter()
        .find(|c| c.start_us == at_us)
        .unwrap()
}

/// Every ordering of `items`, so a test can check a result that must not depend on order.
fn permutations(items: &[&str]) -> Vec<Vec<String>> {
    fn permute(prefix: &mut Vec<String>, remaining: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        if remaining.is_empty() {
            out.push(prefix.clone());
            return;
        }
        for i in 0..remaining.len() {
            let item = remaining.remove(i);
            prefix.push(item.clone());
            permute(prefix, remaining, out);
            prefix.pop();
            remaining.insert(i, item);
        }
    }
    let mut out = Vec::new();
    let mut remaining: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    permute(&mut Vec::new(), &mut remaining, &mut out);
    out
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

/// #149: once trimmed apart, the sound no longer plays in step with the video, so a later
/// freeze of the video no longer carries the rest of its layer (`outro` stays); the sound
/// itself is still linked, so it is still cut and its right part still follows.
#[test]
fn a_freeze_frame_holds_a_sound_trimmed_apart_too() {
    let trimmed = TrimClip::new("sound", Edge::Start, 3 * SEC)
        .apply(&detached())
        .unwrap();
    let frozen = apply_and_check_inverse(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("street", 4 * SEC)
        }
        .ids(ids(&["street-2", "sound-2", "g2", "still"])),
        &trimmed,
    );
    assert_eq!(SEC, clip(&frozen, "sound").duration_us);
    assert_eq!(5 * SEC, clip(&frozen, "sound-2").start_us);
    assert_eq!(vec!["sound-2"], frozen.linked_partners("street-2"));
    assert_in_sync(&frozen, "street-2", "sound-2", 7 * SEC);
    assert_eq!(9 * SEC, clip(&frozen, "outro").start_us);
}

/// #149 (desktop): a detached sound's own caption (#139) is cut by the freeze too, as the
/// video's own captions are.
#[test]
fn a_freeze_frame_cuts_the_sounds_own_captions_too() {
    let base = with_captions(
        detached(),
        "sound",
        "L3",
        "gcap",
        &[
            ("cap1", 2 * SEC, 4 * SEC),
            ("cap2", 4 * SEC, 6 * SEC),
            ("cap3", 6 * SEC, 8 * SEC),
        ],
    );
    let frozen = apply_and_check_inverse(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("street", 5 * SEC)
        }
        .ids(ids(&["street-2", "sound-2", "cap2-2", "g2", "still"])),
        &base,
    );
    assert_eq!(5 * SEC, clip(&frozen, "cap2").end_us());
    assert_eq!(6 * SEC, clip(&frozen, "cap2-2").start_us);
    assert_eq!(7 * SEC, clip(&frozen, "cap3").start_us);
    assert_eq!(2 * SEC, clip(&frozen, "cap1").start_us);
    let mut street_partners = frozen.linked_partners("street-2");
    street_partners.sort();
    assert_eq!(vec!["cap2-2", "cap3", "sound-2"], street_partners);
    assert_in_sync(&frozen, "street-2", "sound-2", 7 * SEC);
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

/// #139: `split_clip` without `clip_id` must split a video and its detached sound together,
/// not one `SplitClip` per id (which refuses as soon as the first split already cut the other).
#[test]
fn split_clips_takes_a_video_and_its_detached_sound_together() {
    for order in [["street", "sound"], ["sound", "street"]] {
        let detached = detached();
        let clip_ids = order.iter().map(|s| s.to_string()).collect();
        let split = apply_and_check_inverse(
            SplitClips::new(clip_ids, 5 * SEC).ids(ids(&["street-2", "sound-2", "g2"])),
            &detached,
        );
        assert_eq!(5 * SEC, clip(&split, "street").end_us());
        assert_eq!(5 * SEC, clip(&split, "sound").end_us());
        assert_eq!(vec!["sound"], split.linked_partners("street"));
        let street_right = right_of(&split, "street", 5 * SEC).id.clone();
        let sound_right = right_of(&split, "sound", 5 * SEC).id.clone();
        assert_eq!(
            vec![sound_right.clone()],
            split.linked_partners(&street_right)
        );
        assert_eq!(
            vec![street_right.clone()],
            split.linked_partners(&sound_right)
        );
        assert_in_sync(&split, &street_right, &sound_right, 6 * SEC);
    }
}

/// #139: a detached sound's own captions are one `LinkGroup` with the sound (Voiceover),
/// not transitive through `SplitClip`, so every order of the three ids must end with the three
/// right parts in one group.
#[test]
fn split_clips_links_a_video_sound_and_its_captions_whichever_order() {
    let base = with_captions(
        detached(),
        "sound",
        "L3",
        "gcap",
        &[
            ("cap1", 2 * SEC, 4 * SEC),
            ("cap2", 4 * SEC, 6 * SEC),
            ("cap3", 6 * SEC, 8 * SEC),
        ],
    );
    for order in permutations(&["street", "sound", "cap2"]) {
        let split = apply_and_check_inverse(
            SplitClips::new(order, 5 * SEC).ids(ids(&["street-2", "sound-2", "cap2-2", "g2"])),
            &base,
        );
        let mut right_ids: Vec<String> = ["street", "sound", "cap2"]
            .iter()
            .map(|id| right_of(&split, id, 5 * SEC).id.clone())
            .collect();
        // cap3 is wholly after the cut: it is not split, and it joins the right parts' group.
        right_ids.push("cap3".to_string());
        for id in &right_ids {
            let mut partners = split.linked_partners(id);
            partners.sort();
            let mut expected: Vec<String> = right_ids
                .iter()
                .filter(|other| *other != id)
                .cloned()
                .collect();
            expected.sort();
            assert_eq!(expected, partners);
        }
        let mut sound_partners = split.linked_partners("sound");
        sound_partners.sort();
        assert_eq!(vec!["cap1", "cap2", "street"], sound_partners);
        // Farther than 33 ms from 5 s: untouched.
        assert_eq!(2 * SEC, clip(&split, "cap1").duration_us);
        assert_eq!(2 * SEC, clip(&split, "cap3").duration_us);
    }
}

/// #139: with captions on both the video (Main clips) and its detached sound (Voiceover), the
/// two groups are linked only through the video and the sound, not to each other directly; every
/// order of the four ids must still end with one group of the four right parts.
#[test]
fn split_clips_links_every_layers_captions_whichever_order() {
    let base = with_captions(
        with_captions(
            detached(),
            "sound",
            "L3",
            "gcap",
            &[
                ("cap1", 2 * SEC, 4 * SEC),
                ("cap2", 4 * SEC, 6 * SEC),
                ("cap3", 6 * SEC, 8 * SEC),
            ],
        ),
        "street",
        "L4",
        "gcap2",
        &[("capm", 4 * SEC, 6 * SEC)],
    );
    for order in permutations(&["street", "sound", "cap2", "capm"]) {
        let split = apply_and_check_inverse(
            SplitClips::new(order, 5 * SEC)
                .ids(ids(&["street-2", "sound-2", "cap2-2", "capm-2", "g2"])),
            &base,
        );
        let mut right_ids: Vec<String> = ["street", "sound", "cap2", "capm"]
            .iter()
            .map(|id| right_of(&split, id, 5 * SEC).id.clone())
            .collect();
        // cap3 is wholly after the cut: it is not split, and it joins the right parts' group.
        right_ids.push("cap3".to_string());
        for id in &right_ids {
            let mut partners = split.linked_partners(id);
            partners.sort();
            let mut expected: Vec<String> = right_ids
                .iter()
                .filter(|other| *other != id)
                .cloned()
                .collect();
            expected.sort();
            assert_eq!(expected, partners);
        }
    }
}

/// #147: a caption linked only through the detached sound, wholly after the cut, is not a
/// direct partner of the video (`street`) but still joins the right parts' group when `street`
/// alone is split; one not reachable that way (`cap2`) stays untouched.
#[test]
fn a_caption_reached_only_through_the_sound_joins_the_right_parts_on_a_plain_split() {
    let base = with_captions(
        detached(),
        "sound",
        "L3",
        "gcap",
        &[
            ("cap1", 2 * SEC, 4 * SEC),
            ("cap2", 4 * SEC, 6 * SEC),
            ("cap3", 6 * SEC, 8 * SEC),
        ],
    );
    let split = apply_and_check_inverse(
        SplitClip::new("street", 5 * SEC).ids(ids(&["street-2", "sound-2", "g2"])),
        &base,
    );
    let mut street_partners = split.linked_partners("street-2");
    street_partners.sort();
    assert_eq!(vec!["cap3", "sound-2"], street_partners);
    let mut sound_partners = split.linked_partners("sound");
    sound_partners.sort();
    assert_eq!(vec!["cap1", "cap2", "street"], sound_partners);
}

#[test]
fn an_unknown_id_refuses_the_whole_split() {
    let detached = detached();
    let refused = SplitClips::new(vec!["nope".into(), "street".into()], 5 * SEC)
        .apply(&detached)
        .unwrap_err();
    assert_eq!(Reason::ClipNotFound, refused.reason);
    // Nothing was split: the check runs before anything is cut.
    assert_eq!(8 * SEC, clip(&detached, "street").end_us());
}

/// Suseł's case 2 from #139: a clip ending exactly at the time refuses the whole split, even
/// though the other id given could be split there.
#[test]
fn a_clip_ending_at_the_time_refuses_the_whole_split() {
    let refused = SplitClips::new(vec!["intro".into(), "song".into()], SEC)
        .apply(&project())
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, refused.reason);
}

/// A linked caption that starts exactly at the time leaves nothing on its left: #139's shape
/// refuses the whole split, as a single `SplitClip` on it would.
#[test]
fn a_linked_caption_starting_at_the_time_refuses_the_whole_split() {
    let captioned = with_captions(
        project(),
        "street",
        "L3",
        "gcap",
        &[("cap4", 4 * SEC, 6 * SEC)],
    );
    let refused = SplitClips::new(vec!["street".into(), "cap4".into()], 4 * SEC)
        .apply(&captioned)
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, refused.reason);
}

/// Suseł's case 4 from #139: a clip ending 10 ms after the time refuses the whole split.
#[test]
fn a_clip_ending_just_after_the_time_refuses_the_whole_split() {
    let refused = SplitClips::new(vec!["intro".into(), "song".into()], 990_000)
        .apply(&project())
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, refused.reason);
}

/// #139: a linked partner on a locked layer still refuses the whole split, even though the id
/// given is on an unlocked one.
#[test]
fn a_locked_partners_layer_refuses_the_whole_split() {
    let detached = detached();
    let locked = SetLayerLocked::new("L2", true).apply(&detached).unwrap();
    let refused = SplitClips::new(vec!["street".into()], 5 * SEC)
        .apply(&locked)
        .unwrap_err();
    assert_eq!(Reason::LayerLocked, refused.reason);
}

/// #139: an id given twice (or taken earlier as a linked partner) is split only once.
#[test]
fn an_id_given_twice_splits_it_only_once() {
    let detached = detached();
    let before: usize = detached.layers.iter().map(|l| l.clips.len()).sum();
    let split = apply_and_check_inverse(
        SplitClips::new(vec!["street".into(), "street".into()], 5 * SEC)
            .ids(ids(&["street-2", "sound-2", "g2"])),
        &detached,
    );
    let after: usize = split.layers.iter().map(|l| l.clips.len()).sum();
    assert_eq!(before + 2, after);
}

// Captions made from a detached sound are linked to the sound, not to the video, so a command
// that only carried a clip's direct partners along left them behind (#208, the phone's #352).
// These check that every command reaches the whole chain: the video, through the sound, to its
// captions. The phone's T4 and T5 (Cut left and Cut right) have no desktop command.

#[test]
fn moving_the_video_takes_the_sounds_captions_along() {
    let moved = apply_and_check_inverse(MoveClip::new("street", 3 * SEC), &sound_captions());
    assert_eq!(
        starts(&[
            ("a", 3 * SEC),
            ("b", 4 * SEC),
            ("c", 5 * SEC),
            ("d", 6 * SEC),
            ("e", 7 * SEC),
            ("f", 8 * SEC),
        ]),
        word_starts(&moved)
    );
}

#[test]
fn ripple_deleting_an_earlier_clip_takes_the_sounds_captions_along() {
    let edited = apply_and_check_inverse(
        DeleteClip::new("intro"),
        &without(&sound_captions(), "song"),
    );
    assert_eq!(
        starts(&[
            ("a", 0),
            ("b", SEC),
            ("c", 2 * SEC),
            ("d", 3 * SEC),
            ("e", 4 * SEC),
            ("f", 5 * SEC),
        ]),
        word_starts(&edited)
    );
}

#[test]
fn deleting_the_video_deletes_the_sounds_captions_too() {
    let edited = apply_and_check_inverse(DeleteClip::new("street"), &sound_captions());
    assert!(!has_captions(&edited));
    assert!(edited.links.is_empty());
}

#[test]
fn a_speed_change_ripples_the_sounds_captions_too() {
    let fast = apply_and_check_inverse(
        SetSpeed::new("intro", rate(2.0)),
        &without(&sound_captions(), "song"),
    );
    assert_eq!(
        starts(&[
            ("a", SEC),
            ("b", 2 * SEC),
            ("c", 3 * SEC),
            ("d", 4 * SEC),
            ("e", 5 * SEC),
            ("f", 6 * SEC),
        ]),
        word_starts(&fast)
    );
}

#[test]
fn a_freeze_frame_moves_the_sounds_captions_with_what_waits() {
    let frozen = apply_and_check_inverse(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("intro", SEC)
        }
        .ids(ids(&["intro-2", "still"])),
        &without(&sound_captions(), "song"),
    );
    assert_eq!(
        starts(&[
            ("a", 3 * SEC),
            ("b", 4 * SEC),
            ("c", 5 * SEC),
            ("d", 6 * SEC),
            ("e", 7 * SEC),
            ("f", 8 * SEC),
        ]),
        word_starts(&frozen)
    );
}

#[test]
fn a_mirror_chain_moves_and_deletes_together_through_the_video() {
    let mirror = mirror_captions();
    let moved = apply_and_check_inverse(MoveClip::new("sound", 3 * SEC), &mirror);
    assert_eq!(
        starts(&[
            ("a", 3 * SEC),
            ("b", 4 * SEC),
            ("c", 5 * SEC),
            ("d", 6 * SEC),
            ("e", 7 * SEC),
            ("f", 8 * SEC),
        ]),
        word_starts(&moved)
    );

    let deleted = apply_and_check_inverse(DeleteClip::new("sound"), &mirror);
    assert!(!has_captions(&deleted));
    assert!(deleted.find_clip("street").is_none());
}

#[test]
fn snap_targets_leave_out_the_sounds_captions_too() {
    let targets = Snapping::targets(&sound_captions(), 0, Some("street"), &[]);
    assert!(
        [4 * SEC, 6 * SEC, 8 * SEC]
            .iter()
            .all(|t| !targets.contains(t)),
        "{targets:?}"
    );
}

#[test]
fn copy_cut_and_paste_brings_the_sounds_captions_back_together() {
    let base = sound_captions();
    let copied = CopiedClips::of(&base, &["street".to_string()]).unwrap();
    let mut history = EditHistory::new(base.clone());
    let cut = history.apply(DeleteClip::new("street")).unwrap();
    let pasted = history
        .apply(PasteClips::new(copied, 2 * SEC).ids(ids(&[
            "street'", "sound'", "cap1'", "cap2'", "cap3'", "g'", "gc'",
        ])))
        .unwrap();
    assert_eq!(
        starts(&[
            ("a", 2 * SEC),
            ("b", 3 * SEC),
            ("c", 4 * SEC),
            ("d", 5 * SEC),
            ("e", 6 * SEC),
            ("f", 7 * SEC),
        ]),
        word_starts(&pasted)
    );
    let mut chain = pasted.linked_chain("street'");
    chain.sort();
    assert_eq!(vec!["cap1'", "cap2'", "cap3'", "sound'"], chain);
    assert_eq!(*cut, *history.undo());
    assert_eq!(base, *history.undo());
}

/// #208: `DeleteClips` of a video and its detached sound deletes the same clips whichever comes
/// first, the video's own captions included. Before the chain, the sound first took the video
/// along as its partner, the video was then skipped as already taken, and its captions stayed.
#[test]
fn deleting_a_sound_and_its_video_takes_the_videos_captions_whichever_order() {
    let mirror = mirror_captions();
    for ripple in [true, false] {
        for order in [["sound", "street"], ["street", "sound"]] {
            let deleted = apply_and_check_inverse(
                DeleteClips {
                    clip_ids: order.into_iter().map(String::from).collect(),
                    ripple,
                },
                &mirror,
            );
            assert_eq!(
                BTreeSet::from(["intro", "outro", "song"].map(String::from)),
                clip_ids(&deleted),
                "{order:?}, ripple {ripple}"
            );
            assert!(deleted.links.is_empty());
        }
    }
}

/// The chain goes breadth first: the direct partners in their groups' order, then theirs.
#[test]
fn the_linked_chain_takes_the_direct_partners_first() {
    assert_eq!(
        vec!["sound", "cap1", "cap2", "cap3"],
        sound_captions().linked_chain("street")
    );
    assert_eq!(
        vec!["street", "cap1", "cap2", "cap3"],
        mirror_captions().linked_chain("sound")
    );
    assert_eq!(
        vec!["sound", "cap2", "cap3", "street"],
        sound_captions().linked_chain("cap1")
    );
    assert!(project().linked_chain("street").is_empty());
}
