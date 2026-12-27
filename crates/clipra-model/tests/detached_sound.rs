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

// Speeds picked for several clips at once (#277): `SetSpeeds` moves what comes after them once.

/// A clip of media `media_id` on the timeline from `start_s` to `end_s` seconds at 1x, playing
/// the media from `from_s` on.
fn playing(
    id: &str,
    r#type: ClipType,
    media_id: &str,
    start_s: f64,
    end_s: f64,
    from_s: f64,
) -> Clip {
    let us = |s: f64| (s * SEC as f64).round() as i64;
    Clip {
        source: Some(MediaRef::new(
            media_id,
            us(from_s),
            us(from_s + end_s - start_s),
        )),
        ..Clip::new(id, r#type, us(start_s), us(end_s) - us(start_s))
    }
}

fn picture(id: &str, media_id: &str, start_s: f64, end_s: f64) -> Clip {
    playing(id, ClipType::Video, media_id, start_s, end_s, 0.0)
}

fn sound(id: &str, media_id: &str, start_s: f64, end_s: f64) -> Clip {
    playing(id, ClipType::Audio, media_id, start_s, end_s, 0.0)
}

/// `layers` from L1 up, with one link group for each of `links`.
fn timeline(layers: Vec<Vec<Clip>>, links: &[&[&str]]) -> Project {
    let layer = |(i, clips)| Layer {
        clips: shared(clips),
        ..Layer::new(format!("L{}", i + 1))
    };
    let group = |(i, clip_ids): (usize, &&[&str])| LinkGroup {
        id: format!("g{i}"),
        clip_ids: clip_ids.iter().map(|id| id.to_string()).collect(),
    };
    Project {
        media: ["m1", "m2", "m3"]
            .map(|id| asset(id, MediaKind::Video, 100 * SEC, true))
            .to_vec(),
        layers: layers.into_iter().enumerate().map(layer).collect(),
        links: shared(links.iter().enumerate().map(group)),
        ..Project::new("p", "Speeds")
    }
}

/// Every clip with its start and end in seconds, layer by layer.
fn spans(project: &Project) -> Vec<(&str, f64, f64)> {
    let s = |us: i64| us as f64 / SEC as f64;
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .map(|c| (c.id.as_str(), s(c.start_us), s(c.end_us())))
        .collect()
}

fn all_at(clip_ids: &[String], speed: &Speed) -> SetSpeeds {
    let speeds = clip_ids.iter().map(|id| (id.clone(), speed.clone()));
    SetSpeeds::new(speeds.collect())
}

/// `clip_ids` at `speed`, checked with undo and redo and in every order of the ids.
fn at_speed(project: &Project, clip_ids: &[&str], speed: Speed) -> Project {
    let mut orders = permutations(clip_ids).into_iter();
    let first = orders.next().unwrap();
    let edited = apply_and_check_inverse(all_at(&first, &speed), project);
    for order in orders {
        let other = all_at(&order, &speed).apply(project).unwrap();
        assert_eq!(edited, other, "{order:?}");
    }
    edited
}

/// Why `clip_ids` at `speed` is refused, whatever the order of the ids.
fn refusal(project: &Project, clip_ids: &[&str], speed: Speed) -> Reason {
    let mut reasons: Vec<Reason> = permutations(clip_ids)
        .iter()
        .map(|order| all_at(order, &speed).apply(project).unwrap_err().reason)
        .collect();
    reasons.dedup();
    assert_eq!(1, reasons.len(), "{reasons:?}");
    reasons[0]
}

/// L1: the video "a" (0-4.5 s), then "a2" and "a3" (its sound still in it), 5 s each. L2: the
/// detached sounds "b" (0-5 s, an L cut) and "s2".
fn l_cut() -> Project {
    timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 4.5),
                picture("a2", "m2", 5.0, 10.0),
                picture("a3", "m3", 10.0, 15.0),
            ],
            vec![sound("b", "m1", 0.0, 5.0), sound("s2", "m2", 5.0, 10.0)],
        ],
        &[&["a", "b"], &["a2", "s2"]],
    )
}

/// #277: one `SetSpeed` after the other moved "a2" and "s2" once for "a" and once for "b" at
/// 0.5x, and at 2x pulled "s2" onto "b" before that had got shorter.
#[test]
fn an_l_cut_at_a_new_speed_moves_what_follows_it_once() {
    assert_eq!(
        vec![
            ("a", 0.0, 9.0),
            ("a2", 10.0, 15.0),
            ("a3", 15.0, 20.0),
            ("b", 0.0, 10.0),
            ("s2", 10.0, 15.0),
        ],
        spans(&at_speed(&l_cut(), &["a", "b"], rate(0.5)))
    );
    assert_eq!(
        vec![
            ("a", 0.0, 2.25),
            ("a2", 2.75, 7.75),
            ("a3", 7.75, 12.75),
            ("b", 0.0, 2.5),
            ("s2", 2.75, 7.75),
        ],
        spans(&at_speed(&l_cut(), &["a", "b"], rate(2.0)))
    );
}

/// Nothing that changes is in front of the sound "d" on its own layer: it goes with "c".
#[test]
fn a_changed_sound_goes_with_its_picture_when_that_is_moved() {
    let scenes = |d: Clip| {
        timeline(
            vec![
                vec![
                    picture("x", "m1", 0.0, 5.0),
                    playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
                    picture("e", "m3", 10.0, 15.0),
                ],
                vec![d, sound("f", "m3", 10.0, 15.0)],
            ],
            &[&["c", "d"], &["e", "f"]],
        )
    };
    // In step with "c", so it changes with it.
    let in_step = scenes(playing("d", ClipType::Audio, "m2", 5.0, 10.0, 1.0));
    assert_eq!(
        vec![
            ("x", 0.0, 2.5),
            ("c", 2.5, 5.0),
            ("e", 5.0, 10.0),
            ("d", 2.5, 5.0),
            ("f", 5.0, 10.0),
        ],
        spans(&at_speed(&in_step, &["x", "c"], rate(2.0)))
    );
    // A J cut: it stays in sync with "c", so its lead gets as long as the rest of it (#278).
    let j_cut = scenes(playing("d", ClipType::Audio, "m2", 4.5, 10.0, 0.5));
    assert_eq!(
        vec![
            ("x", 0.0, 10.0),
            ("c", 10.0, 20.0),
            ("e", 20.0, 25.0),
            ("d", 9.0, 20.0),
            ("f", 20.0, 25.0),
        ],
        spans(&at_speed(&j_cut, &["x", "c", "d"], rate(0.5)))
    );
}

#[test]
fn two_changed_clips_on_a_layer_keep_the_gap_behind_them() {
    let clips = vec![
        picture("a", "m1", 0.0, 4.0),
        picture("b", "m2", 4.0, 8.0),
        picture("c", "m3", 9.0, 13.0),
    ];
    let project = timeline(vec![clips], &[]);
    assert_eq!(
        vec![("a", 0.0, 8.0), ("b", 8.0, 16.0), ("c", 17.0, 21.0)],
        spans(&at_speed(&project, &["a", "b"], rate(0.5)))
    );
    assert_eq!(
        vec![("a", 0.0, 2.0), ("b", 2.0, 4.0), ("c", 5.0, 9.0)],
        spans(&at_speed(&project, &["a", "b"], rate(2.0)))
    );
}

#[test]
fn a_video_and_its_sound_in_step_change_as_the_video_alone() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("a2", "m2", 5.0, 10.0)],
            vec![sound("b", "m1", 0.0, 5.0), sound("s2", "m2", 5.0, 10.0)],
        ],
        &[&["a", "b"], &["a2", "s2"]],
    );
    let hero = Speed {
        ramp: Some("hero".into()),
        ..Speed::default()
    };
    for speed in [rate(2.0), rate(0.5), hero] {
        let alone = SetSpeed::new("a", speed.clone()).apply(&project).unwrap();
        assert_ne!(project, alone);
        assert_eq!(alone, at_speed(&project, &["a", "b"], speed));
    }
    let fast = at_speed(&project, &["a", "b"], rate(2.0));
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("a2", 2.5, 7.5),
            ("b", 0.0, 2.5),
            ("s2", 2.5, 7.5),
        ],
        spans(&fast)
    );
    // Given different speeds, or given twice, the first one counts.
    for second in ["a", "b"] {
        let speeds = vec![("a".into(), rate(2.0)), (second.into(), rate(0.5))];
        assert_eq!(fast, SetSpeeds::new(speeds).apply(&project).unwrap());
    }
}

/// "x" in front moves the L cut of "a" and "b" as well. The captions are linked to the video in
/// one case and to its sound in the other; both ways they are said in the sound.
#[test]
fn captions_stay_on_their_words_when_an_l_cut_changes_speed() {
    for source in ["a", "b"] {
        let project = timeline(
            vec![
                vec![picture("x", "m2", 0.0, 2.0), picture("a", "m1", 2.0, 6.5)],
                vec![sound("b", "m1", 2.0, 7.0)],
                vec![
                    worded_caption("k1", 3 * SEC, 5 * SEC, "one", "two"),
                    worded_caption("k2", 5 * SEC, 7 * SEC, "three", "four"),
                ],
            ],
            &[&[source, "k1", "k2"], &["a", "b"]],
        );
        let fast = at_speed(&project, &["x", "a", "b"], rate(2.0));
        assert_eq!(
            vec![
                ("x", 0.0, 1.0),
                ("a", 1.0, 3.25),
                ("b", 1.0, 3.5),
                ("k1", 1.5, 2.5),
                ("k2", 2.5, 3.5),
            ],
            spans(&fast),
            "linked to {source}"
        );
        assert_eq!(
            starts(&[
                ("one", 1_500_000),
                ("two", 2 * SEC),
                ("three", 2_500_000),
                ("four", 3 * SEC),
            ]),
            word_starts(&fast),
            "linked to {source}"
        );
    }
}

#[test]
fn a_locked_layer_refuses_the_speed_of_every_clip() {
    let locked =
        |project: Project, id: &str| project.update_layer(id, |l| Layer { locked: true, ..l });
    // The layer of "b", which changes.
    let changed = locked(l_cut(), "L2");
    assert_eq!(
        Reason::LayerLocked,
        refusal(&changed, &["a", "b"], rate(2.0))
    );
    // The layer of a title that only moves with "a2".
    let mut titled = l_cut();
    titled.layers.push(Layer {
        clips: shared([Clip {
            text: Some(TextSpec::new("Title")),
            ..Clip::new("title", ClipType::Text, 6 * SEC, 2 * SEC)
        }]),
        ..Layer::new("L3")
    });
    titled.links.push(Arc::new(LinkGroup {
        id: "gt".into(),
        clip_ids: vec!["a2".into(), "title".into()],
    }));
    let fast = at_speed(&titled, &["a", "b"], rate(2.0));
    assert_eq!(3_750_000, clip(&fast, "title").start_us);
    assert_eq!(
        Reason::LayerLocked,
        refusal(&locked(titled.clone(), "L3"), &["a", "b"], rate(2.0))
    );
    // An unknown clip refuses them all too, and so does one that can't have a speed.
    assert_eq!(
        Reason::ClipNotFound,
        refusal(&titled, &["a", "nope"], rate(2.0))
    );
    assert_eq!(
        Reason::OutOfRange,
        refusal(&titled, &["a", "title"], rate(2.0))
    );
}

/// Three parts of one talk ("p1" to "p3", 3 s each), as Edit by text left them up to v1.1.0:
/// everything is in one link group (since #275 each part has its own). `sounds` gives each part
/// its detached sound, `captions` a caption.
fn talk(sounds: bool, captions: bool) -> Project {
    let parts = |prefix: &str, r#type: ClipType| -> Vec<Clip> {
        [(1, 0.0, 0.0), (2, 3.0, 4.0), (3, 6.0, 8.0)]
            .map(|(n, start, from)| {
                playing(
                    &format!("{prefix}{n}"),
                    r#type,
                    "m1",
                    start,
                    start + 3.0,
                    from,
                )
            })
            .to_vec()
    };
    let mut layers = vec![parts("p", ClipType::Video)];
    if sounds {
        layers.push(parts("s", ClipType::Audio));
    }
    if captions {
        let caption = |n: i64| {
            let start = 3 * SEC * (n - 1) + SEC / 2;
            caption_clip(&format!("k{n}"), start, start + 2 * SEC)
        };
        layers.push([1, 2, 3].map(caption).to_vec());
    }
    let linked: Vec<String> = layers.iter().flatten().map(|c| c.id.clone()).collect();
    let linked: Vec<&str> = linked.iter().map(String::as_str).collect();
    timeline(layers, &[&linked])
}

/// Clips linked to each other stay end to end: what a changed one grows goes between it and the
/// linked clips behind it.
#[test]
fn linked_parts_of_a_talk_change_speed_and_stay_end_to_end() {
    assert_eq!(
        vec![
            ("p1", 0.0, 1.5),
            ("p2", 1.5, 3.0),
            ("p3", 3.0, 4.5),
            ("k1", 0.25, 1.25),
            ("k2", 1.75, 2.75),
            ("k3", 3.25, 4.25),
        ],
        spans(&at_speed(
            &talk(false, true),
            &["p1", "p2", "p3"],
            rate(2.0)
        ))
    );
    // "p3" keeps its speed, and moves by both changes with its caption.
    assert_eq!(
        vec![
            ("p1", 0.0, 6.0),
            ("p2", 6.0, 12.0),
            ("p3", 12.0, 15.0),
            ("k1", 1.0, 5.0),
            ("k2", 7.0, 11.0),
            ("k3", 12.5, 14.5),
        ],
        spans(&at_speed(&talk(false, true), &["p1", "p2"], rate(0.5)))
    );
}

/// The sounds of the other parts keep their speed, but the caption is not said in them: it goes
/// with the sound it plays over.
#[test]
fn a_caption_goes_with_the_sound_of_its_own_part_of_a_talk() {
    let slow = apply_and_check_inverse(SetSpeed::new("p1", rate(0.5)), &talk(true, true));
    assert_eq!(
        vec![
            ("p1", 0.0, 6.0),
            ("p2", 6.0, 9.0),
            ("p3", 9.0, 12.0),
            ("s1", 0.0, 6.0),
            ("s2", 6.0, 9.0),
            ("s3", 9.0, 12.0),
            ("k1", 1.0, 5.0),
            ("k2", 6.5, 8.5),
            ("k3", 9.5, 11.5),
        ],
        spans(&slow)
    );
}

/// Slower, "p2" pushes "p3" away, and "x" with it, as they are linked: onto "y", which is linked with
/// nothing. There are no captions, so nothing but the end check refuses this.
#[test]
fn a_slower_clip_never_ends_up_on_top_of_a_linked_one() {
    let project = timeline(
        vec![
            vec![picture("p2", "m1", 0.0, 3.0), picture("p3", "m2", 3.0, 6.0)],
            vec![title("x", 4.0, 5.0), title("y", 6.0, 9.0)],
        ],
        &[&["p3", "x"]],
    );
    assert_eq!(Reason::Overlap, refusal(&project, &["p2"], rate(0.5)));
}

/// [`talk`] as v1.1.0 could save it, with "p2" at 0.25x: "p3" was pushed away, and "p1" with it, as
/// they are linked, onto "p2".
fn talk_saved_on_top() -> Project {
    let mut saved = talk(false, false);
    let [p1, p2, p3] = ["p1", "p2", "p3"].map(|id| clip(&saved, id).clone());
    saved.layers[0].clips = shared([
        Clip {
            duration_us: 12 * SEC,
            speed: rate(0.25),
            ..p2
        },
        Clip {
            start_us: 9 * SEC,
            ..p1
        },
        Clip {
            start_us: 15 * SEC,
            ..p3
        },
    ]);
    assert_eq!(
        vec![("p2", 3.0, 15.0), ("p1", 9.0, 12.0), ("p3", 15.0, 18.0)],
        spans(&saved)
    );
    saved
}

#[test]
fn a_talk_saved_with_a_part_on_top_goes_back_in_order() {
    let back = apply_and_check_inverse(SetSpeed::new("p2", rate(1.0)), &talk_saved_on_top());
    assert_eq!(spans(&talk(false, false)), spans(&back));
}

/// "p1" and "p2" both lie on "p3", which v1.1.0 slowed to 0.25x between two linked pairs: "p2" right
/// behind "p1", which it doesn't touch.
#[test]
fn a_part_on_top_behind_another_one_goes_back_in_order_too() {
    let part = |n: i32, start_s: f64| {
        let from_s = f64::from(n) * 4.0;
        let id = format!("p{n}");
        playing(&id, ClipType::Video, "m1", start_s, start_s + 3.0, from_s)
    };
    let slow = Clip {
        duration_us: 12 * SEC,
        speed: rate(0.25),
        ..part(3, 6.0)
    };
    let saved = timeline(
        vec![vec![
            slow,
            part(1, 9.0),
            part(2, 12.0),
            part(4, 18.0),
            part(5, 21.0),
        ]],
        &[&["p1", "p5"], &["p2", "p4"]],
    );
    assert_eq!(
        vec![
            ("p1", 0.0, 3.0),
            ("p2", 3.0, 6.0),
            ("p3", 6.0, 9.0),
            ("p4", 9.0, 12.0),
            ("p5", 12.0, 15.0),
        ],
        spans(&at_speed(&saved, &["p3"], rate(1.0)))
    );
}

/// "p1" lies on "p2" and changes with it: nothing says any more that it belongs in front. Without
/// the refusal it would end up behind "p3", and 1x could not put the talk right again.
#[test]
fn a_part_on_top_that_changes_too_refuses_the_speed_of_every_clip() {
    assert_eq!(
        Reason::Overlap,
        refusal(&talk_saved_on_top(), &["p1", "p2", "p3"], rate(2.0))
    );
}

/// With a ramp each, the picture of an L cut and its longer sound play a word at different times: the
/// caption goes with the sound.
#[test]
fn a_caption_goes_with_the_sound_where_the_picture_plays_its_words_elsewhere() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 4.5)],
            vec![sound("b", "m1", 0.0, 5.0)],
            vec![worded_caption("k", SEC, 3 * SEC, "one", "two")],
        ],
        &[&["a", "k"], &["a", "b"]],
    );
    let ramped = apply_and_check_inverse(hero_and_montage("a", "b"), &project);
    let said = |id| {
        let source = clip(&ramped, id);
        (source.timeline_at(SEC), source.timeline_at(3 * SEC))
    };
    let k = clip(&ramped, "k");
    assert_eq!((Some(k.start_us), Some(k.end_us())), said("b"));
    assert_ne!(said("a"), said("b"));
}

/// The sound "b" runs on long after its picture "a", so its middle is behind "a". It starts with
/// "a", so it moves with it.
#[test]
fn a_sound_that_runs_on_moves_with_its_picture() {
    let project = timeline(
        vec![
            vec![picture("x", "m2", 0.0, 2.0), picture("a", "m1", 2.0, 4.0)],
            vec![sound("y", "m3", 0.0, 1.0), sound("b", "m1", 2.0, 7.0)],
        ],
        &[&["a", "b"]],
    );
    assert_eq!(
        vec![
            ("x", 0.0, 4.0),
            ("a", 4.0, 8.0),
            ("y", 0.0, 2.0),
            ("b", 4.0, 9.0),
        ],
        spans(&at_speed(&project, &["x", "a", "y"], rate(0.5)))
    );
}

/// "k" plays over all three, and all three change: it goes with "y", which plays all of it. "p1" is
/// on a lower layer, but plays only half.
#[test]
fn a_caption_over_several_changed_clips_goes_with_the_one_that_plays_most_of_it() {
    let project = timeline(
        vec![
            vec![picture("p1", "m1", 1.0, 3.0), picture("p2", "m2", 3.5, 6.0)],
            vec![picture("y", "m3", 0.0, 4.0)],
            vec![worded_caption("k", 2 * SEC, 4 * SEC, "one", "two")],
        ],
        &[&["y", "p2", "p1", "k"]],
    );
    assert_eq!(
        vec![
            ("p1", 1.0, 5.0),
            ("p2", 5.5, 10.5),
            ("y", 0.0, 8.0),
            ("k", 4.0, 8.0),
        ],
        spans(&at_speed(&project, &["p1", "p2", "y"], rate(0.5)))
    );
}

// A picture and its sound stay in sync when both change speed at once (#278), also after a J or an
// L cut.

fn reversed() -> Speed {
    Speed {
        reverse: true,
        ..Speed::default()
    }
}

fn ramp(name: &str) -> Speed {
    Speed {
        ramp: Some(name.into()),
        ..Speed::default()
    }
}

/// The picture "c" (5-10 s) and its sound "d", which starts at `start_s` and ends with it: at 4.5
/// a J cut, at 5.5 a sound trimmed at its start.
fn scene(start_s: f64) -> Project {
    let c = playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0);
    let d = playing("d", ClipType::Audio, "m1", start_s, 10.0, start_s - 4.0);
    timeline(vec![vec![c], vec![d]], &[&["c", "d"]])
}

/// Three scenes end to end, with a title over the second one. The second cut is a J cut: the
/// sound "b" ends where "d" starts, `lead_s` before the pictures' cut at 5 s.
fn interview(lead_s: f64) -> Project {
    let cut_s = 5.0 - lead_s;
    let title = Clip {
        text: Some(TextSpec::new("Title")),
        ..Clip::new("title", ClipType::Text, 6 * SEC, 2 * SEC)
    };
    timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
                picture("e", "m3", 10.0, 15.0),
            ],
            vec![
                sound("b", "m1", 0.0, cut_s),
                playing("d", ClipType::Audio, "m2", cut_s, 10.0, 1.0 - lead_s),
                sound("f", "m3", 10.0, 15.0),
            ],
            vec![title],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"], &["c", "title"]],
    )
}

/// The picture keeps its place, and the sound starts earlier or later.
#[test]
fn a_j_cut_stays_in_sync_at_a_new_speed() {
    let slow = at_speed(&scene(4.5), &["c", "d"], rate(0.5));
    assert_eq!(vec![("c", 5.0, 15.0), ("d", 4.0, 15.0)], spans(&slow));
    assert_in_sync(&slow, "c", "d", 6 * SEC);
    let fast = at_speed(&scene(4.5), &["c", "d"], rate(2.0));
    assert_eq!(vec![("c", 5.0, 7.5), ("d", 4.75, 7.5)], spans(&fast));
    assert_in_sync(&fast, "c", "d", 6 * SEC);
}

#[test]
fn a_sound_trimmed_at_its_start_stays_in_sync_at_a_new_speed() {
    let slow = at_speed(&scene(5.5), &["c", "d"], rate(0.5));
    assert_eq!(vec![("c", 5.0, 15.0), ("d", 6.0, 15.0)], spans(&slow));
    assert_in_sync(&slow, "c", "d", 7 * SEC);
    let fast = at_speed(&scene(5.5), &["c", "d"], rate(2.0));
    assert_eq!(vec![("c", 5.0, 7.5), ("d", 5.25, 7.5)], spans(&fast));
    assert_in_sync(&fast, "c", "d", 6 * SEC);
}

/// Reversed, the end that stuck out comes first: the sound of an L cut starts before its picture.
#[test]
fn a_reversed_scene_stays_in_sync() {
    let j_cut = at_speed(&scene(4.5), &["c", "d"], reversed());
    assert_eq!(vec![("c", 5.0, 10.0), ("d", 5.0, 10.5)], spans(&j_cut));
    assert_in_sync(&j_cut, "c", "d", 6 * SEC);
    let trimmed = at_speed(&scene(5.5), &["c", "d"], reversed());
    assert_eq!(vec![("c", 5.0, 10.0), ("d", 5.0, 9.5)], spans(&trimmed));
    assert_in_sync(&trimmed, "c", "d", 6 * SEC);
    let l_cut = timeline(
        vec![
            vec![picture("c", "m1", 5.0, 9.5)],
            vec![sound("d", "m1", 5.0, 10.0)],
        ],
        &[&["c", "d"]],
    );
    let l_cut = at_speed(&l_cut, &["c", "d"], reversed());
    assert_eq!(vec![("c", 5.0, 9.5), ("d", 4.5, 9.5)], spans(&l_cut));
    assert_in_sync(&l_cut, "c", "d", 6 * SEC);
}

/// "d" needs half a second more in front of it than "b" leaves: "c" waits for it, with its title
/// and the scene behind. At the start of the timeline the room ends at 0 s.
#[test]
fn a_picture_waits_for_a_sound_without_room_in_front() {
    let slow = at_speed(&interview(0.5), &["c", "d"], rate(0.5));
    assert_eq!(
        vec![
            ("a", 0.0, 5.0),
            ("c", 5.5, 15.5),
            ("e", 15.5, 20.5),
            ("b", 0.0, 4.5),
            ("d", 4.5, 15.5),
            ("f", 15.5, 20.5),
            ("title", 6.5, 8.5),
        ],
        spans(&slow)
    );
    assert_in_sync(&slow, "c", "d", 6 * SEC);
    let first = timeline(
        vec![
            vec![playing("c", ClipType::Video, "m1", 0.5, 5.0, 0.5)],
            vec![sound("d", "m1", 0.0, 5.0)],
        ],
        &[&["c", "d"]],
    );
    let slow = at_speed(&first, &["c", "d"], rate(0.5));
    assert_eq!(vec![("c", 1.0, 10.0), ("d", 0.0, 10.0)], spans(&slow));
}

#[test]
fn scenes_with_a_j_cut_between_them_stay_end_to_end() {
    let picked = ["a", "b", "c", "d"];
    assert_eq!(
        vec![
            ("a", 0.0, 10.0),
            ("c", 10.0, 20.0),
            ("e", 20.0, 25.0),
            ("b", 0.0, 9.0),
            ("d", 9.0, 20.0),
            ("f", 20.0, 25.0),
            ("title", 11.0, 13.0),
        ],
        spans(&at_speed(&interview(0.5), &picked, rate(0.5)))
    );
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.5, 5.0),
            ("e", 5.0, 10.0),
            ("b", 0.0, 2.25),
            ("d", 2.25, 5.0),
            ("f", 5.0, 10.0),
            ("title", 3.5, 5.5),
        ],
        spans(&at_speed(&interview(0.5), &picked, rate(2.0)))
    );
}

/// The sound "d" in front of "f" keeps its speed but moves with "c", which is behind a faster
/// clip. "f" waits for where it goes, not for where it was.
#[test]
fn a_sound_waits_for_where_the_clip_in_front_goes() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m3", 0.0, 4.0),
                picture("c", "m1", 4.0, 8.0),
                picture("e", "m2", 8.0, 12.0),
            ],
            vec![
                sound("d", "m1", 4.0, 8.5),
                playing("f", ClipType::Audio, "m2", 8.5, 12.0, 0.5),
            ],
        ],
        &[&["c", "d"], &["e", "f"]],
    );
    let fast = at_speed(&project, &["a", "e", "f"], rate(2.0));
    assert_eq!(
        vec![
            ("a", 0.0, 2.0),
            ("c", 2.0, 6.0),
            ("e", 6.25, 8.25),
            ("d", 2.0, 6.5),
            ("f", 6.5, 8.25),
        ],
        spans(&fast)
    );
    assert_in_sync(&fast, "e", "f", 7 * SEC);
}

/// Each speed takes the clips from where the one before it left them, and no rounding adds up.
#[test]
fn speeds_tried_in_turn_leave_no_trace() {
    let scenes = [
        rate(0.5),
        rate(2.0),
        ramp("hero"),
        reversed(),
        rate(1.5),
        rate(1.0),
    ];
    let interviews = [rate(0.5), rate(2.0), rate(0.25), rate(1.5), rate(1.0)];
    for (project, picked, speeds) in [
        (scene(4.5), &["c", "d"][..], &scenes[..]),
        (scene(5.5), &["c", "d"], &scenes),
        (interview(0.5), &["a", "b", "c", "d"], &interviews),
    ] {
        let turn = |project, speed: &Speed| at_speed(&project, picked, speed.clone());
        let back = speeds.iter().fold(project.clone(), turn);
        assert_eq!(spans(&project), spans(&back), "{picked:?}");
    }
}

/// At 1.5x no cut is on a whole microsecond. The sounds take the rounding: pictures that a
/// microsecond parts would lose their transition. The same speed again changes nothing.
#[test]
fn pictures_stay_end_to_end_at_a_speed_that_rounds() {
    let mut project = interview(0.4);
    for cut in [5 * SEC, 10 * SEC] {
        let dissolve = SetTransition::new("L1", cut, Some("dissolve"));
        project = dissolve.apply(&project).unwrap();
    }
    let picked = all_at(&["a", "b", "c", "d"].map(String::from), &rate(1.5));
    let fast = apply_and_check_inverse(picked.clone(), &project);
    let cuts: Vec<i64> = fast.transitions.iter().map(|t| t.cut_time_us).collect();
    assert_eq!(vec![3_333_333, 6_666_666], cuts);
    assert_eq!(fast, picked.apply(&fast).unwrap());
}

/// Only a sound that plays the media of a picture linked to it, in sync before and at the same
/// speed after, goes with it. Any other keeps its start.
#[test]
fn a_sound_out_of_sync_with_its_picture_keeps_its_start() {
    let c = || playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0);
    let with = |media_id: &str, from_s: f64, links: &[&[&str]]| {
        let d = playing("d", ClipType::Audio, media_id, 4.5, 10.0, from_s);
        timeline(vec![vec![c()], vec![d]], links)
    };
    let linked: &[&[&str]] = &[&["c", "d"]];
    for (project, why) in [
        (with("m1", 0.7, linked), "0.2 s off"),
        (with("m1", 0.502, linked), "2 ms off"),
        (with("m2", 0.5, linked), "another media"),
        (with("m1", 0.5, &[]), "not linked"),
    ] {
        let fast = at_speed(&project, &["c", "d"], rate(2.0));
        assert_eq!(
            vec![("c", 5.0, 7.5), ("d", 4.5, 7.25)],
            spans(&fast),
            "{why}"
        );
    }
    let custom = |middle: f32| Speed {
        custom: Some(vec![1.0, middle, 1.0]),
        ..ramp(SpeedCurve::CUSTOM)
    };
    for (seen, heard) in [
        (rate(2.0), rate(0.5)),
        (rate(1.0), reversed()),
        (ramp("hero"), ramp("montage")),
        (custom(0.5), custom(2.0)),
    ] {
        let speeds = vec![("c".into(), seen.clone()), ("d".into(), heard.clone())];
        let apart = apply_and_check_inverse(SetSpeeds::new(speeds), &scene(4.5));
        let start = |id| clip(&apart, id).start_us;
        assert_eq!(
            (5 * SEC, 4 * SEC + SEC / 2),
            (start("c"), start("d")),
            "{seen:?} and {heard:?}"
        );
    }
}

/// One after the other, each keeps its start, and both back at 1x are in sync again.
#[test]
fn a_scene_changed_one_clip_at_a_time_goes_back_at_1x() {
    let mut now = scene(4.5);
    for id in ["c", "d"] {
        now = apply_and_check_inverse(SetSpeed::new(id, rate(2.0)), &now);
    }
    assert_eq!(vec![("c", 5.0, 7.5), ("d", 4.5, 7.25)], spans(&now));
    let back = at_speed(&now, &["c", "d"], rate(1.0));
    assert_eq!(spans(&scene(4.5)), spans(&back));
}

/// Where staying in sync would refuse the speed, the sound keeps its start instead.
#[test]
fn a_speed_is_not_refused_to_keep_a_sound_in_sync() {
    // "s2" has no room in front of it, so "p2" waits. "p1" and "s1" are another scene, and stay.
    let talk = timeline(
        vec![
            vec![
                picture("p1", "m1", 0.0, 3.0),
                playing("p2", ClipType::Video, "m1", 3.0, 6.0, 4.0),
            ],
            vec![
                sound("s1", "m1", 0.0, 2.5),
                playing("s2", ClipType::Audio, "m1", 2.5, 6.0, 3.5),
            ],
        ],
        &[&["p1", "p2", "s1", "s2"]],
    );
    assert_eq!(
        vec![
            ("p1", 0.0, 3.0),
            ("p2", 3.5, 9.5),
            ("s1", 0.0, 2.5),
            ("s2", 2.5, 9.5),
        ],
        spans(&at_speed(&talk, &["p2", "s2"], rate(0.5)))
    );
    // The title that would wait with "c" is on a locked layer.
    let locked = interview(0.5).update_layer("L3", |l| Layer { locked: true, ..l });
    assert_eq!(
        vec![
            ("a", 0.0, 5.0),
            ("c", 5.0, 15.0),
            ("e", 15.5, 20.5),
            ("b", 0.0, 4.5),
            ("d", 4.5, 15.5),
            ("f", 15.5, 20.5),
            ("title", 6.0, 8.0),
        ],
        spans(&at_speed(&locked, &["c", "d"], rate(0.5)))
    );
}

/// "p1" and "p2" are one shot, split at 3 s, and "s" is in sync with both. Reversed, it can stay
/// so with one of them.
#[test]
fn a_sound_goes_with_the_picture_it_plays_under_longest() {
    let shot = timeline(
        vec![
            vec![
                picture("p1", "m1", 0.0, 3.0),
                playing("p2", ClipType::Video, "m1", 3.0, 6.0, 3.0),
            ],
            vec![playing("s", ClipType::Audio, "m1", 2.5, 6.0, 2.5)],
        ],
        &[&["p1", "p2", "s"]],
    );
    assert_eq!(
        vec![("p1", 0.0, 3.0), ("p2", 3.0, 6.0), ("s", 3.0, 6.5)],
        spans(&at_speed(&shot, &["p1", "p2", "s"], reversed()))
    );
}

// A ramp stays the picture's own, and its sound goes on with it on both sides (#282).

const RAMPS: [&str; 6] = [
    "montage",
    "hero",
    "bullet",
    "flash_in",
    "flash_out",
    SpeedCurve::CUSTOM,
];

/// The picture "c" (5-10 s) and its sound "d", in sync, from `start_s` to `end_s`.
fn cut_apart(start_s: f64, end_s: f64) -> Project {
    let c = playing("c", ClipType::Video, "m1", 5.0, 10.0, 11.0);
    let d = playing("d", ClipType::Audio, "m1", start_s, end_s, start_s + 6.0);
    timeline(vec![vec![c], vec![d]], &[&["c", "d"]])
}

/// The sound of [`cut_apart`] sticking out of its picture or trimmed inside it: at its start, at its
/// end and at both.
const CUTS: [(f64, f64); 6] = [
    (4.5, 10.0),
    (5.0, 10.5),
    (5.5, 10.0),
    (5.0, 9.5),
    (4.5, 10.5),
    (5.5, 9.5),
];

/// `picture_id` and `sound_id` play all the media they share at the same time, to 5 us.
fn assert_one_ramp(project: &Project, picture_id: &str, sound_id: &str, what: &str) {
    assert_one_ramp_within(project, picture_id, sound_id, 5, what);
}

/// [`assert_one_ramp`], to `limit_us`.
fn assert_one_ramp_within(
    project: &Project,
    picture_id: &str,
    sound_id: &str,
    limit_us: i64,
    what: &str,
) {
    let (picture, sound) = (clip(project, picture_id), clip(project, sound_id));
    let media = |clip: &Clip| {
        let media = clip.source.as_ref().unwrap();
        (media.in_point_us, media.out_point_us)
    };
    let from = media(picture).0.max(media(sound).0);
    let to = media(picture).1.min(media(sound).1);
    assert!(from < to, "{what}");
    for i in 0..=40 {
        let at_us = from + (to - from) * i / 40;
        let off_us = picture.timeline_at(at_us).unwrap() - sound.timeline_at(at_us).unwrap();
        assert!(
            off_us.abs() <= limit_us,
            "{what}: {off_us} us off at {at_us}"
        );
    }
}

/// `clip_ids`, each with the speed that `change` makes of its own, as the Speed tab changes them.
fn change_each(project: &Project, clip_ids: &[&str], change: impl Fn(&Speed) -> Speed) -> Project {
    let speeds = clip_ids
        .iter()
        .map(|id| (id.to_string(), change(&clip(project, id).speed)));
    apply_and_check_inverse(SetSpeeds::new(speeds.collect()), project)
}

/// One of a Custom ramp's three speeds, for [`change_each`].
fn slider(index: usize, value: f32) -> impl Fn(&Speed) -> Speed {
    move |own| {
        let mut custom = own.custom.clone();
        custom.get_or_insert(SpeedCurve::CUSTOM_DEFAULT.to_vec())[index] = value;
        Speed {
            custom,
            ..own.clone()
        }
    }
}

/// Reverse switched on or off, for [`change_each`].
fn turned(reverse: bool) -> impl Fn(&Speed) -> Speed {
    move |own| Speed {
        reverse,
        ..own.clone()
    }
}

/// Two ramps, so the picture and the sound come apart.
fn hero_and_montage(picture_id: &str, sound_id: &str) -> SetSpeeds {
    SetSpeeds::new(vec![
        (picture_id.into(), ramp("hero")),
        (sound_id.into(), ramp("montage")),
    ])
}

/// The picture gets what it gets alone, and plays every moment with its sound.
#[test]
fn a_sound_takes_the_ramp_of_its_picture() {
    for (start_s, end_s) in CUTS {
        for name in RAMPS {
            let what = format!("{start_s} to {end_s}, {name}");
            let project = cut_apart(start_s, end_s);
            let ramped = at_speed(&project, &["c", "d"], ramp(name));
            assert_one_ramp(&ramped, "c", "d", &what);
            let alone = SetSpeed::new("c", ramp(name)).apply(&project).unwrap();
            assert_eq!(clip(&alone, "c"), clip(&ramped, "c"), "{what}");
            if end_s == 10.0 {
                let end = |id| clip(&ramped, id).end_us();
                assert_eq!(end("c"), end("d"), "{what}");
            }
        }
    }
    assert_eq!(
        vec![("c", 5.0, 12.11206), ("d", 4.5, 12.11206)],
        spans(&at_speed(&cut_apart(4.5, 10.0), &["c", "d"], ramp("hero")))
    );
}

/// Beside its picture a sound plays at the first and at the last speed of the ramp. The slow motion
/// stays in the picture, however long the sound is.
#[test]
fn a_ramp_goes_on_beside_its_picture() {
    let c = playing("c", ClipType::Video, "m1", 5.0, 7.0, 11.0);
    let d = playing("d", ClipType::Audio, "m1", 4.0, 20.0, 10.0);
    let project = timeline(vec![vec![c], vec![d]], &[&["c", "d"]]);
    for (name, lead_us, tail_us) in [
        ("hero", SEC, 13 * SEC),
        ("flash_in", SEC / 4, 13 * SEC),
        ("flash_out", SEC, 13 * SEC / 4),
    ] {
        let ramped = at_speed(&project, &["c", "d"], ramp(name));
        let (c, d) = (clip(&ramped, "c"), clip(&ramped, "d"));
        assert_eq!(
            (lead_us, tail_us),
            (c.start_us - d.start_us, d.end_us() - c.end_us()),
            "{name}"
        );
        assert_one_ramp(&ramped, "c", "d", name);
        let alone = SetSpeed::new("c", ramp(name)).apply(&project).unwrap();
        assert_eq!(clip(&alone, "c"), c, "{name}");
    }
}

/// Each change takes the clips from where the one before it left them: the sound's part of the ramp
/// is counted again, also for the other end of it after Reverse.
#[test]
fn a_ramp_changed_in_turn_stays_the_pictures() {
    type Change = Box<dyn Fn(&Speed) -> Speed>;
    let flash_in = |own: &Speed| Speed {
        reverse: own.reverse,
        ..ramp("flash_in")
    };
    let changes: [(&str, Change); 8] = [
        ("custom", Box::new(|_| ramp(SpeedCurve::CUSTOM))),
        ("start 3x", Box::new(slider(0, 3.0))),
        ("reversed", Box::new(turned(true))),
        ("middle 0.25x", Box::new(slider(1, 0.25))),
        ("end 2x", Box::new(slider(2, 2.0))),
        ("flash in", Box::new(flash_in)),
        ("forwards", Box::new(turned(false))),
        ("hero", Box::new(|_| ramp("hero"))),
    ];
    for (start_s, end_s) in CUTS {
        let project = cut_apart(start_s, end_s);
        let mut now = project.clone();
        for (name, change) in &changes {
            now = change_each(&now, &["c", "d"], change);
            assert_one_ramp(&now, "c", "d", &format!("{start_s} to {end_s}, {name}"));
        }
        assert_eq!(now, at_speed(&now, &["c", "d"], ramp("hero")), "once more");
        let back = at_speed(&now, &["c", "d"], rate(1.0));
        assert_eq!(spans(&project), spans(&back));
    }
}

/// What the sound led by lasts half a second at the end of Flash in, not an eighth at its start. The
/// picture keeps its place and its length.
#[test]
fn a_lead_plays_at_the_other_end_of_a_reversed_ramp() {
    let ramped = at_speed(&cut_apart(4.5, 10.0), &["c", "d"], ramp("flash_in"));
    let back = change_each(&ramped, &["c", "d"], turned(true));
    let place = |project, id| {
        let clip = clip(project, id);
        (clip.start_us, clip.end_us())
    };
    let (start, end) = place(&ramped, "c");
    assert_eq!((start - SEC / 8, end), place(&ramped, "d"));
    assert_eq!((start, end), place(&back, "c"));
    assert_eq!((start, end + SEC / 2), place(&back, "d"));
    assert_one_ramp(&back, "c", "d", "reversed");
    assert_eq!(ramped, change_each(&back, &["c", "d"], turned(false)));
}

/// Reversed, the lead of "d" needs room behind it, where "f" is: "e" would have to wait, so nothing
/// moves, and "d" keeps its own part of the ramp with its length.
#[test]
fn a_reversed_ramp_moves_no_picture() {
    let project = without(&interview(0.5), "title");
    let ramped = at_speed(&project, &["a", "b", "c", "d"], ramp("flash_in"));
    let back = change_each(&ramped, &["c", "d"], turned(true));
    assert_eq!(spans(&ramped), spans(&back));
    let part = |project| {
        let speed = &clip(project, "d").speed;
        (speed.ramp_from, speed.ramp_to)
    };
    assert_eq!((-0.1, 1.0), part(&ramped));
    assert_eq!(part(&ramped), part(&back));
    assert_eq!(ramped, change_each(&back, &["c", "d"], turned(false)));
}

/// Each part of a split sound plays its own part of the ramp, and they still meet.
#[test]
fn the_parts_of_a_split_sound_play_one_ramp() {
    let project = timeline(
        vec![
            vec![playing("c", ClipType::Video, "m1", 5.0, 10.0, 11.0)],
            vec![
                playing("d1", ClipType::Audio, "m1", 4.5, 7.0, 10.5),
                playing("d2", ClipType::Audio, "m1", 7.0, 10.0, 13.0),
            ],
        ],
        &[&["c", "d1", "d2"]],
    );
    for name in RAMPS {
        let ramped = at_speed(&project, &["c", "d1", "d2"], ramp(name));
        assert_one_ramp(&ramped, "c", "d1", name);
        assert_one_ramp(&ramped, "c", "d2", name);
        let (d1, d2) = (clip(&ramped, "d1"), clip(&ramped, "d2"));
        let gap_us = d2.start_us - d1.end_us();
        assert!((0..=1).contains(&gap_us), "{name}: {gap_us} us");
        assert_eq!(clip(&ramped, "c").end_us(), d2.end_us(), "{name}");
    }
}

/// A sound in step with a part of a ramp gets exactly that part: with another rounding of it, the
/// two would not be in step any more.
#[test]
fn a_part_of_a_ramp_stays_in_step() {
    let custom = at_speed(&cut_apart(5.0, 10.0), &["c", "d"], ramp(SpeedCurve::CUSTOM));
    let length_us = clip(&custom, "c").duration_us;
    for i in 1..20 {
        let (split, _) = split_at(&custom, &["c"], 5 * SEC + length_us * i / 20);
        for pair in [["c", "d"], ["right", "right-2"]] {
            let slow = change_each(&split, &pair, slider(1, 0.25));
            let back = change_each(&slow, &pair, turned(true));
            for now in [&slow, &back] {
                let [seen, heard] = pair.map(|id| {
                    let clip = clip(now, id);
                    (clip.start_us, clip.duration_us, &clip.speed)
                });
                assert_eq!(seen, heard, "{pair:?}, cut {i} of 20");
            }
        }
    }
}

/// A picture on a ramp trimmed outwards on its own is as long as its media plays and stays in sync
/// with its sound (#291), from where it stood and back over what a trim inwards took.
#[test]
fn a_ramp_trimmed_outwards_stays_in_sync() {
    // Media is rounded to a microsecond, half of one is 5 us on the timeline at 0.1x, and every
    // clip here is trimmed twice.
    const LIMIT_US: i64 = 10;
    for name in RAMPS {
        for reverse in [false, true] {
            let speed = Speed {
                reverse,
                ..ramp(name)
            };
            let ramped = at_speed(&cut_apart(5.0, 10.0), &["c", "d"], speed);
            let whole = clip(&ramped, "c");
            for (edge, old_us, inwards) in [
                (Edge::Start, whole.start_us, 1),
                (Edge::End, whole.end_us(), -1),
            ] {
                for percent in [0, 10, 40, 80] {
                    let cut_us = old_us + inwards * whole.duration_us * percent / 100;
                    let trimmed = TrimClip::new("c", edge, cut_us).apply(&ramped).unwrap();
                    for to_us in [
                        (cut_us + old_us) / 2,
                        old_us,
                        old_us - inwards * SEC / 2,
                        old_us - inwards * 2 * SEC,
                    ] {
                        let what = format!(
                            "{name}, reverse {reverse}, {edge:?} in by {percent} % then to {to_us}"
                        );
                        let edited = TrimClip::new("c", edge, to_us).apply(&trimmed).unwrap();
                        let c = clip(&edited, "c");
                        let media = c.source.as_ref().unwrap();
                        let span_us = media.out_point_us - media.in_point_us;
                        let plays_us = SpeedCurve::timeline_duration(&c.speed, span_us);
                        let off_us = c.duration_us - plays_us;
                        assert!(
                            off_us.abs() <= LIMIT_US,
                            "{what}: {off_us} us longer than its media"
                        );
                        assert_one_ramp_within(&edited, "c", "d", LIMIT_US, &what);
                    }
                }
            }
        }
    }
}

/// 0.5x, 1.5x, 2x, 4x and every ramp, forwards and reversed.
fn every_speed() -> Vec<Speed> {
    let speeds = [0.5, 1.5, 2.0, 4.0].map(rate).into_iter();
    speeds
        .chain(RAMPS.map(ramp))
        .flat_map(|speed| {
            [false, true].map(|reverse| Speed {
                reverse,
                ..speed.clone()
            })
        })
        .collect()
}

/// `clip_id` trimmed in by 10, 30 and 70 % at each edge, and the edge dragged back to `short_us`
/// before where it was: each project, with what was trimmed.
fn in_and_back(project: &Project, clip_id: &str, short_us: i64) -> Vec<(String, Project)> {
    let whole = clip(project, clip_id);
    let edges = [
        (Edge::Start, whole.start_us, 1),
        (Edge::End, whole.end_us(), -1),
    ];
    edges
        .into_iter()
        .flat_map(|(edge, old_us, inwards)| {
            [10, 30, 70].map(|percent| {
                let cut_us = old_us + inwards * whole.duration_us * percent / 100;
                let trimmed = TrimClip::new(clip_id, edge, cut_us).apply(project).unwrap();
                let back = TrimClip::new(clip_id, edge, old_us + inwards * short_us)
                    .apply(&trimmed)
                    .unwrap();
                (format!("{edge:?} in by {percent} %"), back)
            })
        })
        .collect()
}

/// Both clips of `pair` play at `speed`, from the same start and as long as each other.
fn assert_both_at(project: &Project, pair: [&str; 2], speed: &Speed, what: &str) {
    let [a, b] = pair.map(|id| clip(project, id));
    assert_eq!((speed, speed), (&a.speed, &b.speed), "{what}");
    assert_eq!(
        (a.start_us, a.duration_us),
        (b.start_us, b.duration_us),
        "{what}"
    );
}

/// A picture trimmed in and dragged back to where it was is in step with its sound again (#298),
/// though its media can be some microseconds off the sound's then: a speed change of either one
/// reaches both. Stopped 10 ms short of the old edge, it is a J or L cut.
#[test]
fn a_picture_trimmed_back_is_in_step_with_its_sound() {
    for length_us in (5 * SEC..=5 * SEC + 7).chain([1_234_567, 9_876_543]) {
        let mut whole = cut_apart(5.0, 10.0);
        for id in ["c", "d"] {
            let mut part = clip(&whole, id).clone();
            part.duration_us = length_us;
            let media = part.source.as_mut().unwrap();
            media.out_point_us = media.in_point_us + length_us;
            whole = whole.replace_clip(&part);
        }
        for speed in every_speed() {
            let sped = at_speed(&whole, &["c", "d"], speed.clone());
            for (trim, back) in in_and_back(&sped, "c", 0) {
                let what = format!("{speed:?}, {length_us} us, {trim}");
                for [first, second] in [["c", "d"], ["d", "c"]] {
                    let slow = SetSpeed::new(first, rate(0.25)).apply(&back).unwrap();
                    assert_both_at(&slow, ["c", "d"], &rate(0.25), &what);
                    let fast = SetSpeed::new(second, rate(1.25)).apply(&slow).unwrap();
                    assert_both_at(&fast, ["c", "d"], &rate(1.25), &what);
                }
            }
            for (trim, short) in in_and_back(&sped, "c", 10_000) {
                let slow = SetSpeed::new("c", rate(0.25)).apply(&short).unwrap();
                let what = format!("{speed:?}, {length_us} us, {trim}, 10 ms short");
                assert_eq!(clip(&sped, "d").speed, clip(&slow, "d").speed, "{what}");
            }
        }
    }
}

/// Sounds that last as long as their picture, from the same start, and play something else: the
/// other half of a ramp, the other way round, or another second of the file.
#[test]
fn a_sound_that_plays_something_else_is_not_in_step() {
    let half = |ramp_from, ramp_to| Speed {
        ramp_from,
        ramp_to,
        ..ramp("hero")
    };
    let back = |speed| Speed {
        reverse: true,
        ..speed
    };
    for (seen, heard, heard_from_us) in [
        (half(0.0, 0.5), half(0.5, 1.0), 11 * SEC),
        (ramp("bullet"), back(ramp("bullet")), 11 * SEC),
        (rate(2.0), back(rate(2.0)), 11 * SEC),
        (Speed::default(), Speed::default(), 12 * SEC),
    ] {
        let what = format!("{seen:?} and {heard:?} from {heard_from_us}");
        let lasts_us = SpeedCurve::timeline_duration(&seen, 5 * SEC);
        let heard_us = SpeedCurve::timeline_duration(&heard, 5 * SEC);
        assert_eq!(lasts_us, heard_us, "{what}");
        let mut project = cut_apart(5.0, 10.0);
        for (id, speed, from_us) in [("c", &seen, 11 * SEC), ("d", &heard, heard_from_us)] {
            let mut part = clip(&project, id).clone();
            part.speed = speed.clone();
            part.duration_us = lasts_us;
            part.source = Some(MediaRef::new("m1", from_us, from_us + 5 * SEC));
            project = project.replace_clip(&part);
        }
        let slow = SetSpeed::new("c", rate(0.25)).apply(&project).unwrap();
        assert_eq!(heard, clip(&slow, "d").speed, "{what}");
    }
}

/// Reverse still moves no picture (#283) after a picture was trimmed back: its sound takes its part
/// of the ramp then, a rounding off the sound's own (#298).
#[test]
fn a_picture_trimmed_back_moves_no_other_one_at_reverse() {
    let project = without(&interview(0.5), "title");
    for name in RAMPS {
        let all = ["a", "b", "c", "d", "e", "f"];
        let ramped = change_each(&project, &all, |_| ramp(name));
        for (trim, back) in in_and_back(&ramped, "e", 0) {
            for clip_ids in [
                &["c", "d", "e", "f"][..],
                &["c", "d", "e"],
                &["c", "d", "f"],
            ] {
                let what = format!("{name}, {trim}, reverse of {clip_ids:?}");
                let reversed = change_each(&back, clip_ids, turned(true));
                assert_eq!(spans(&back), spans(&reversed), "{what}");
                for id in ["e", "f"] {
                    assert!(clip(&reversed, id).speed.reverse, "{what}: {id}");
                }
            }
        }
    }
}

/// The parts of a J or L cut that start and end together are in step, though the split can leave
/// their media 1 or 2 us apart (#298).
#[test]
fn the_parts_of_a_j_cut_are_in_step() {
    for speed in every_speed() {
        for (start_s, end_s) in [(4.5, 10.0), (5.0, 10.5)] {
            let sped = at_speed(&cut_apart(start_s, end_s), &["c", "d"], speed.clone());
            let picture = clip(&sped, "c");
            // The sound sticks out of the left parts or of the right ones.
            let pair = if (start_s < 5.0) != speed.reverse {
                ["right", "right-2"]
            } else {
                ["c", "d"]
            };
            for tenth in 1..10 {
                let at_us = picture.start_us + picture.duration_us * tenth / 10 + 7;
                let (split, _) = split_at(&sped, &["c"], at_us);
                let what = format!("{speed:?}, {start_s} to {end_s}, cut {tenth} of 10");
                for changed in pair {
                    let slow = SetSpeed::new(changed, rate(0.25)).apply(&split).unwrap();
                    assert_both_at(&slow, pair, &rate(0.25), &what);
                }
            }
        }
    }
}

/// A freeze frame holds a picture trimmed back with its sound: the rest of the sound's layer waits
/// (#298).
#[test]
fn a_freeze_frame_of_a_picture_trimmed_back_holds_what_follows_its_sound() {
    for speed in every_speed() {
        let mut sped = at_speed(&cut_apart(5.0, 10.0), &["c", "d"], speed.clone());
        let after_us = clip(&sped, "d").end_us();
        sped.layers[1].clips.push(Arc::new(music("song", after_us)));
        for (trim, back) in in_and_back(&sped, "c", 0) {
            let what = format!("{speed:?}, {trim}");
            let picture = clip(&back, "c");
            let middle_us = picture.start_us + picture.duration_us / 2;
            let frozen = FreezeFrame::new("c", middle_us).apply(&back).expect(&what);
            assert_eq!(after_us + 2 * SEC, clip(&frozen, "song").start_us, "{what}");
        }
    }
}

/// Every ramp, forwards and reversed.
fn every_ramp() -> Vec<Speed> {
    let speeds = every_speed().into_iter();
    speeds.filter(|speed| speed.ramp.is_some()).collect()
}

/// "c" and its sound "d" ([`cut_apart`]), both playing `media` of a file of `file_us`, from
/// 1,000 s, so that there is room in front.
fn in_a_file(media: MediaRef, file_us: i64) -> Project {
    let mut project = cut_apart(5.0, 10.0);
    project.media[0].duration_us = file_us;
    for id in ["c", "d"] {
        let mut part = clip(&project, id).clone();
        part.start_us = 1_000 * SEC;
        part.duration_us = media.out_point_us - media.in_point_us;
        part.source = Some(media.clone());
        project = project.replace_clip(&part);
    }
    project
}

/// Gives `check` every ramp, forwards and reversed, on a clip that plays its whole file with its
/// sound detached: files of `seconds`, and of a length that rounds otherwise.
fn for_whole_files(seconds: &[i64], check: impl Fn(&Project, &str)) {
    for file_us in seconds.iter().flat_map(|s| [s * SEC, s * SEC + 23_757]) {
        for speed in every_ramp() {
            let file = in_a_file(MediaRef::new("m1", 0, file_us), file_us);
            let sped = SetSpeed::new("c", speed.clone()).apply(&file).unwrap();
            check(&sped, &format!("{speed:?}, {file_us} us"));
        }
    }
}

/// The edges of `clip`, where each is, and which way is inwards.
fn edges(clip: &Clip) -> [(Edge, i64, i64); 2] {
    [
        (Edge::Start, clip.start_us, 1),
        (Edge::End, clip.end_us(), -1),
    ]
}

/// "c" after `trims`, one after the other.
fn trimmed(project: &Project, trims: &[(Edge, i64)], what: &str) -> Project {
    trims.iter().fold(project.clone(), |now, &(edge, to_us)| {
        TrimClip::new("c", edge, to_us).apply(&now).expect(what)
    })
}

/// `back` has "c" where `old` has it, playing the same media to 50 us.
fn assert_back(old: &Project, back: &Project, what: &str) {
    let (was, now) = (clip(old, "c"), clip(back, "c"));
    assert_eq!(
        (was.start_us, was.duration_us),
        (now.start_us, now.duration_us),
        "{what}"
    );
    let media = was.source.as_ref().unwrap();
    let seen = now.source.as_ref().unwrap();
    assert!(
        (media.in_point_us - seen.in_point_us).abs() <= 50
            && (media.out_point_us - seen.out_point_us).abs() <= 50,
        "{what}: {media:?} vs {seen:?}"
    );
}

/// [`assert_back`], and a speed change on the picture still takes its sound along.
fn assert_back_in_step(old: &Project, back: &Project, what: &str) {
    assert_back(old, back, what);
    let slow = SetSpeed::new("c", rate(0.25)).apply(back).unwrap();
    assert_eq!(rate(0.25), clip(&slow, "d").speed, "{what}");
}

/// "c" is as long as its media plays, and plays every moment when "d" does.
fn assert_ramp_in_sync(project: &Project, what: &str) {
    let (picture, sound) = (clip(project, "c"), clip(project, "d"));
    let media = picture.source.as_ref().unwrap();
    let span_us = media.out_point_us - media.in_point_us;
    let off_us = picture.duration_us - SpeedCurve::timeline_duration(&picture.speed, span_us);
    assert!(
        off_us.abs() <= 5,
        "{what}: {off_us} us longer than its media"
    );
    let from = picture.start_us.max(sound.start_us);
    let to = picture.end_us().min(sound.end_us());
    for at_us in (from..=to).step_by(100_000) {
        let seen = picture.media_time_at(at_us - picture.start_us).unwrap();
        let heard = sound.media_time_at(at_us - sound.start_us).unwrap();
        assert!(
            (seen - heard).abs() <= 10,
            "{what} at {at_us}: {seen} vs {heard}"
        );
    }
}

/// The lengths a clip is cut down to: about one frame, and two seconds.
const PIECES: [i64; 2] = [34_000, 2 * SEC];

/// A long clip on a ramp cut down to about a frame and dragged back gets its media again (#301).
#[test]
fn a_long_clip_trimmed_to_a_sliver_gets_its_media_back() {
    for_whole_files(&[20, 600, 3_600], |sped, file| {
        let old = clip(sped, "c");
        for (edge, old_us, inwards) in edges(old) {
            for piece in PIECES {
                let what = format!("{file}, {edge:?} in to {piece} us");
                let cut_us = old_us + inwards * (old.duration_us - piece);
                let back = trimmed(sped, &[(edge, cut_us), (edge, old_us)], &what);
                assert_back_in_step(sped, &back, &what);
            }
        }
    });
}

#[test]
fn a_long_clip_trimmed_to_a_piece_of_its_middle_gets_its_media_back() {
    for_whole_files(&[20, 600, 3_600], |sped, file| {
        let old = clip(sped, "c");
        for percent in [30, 60] {
            for piece in PIECES {
                let what = format!("{file}, {piece} us from {percent} %");
                let from_us = old.start_us + old.duration_us * percent / 100;
                let trims = [
                    (Edge::Start, from_us),
                    (Edge::End, from_us + piece),
                    (Edge::Start, old.start_us),
                    (Edge::End, old.end_us()),
                ];
                assert_back_in_step(sped, &trimmed(sped, &trims, &what), &what);
            }
        }
    });
}

#[test]
fn a_clip_trimmed_in_and_out_over_and_over_gets_its_media_back() {
    for_whole_files(&[5, 20, 600], |sped, file| {
        let old = clip(sped, "c");
        for (edge, old_us, inwards) in edges(old) {
            let what = format!("{file}, {edge:?} in and out");
            let sliver_us = old_us + inwards * (old.duration_us - PIECES[0]);
            let middle_us = old_us + inwards * old.duration_us / 2;
            let mut trims = [(edge, sliver_us), (edge, middle_us)].repeat(5);
            trims.extend([(edge, sliver_us), (edge, old_us)]);
            assert_back_in_step(sped, &trimmed(sped, &trims, &what), &what);
        }
    });
}

/// A clip trimmed outwards to its whole file has a part of the ramp far past 0 and 1.
#[test]
fn a_clip_that_outgrew_its_ramp_gets_its_media_back() {
    let file_us = 20 * SEC + 23_757;
    let part = MediaRef::new("m1", 8 * SEC, 13 * SEC);
    for speed in every_ramp() {
        let project = in_a_file(part.clone(), file_us);
        let ramped = SetSpeed::new("c", speed.clone()).apply(&project).unwrap();
        // Where the file's ends play; a reversed clip plays its last moment first.
        let mut ends = [0, file_us].map(|us| clip(&ramped, "c").timeline_at(us).unwrap());
        ends.sort_unstable();
        let what = format!("{speed:?}");
        let trims = [(Edge::Start, ends[0]), (Edge::End, ends[1])];
        let grown = trimmed(&ramped, &trims, &what);
        let old = clip(&grown, "c");
        let media = old.source.as_ref().unwrap();
        assert!((0..=5).contains(&media.in_point_us), "{what}: {media:?}");
        assert!(
            (file_us - 5..=file_us).contains(&media.out_point_us),
            "{what}: {media:?}"
        );
        for (edge, old_us, inwards) in edges(old) {
            let what = format!("{speed:?}, {edge:?}");
            let sliver_us = old_us + inwards * (old.duration_us - PIECES[0]);
            let back = trimmed(&grown, &[(edge, sliver_us), (edge, old_us)], &what);
            assert_back(&grown, &back, &what);
            assert_ramp_in_sync(&back, &what);
            assert_eq!(Some(&part), clip(&back, "d").source.as_ref(), "{what}");
        }
    }
}

/// A short piece at an end of its file, trimmed at that end and put back, can come out some
/// microseconds past the file. The other edge still finds all the way back (#301).
#[test]
fn a_piece_at_an_end_of_its_file_gets_its_media_back() {
    for_whole_files(&[20, 600, 3_600], |sped, file| {
        let [start, end] = edges(clip(sped, "c"));
        for ((far, far_us, _), (near, near_us, inwards)) in [(end, start), (start, end)] {
            // Only some lengths meet the rounding.
            for piece in [60_000, 61_237, 62_474, 63_711, 64_948] {
                let what = format!("{file}, {piece} us at the {near:?}");
                let cut_us = near_us + inwards * piece;
                let trims = [
                    (far, cut_us),
                    (near, cut_us - inwards * PIECES[0]),
                    (near, near_us),
                    (far, far_us),
                ];
                assert_back_in_step(sped, &trimmed(sped, &trims, &what), &what);
            }
        }
    });
}

/// An edge dragged a little past the file lands on its end, and the ramp stays over the file.
#[test]
fn a_drag_just_past_the_file_keeps_the_ramp_on_it() {
    for file_us in [20 * SEC, 20 * SEC + 23_757] {
        for speed in every_ramp() {
            let media = MediaRef::new("m1", 0, file_us);
            let file = in_a_file(media.clone(), file_us);
            let sped = SetSpeed::new("c", speed.clone()).apply(&file).unwrap();
            for (edge, old_us, inwards) in edges(clip(&sped, "c")) {
                let what = format!("{speed:?}, {file_us} us, {edge:?}");
                let dragged = trimmed(&sped, &[(edge, old_us - inwards * 20)], &what);
                let picture = clip(&dragged, "c");
                assert_eq!(Some(&media), picture.source.as_ref(), "{what}");
                let (from, to) = (picture.speed.ramp_from, picture.speed.ramp_to);
                assert!(
                    from.abs() <= 1e-9 && (to - 1.0).abs() <= 1e-9,
                    "{what}: {from} to {to}"
                );
            }
        }
    }
}

/// A sound that sticks out of its picture plays a part of the ramp below 0 or above 1. Put back
/// where it is, an edge changes no digit of it: an undo step that does nothing would take Redo.
#[test]
fn an_edge_put_back_where_it_is_changes_nothing() {
    for name in RAMPS {
        for times in 1..=20 {
            let by_s = f64::from(times) * 0.0137;
            for (start_s, end_s) in [(5.0 - by_s, 10.0), (5.0, 10.0 + by_s)] {
                let ramped = at_speed(&cut_apart(start_s, end_s), &["c", "d"], ramp(name));
                for id in ["c", "d"] {
                    for (edge, at_us, _) in edges(clip(&ramped, id)) {
                        let put_back = TrimClip::new(id, edge, at_us).apply(&ramped).unwrap();
                        let what = format!("{name}, {start_s} to {end_s}, {edge:?} of {id}");
                        assert_eq!(ramped, put_back, "{what}");
                    }
                }
            }
        }
    }
}

/// Two seconds are less than a thousandth of an hour's ramp. Reverse still counts the sound's part
/// of it to the last digit, so what it led by plays at the other end, at that end's speed.
#[test]
fn a_short_lead_of_a_long_ramp_plays_at_its_other_end() {
    let c = playing("c", ClipType::Video, "m1", 5.0, 3605.0, 10.0);
    let d = playing("d", ClipType::Audio, "m1", 3.0, 3605.0, 8.0);
    let project = timeline(vec![vec![c], vec![d]], &[&["c", "d"]]);
    let ramped = at_speed(&project, &["c", "d"], ramp("flash_in"));
    let back = change_each(&ramped, &["c", "d"], turned(true));
    // How long the sound plays before its picture, and after it.
    let beside = |project| {
        let (c, d) = (clip(project, "c"), clip(project, "d"));
        (c.start_us - d.start_us, d.end_us() - c.end_us())
    };
    assert_eq!((SEC / 2, 0), beside(&ramped));
    assert_eq!((0, 2 * SEC), beside(&back));
}

/// Edit by text can leave a part shorter than the least length. Turned round, its sound gets no
/// longer than it.
#[test]
fn a_short_part_of_a_ramp_keeps_its_length_at_reverse() {
    let hero = at_speed(&cut_apart(5.0, 10.0), &["c", "d"], ramp("hero"));
    let part_us = 20_000;
    let range = 5 * SEC + part_us..=clip(&hero, "c").end_us();
    let cut = CutTimeRanges::new(vec![range]).apply(&hero).unwrap();
    assert!(part_us < MIN_CLIP_US);
    assert_eq!(vec![("c", 5.0, 5.02), ("d", 5.0, 5.02)], spans(&cut));
    let back = change_each(&cut, &["c", "d"], turned(true));
    assert_eq!(spans(&cut), spans(&back));
}

/// Two scenes cut on 30 fps frames: the pictures at `cut`, the sounds `roll` frames later (or
/// earlier), both up to `end`.
fn framed(cut: i64, end: i64, roll: i64) -> Project {
    let us = |frame: i64| (frame as f64 * SEC as f64 / 30.0).round() as i64;
    let scene = |id: &str, r#type, media_id: &str, from: i64, to: i64, picture: i64| {
        let in_point_us = 5 * SEC + us(from) - us(picture);
        let length_us = us(to) - us(from);
        Clip {
            source: Some(MediaRef::new(
                media_id,
                in_point_us,
                in_point_us + length_us,
            )),
            ..Clip::new(id, r#type, us(from), length_us)
        }
    };
    let (video, audio) = (ClipType::Video, ClipType::Audio);
    timeline(
        vec![
            vec![
                scene("a", video, "m1", 0, cut, 0),
                scene("c", video, "m2", cut, end, cut),
            ],
            vec![
                scene("b", audio, "m1", 0, cut + roll, 0),
                scene("d", audio, "m2", cut + roll, end, cut),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    )
}

/// Hero starts and ends at 1x, so sounds that met meet again. No picture waits for a microsecond that
/// a rounding made.
#[test]
fn a_ramp_keeps_pictures_end_to_end() {
    let every_id = ["a", "b", "c", "d"];
    for cut in (90..240).step_by(3) {
        for (length, roll) in [120, 150]
            .into_iter()
            .flat_map(|length| [-15, -10, -6, 6, 10, 15].map(|roll| (length, roll)))
        {
            let project = framed(cut, cut + length, roll);
            let ramped = change_each(&project, &every_id, |_| ramp("hero"));
            assert_eq!(
                clip(&ramped, "a").end_us(),
                clip(&ramped, "c").start_us,
                "cut {cut}, length {length}, roll {roll}"
            );
        }
    }
    let project = dissolved(&framed(90, 210, 15), 3.0);
    let ramped = change_each(&project, &every_id, |_| ramp("hero"));
    let cuts: Vec<i64> = ramped.transitions.iter().map(|t| t.cut_time_us).collect();
    assert_eq!(vec![clip(&ramped, "c").start_us], cuts);
}

/// The lead of "d" lasts a second at 0.5x, so "c" has to wait with its title. Where that is locked,
/// each clip keeps its start and gets a ramp of its own.
#[test]
fn a_ramp_is_not_refused_to_keep_a_sound_in_sync() {
    let slow_start = Speed {
        custom: Some(vec![0.5, 1.0, 1.0]),
        ..ramp(SpeedCurve::CUSTOM)
    };
    let project = interview(0.5);
    let ramped = at_speed(&project, &["c", "d"], slow_start.clone());
    let start = |project, id| clip(project, id).start_us;
    assert_eq!(5_500_000, start(&ramped, "c"));
    assert_eq!(4_500_000, start(&ramped, "d"));
    assert_one_ramp(&ramped, "c", "d", "not locked");

    let locked = project.update_layer("L3", |l| Layer { locked: true, ..l });
    let ramped = at_speed(&locked, &["c", "d"], slow_start);
    assert_eq!(5_000_000, start(&ramped, "c"));
    assert_eq!(4_500_000, start(&ramped, "d"));
    for id in ["c", "d"] {
        assert_whole_ramp(&ramped, id);
    }
}

fn assert_whole_ramp(project: &Project, id: &str) {
    let speed = &clip(project, id).speed;
    assert_eq!((0.0, 1.0), (speed.ramp_from, speed.ramp_to), "{id}");
}

/// Not in sync with "c", with a speed of its own, or changed alone: "d" has nothing to go on with.
#[test]
fn any_other_sound_gets_a_ramp_of_its_own() {
    let with = |media_id: &str, from_s: f64| {
        let c = playing("c", ClipType::Video, "m1", 5.0, 10.0, 11.0);
        let d = playing("d", ClipType::Audio, media_id, 4.5, 10.0, from_s);
        timeline(vec![vec![c], vec![d]], &[&["c", "d"]])
    };
    let in_sync = cut_apart(4.5, 10.0);
    for (ramped, why) in [
        (
            at_speed(&with("m1", 10.7), &["c", "d"], ramp("hero")),
            "0.2 s off",
        ),
        (
            at_speed(&with("m2", 10.5), &["c", "d"], ramp("hero")),
            "another media",
        ),
        (
            apply_and_check_inverse(hero_and_montage("c", "d"), &in_sync),
            "another ramp",
        ),
        (at_speed(&in_sync, &["d"], ramp("hero")), "alone"),
    ] {
        assert_eq!(4_500_000, clip(&ramped, "d").start_us, "{why}");
        assert_whole_ramp(&ramped, "d");
    }
}

/// The two parts of a shot get a ramp each, and their sound can go on with only one.
#[test]
fn a_sound_takes_the_ramp_of_the_picture_it_plays_under_longest() {
    let shot = timeline(
        vec![
            vec![
                playing("p1", ClipType::Video, "m1", 5.0, 7.0, 11.0),
                playing("p2", ClipType::Video, "m1", 7.0, 10.0, 13.0),
            ],
            vec![playing("s", ClipType::Audio, "m1", 5.0, 10.0, 11.0)],
        ],
        &[&["p1", "p2", "s"]],
    );
    let ramped = at_speed(&shot, &["p1", "p2", "s"], ramp("hero"));
    assert_one_ramp(&ramped, "p2", "s", "the longer one");
}

/// Most of "s" plays before "p1" ends, but its picture "p2" is behind "p1", and so is it.
#[test]
fn a_sound_with_a_long_lead_goes_with_its_picture() {
    let project = timeline(
        vec![
            vec![
                picture("p1", "m1", 0.0, 5.0),
                playing("p2", ClipType::Video, "m2", 5.0, 7.0, 4.0),
            ],
            vec![sound("s", "m2", 1.0, 7.0)],
        ],
        &[&["p1", "p2", "s"]],
    );
    assert_eq!(
        vec![("p1", 0.0, 2.5), ("p2", 2.5, 3.5), ("s", 0.5, 3.5)],
        spans(&at_speed(&project, &["p1", "p2", "s"], rate(2.0)))
    );
}

/// The title starts "p3", where the sound of "p2" still runs on. That sound does not part it from
/// "p3".
#[test]
fn a_title_under_an_l_cut_goes_with_its_picture() {
    let title = Clip {
        text: Some(TextSpec::new("Title")),
        ..Clip::new("title", ClipType::Text, 8 * SEC, SEC)
    };
    let project = timeline(
        vec![
            vec![
                picture("p1", "m1", 0.0, 4.0),
                picture("p2", "m2", 4.0, 8.0),
                picture("p3", "m3", 8.0, 12.0),
            ],
            vec![sound("s2", "m2", 4.0, 9.0)],
            vec![title],
        ],
        &[&["p1", "p2", "p3", "s2", "title"]],
    );
    assert_eq!(
        vec![
            ("p1", 0.0, 2.0),
            ("p2", 2.0, 4.0),
            ("p3", 4.0, 8.0),
            ("s2", 2.0, 4.5),
            ("title", 4.0, 5.0),
        ],
        spans(&at_speed(&project, &["p1", "p2", "s2"], rate(2.0)))
    );
}

/// "d1" and "d2" are the sound of "c", split. They don't push each other, and reversed they
/// change places: then "d1" ends last, and the scene behind waits for it.
#[test]
fn the_parts_of_a_split_sound_go_with_their_picture() {
    let project = timeline(
        vec![
            vec![
                picture("x", "m2", 0.0, 5.0),
                playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0),
                picture("y", "m3", 10.0, 15.0),
            ],
            vec![
                playing("d1", ClipType::Audio, "m1", 4.5, 7.0, 0.5),
                playing("d2", ClipType::Audio, "m1", 7.0, 10.0, 3.0),
                sound("z", "m3", 10.0, 15.0),
            ],
        ],
        &[&["c", "d1", "d2"], &["y", "z"]],
    );
    let picked = ["x", "c", "d1", "d2"];
    assert_eq!(
        vec![
            ("x", 0.0, 2.5),
            ("c", 2.5, 5.0),
            ("y", 5.0, 10.0),
            ("d1", 2.25, 3.5),
            ("d2", 3.5, 5.0),
            ("z", 5.0, 10.0),
        ],
        spans(&at_speed(&project, &picked, rate(2.0)))
    );
    let fast_back = Speed {
        rate: 2.0,
        ..reversed()
    };
    let back = at_speed(&project, &picked, fast_back);
    assert_eq!(
        vec![
            ("x", 0.0, 2.5),
            ("c", 2.5, 5.0),
            ("y", 5.25, 10.25),
            ("d2", 2.5, 4.0),
            ("d1", 4.0, 5.25),
            ("z", 5.25, 10.25),
        ],
        spans(&back)
    );
    assert_in_sync(&back, "c", "d2", 3 * SEC);
    assert_in_sync(&back, "c", "d1", 4 * SEC + SEC / 2);
}

/// No clip of the talk changes its length, so none has to move: a part on top of another one is
/// no reason to refuse Reverse.
#[test]
fn a_talk_saved_with_a_part_on_top_can_be_reversed() {
    let saved = talk_saved_on_top();
    for picked in [&["p1"][..], &["p2"], &["p1", "p2", "p3"]] {
        let speeds = picked.iter().map(|id| {
            let speed = Speed {
                reverse: true,
                ..clip(&saved, id).speed.clone()
            };
            (id.to_string(), speed)
        });
        let back = apply_and_check_inverse(SetSpeeds::new(speeds.collect()), &saved);
        assert_eq!(spans(&saved), spans(&back), "{picked:?}");
        for id in ["p1", "p2", "p3"] {
            assert_eq!(picked.contains(&id), clip(&back, id).speed.reverse, "{id}");
        }
    }
}

// A gap on another layer doesn't hold a picture back when a changed clip is in front of the
// picture on its own layer (#283).

fn title(id: &str, start_s: f64, end_s: f64) -> Clip {
    let us = |s: f64| (s * SEC as f64).round() as i64;
    Clip {
        text: Some(TextSpec::new("Title")),
        ..Clip::new(id, ClipType::Text, us(start_s), us(end_s - start_s))
    }
}

/// `project` with a transition on the cut of L1 at `at_s`.
fn dissolved(project: &Project, at_s: f64) -> Project {
    let at_us = (at_s * SEC as f64).round() as i64;
    let dissolve = SetTransition::new("L1", at_us, Some("dissolve"));
    dissolve.apply(project).unwrap()
}

/// `picked` at `speed`, as [`at_speed`] checks it, and once more with a transition on the cut of L1
/// at `from_s`: after the change and after redo it is at `to_s`, after undo at `from_s`.
fn at_speed_with_cut(
    project: &Project,
    (from_s, to_s): (f64, f64),
    picked: &[&str],
    speed: Speed,
) -> Project {
    let plain = at_speed(project, picked, speed.clone());
    let picked: Vec<String> = picked.iter().map(|id| id.to_string()).collect();
    let before = dissolved(project, from_s);
    let edited = apply_and_check_inverse(all_at(&picked, &speed), &before);
    assert_eq!(spans(&plain), spans(&edited));
    assert_eq!(dissolved(&plain, to_s).cuts(), edited.cuts());
    let cuts: Vec<f64> = edited
        .transitions
        .iter()
        .map(|t| t.cut_time_us as f64 / SEC as f64)
        .collect();
    assert_eq!(vec![to_s], cuts);
    plain
}

/// Two scenes end to end. The sound "b" of the first one was trimmed at its end, and `d` is the
/// sound of the second one.
fn paused(d: Clip) -> Project {
    timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("c", "m2", 5.0, 10.0)],
            vec![sound("b", "m1", 0.0, 4.8), d],
        ],
        &[&["a", "b"], &["c", "d"]],
    )
}

/// Three scenes end to end. "m" has its sound in it, so its whole length is a gap between the
/// sounds of the others.
fn sound_inside() -> Project {
    timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                picture("m", "m3", 5.0, 13.0),
                picture("c", "m2", 13.0, 18.0),
            ],
            vec![sound("b", "m1", 0.0, 5.0), sound("d", "m2", 13.0, 18.0)],
        ],
        &[&["a", "b"], &["c", "d"]],
    )
}

/// Two scenes end to end, with a gap of 0.1 s between their sounds and a J cut of 0.2 s behind it.
fn paused_j_cut() -> Project {
    timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
            ],
            vec![
                sound("b", "m1", 0.0, 4.7),
                playing("d", ClipType::Audio, "m2", 4.8, 10.0, 0.8),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    )
}

#[test]
fn a_pause_between_two_sounds_does_not_part_their_pictures() {
    let project = paused(sound("d", "m2", 5.0, 10.0));
    for (speed, cut, end, pause) in [
        (2.0, 2.5, 5.0, 2.4),
        (4.0, 1.25, 2.5, 1.2),
        (0.5, 10.0, 20.0, 9.6),
    ] {
        let picked = ["a", "b", "c", "d"];
        let edited = at_speed_with_cut(&project, (5.0, cut), &picked, rate(speed));
        assert_eq!(
            vec![
                ("a", 0.0, cut),
                ("c", cut, end),
                ("b", 0.0, pause),
                ("d", cut, end),
            ],
            spans(&edited),
            "{speed}"
        );
    }
}

#[test]
fn a_scene_that_keeps_its_speed_stays_behind_a_faster_one() {
    let project = paused(sound("d", "m2", 5.0, 10.0));
    let fast = at_speed_with_cut(&project, (5.0, 2.5), &["a", "b"], rate(2.0));
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.5, 7.5),
            ("b", 0.0, 2.4),
            ("d", 2.5, 7.5),
        ],
        spans(&fast)
    );
    // Trimmed too, "d" is not in step with "c" and keeps its speed.
    let trimmed = paused(sound("d", "m2", 5.0, 9.7));
    let fast = at_speed_with_cut(&trimmed, (5.0, 2.5), &["a", "b", "c"], rate(2.0));
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.5, 5.0),
            ("b", 0.0, 2.4),
            ("d", 2.5, 7.2),
        ],
        spans(&fast)
    );
}

#[test]
fn a_scene_with_its_sound_in_it_leaves_no_gap_behind_it() {
    for (picked, end) in [
        (&["a", "b", "m", "c", "d"][..], 9.0),
        (&["a", "b", "m"], 11.5),
    ] {
        let fast = at_speed_with_cut(&sound_inside(), (13.0, 6.5), picked, rate(2.0));
        assert_eq!(
            vec![
                ("a", 0.0, 2.5),
                ("m", 2.5, 6.5),
                ("c", 6.5, end),
                ("b", 0.0, 2.5),
                ("d", 6.5, end),
            ],
            spans(&fast),
            "{picked:?}"
        );
    }
}

/// "m" keeps its speed. The changed clip is in front of "c" all the same.
#[test]
fn a_faster_scene_leads_the_ones_further_behind_too() {
    let project = sound_inside().replace_clip(&sound("b", "m1", 0.0, 4.8));
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("m", 2.5, 10.5),
            ("c", 10.5, 15.5),
            ("b", 0.0, 2.4),
            ("d", 10.5, 15.5),
        ],
        spans(&at_speed_with_cut(
            &project,
            (13.0, 10.5),
            &["a", "b"],
            rate(2.0)
        ))
    );
}

/// Without room for its lead, "d" stops behind "b", and "c" waits for it.
#[test]
fn a_sound_that_gives_way_does_not_land_on_the_one_in_front() {
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.55, 7.55),
            ("b", 0.0, 2.35),
            ("d", 2.35, 7.55),
        ],
        spans(&at_speed(&paused_j_cut(), &["a", "b"], rate(2.0)))
    );
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.5, 5.0),
            ("b", 0.0, 2.35),
            ("d", 2.4, 5.0),
        ],
        spans(&at_speed(&paused_j_cut(), &["a", "b", "c", "d"], rate(2.0)))
    );
}

/// Nothing that changes is in front of "c" on its own layer, so only the gap behind the voice-over
/// says where the scene goes.
#[test]
fn a_scene_keeps_its_distance_from_a_voice_over() {
    let project = timeline(
        vec![
            vec![picture("c", "m2", 5.0, 10.0)],
            vec![sound("vo", "m1", 0.0, 4.0), sound("d", "m2", 5.0, 10.0)],
        ],
        &[&["c", "d"]],
    );
    for (picked, end) in [(&["vo"][..], 8.0), (&["vo", "c", "d"], 5.5)] {
        assert_eq!(
            vec![("c", 3.0, end), ("vo", 0.0, 2.0), ("d", 3.0, end)],
            spans(&at_speed(&project, picked, rate(2.0))),
            "{picked:?}"
        );
    }
}

/// The gap between two pictures was made by hand, and nothing links the music to a picture.
#[test]
fn gaps_between_pictures_and_in_front_of_music_stay() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                picture("c", "m2", 6.0, 10.0),
                picture("x", "m3", 12.0, 14.0),
            ],
            vec![
                sound("b", "m1", 0.0, 4.8),
                sound("d", "m2", 6.0, 10.0),
                sound("music", "m3", 11.0, 14.0),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    );
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 3.5, 5.5),
            ("x", 7.5, 9.5),
            ("b", 0.0, 2.4),
            ("d", 3.5, 5.5),
            ("music", 6.5, 9.5),
        ],
        spans(&at_speed(&project, &["a", "b", "c", "d"], rate(2.0)))
    );
}

#[test]
fn a_sound_that_is_not_in_sync_gives_way_too() {
    for (d, why) in [
        (
            playing("d", ClipType::Audio, "m2", 5.0, 10.0, 0.2),
            "0.2 s off",
        ),
        (sound("d", "m3", 5.0, 10.0), "another media"),
    ] {
        assert_eq!(
            vec![
                ("a", 0.0, 2.5),
                ("c", 2.5, 5.0),
                ("b", 0.0, 2.4),
                ("d", 2.5, 5.0),
            ],
            spans(&at_speed(&paused(d), &["a", "b", "c", "d"], rate(2.0))),
            "{why}"
        );
    }
}

#[test]
fn speeds_tried_in_turn_leave_no_trace_with_a_gap_between_the_sounds() {
    let pause = paused(sound("d", "m2", 5.0, 10.0));
    for (project, picked) in [
        (&pause, &["a", "b", "c", "d"][..]),
        (&sound_inside(), &["a", "b", "m", "c", "d"]),
        (&paused_j_cut(), &["a", "b", "c", "d"]),
        (&pause, &["a", "b"]),
    ] {
        let turn = |project, speed: &f64| at_speed(&project, picked, rate(*speed));
        let back = [0.5, 2.0, 0.25, 1.5, 4.0, 1.0]
            .iter()
            .fold(project.clone(), turn);
        assert_eq!(*project, back, "{picked:?}");
    }
}

/// Closer to "a", the title "t" of "c" would land on "u", which nothing links to it: the gap
/// stays. A sound in sync with "c" stays so.
#[test]
fn a_gap_stays_where_giving_it_up_would_refuse_the_speed() {
    let scenes = |[first, second]: [&str; 2], u_end_s: f64| {
        timeline(
            vec![
                vec![
                    picture("a", "m1", 0.0, 5.0),
                    playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
                ],
                vec![
                    sound("b", first, 0.0, 4.4),
                    playing("d", ClipType::Audio, second, 4.6, 10.0, 0.6),
                ],
                vec![title("u", 1.0, u_end_s), title("t", 5.0, 6.0)],
            ],
            &[&["a", "b"], &["c", "d"], &["c", "t"]],
        )
    };
    let picked = ["a", "b", "c", "d"];
    let fast = at_speed(&scenes(["m1", "m2"], 2.55), &picked, rate(2.0));
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.6, 5.1),
            ("b", 0.0, 2.2),
            ("d", 2.4, 5.1),
            ("u", 1.0, 2.55),
            ("t", 2.6, 3.6),
        ],
        spans(&fast)
    );
    assert_in_sync(&fast, "c", "d", 3 * SEC);
    // Of another media, no sound is in sync, and "d" keeps its own place.
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.8, 5.3),
            ("b", 0.0, 2.2),
            ("d", 2.4, 5.1),
            ("u", 1.0, 2.7),
            ("t", 2.8, 3.8),
        ],
        spans(&at_speed(&scenes(["m3", "m3"], 2.7), &picked, rate(2.0)))
    );
}

/// "o" and "q" lie over two scenes of three. Both "c" and "q" are behind a changed clip.
#[test]
fn of_two_linked_pictures_the_lower_one_leads() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                picture("m", "m3", 5.0, 13.0),
                picture("c", "m2", 13.0, 18.0),
            ],
            vec![picture("o", "m3", 0.0, 5.0), picture("q", "m1", 13.0, 16.0)],
        ],
        &[&["a", "o"], &["c", "q"]],
    );
    let picked = ["a", "o", "m", "c", "q"];
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("m", 2.5, 6.5),
            ("c", 6.5, 9.0),
            ("o", 0.0, 2.5),
            ("q", 6.5, 8.0),
        ],
        spans(&at_speed_with_cut(
            &project,
            (13.0, 6.5),
            &picked,
            rate(2.0)
        ))
    );
}

#[test]
fn a_title_on_the_sounds_layer_gives_way_too() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                picture("m", "m3", 5.0, 13.0),
                picture("c", "m2", 13.0, 18.0),
            ],
            vec![sound("b", "m1", 0.0, 5.0), title("t", 14.0, 16.0)],
        ],
        &[&["a", "b"], &["c", "t"]],
    );
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("m", 2.5, 6.5),
            ("c", 6.5, 9.0),
            ("b", 0.0, 2.5),
            ("t", 7.5, 9.5),
        ],
        spans(&at_speed(&project, &["a", "b", "m", "c"], rate(2.0)))
    );
}

/// The title is linked to the sound "d" only, and moves with "c" all the same.
#[test]
fn a_title_gives_way_as_far_as_the_links_reach() {
    let mut project = sound_inside();
    project.layers.push(Layer {
        clips: shared([sound("fx", "m1", 0.0, 2.0), title("t", 14.0, 16.0)]),
        ..Layer::new("L3")
    });
    for (id, pair) in [("g2", ["a", "fx"]), ("g3", ["d", "t"])] {
        project.links.push(Arc::new(LinkGroup {
            id: id.into(),
            clip_ids: pair.map(String::from).to_vec(),
        }));
    }
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("m", 2.5, 6.5),
            ("c", 6.5, 9.0),
            ("b", 0.0, 2.5),
            ("d", 6.5, 9.0),
            ("fx", 0.0, 1.0),
            ("t", 7.5, 9.5),
        ],
        spans(&at_speed(
            &project,
            &["a", "b", "m", "c", "d", "fx"],
            rate(2.0)
        ))
    );
}

/// A talk in one link group behind a voice-over. "c2" is behind "c1", but nothing that changes is
/// in front of "c1", and "s1" moves with that one.
#[test]
fn a_talk_keeps_its_distance_from_a_voice_over() {
    let project = timeline(
        vec![
            vec![
                picture("c1", "m1", 5.0, 10.0),
                picture("c2", "m2", 10.0, 15.0),
            ],
            vec![
                sound("vo", "m3", 0.0, 4.0),
                sound("s1", "m1", 5.0, 10.5),
                playing("s2", ClipType::Audio, "m2", 10.5, 15.0, 0.5),
            ],
        ],
        &[&["c2", "c1", "s1", "s2"]],
    );
    assert_eq!(
        vec![
            ("c1", 3.0, 5.5),
            ("c2", 5.5, 8.0),
            ("vo", 0.0, 2.0),
            ("s1", 3.0, 5.75),
            ("s2", 5.75, 8.0),
        ],
        spans(&at_speed(
            &project,
            &["vo", "c1", "c2", "s1", "s2"],
            rate(2.0)
        ))
    );
}

#[test]
fn a_photo_and_a_text_card_lead_their_sound_too() {
    for kind in [ClipType::Photo, ClipType::TextCard] {
        let still = Clip::new("c", kind, 13 * SEC, 5 * SEC);
        let project = sound_inside().replace_clip(&still);
        assert_eq!(
            vec![
                ("a", 0.0, 2.5),
                ("m", 2.5, 6.5),
                ("c", 6.5, 11.5),
                ("b", 0.0, 2.5),
                ("d", 6.5, 11.5),
            ],
            spans(&at_speed(&project, &["a", "b", "m"], rate(2.0))),
            "{kind:?}"
        );
    }
}

/// The effect plays in the last second and a half before the cut, not with "c".
#[test]
fn a_sound_in_front_of_its_picture_gives_way_too() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("c", "m2", 5.0, 10.0)],
            vec![sound("b", "m1", 0.0, 2.0), sound("fx", "m3", 3.5, 4.5)],
        ],
        &[&["a", "b"], &["c", "fx"]],
    );
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.5, 7.5),
            ("b", 0.0, 1.0),
            ("fx", 1.0, 2.0),
        ],
        spans(&at_speed(&project, &["a", "b"], rate(2.0)))
    );
}

/// At 4x the title is behind the whole scene, and does not move with it any more. Led by it, the
/// title would jump to its start and not come back.
#[test]
fn a_title_behind_its_fast_scene_comes_back() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("c", "m2", 5.0, 15.0)],
            vec![sound("b", "m1", 0.0, 5.0), title("t", 9.0, 11.0)],
        ],
        &[&["a", "b"], &["c", "t"]],
    );
    let turn = |project, speed: &f64| at_speed(&project, &["a", "b", "c"], rate(*speed));
    let back = [2.0, 4.0, 1.0].iter().fold(project.clone(), turn);
    assert_eq!(project, back);
}

/// "d" is the first clip of its layer that changes: "w" doesn't push it, in front or behind.
#[test]
fn a_scene_passes_a_sound_that_stands_still() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 6.0), picture("c", "m2", 6.0, 12.0)],
            vec![sound("w", "m3", 4.0, 5.0), sound("d", "m2", 6.0, 12.0)],
        ],
        &[&["c", "d"]],
    );
    assert_eq!(
        vec![
            ("a", 0.0, 1.5),
            ("c", 1.5, 3.0),
            ("d", 1.5, 3.0),
            ("w", 4.0, 5.0),
        ],
        spans(&at_speed(&project, &["a", "c", "d"], rate(4.0)))
    );
}

/// "d" needs half a second more in front of it and has 0.2 s: "c" waits for the rest.
#[test]
fn a_picture_waits_only_for_what_is_missing() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
            ],
            vec![
                sound("b", "m1", 0.0, 4.3),
                playing("d", ClipType::Audio, "m2", 4.5, 10.0, 0.5),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    );
    assert_eq!(
        vec![
            ("a", 0.0, 5.0),
            ("c", 5.3, 15.3),
            ("b", 0.0, 4.3),
            ("d", 4.3, 15.3),
        ],
        spans(&at_speed(&project, &["c", "d"], rate(0.5)))
    );
}

/// The first speed leaves a microsecond between the sounds. The second one doesn't hand it to the
/// pictures.
#[test]
fn a_second_speed_keeps_pictures_end_to_end() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 4.0),
                playing("c", ClipType::Video, "m2", 4.0, 8.0, 1.0),
            ],
            vec![
                sound("b", "m1", 0.0, 3.6),
                playing("d", ClipType::Audio, "m2", 3.6, 8.0, 0.6),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    );
    let picked = ["a", "b", "c", "d"].map(String::from);
    let mut now = dissolved(&project, 4.0);
    for speed in [1.5, 2.0] {
        now = apply_and_check_inverse(all_at(&picked, &rate(speed)), &now);
    }
    assert_eq!(
        (2 * SEC, 2 * SEC),
        (clip(&now, "a").end_us(), clip(&now, "c").start_us)
    );
    let cuts: Vec<i64> = now.transitions.iter().map(|t| t.cut_time_us).collect();
    assert_eq!(vec![2 * SEC], cuts);
}

/// Reversed, the lead of "d" needs room behind it, where "f" is: "e" would have to wait, so
/// nothing moves.
#[test]
fn reverse_moves_no_picture() {
    let project = interview(0.5);
    let back = at_speed(&project, &["c", "d"], reversed());
    assert_eq!(spans(&project), spans(&back));
    assert!(clip(&back, "c").speed.reverse && clip(&back, "d").speed.reverse);
    assert_eq!(project, at_speed(&back, &["c", "d"], rate(1.0)));
}

#[test]
fn a_photo_or_a_text_card_does_not_wait_for_a_reversed_scene() {
    for kind in [ClipType::Photo, ClipType::TextCard] {
        let project = timeline(
            vec![
                vec![
                    playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0),
                    Clip::new("e", kind, 10 * SEC, 5 * SEC),
                ],
                vec![
                    playing("d", ClipType::Audio, "m1", 4.5, 10.0, 0.5),
                    sound("f", "m3", 10.0, 12.0),
                ],
            ],
            &[&["c", "d"], &["e", "f"]],
        );
        let back = at_speed(&project, &["c", "d"], reversed());
        assert_eq!(spans(&project), spans(&back), "{kind:?}");
    }
}

/// Only pictures keep their place at Reverse: "x" makes room for the sound.
#[test]
fn a_sound_behind_a_reversed_scene_waits() {
    let project = timeline(
        vec![
            vec![playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0)],
            vec![
                playing("d", ClipType::Audio, "m1", 4.5, 10.0, 0.5),
                sound("x", "m3", 10.0, 12.0),
            ],
        ],
        &[&["c", "d"]],
    );
    assert_eq!(
        vec![("c", 5.0, 10.0), ("d", 5.0, 10.5), ("x", 10.5, 12.5)],
        spans(&at_speed(&project, &["c", "d"], reversed()))
    );
}

/// The voice-over in front gets no shorter at Reverse, so "c" has no reason to start earlier
/// though "d" starts later. At 2x it has.
#[test]
fn a_sound_does_not_pull_its_picture_forward() {
    let project = timeline(
        vec![
            vec![playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0)],
            vec![
                sound("vo", "m2", 0.0, 4.0),
                playing("d", ClipType::Audio, "m1", 4.5, 10.0, 0.5),
            ],
        ],
        &[&["c", "d"]],
    );
    let picked = ["vo", "c", "d"];
    assert_eq!(
        vec![("c", 5.0, 10.0), ("vo", 0.0, 4.0), ("d", 5.0, 10.5)],
        spans(&at_speed(&project, &picked, reversed()))
    );
    assert_eq!(
        vec![("c", 3.0, 5.5), ("vo", 0.0, 2.0), ("d", 2.75, 5.5)],
        spans(&at_speed(&project, &picked, rate(2.0)))
    );
}

/// Reversed, "d2" comes first: it is the part that must not land on "w".
#[test]
fn a_split_sound_waits_by_the_part_that_comes_first() {
    let project = timeline(
        vec![
            vec![
                picture("x", "m2", 0.0, 2.0),
                playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0),
            ],
            vec![
                sound("w", "m3", 0.0, 4.5),
                playing("d1", ClipType::Audio, "m1", 4.5, 7.0, 0.5),
                playing("d2", ClipType::Audio, "m1", 7.0, 10.0, 3.0),
            ],
        ],
        &[&["c", "d1", "d2"]],
    );
    let slow_back = Speed {
        rate: 0.5,
        ..reversed()
    };
    assert_eq!(
        vec![
            ("x", 0.0, 4.0),
            ("c", 9.0, 19.0),
            ("w", 0.0, 9.0),
            ("d2", 9.0, 15.0),
            ("d1", 15.0, 20.0),
        ],
        spans(&at_speed(&project, &["x", "w", "c", "d1", "d2"], slow_back))
    );
}

#[test]
fn a_short_sound_in_sync_keeps_the_least_length() {
    let project = timeline(
        vec![
            vec![playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0)],
            vec![playing("d", ClipType::Audio, "m1", 9.9, 10.0, 5.9)],
        ],
        &[&["c", "d"]],
    );
    let fast = at_speed(&project, &["c", "d"], rate(4.0));
    let d = clip(&fast, "d");
    assert_eq!((6_225_000, MIN_CLIP_US), (d.start_us, d.duration_us));
}

/// `clip_ids` split at `at_us`, and the ids of every clip there is then.
fn split_at(project: &Project, clip_ids: &[&str], at_us: i64) -> (Project, Vec<String>) {
    let clip_ids = clip_ids.iter().map(|id| id.to_string()).collect();
    let split = SplitClips::new(clip_ids, at_us)
        .ids(ids(&["right", "right-2", "g-right"]))
        .apply(project)
        .unwrap();
    let every_id = clip_ids_of(&split);
    (split, every_id)
}

fn clip_ids_of(project: &Project) -> Vec<String> {
    clip_ids(project).into_iter().collect()
}

/// At 0.25x a cut on a frame gives a part a microsecond more than its media plays. Reverse leaves
/// it so, for the picture and for its sound: with a microsecond less they would come apart.
#[test]
fn reverse_keeps_every_length() {
    let project = timeline(
        vec![
            vec![picture("c", "m1", 0.0, 4.0)],
            vec![sound("d", "m1", 0.0, 4.0)],
        ],
        &[&["c", "d"]],
    );
    let slow = at_speed(&project, &["c", "d"], rate(0.25));
    let (split, every_id) = split_at(&slow, &["c", "d"], 333_333);
    let slow_back = Speed {
        rate: 0.25,
        ..reversed()
    };
    let back = apply_and_check_inverse(all_at(&every_id, &slow_back), &split);
    assert_eq!(spans(&split), spans(&back));
}

/// The media every clip plays, layer by layer.
fn media(project: &Project) -> Vec<(i64, i64)> {
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter_map(|c| c.source.as_ref())
        .map(|m| (m.in_point_us, m.out_point_us))
        .collect()
}

/// At 1.5x the length of "a" times its speed is a microsecond more than its media: that would part
/// "c" from it back at 1x.
#[test]
fn a_split_ends_with_the_clips_own_media() {
    let project = timeline(
        vec![vec![
            picture("a", "m1", 0.0, 4.0),
            picture("c", "m2", 4.0, 8.0),
        ]],
        &[],
    );
    let fast = at_speed(&project, &["a", "c"], rate(1.5));
    let (split, every_id) = split_at(&fast, &["a"], SEC);
    assert_eq!(
        vec![(0, 1_500_000), (1_500_000, 4 * SEC), (0, 4 * SEC)],
        media(&split)
    );
    let back = apply_and_check_inverse(all_at(&every_id, &rate(1.0)), &split);
    assert_eq!(
        vec![("a", 0.0, 1.5), ("right", 1.5, 4.0), ("c", 4.0, 8.0)],
        spans(&back)
    );
    let fast_back = Speed {
        rate: 1.5,
        ..reversed()
    };
    let fast = at_speed(&project, &["a", "c"], fast_back);
    assert_eq!(
        vec![(2_500_000, 4 * SEC), (0, 2_500_000), (0, 4 * SEC)],
        media(&split_at(&fast, &["a"], SEC).0)
    );
}

/// 0.1 s of media at 4x is kept at the least length, which is longer than it plays. A part behind
/// its end still has its out point after its in point.
#[test]
fn a_part_past_the_end_of_a_short_clips_media_is_not_turned_round() {
    let short = timeline(vec![vec![picture("a", "m1", 0.0, 0.1)]], &[]);
    let fast = at_speed(&short, &["a"], rate(4.0));
    assert_eq!(MIN_CLIP_US, clip(&fast, "a").duration_us);
    let range = 28_000..=30_000;
    let cut = CutTimeRanges::new(vec![range]).apply(&fast).unwrap();
    let media = media(&cut);
    assert_eq!(2, media.len());
    assert!(media.iter().all(|(from, to)| from < to), "{media:?}");
}

// Captions go where their words play, and never refuse a change or part two pictures that the clips
// alone would keep together (#283).

/// `project` with one more layer that holds the captions of `sources`, each linked to its source:
/// one between every two times of `edges_s`, "a-1" and so on.
fn captioned(mut project: Project, sources: &[(&str, &[f64])]) -> Project {
    let us = |s: f64| (s * SEC as f64).round() as i64;
    let mut captions = Vec::new();
    for (source, edges_s) in sources {
        let mut clip_ids = vec![source.to_string()];
        for (i, edges) in edges_s.windows(2).enumerate() {
            let id = format!("{source}-{}", i + 1);
            captions.push(caption_clip(&id, us(edges[0]), us(edges[1])));
            clip_ids.push(id);
        }
        project.links.push(Arc::new(LinkGroup {
            id: format!("captions-{source}"),
            clip_ids,
        }));
    }
    project.layers.push(Layer {
        clips: shared(captions),
        ..Layer::new("captions")
    });
    project
}

/// `project` without its captions' layer.
fn uncaptioned(mut project: Project) -> Project {
    project.layers.pop();
    project
}

/// The captions were made before the J cut, so the last one is longer than "b". "b" has no room to
/// stay in sync, so nothing moves, and with "b" the captions would start before 0 s.
#[test]
fn a_caption_longer_than_its_sound_does_not_refuse_reverse() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
            ],
            vec![
                sound("b", "m1", 0.0, 4.5),
                playing("d", ClipType::Audio, "m2", 4.5, 10.0, 0.5),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    );
    let project = captioned(project, &[("a", &[0.0, 2.0, 5.0])]);
    let back = at_speed(&project, &["a", "b"], reversed());
    assert_eq!(
        vec![
            ("a", 0.0, 5.0),
            ("c", 5.0, 10.0),
            ("b", 0.0, 4.5),
            ("d", 4.5, 10.0),
            ("a-2", 0.0, 3.0),
            ("a-1", 3.0, 5.0),
        ],
        spans(&back)
    );
    assert_eq!(project, at_speed(&back, &["a", "b"], rate(1.0)));
}

/// The same scene a second later. With the sound "a-2" would find room in front of its scene, at
/// 0.5 s: it stays under its picture.
#[test]
fn a_caption_longer_than_its_sound_stays_in_its_scene_at_reverse() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 1.0, 6.0),
                playing("c", ClipType::Video, "m2", 6.0, 11.0, 1.0),
            ],
            vec![
                sound("b", "m1", 1.0, 5.5),
                playing("d", ClipType::Audio, "m2", 5.5, 11.0, 0.5),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    );
    let project = captioned(project, &[("a", &[1.0, 3.0, 6.0])]);
    let back = at_speed(&project, &["a", "b"], reversed());
    assert_eq!(
        spans(&uncaptioned(project.clone())),
        spans(&uncaptioned(back.clone()))
    );
    assert_eq!(
        vec![("a-2", 1.0, 4.0), ("a-1", 4.0, 6.0)],
        spans(&back)[4..]
    );
    assert_eq!(project, at_speed(&back, &["a", "b"], rate(1.0)));
}

/// The sound "d" plays both captions of "c", but it starts under "a": with it, one of them would
/// land on the last caption of "a".
#[test]
fn a_caption_does_not_land_on_the_scene_in_front_at_reverse() {
    let project = captioned(
        interview(0.5),
        &[("a", &[0.0, 2.0, 5.0]), ("c", &[5.0, 7.0, 10.0])],
    );
    let back = at_speed(&project, &["c", "d"], reversed());
    assert_eq!(
        spans(&uncaptioned(project.clone())),
        spans(&uncaptioned(back.clone()))
    );
    assert_eq!(
        vec![("c-2", 5.0, 8.0), ("c-1", 8.0, 10.0)],
        spans(&back)[9..]
    );
    assert_eq!(project, at_speed(&back, &["c", "d"], rate(1.0)));
}

/// The picture "c" was trimmed after its captions were made. Its sound plays all of them, and has no
/// room to move: they go with what is heard. That one of "a" is longer than "a", which has its sound
/// in it, says nothing about them.
#[test]
fn a_caption_goes_with_what_is_heard_at_reverse() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 1.0, 5.0), picture("c", "m2", 5.5, 9.5)],
            vec![sound("vo", "m3", 0.0, 5.5), sound("d", "m2", 5.5, 10.0)],
        ],
        &[&["c", "d"]],
    );
    let project = captioned(
        project,
        &[("a", &[1.0, 3.0, 5.2]), ("c", &[5.5, 7.0, 10.0])],
    );
    let back = at_speed(&project, &["a", "c", "d"], reversed());
    assert_eq!(
        vec![
            ("a", 1.0, 5.0),
            ("c", 5.5, 9.5),
            ("vo", 0.0, 5.5),
            ("d", 5.5, 10.0),
            ("a-2", 0.8, 3.0),
            ("a-1", 3.0, 5.0),
            ("c-2", 5.5, 8.5),
            ("c-1", 8.5, 10.0),
        ],
        spans(&back)
    );
}

/// One caption of "c" sticks out of its picture and the other out of its sound. With the picture the
/// first would land on the caption of "e".
#[test]
fn captions_go_with_their_sound_where_the_picture_has_no_place_for_them() {
    let project = timeline(
        vec![
            vec![
                playing("c", ClipType::Video, "m1", 5.0, 10.0, 1.0),
                playing("e", ClipType::Video, "m2", 10.0, 15.0, 1.0),
            ],
            vec![
                playing("d", ClipType::Audio, "m1", 4.5, 9.0, 0.5),
                playing("f", ClipType::Audio, "m2", 9.0, 15.0, 0.0),
            ],
        ],
        &[&["c", "d"], &["e", "f"]],
    );
    let mut project = captioned(
        project,
        &[("c", &[4.5, 5.5, 8.0, 9.5]), ("e", &[10.0, 12.0])],
    );
    project = without(&project, "c-2");
    let back = at_speed(&project, &["c", "d"], reversed());
    assert_eq!(
        vec![
            ("c", 5.0, 10.0),
            ("e", 10.0, 15.0),
            ("d", 4.5, 9.0),
            ("f", 9.0, 15.0),
            ("c-3", 4.0, 5.5),
            ("c-1", 8.0, 9.0),
            ("e-1", 10.0, 12.0),
        ],
        spans(&back)
    );
}

/// "a-2" is longer than the sound "b". With a ramp each, "a" and "b" play a word at different times,
/// and "a-1" still goes with what is heard: only at Reverse a caption that sticks out changes that.
#[test]
fn a_caption_longer_than_its_sound_goes_with_it_at_a_new_speed() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0)],
            vec![sound("b", "m1", 0.0, 4.5)],
        ],
        &[&["a", "b"]],
    );
    let project = captioned(project, &[("a", &[0.0, 2.0, 5.0])]);
    let ramped = apply_and_check_inverse(hero_and_montage("a", "b"), &project);
    let end_in = |id| clip(&ramped, id).timeline_at(2 * SEC);
    assert_eq!(Some(clip(&ramped, "a-1").end_us()), end_in("b"));
    assert_ne!(end_in("a"), end_in("b"));
}

/// A J cut and an L cut. Reversed with "f", the captions of "e" would stick out behind it, and with
/// all three scenes forwards again they would have no place any more.
#[test]
fn scenes_reversed_one_by_one_go_forwards_together() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
                picture("e", "m3", 10.0, 15.0),
            ],
            vec![
                sound("b", "m1", 0.0, 4.5),
                playing("d", ClipType::Audio, "m2", 4.5, 10.5, 0.5),
                playing("f", ClipType::Audio, "m3", 10.5, 15.0, 0.5),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    );
    let project = captioned(
        project,
        &[
            ("a", &[0.0, 2.0, 5.0]),
            ("c", &[5.0, 7.0, 10.0]),
            ("e", &[10.0, 12.0, 15.0]),
        ],
    );
    let mut back = project.clone();
    for scene in [["a", "b"], ["c", "d"], ["e", "f"]] {
        back = at_speed(&back, &scene, reversed());
    }
    assert_eq!(
        vec![
            ("a-2", 0.0, 3.0),
            ("a-1", 3.0, 5.0),
            ("c-2", 5.0, 8.0),
            ("c-1", 8.0, 10.0),
            ("e-2", 10.0, 13.0),
            ("e-1", 13.0, 15.0),
        ],
        spans(&back)[6..]
    );
    let every_id = ["a", "b", "c", "d", "e", "f"].map(String::from);
    let forwards = apply_and_check_inverse(all_at(&every_id, &rate(1.0)), &back);
    assert_eq!(project, forwards);
}

/// Three scenes with a J cut to the second one, and the captions of each, made before that cut.
fn captioned_interview() -> Project {
    captioned(
        without(&interview(0.5), "title"),
        &[
            ("a", &[0.0, 2.0, 5.0]),
            ("c", &[5.0, 7.0, 10.0]),
            ("e", &[10.0, 12.0, 15.0]),
        ],
    )
}

/// The pictures and sounds of `captioned_interview`.
const SCENES: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

/// The captions of `project` with their starts and ends in seconds.
fn caption_spans(project: &Project) -> Vec<(&str, f64, f64)> {
    let mut spans = spans(project);
    spans.retain(|(id, ..)| id.contains('-'));
    spans
}

/// Edit by text up to v1.1.0 left every part of a talk in one link group, and Link joins the groups
/// of two scenes. "a" is linked to the captions of all three scenes then, and each still goes with
/// the picture it plays over, whichever layer is lower.
#[test]
fn captions_in_one_link_group_go_with_their_own_pictures_at_reverse() {
    let mut project = in_one_group(captioned_interview());
    let every_id = SCENES.map(String::from);
    for sounds_below in [false, true] {
        if sounds_below {
            project.layers.swap(0, 1);
        }
        let back = apply_and_check_inverse(all_at(&every_id, &reversed()), &project);
        assert_eq!(
            spans(&uncaptioned(project.clone())),
            spans(&uncaptioned(back.clone()))
        );
        assert_eq!(
            vec![
                ("a-2", 0.0, 3.0),
                ("a-1", 3.0, 5.0),
                ("c-2", 5.0, 8.0),
                ("c-1", 8.0, 10.0),
                ("e-2", 10.0, 13.0),
                ("e-1", 13.0, 15.0),
            ],
            caption_spans(&back)
        );
        let forwards = apply_and_check_inverse(all_at(&every_id, &rate(1.0)), &back);
        assert_eq!(project, forwards);
    }
}

/// "c-2" plays on in "e", the next part of the take. Where nothing moves it would reach into "a-1"
/// with its picture, and "c-1" into "e-1" with its sound. Then "c" waits for "d".
#[test]
fn a_picture_waits_at_reverse_where_the_captions_have_no_place() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 3.0),
                playing("c", ClipType::Video, "m2", 3.0, 8.0, 1.0),
                playing("e", ClipType::Video, "m2", 8.0, 10.0, 6.0),
            ],
            vec![
                sound("b", "m1", 0.0, 3.5),
                playing("d", ClipType::Audio, "m2", 3.5, 8.0, 1.5),
                playing("f", ClipType::Audio, "m2", 8.0, 10.0, 6.0),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    );
    let project = captioned(
        project,
        &[
            ("a", &[0.0, 3.0]),
            ("c", &[3.0, 5.5, 8.25]),
            ("e", &[8.25, 10.0]),
        ],
    );
    assert_eq!(
        vec![
            ("a", 0.0, 3.0),
            ("c", 3.5, 8.5),
            ("e", 8.5, 10.5),
            ("b", 0.0, 3.5),
            ("d", 3.5, 8.0),
            ("f", 8.5, 10.5),
            ("a-1", 0.0, 3.0),
            ("c-2", 3.25, 6.0),
            ("c-1", 6.0, 8.5),
            ("e-1", 8.75, 10.5),
        ],
        spans(&at_speed(&project, &["c", "d"], reversed()))
    );
}

/// The captions of [`framed`], two a scene: the pictures' cut is theirs, as when they were made
/// before the sounds' cut moved, or, `on_sounds`, the sounds' cut.
fn framed_captions(cut: i64, end: i64, roll: i64, on_sounds: bool) -> Project {
    let s = |frame: i64| frame as f64 / 30.0;
    let edge_s = s(if on_sounds { cut + roll } else { cut });
    captioned(
        framed(cut, end, roll),
        &[
            ("a", &[0.0, s(40), edge_s]),
            ("c", &[edge_s, s(cut + 50), s(end)]),
        ],
    )
}

/// A caption that is longer than its sound goes on with the picture there, which still plays the
/// ramp. So no caption gets out of its scene, and Reverse finds a place for all of them.
#[test]
fn captions_stay_in_their_scenes_when_a_ramp_is_reversed() {
    let every_id = ["a", "b", "c", "d"];
    let scenes = [("a", "b", ["a-1", "a-2"]), ("c", "d", ["c-1", "c-2"])];
    let rolls = [-15, -10, -6, 6, 10, 15];
    let cuts = (90..240).step_by(6);
    for (cut, roll) in cuts.flat_map(|cut| rolls.map(|roll| (cut, roll))) {
        for (name, on_sounds) in RAMPS.into_iter().flat_map(|n| [(n, false), (n, true)]) {
            let what = format!("{name}, cut {cut}, roll {roll}, on the sounds: {on_sounds}");
            let project = framed_captions(cut, cut + 120, roll, on_sounds);
            let ramped = change_each(&project, &every_id, |_| ramp(name));
            let back = change_each(&ramped, &every_id, turned(true));
            for now in [&ramped, &back] {
                for (picture, sound, captions) in scenes {
                    let start = |project| clip(project, picture).start_us;
                    assert_eq!(start(&ramped), start(now), "{what}");
                    let around = clip(now, if on_sounds { sound } else { picture });
                    for caption in captions.map(|id| clip(now, id)) {
                        assert!(
                            around.start_us <= caption.start_us
                                && caption.end_us() <= around.end_us(),
                            "{what}: {}",
                            caption.id
                        );
                    }
                }
            }
            let forwards = change_each(&back, &every_id, turned(false));
            assert_eq!(
                uncaptioned(ramped.clone()),
                uncaptioned(forwards.clone()),
                "{what}"
            );
            for (_, _, captions) in scenes {
                for id in captions {
                    let (was, is) = (clip(&ramped, id), clip(&forwards, id));
                    let off_us = (was.start_us - is.start_us)
                        .abs()
                        .max((was.end_us() - is.end_us()).abs());
                    assert!(off_us <= 3, "{what}: {id} is {off_us} us off");
                }
            }
        }
    }
}

/// "a-2" plays on after its trimmed sound, to the end of the picture.
#[test]
fn a_caption_longer_than_its_sound_ends_with_its_picture_on_a_ramp() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0)],
            vec![sound("b", "m1", 0.0, 4.5)],
        ],
        &[&["a", "b"]],
    );
    let project = captioned(project, &[("a", &[0.0, 2.0, 5.0])]);
    for name in RAMPS {
        let ramped = at_speed(&project, &["a", "b"], ramp(name));
        let (a, last) = (clip(&ramped, "a"), clip(&ramped, "a-2"));
        assert_eq!(a.timeline_at(2 * SEC), Some(last.start_us), "{name}");
        assert_eq!(a.end_us(), last.end_us(), "{name}");
    }
}

/// The sound got its speed first. Until the picture has it too, what plays over the picture is not
/// what it plays: the captions go with the sound alone, and none is cut off where the picture ends
/// or pulled to where it plays something else.
#[test]
fn captions_go_with_a_sound_that_was_not_in_sync() {
    let scene = |c: Clip, d: Clip, edges_s: &[f64]| {
        let project = timeline(vec![vec![c], vec![d]], &[&["c", "d"]]);
        captioned(project, &[("d", edges_s)])
    };
    let c = || playing("c", ClipType::Video, "m1", 5.0, 10.0, 2.0);
    let d = |start_s, end_s| playing("d", ClipType::Audio, "m1", start_s, end_s, start_s - 3.0);
    let runs_on = scene(c(), d(5.0, 12.0), &[5.0, 9.0, 11.0, 12.0]);
    let leads = scene(c(), d(3.0, 10.0), &[3.0, 4.0, 6.0, 10.0]);
    let trimmed = scene(c(), d(5.0, 9.5), &[9.0, 10.0]);
    for (project, reverse, places) in [
        (
            runs_on,
            false,
            &[("d-1", 5.0, 7.0), ("d-2", 7.0, 8.0), ("d-3", 8.0, 8.5)][..],
        ),
        (
            at_speed(&leads, &["c", "d"], reversed()),
            true,
            &[("d-3", 5.0, 7.0), ("d-2", 7.0, 8.0), ("d-1", 8.0, 8.5)],
        ),
        (trimmed, false, &[("d-1", 7.0, 7.5)]),
    ] {
        let fast = Speed {
            reverse,
            ..rate(2.0)
        };
        let sound_only = at_speed(&project, &["d"], fast.clone());
        assert_eq!(places, caption_spans(&sound_only));
        let both = at_speed(&sound_only, &["c", "d"], fast);
        assert_eq!(places, caption_spans(&both));
        assert_in_sync(&both, "c", "d", 6 * SEC);
    }
}

/// "c-1" plays over the sound "d" alone, in front of "c". It turns round with "d" while the others
/// go with their picture, and doesn't stay behind.
#[test]
fn a_caption_over_no_picture_goes_with_its_sound_at_reverse() {
    let project = timeline(
        vec![
            vec![
                playing("c", ClipType::Video, "m2", 5.0, 10.0, 1.0),
                picture("e", "m3", 10.0, 15.0),
            ],
            vec![
                playing("d", ClipType::Audio, "m2", 4.0, 9.5, 0.0),
                playing("f", ClipType::Audio, "m3", 9.5, 15.0, 0.5),
            ],
        ],
        &[&["c", "d"], &["e", "f"]],
    );
    let project = captioned(project, &[("c", &[4.0, 4.75, 5.0, 7.0, 10.0])]);
    let project = without(&project, "c-2");
    let back = at_speed(&project, &["c", "d"], reversed());
    assert_eq!(
        spans(&uncaptioned(project.clone())),
        spans(&uncaptioned(back.clone()))
    );
    assert_eq!(
        vec![("c-4", 3.5, 6.5), ("c-3", 6.5, 8.5), ("c-1", 8.75, 9.5)],
        caption_spans(&back)
    );
}

/// The captions of "a" go with their picture, since one sticks out of its sound. "d" keeps its speed,
/// so those of "c" stay with it.
#[test]
fn captions_stay_with_a_sound_that_is_not_reversed() {
    let project = captioned_interview();
    let back = at_speed(&project, &["a", "b", "c"], reversed());
    assert_eq!(
        spans(&uncaptioned(project.clone())),
        spans(&uncaptioned(back.clone()))
    );
    assert_eq!(
        vec![
            ("a-2", 0.0, 3.0),
            ("a-1", 3.0, 5.0),
            ("c-1", 5.0, 7.0),
            ("c-2", 7.0, 10.0),
            ("e-1", 10.0, 12.0),
            ("e-2", 12.0, 15.0),
        ],
        caption_spans(&back)
    );
}

/// The pictures move anyway when another scene gets a new speed, so the reversed one stays in sync.
#[test]
fn a_scene_reversed_while_another_gets_faster_stays_in_sync() {
    let project = without(&interview(0.5), "title");
    let speeds = [
        ("a", 2.0, false),
        ("b", 2.0, false),
        ("c", 1.0, true),
        ("d", 1.0, true),
    ]
    .map(|(id, rate, reverse)| {
        (
            id.to_string(),
            Speed {
                rate,
                reverse,
                ..Speed::default()
            },
        )
    });
    let edited = apply_and_check_inverse(SetSpeeds::new(speeds.to_vec()), &project);
    assert_eq!(
        vec![
            ("a", 0.0, 2.5),
            ("c", 2.5, 7.5),
            ("e", 8.0, 13.0),
            ("b", 0.0, 2.25),
            ("d", 2.5, 8.0),
            ("f", 8.0, 13.0),
        ],
        spans(&edited)
    );
    assert_in_sync(&edited, "c", "d", 3 * SEC);
}

/// At 1.5x the lengths of "a" and "c" times their speed are not their media: a caption that ends with
/// its clip must not end a microsecond behind it.
#[test]
fn a_captioned_talk_at_a_speed_that_rounds_can_be_reversed() {
    let project = timeline(
        vec![vec![
            picture("a", "m1", 0.0, 4.0),
            picture("c", "m2", 4.0, 8.0),
        ]],
        &[],
    );
    let project = captioned(project, &[("a", &[0.0, 2.0, 4.0]), ("c", &[4.0, 6.0, 8.0])]);
    let fast = at_speed(&project, &["a", "c"], rate(1.5));
    let fast_back = Speed {
        rate: 1.5,
        ..reversed()
    };
    let back = at_speed(&fast, &["a", "c"], fast_back);
    assert_eq!(
        vec![
            ("a", 0.0, 2.666667),
            ("c", 2.666667, 5.333334),
            ("a-2", 0.0, 1.333333),
            ("a-1", 1.333333, 2.666667),
            ("c-2", 2.666667, 4.0),
            ("c-1", 4.0, 5.333334),
        ],
        spans(&back)
    );
    let fast = at_speed(&back, &["a", "c"], rate(1.5));
    assert_eq!(
        spans(&project),
        spans(&at_speed(&fast, &["a", "c"], rate(1.0)))
    );
}

/// At 0.25x a cut on a frame gives a part a microsecond more or less than its media plays.
#[test]
fn the_parts_of_a_captioned_clip_can_be_reversed() {
    let project = timeline(vec![vec![picture("c", "m1", 0.0, 4.0)]], &[]);
    let project = captioned(project, &[("c", &[0.0, 1.0, 4.0])]);
    let slow = at_speed(&project, &["c"], rate(0.25));
    let cut_us = 366_667;
    let (split, _) = split_at(&slow, &["c"], cut_us);
    let slow_back = Speed {
        rate: 0.25,
        ..reversed()
    };
    // The speed it has once more changes nothing either.
    for (picked, speed) in [(&["c", "right"][..], slow_back), (&["c"], rate(0.25))] {
        let edited = at_speed(&split, picked, speed);
        assert_eq!(
            spans(&uncaptioned(split.clone())),
            spans(&uncaptioned(edited.clone()))
        );
        for caption in &edited.layers.last().unwrap().clips {
            assert!(
                caption.end_us() <= cut_us || caption.start_us >= cut_us,
                "{:?}",
                spans(&edited)
            );
        }
    }
}

/// `picked` at 1.5x, with a transition on the cut of L1 at `cut_s`: it is still there, and every
/// picture starts where the one in front of it ends.
fn assert_end_to_end(project: &Project, cut_s: f64, picked: &[&str]) {
    let picked: Vec<String> = picked.iter().map(|id| id.to_string()).collect();
    let fast = all_at(&picked, &rate(1.5));
    let fast = apply_and_check_inverse(fast, &dissolved(project, cut_s));
    let pictures = &fast.layers[0].clips;
    for pair in pictures.windows(2) {
        assert_eq!(pair[0].end_us(), pair[1].start_us, "{:?}", spans(&fast));
    }
    let cuts: Vec<i64> = fast.transitions.iter().map(|t| t.cut_time_us).collect();
    assert_eq!(vec![(cut_s * SEC as f64 / 1.5).round() as i64], cuts);
}

/// The captions were made on the sounds. The one of "b" must not end a microsecond inside "d".
#[test]
fn captions_do_not_part_the_pictures() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 2.0),
                playing("c", ClipType::Video, "m2", 2.0, 4.0, 1.0),
                picture("e", "m3", 4.0, 7.0),
            ],
            vec![
                sound("b", "m1", 0.0, 1.9),
                playing("d", ClipType::Audio, "m2", 1.9, 4.0, 0.9),
                sound("f", "m3", 4.0, 7.0),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    );
    let captions: [(&str, &[f64]); 3] =
        [("b", &[0.0, 1.9]), ("d", &[1.9, 4.0]), ("f", &[4.0, 7.0])];
    let project = captioned(project, &captions);
    assert_end_to_end(&project, 2.0, &["a", "b", "c", "d", "e", "f"]);
}

/// The captions were made on the pictures. The last one of "c" sticks out of "d", and counted from
/// there it ends a microsecond inside "e".
#[test]
fn captions_longer_than_their_sound_do_not_part_the_pictures() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 4.0),
                playing("c", ClipType::Video, "m2", 4.0, 7.0, 1.0),
                picture("e", "m3", 7.0, 10.0),
            ],
            vec![
                sound("b", "m1", 0.0, 3.6),
                playing("d", ClipType::Audio, "m2", 3.6, 6.5, 0.6),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    );
    let captions: [(&str, &[f64]); 2] = [("c", &[4.0, 5.5, 7.0]), ("e", &[7.0, 10.0])];
    let project = captioned(project, &captions);
    assert_end_to_end(&project, 7.0, &["a", "b", "c", "d", "e"]);
}

/// Only "q" has a changed clip in front of it, so "c" below it doesn't say where they go.
#[test]
fn a_picture_that_is_not_led_does_not_lead() {
    let project = timeline(
        vec![
            vec![picture("c", "m2", 5.0, 10.0)],
            vec![picture("o", "m1", 0.0, 3.0), picture("q", "m3", 5.0, 8.0)],
        ],
        &[&["c", "q"]],
    );
    assert_eq!(
        vec![("c", 3.5, 8.5), ("o", 0.0, 1.5), ("q", 3.5, 6.5)],
        spans(&at_speed(&project, &["o"], rate(2.0)))
    );
}

// Several scenes in one link group: a caption goes with the scene that plays most of it, as it does
// when every scene is linked on its own (#287).

/// `project` with every clip in one link group.
fn in_one_group(mut project: Project) -> Project {
    project.links = shared([LinkGroup {
        id: "all".into(),
        clip_ids: clip_ids_of(&project),
    }]);
    project
}

/// Two scenes, each linked on its own: "a" and its sound "b", and "c", from the file `second`, with
/// its sound "d". The pictures' cut is at 5 s. "b" ends and "d" starts at `sounds_s`.
fn two_scenes(second: &str, sounds_s: (f64, f64)) -> Project {
    let (b_ends_s, d_starts_s) = sounds_s;
    timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 5.0),
                playing("c", ClipType::Video, second, 5.0, 10.0, 5.0),
            ],
            vec![
                sound("b", "m1", 0.0, b_ends_s),
                playing("d", ClipType::Audio, second, d_starts_s, 10.0, d_starts_s),
            ],
        ],
        &[&["a", "b"], &["c", "d"]],
    )
}

/// The captions of [`two_scenes`], made on the pictures.
const ON_PICTURES: [(&str, &[f64]); 2] = [("a", &[0.0, 2.0, 5.0]), ("c", &[5.0, 7.0, 10.0])];

/// The second scene is cut from the file of the first one, or from another file.
const SECOND_FILE: [&str; 2] = ["m1", "m2"];

/// Each of `picks` at each of `speeds` puts every clip of `project` in the same place when its clips
/// are linked as in `linked`.
fn assert_same_when_linked(
    project: &Project,
    linked: &Project,
    picks: &[&[&str]],
    speeds: &[Speed],
    what: &str,
) {
    for (picked, speed) in picks
        .iter()
        .flat_map(|p| speeds.iter().map(move |s| (p, s)))
    {
        assert_eq!(
            spans(&at_speed(project, picked, speed.clone())),
            spans(&at_speed(linked, picked, speed.clone())),
            "{what}: {picked:?} at {speed:?}"
        );
    }
}

/// [`assert_same_when_linked`] with every clip in one link group.
fn assert_same_in_one_group(project: &Project, picks: &[&[&str]], speeds: &[Speed], what: &str) {
    let grouped = in_one_group(project.clone());
    assert_same_when_linked(project, &grouped, picks, speeds, what);
}

#[test]
fn captions_in_one_link_group_go_with_their_own_scene() {
    let on_sounds: [(&str, &[f64]); 2] = [("b", &[0.0, 2.0, 4.5]), ("d", &[4.5, 7.0, 10.0])];
    let speeds = [
        reversed(),
        rate(2.0),
        rate(1.5),
        ramp("hero"),
        ramp("montage"),
    ];
    for second in SECOND_FILE {
        for (made_on, captions) in [("pictures", ON_PICTURES), ("sounds", on_sounds)] {
            assert_same_in_one_group(
                &captioned(two_scenes(second, (4.5, 4.5)), &captions),
                &[&["c", "d"], &["a", "b"], &["a", "b", "c", "d"]],
                &speeds,
                &format!("{second}, on the {made_on}"),
            );
        }
    }
}

#[test]
fn a_slower_last_scene_leaves_the_captions_in_front_of_it() {
    for second in SECOND_FILE {
        let project = in_one_group(captioned(two_scenes(second, (4.5, 4.5)), &ON_PICTURES));
        let slow = at_speed(&project, &["c", "d"], rate(0.5));
        assert_eq!(5_500_000, clip(&slow, "c").start_us, "{second}");
        assert_eq!(
            vec![
                ("a-1", 0.0, 2.0),
                ("a-2", 2.0, 5.0),
                ("c-1", 5.5, 9.5),
                ("c-2", 9.5, 15.5),
            ],
            caption_spans(&slow),
            "{second}"
        );
    }
}

/// "a-2" plays longer over "d" than over "b". The picture "a" plays all of it.
#[test]
fn a_caption_belongs_to_the_picture_that_plays_all_of_it() {
    let captions: [(&str, &[f64]); 2] = [("a", &[0.0, 4.0, 5.0]), ("c", &[5.0, 7.0, 10.0])];
    for second in SECOND_FILE {
        assert_same_in_one_group(
            &captioned(two_scenes(second, (4.2, 4.3)), &captions),
            &[&["a", "b"], &["c", "d"]],
            &[reversed(), rate(2.0)],
            second,
        );
    }
}

/// "a" has its sound still in it. "d" is not its sound, though it starts under it.
#[test]
fn a_scene_with_its_sound_in_it_takes_its_captions_along() {
    for second in SECOND_FILE {
        let mut project = without(&two_scenes(second, (4.5, 4.5)), "b");
        project.links.remove(0);
        assert_same_in_one_group(
            &captioned(project, &ON_PICTURES),
            &[&["a"], &["c", "d"], &["a", "c", "d"]],
            &[reversed(), rate(2.0)],
            second,
        );
    }
}

/// Music plays all of every caption, and says nothing about whose they are.
#[test]
fn linked_music_takes_no_captions_along() {
    let mut project = captioned(two_scenes("m1", (4.5, 4.5)), &ON_PICTURES);
    project.layers.push(Layer {
        clips: shared([sound("music", "m3", 0.0, 10.0)]),
        ..Layer::new("music")
    });
    let picks: [&[&str]; 2] = [&["c", "d"], &["a", "b", "c", "d"]];
    assert_same_in_one_group(&project, &picks, &[reversed()], "with music");
}

/// "c" is linked with the captions too, so "d" leaves them with it.
#[test]
fn a_sound_alone_leaves_the_captions_of_several_scenes() {
    for second in SECOND_FILE {
        let project = in_one_group(captioned(two_scenes(second, (4.5, 4.5)), &ON_PICTURES));
        let fast = at_speed(&project, &["d"], rate(2.0));
        assert_eq!(7_250_000, clip(&fast, "d").end_us(), "{second}");
        assert_eq!(caption_spans(&project), caption_spans(&fast), "{second}");
    }
}

/// "a" and "c" play half of "k-1" each: it goes with the one that changes, or with the lower or
/// earlier one when both do.
#[test]
fn a_caption_across_a_cut_goes_with_the_clip_that_changes() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("c", "m2", 5.0, 10.0)],
            vec![caption_clip("k-1", 4 * SEC, 6 * SEC)],
        ],
        &[&["c", "a", "k-1"]],
    );
    for (speeds, start_s, end_s) in [
        (&[("c", 2.0)][..], 4.5, 5.5),
        (&[("a", 2.0)], 2.0, 3.0),
        (&[("c", 2.0), ("a", 0.5)], 8.0, 12.0),
    ] {
        let each = speeds.iter().map(|(id, x)| (id.to_string(), rate(*x)));
        let edited = apply_and_check_inverse(SetSpeeds::new(each.collect()), &project);
        assert_eq!(
            vec![("k-1", start_s, end_s)],
            caption_spans(&edited),
            "{speeds:?}"
        );
    }
}

/// "d-1" is said before the picture "c" starts. "a" plays as much of it as "d", or more than "c".
#[test]
fn a_caption_in_the_lead_goes_with_its_sound() {
    for (second, end_s) in SECOND_FILE.into_iter().flat_map(|m| [(m, 5.0), (m, 5.2)]) {
        let captions: [(&str, &[f64]); 2] = [("b", &[0.0, 2.0, 4.4]), ("d", &[4.4, end_s, 10.0])];
        assert_same_in_one_group(
            &captioned(two_scenes(second, (4.4, 4.4)), &captions),
            &[&["a", "b"], &["c", "d"], &["a", "b", "c", "d"]],
            &[reversed(), rate(2.0)],
            &format!("{second}, to {end_s} s"),
        );
    }
}

/// A sound that belongs to no picture is no scene's, so its own captions go with it.
#[test]
fn a_voice_over_in_parts_takes_its_captions_along() {
    let project = timeline(
        vec![vec![
            sound("b", "m1", 0.0, 4.5),
            playing("d", ClipType::Audio, "m1", 4.5, 10.0, 6.0),
        ]],
        &[],
    );
    assert_same_in_one_group(
        &captioned(
            project,
            &[("b", &[0.0, 2.0, 4.5]), ("d", &[4.5, 7.0, 10.0])],
        ),
        &[&["b"], &["d"], &["b", "d"]],
        &[reversed(), rate(2.0)],
        "voice-over",
    );
}

/// The voice-over "v" is linked with the picture it is spoken over, which is from another file. Its
/// transcript has the words of its captions, so they go with it (#296).
#[test]
fn a_voice_over_under_a_picture_takes_its_captions_along() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("c", "m2", 5.0, 10.0)],
            vec![sound("b", "m1", 0.0, 5.0), sound("v", "m3", 5.0, 10.0)],
        ],
        &[&["a", "b"], &["c", "v"]],
    );
    assert_same_in_one_group(
        &transcribed(captioned(
            project,
            &[("a", &[0.0, 2.0, 5.0]), ("v", &[5.0, 7.0, 10.0])],
        )),
        &[&["v"], &["c", "v"], &["a", "b"]],
        &[reversed(), rate(2.0)],
        "voice-over",
    );
}

/// "d" plays the media of "c" 0.7 s later, so neither plays over the middle of the other. There is
/// no other picture it could belong to.
#[test]
fn a_sound_far_from_its_picture_still_belongs_to_it() {
    let project = timeline(
        vec![
            vec![playing("c", ClipType::Video, "m1", 5.0, 6.0, 5.0)],
            vec![playing("d", ClipType::Audio, "m1", 5.7, 7.0, 5.0)],
            vec![caption_clip("k-1", 5_600_000, 7 * SEC)],
        ],
        &[&["c", "k-1"], &["c", "d"]],
    );
    let fast = at_speed(&project, &["c", "d"], rate(2.0));
    let caption = clip(&fast, "k-1");
    assert_eq!(clip(&fast, "d").end_us(), caption.end_us());
    assert_eq!(700_000, caption.duration_us);
}

/// The picture of the second scene is cut in two, "c" and "e", over one sound: it belongs to both.
#[test]
fn a_sound_under_two_pictures_belongs_to_both() {
    for second in SECOND_FILE {
        let project = timeline(
            vec![
                vec![
                    picture("a", "m1", 0.0, 5.0),
                    playing("c", ClipType::Video, second, 5.0, 8.0, 5.0),
                    playing("e", ClipType::Video, second, 8.0, 10.0, 8.0),
                ],
                vec![
                    sound("b", "m1", 0.0, 4.5),
                    playing("d", ClipType::Audio, second, 4.5, 10.0, 4.5),
                ],
            ],
            &[&["a", "b"], &["c", "e", "d"]],
        );
        let captions: [(&str, &[f64]); 2] =
            [("a", &[0.0, 2.0, 5.0]), ("d", &[5.0, 8.0, 9.0, 10.0])];
        assert_same_in_one_group(
            &captioned(project, &captions),
            &[&["e", "d"], &["a", "b"]],
            &[reversed(), rate(2.0)],
            second,
        );
    }
}

/// [`two_scenes`] with captions made on the sounds, and Link on the two pictures: each of `picks` puts
/// every clip where it goes without the Link. The pictures and sounds are in one link group then, and
/// the captions of each sound stay in a group with that sound alone.
fn assert_same_when_joined(sounds_s: (f64, f64), picks: &[&[&str]]) {
    let captions: [(&str, &[f64]); 2] = [
        ("b", &[0.0, 2.0, sounds_s.0]),
        ("d", &[sounds_s.1, 7.0, 10.0]),
    ];
    for second in SECOND_FILE {
        let project = captioned(two_scenes(second, sounds_s), &captions);
        let joined = LinkClips::new("a", "c").apply(&project).unwrap();
        let speeds = [reversed(), rate(2.0), ramp("hero")];
        assert_same_when_linked(&project, &joined, picks, &speeds, second);
    }
}

#[test]
fn captions_of_a_sound_go_with_it_when_link_joins_two_scenes() {
    assert_same_when_joined(
        (5.0, 5.0),
        &[&["c", "d"], &["c"], &["a", "b"], &["a", "b", "c", "d"]],
    );
}

#[test]
fn captions_of_a_sound_go_with_it_when_link_joins_two_scenes_after_a_j_cut() {
    assert_same_when_joined(
        (4.5, 4.5),
        &[&["c", "d"], &["a", "b"], &["a", "b", "c", "d"]],
    );
}

/// "c" is not linked with the captions of "d", so they can only go with "d".
#[test]
fn a_sound_alone_takes_the_captions_along_that_only_it_is_linked_with() {
    assert_same_when_joined((4.5, 4.5), &[&["d"]]);
}

/// "c-1" sticks out of "d", so the captions go with their pictures. "a-2" runs on under "c" for 0.4 s,
/// but "a" plays most of it.
#[test]
fn a_caption_that_runs_on_under_a_reversed_picture_stays_with_its_own() {
    let captions: [(&str, &[f64]); 2] = [("a", &[0.0, 2.0, 5.4]), ("c", &[5.4, 7.0, 10.0])];
    for second in SECOND_FILE {
        assert_same_in_one_group(
            &captioned(two_scenes(second, (5.5, 5.5)), &captions),
            &[&["c", "d"]],
            &[reversed()],
            second,
        );
    }
}

/// Without another scene in the group the captions go with the sound, though "a" is linked with them
/// too.
#[test]
fn a_sound_alone_takes_the_captions_of_a_single_scene_along() {
    let scene = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0)],
            vec![sound("b", "m1", 0.0, 4.5)],
        ],
        &[],
    );
    let project = in_one_group(captioned(scene, &[("a", &[0.0, 2.0, 4.5])]));
    assert_eq!(
        vec![
            ("a", 0.0, 5.0),
            ("b", 0.0, 2.25),
            ("a-1", 0.0, 1.0),
            ("a-2", 1.0, 2.25),
        ],
        spans(&at_speed(&project, &["b"], rate(2.0)))
    );
}

/// "d" is what is left of the sound of "a", under B-roll "e" from the same file. Both pictures play
/// all of it, and it plays over the middle of neither. It is still a sound of "a", so the caption,
/// made before the trim and longer than "d", stays with it when "a" changes alone.
#[test]
fn a_short_sound_under_two_pictures_of_its_file_keeps_its_caption() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 6.0)],
            vec![playing("e", ClipType::Video, "m1", 1.0, 5.0, 20.0)],
            vec![playing("d", ClipType::Audio, "m1", 1.5, 2.5, 1.5)],
        ],
        &[&["a", "d", "e"]],
    );
    let project = captioned(project, &[("a", &[1.4, 2.5])]);
    let fast = at_speed(&project, &["a"], rate(2.0));
    assert_eq!(3 * SEC, clip(&fast, "a").end_us());
    assert_eq!(vec![("a-1", 1.4, 2.5)], caption_spans(&fast));
}

// Several scenes in one link group: at a new speed each moves on its own, as when it is linked alone
// (#293).

/// Three scenes, each linked on its own: the pictures "a", "c" and "e", 4 s each, and their sounds "b",
/// "d" and "f", which meet `later_s` after the pictures do. The scenes are cut from `files`.
fn three_scenes(files: [&str; 3], later_s: f64) -> Project {
    let (one, two) = (4.0 + later_s, 8.0 + later_s);
    let [first, second, third] = files;
    timeline(
        vec![
            vec![
                playing("a", ClipType::Video, first, 0.0, 4.0, 0.0),
                playing("c", ClipType::Video, second, 4.0, 8.0, 10.0),
                playing("e", ClipType::Video, third, 8.0, 12.0, 20.0),
            ],
            vec![
                playing("b", ClipType::Audio, first, 0.0, one, 0.0),
                playing("d", ClipType::Audio, second, one, two, 10.0 + later_s),
                playing("f", ClipType::Audio, third, two, 12.0, 20.0 + later_s),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    )
}

/// The scenes are cut from one file, or from a file each.
const FILES: [[&str; 3]; 2] = [["m1", "m1", "m1"], ["m1", "m2", "m3"]];

/// `project` with one more layer that holds `clips`.
fn with_layer(mut project: Project, id: &str, clips: impl IntoIterator<Item = Clip>) -> Project {
    project.layers.push(Layer {
        clips: shared(clips),
        ..Layer::new(id)
    });
    project
}

/// `project` with one more link group.
fn with_link(project: Project, id: &str, clip_ids: &[&str]) -> Project {
    let group = LinkGroup {
        id: id.into(),
        clip_ids: clip_ids.iter().map(|id| id.to_string()).collect(),
    };
    let links = project.links.iter().cloned().chain([Arc::new(group)]);
    Project {
        links: links.collect(),
        ..project
    }
}

/// "p1" stays, and "p3" follows without a gap.
#[test]
fn the_middle_part_of_a_take_changes_its_speed() {
    for (speed, end_s) in [(2.0, 4.5), (0.5, 9.0), (0.25, 15.0)] {
        assert_eq!(
            vec![
                ("p1", 0.0, 3.0),
                ("p2", 3.0, end_s),
                ("p3", end_s, end_s + 3.0),
            ],
            spans(&at_speed(&talk(false, false), &["p2"], rate(speed)))
        );
    }
}

#[test]
fn a_scene_of_one_link_group_changes_as_when_linked_on_its_own() {
    let speeds = [rate(2.0), rate(1.5), rate(0.5), ramp("hero"), reversed()];
    let scenes: [&[&str]; 5] = [
        &["a", "b"],
        &["c", "d"],
        &["e", "f"],
        &["a", "b", "e", "f"],
        &["a", "b", "c", "d", "e", "f"],
    ];
    let pictures: [&[&str]; 3] = [&["a"], &["c"], &["e"]];
    let sounds: [&[&str]; 3] = [&["b"], &["d"], &["f"]];
    for (files, later_s) in FILES
        .into_iter()
        .flat_map(|files| [0.0, -0.5, 0.5].map(|later_s| (files, later_s)))
    {
        let what = format!("{files:?}, sounds {later_s} s later");
        let project = three_scenes(files, later_s);
        let (one, two) = (4.0 + later_s, 8.0 + later_s);
        let on_sounds: [(&str, &[f64]); 3] = [
            ("b", &[0.0, 2.0, one]),
            ("d", &[one, 6.0, two]),
            ("f", &[two, 10.0, 12.0]),
        ];
        assert_same_in_one_group(&project, &scenes, &speeds, &what);
        let captioned = captioned(project.clone(), &on_sounds);
        assert_same_in_one_group(&captioned, &scenes, &speeds, &format!("{what}, captions"));
        assert_same_in_one_group(&project, &pictures, &[rate(0.5)], &what);
        assert_same_in_one_group(&project, &sounds, &[rate(0.5)], &what);
    }
}

/// The captions of "f" stay in a group with "f" alone.
#[test]
fn scenes_joined_by_link_change_as_without_it() {
    let picks: [&[&str]; 3] = [&["a", "b"], &["c", "d"], &["c", "d", "e", "f"]];
    for (files, later_s) in FILES
        .into_iter()
        .flat_map(|files| [0.0, -0.5].map(|later_s| (files, later_s)))
    {
        let on_f: [(&str, &[f64]); 1] = [("f", &[8.0 + later_s, 10.0, 12.0])];
        let project = captioned(three_scenes(files, later_s), &on_f);
        for (x, y) in [("a", "c"), ("c", "e"), ("a", "e")] {
            let joined = LinkClips::new(x, y).apply(&project).unwrap();
            assert_same_when_linked(
                &project,
                &joined,
                &picks,
                &[rate(2.0), rate(0.5)],
                &format!("{files:?}, sounds {later_s} s later, {x} with {y}"),
            );
        }
    }
}

/// "f-1" is said before the picture "e" starts, all of it under "c": it still goes with "f".
#[test]
fn a_caption_under_the_scene_in_front_goes_with_its_sound() {
    let on_sounds: [(&str, &[f64]); 3] = [
        ("b", &[0.0, 3.0]),
        ("d", &[3.0, 7.0]),
        ("f", &[7.0, 8.0, 12.0]),
    ];
    for files in FILES {
        assert_same_in_one_group(
            &captioned(three_scenes(files, -1.0), &on_sounds),
            &[&["a", "b"], &["c", "d"]],
            &[rate(2.0), rate(0.5)],
            &format!("{files:?}"),
        );
    }
}

/// The B-roll over "e" is no scene of its own, though its layer holds more pictures than the talk's.
#[test]
fn what_plays_over_a_scene_goes_with_it() {
    let over = [
        ("r1", 8.5, 9.5),
        ("r2", 9.5, 10.5),
        ("r3", 10.5, 11.0),
        ("r4", 11.0, 11.5),
    ]
    .map(|(id, start_s, end_s)| picture(id, "m4", start_s, end_s));
    let project = with_layer(three_scenes(FILES[1], 0.5), "B-roll", over);
    let project = with_layer(project, "titles", [title("title", 8.0, 9.0)]);
    let project = with_link(project, "over", &["e", "r1", "r2", "r3", "r4", "title"]);
    assert_same_in_one_group(
        &project,
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
        &[rate(2.0), rate(0.5)],
        "B-roll and a title",
    );
    let slow = at_speed(&in_one_group(project), &["c", "d"], rate(0.5));
    assert_eq!(12_500_000, clip(&slow, "title").start_us);
}

/// A recording without a picture, cut in three: every sound is a scene.
#[test]
fn the_middle_part_of_a_recording_changes_its_speed() {
    let recording = timeline(
        vec![vec![
            playing("s1", ClipType::Audio, "m1", 0.0, 3.0, 0.0),
            playing("s2", ClipType::Audio, "m1", 3.0, 6.0, 4.0),
            playing("s3", ClipType::Audio, "m1", 6.0, 9.0, 8.0),
        ]],
        &[],
    );
    let captions: [(&str, &[f64]); 3] = [
        ("s1", &[0.0, 1.0, 3.0]),
        ("s2", &[3.0, 4.0, 6.0]),
        ("s3", &[6.0, 7.0, 9.0]),
    ];
    assert_same_in_one_group(
        &captioned(recording, &captions),
        &[&["s1"], &["s2"], &["s3"]],
        &[rate(2.0), rate(0.5)],
        "a recording",
    );
}

/// "b" is the sound of "a", and plays longer under "c".
#[test]
fn a_sound_that_runs_on_stays_with_the_picture_of_its_file() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 4.0),
                picture("c", "m2", 4.0, 10.0),
                picture("e", "m3", 10.0, 14.0),
            ],
            vec![sound("b", "m1", 0.0, 10.0)],
        ],
        &[&["a", "b"]],
    );
    assert_same_in_one_group(
        &project,
        &[&["a"], &["c"]],
        &[rate(0.5)],
        "a sound that runs on",
    );
}

/// The voice is from the file of "a", but plays under "e": it goes with "e".
#[test]
fn a_voice_over_goes_with_the_scene_it_plays_over() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 4.0),
                picture("c", "m2", 4.0, 8.0),
                picture("e", "m3", 8.0, 12.0),
            ],
            vec![playing("voice", ClipType::Audio, "m1", 9.0, 11.0, 20.0)],
        ],
        &[&["e", "voice"]],
    );
    assert_same_in_one_group(
        &project,
        &[&["a"], &["c"]],
        &[rate(2.0), rate(0.5)],
        "a voice-over",
    );
}

/// "d" starts so long before its picture "c" that it plays longer under "a", from the same file. It
/// stays in sync with "c", so it is where "c" is, and its captions too.
#[test]
fn a_sound_with_a_lead_longer_than_its_picture_goes_with_it() {
    let project = timeline(
        vec![
            vec![
                playing("a", ClipType::Video, "m1", 0.0, 5.0, 0.0),
                playing("c", ClipType::Video, "m1", 5.0, 8.0, 15.0),
                playing("e", ClipType::Video, "m1", 8.0, 11.0, 30.0),
            ],
            vec![
                playing("b", ClipType::Audio, "m1", 0.0, 1.0, 0.0),
                playing("d", ClipType::Audio, "m1", 1.0, 8.0, 11.0),
                playing("f", ClipType::Audio, "m1", 8.0, 11.0, 30.0),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    );
    let picks: [&[&str]; 2] = [&["c", "d"], &["a", "b", "c", "d", "e", "f"]];
    let speeds = [rate(2.0), rate(0.5)];
    assert_same_in_one_group(&project, &picks, &speeds, "a long lead");
    let captioned = captioned(project, &[("d", &[1.0, 3.0, 8.0])]);
    assert_same_in_one_group(&captioned, &picks, &speeds, "a long lead, captions");
}

/// The photos are the scenes, and the voices say whose the captions are.
#[test]
fn captions_go_with_the_voices_over_photos() {
    let photo = |id: &str, start_s: f64| Clip {
        r#type: ClipType::Photo,
        ..picture(id, "photo", start_s, start_s + 4.0)
    };
    let project = timeline(
        vec![
            vec![photo("p1", 0.0), photo("p2", 4.0), photo("p3", 8.0)],
            vec![
                sound("v1", "m1", 0.0, 3.0),
                sound("v2", "m2", 3.0, 7.0),
                sound("v3", "m3", 7.0, 12.0),
            ],
        ],
        &[&["p1", "v1"], &["p2", "v2"], &["p3", "v3"]],
    );
    let captions: [(&str, &[f64]); 3] = [
        ("v1", &[0.0, 3.0]),
        ("v2", &[3.0, 4.0, 7.0]),
        ("v3", &[7.0, 8.0, 12.0]),
    ];
    assert_same_in_one_group(
        &captioned(project, &captions),
        &[&["v1"], &["v2"]],
        &[rate(0.5)],
        "voices over photos",
    );
}

/// Music plays under every caption, and none goes with it. It plays as long with every scene, and goes
/// with the first of them, whatever the order of the links.
#[test]
fn linked_music_holds_no_scene_back() {
    let mut pictures = three_scenes(FILES[1], 0.0);
    pictures.layers.pop();
    pictures.links.clear();
    let captions: [(&str, &[f64]); 3] = [
        ("a", &[0.0, 4.0]),
        ("c", &[4.0, 8.0]),
        ("e", &[8.0, 10.0, 12.0]),
    ];
    let music = sound("music", "m9", 0.0, 12.0);
    let project = with_layer(captioned(pictures, &captions), "music", [music]);
    let picks: [&[&str]; 3] = [&["a"], &["c"], &["e"]];
    let speeds = [rate(2.0), rate(0.5)];
    assert_same_in_one_group(&project, &picks, &speeds, "with music");
    let mut linked = in_one_group(project.clone());
    Arc::make_mut(&mut linked.links[0]).clip_ids.reverse();
    assert_same_when_linked(&project, &linked, &picks, &speeds, "linked the other way");
}

// What plays over several scenes of one link group goes with the first scene whose middle it plays
// over (#304).

/// Three scenes of `lengths_s` seconds, each linked on its own: the pictures "a", "c" and "e", from
/// a file each, and their sounds "b", "d" and "f".
fn scenes_of(lengths_s: [f64; 3]) -> Project {
    let [first, second, third] = lengths_s;
    let (one, two, end) = (first, first + second, first + second + third);
    timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, one),
                picture("c", "m2", one, two),
                picture("e", "m3", two, end),
            ],
            vec![
                sound("b", "m1", 0.0, one),
                sound("d", "m2", one, two),
                sound("f", "m3", two, end),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    )
}

/// Each of [`scenes_of`] with its sound.
const EACH_SCENE: [&[&str]; 3] = [&["a", "b"], &["c", "d"], &["e", "f"]];

/// 12 s of scenes with the longest one in the middle, last and first.
const UNEVEN: [[f64; 3]; 3] = [[3.0, 6.0, 3.0], [3.0, 3.0, 6.0], [6.0, 3.0, 3.0]];

/// `project` with "over" from `start_s` to `end_s` on a layer above it: a title, a sound from a
/// file of its own, or a small picture.
fn with_over(project: &Project, start_s: f64, end_s: f64) -> [(&'static str, Project); 3] {
    [
        ("a title", title("over", start_s, end_s)),
        ("a sound", sound("over", "m4", start_s, end_s)),
        ("a small picture", picture("over", "m4", start_s, end_s)),
    ]
    .map(|(what, clip)| (what, with_layer(project.clone(), "over", [clip])))
}

#[test]
fn what_plays_over_the_whole_talk_keeps_its_start() {
    let speeds = [rate(2.0), rate(0.5)];
    for lengths in UNEVEN {
        let scenes = scenes_of(lengths);
        let mut music_below = scenes.clone();
        let music = Layer {
            clips: shared([sound("over", "m4", 0.0, 12.0)]),
            ..Layer::new("music")
        };
        music_below.layers.insert(0, music);
        let above = with_over(&scenes, 0.0, 12.0);
        for (what, project) in above.into_iter().chain([("music on L1", music_below)]) {
            let what = format!("{what} over {lengths:?}");
            assert_same_in_one_group(&project, &EACH_SCENE, &speeds, &what);
            let linked = in_one_group(project);
            for picked in EACH_SCENE {
                for speed in &speeds {
                    let edited = at_speed(&linked, picked, speed.clone());
                    let start_us = clip(&edited, "over").start_us;
                    assert_eq!(0, start_us, "{what}: {picked:?} at {speed:?}");
                }
            }
        }
    }
}

#[test]
fn a_voice_over_through_the_whole_talk_stays_with_its_captions() {
    for lengths in UNEVEN {
        let voice = sound("v", "m4", 0.0, 12.0);
        let talk = with_layer(scenes_of(lengths), "voice", [voice]);
        let captioned = captioned(talk, &[("v", &[0.0, 2.0, 5.0, 8.0, 12.0])]);
        let project = in_one_group(transcribed(captioned));
        for picked in EACH_SCENE {
            for speed in [rate(2.0), rate(0.5)] {
                let what = format!("{lengths:?}: {picked:?} at {speed:?}");
                let edited = at_speed(&project, picked, speed);
                assert_eq!(clip(&project, "v"), clip(&edited, "v"), "{what}");
                assert_eq!(
                    captions_of(&project, "v"),
                    captions_of(&edited, "v"),
                    "{what}"
                );
            }
        }
    }
}

/// It starts a little before "c" and ends a little after it.
#[test]
fn what_runs_on_into_both_neighbours_goes_with_the_scene_between() {
    for (what, project) in with_over(&scenes_of([4.0; 3]), 3.5, 8.5) {
        let linked = with_link(project.clone(), "over", &["c", "over"]);
        let speeds = [rate(2.0), rate(0.5)];
        assert_same_when_linked(&linked, &in_one_group(project), &EACH_SCENE, &speeds, what);
    }
}

/// It plays longest with "c", but over the middle of "a" alone.
#[test]
fn what_plays_over_one_middle_goes_with_that_scene() {
    for (what, project) in with_over(&scenes_of([2.0, 10.0, 3.0]), 0.5, 6.0) {
        assert_same_in_one_group(&project, &EACH_SCENE, &[rate(2.0), rate(0.5)], what);
    }
}

/// The title plays over the middles of "c" and "e", and longest with "e".
#[test]
fn of_two_middles_the_first_one_counts() {
    let project = with_layer(
        scenes_of([4.0, 3.0, 6.0]),
        "titles",
        [title("over", 3.0, 13.0)],
    );
    let linked = with_link(project.clone(), "over", &["c", "over"]);
    let speeds = [rate(2.0), rate(0.5)];
    assert_same_when_linked(
        &linked,
        &in_one_group(project),
        &EACH_SCENE,
        &speeds,
        "a title",
    );
}

/// "d" is in sync with "c" and starts so long before it that it plays over the middle of "a".
#[test]
fn a_sound_goes_with_its_own_file_before_a_middle() {
    let project = timeline(
        vec![
            vec![
                playing("a", ClipType::Video, "m1", 0.0, 4.0, 0.0),
                playing("c", ClipType::Video, "m2", 4.0, 8.0, 10.0),
                playing("e", ClipType::Video, "m3", 8.0, 12.0, 20.0),
            ],
            vec![playing("d", ClipType::Audio, "m2", 1.0, 5.5, 7.0)],
        ],
        &[],
    );
    let linked = with_link(project.clone(), "its", &["c", "d"]);
    assert_same_when_linked(
        &linked,
        &in_one_group(project),
        &[&["a"]],
        &[rate(0.5)],
        "a long lead",
    );
}

/// All from one file: "d" plays over the middle of "a" too, and longer with "c".
#[test]
fn a_middle_does_not_choose_among_the_pictures_of_a_sounds_file() {
    let project = timeline(
        vec![
            vec![
                playing("a", ClipType::Video, "m1", 0.0, 5.0, 0.0),
                playing("c", ClipType::Video, "m1", 5.0, 8.0, 15.0),
                playing("e", ClipType::Video, "m1", 8.0, 11.0, 30.0),
            ],
            vec![
                playing("b", ClipType::Audio, "m1", 0.0, 2.4, 0.0),
                playing("d", ClipType::Audio, "m1", 2.4, 8.0, 12.4),
                playing("f", ClipType::Audio, "m1", 8.0, 11.0, 30.0),
            ],
        ],
        &[&["a", "b"], &["c", "d"], &["e", "f"]],
    );
    assert_same_in_one_group(&project, &[&["a", "b"]], &[rate(0.5)], "one file");
}

#[test]
fn music_over_a_recording_holds_no_part_back() {
    let recording = timeline(
        vec![
            vec![
                playing("s1", ClipType::Audio, "m1", 0.0, 3.0, 0.0),
                playing("s2", ClipType::Audio, "m1", 3.0, 6.0, 4.0),
                playing("s3", ClipType::Audio, "m1", 6.0, 12.0, 8.0),
            ],
            vec![sound("music", "m4", 0.0, 12.0)],
        ],
        &[],
    );
    assert_same_in_one_group(
        &recording,
        &[&["s1"], &["s2"], &["s3"]],
        &[rate(2.0), rate(0.5)],
        "music over a recording",
    );
}

/// Most of the title plays after "c", so it doesn't wait for what "c" grows. It goes where "c" goes.
#[test]
fn a_title_that_runs_on_goes_with_its_scene() {
    let titled = with_layer(
        three_scenes(FILES[1], 0.0),
        "titles",
        [title("title", 7.0, 9.5)],
    );
    let project = with_link(titled, "title", &["c", "title"]);
    let slow = at_speed(&project, &["a", "b", "c", "d"], rate(0.5));
    assert_eq!(8 * SEC, clip(&slow, "c").start_us);
    assert_eq!(11 * SEC, clip(&slow, "title").start_us);
}

/// The title plays in the pause between "c" and "e", nearer to "e".
#[test]
fn a_title_in_a_pause_goes_with_the_nearest_scene() {
    let project = timeline(
        vec![
            vec![
                picture("a", "m1", 0.0, 4.0),
                picture("c", "m2", 4.0, 8.0),
                picture("e", "m3", 10.0, 14.0),
            ],
            vec![title("title", 9.0, 9.8)],
        ],
        &[&["e", "title"]],
    );
    assert_same_in_one_group(
        &project,
        &[&["a"], &["c"]],
        &[rate(2.0), rate(0.5)],
        "a title in a pause",
    );
}

// Whose a caption is: the clip's whose transcript has its words. Its place tells only where no
// transcript does, and music says nothing by its place beside a video (#296).

/// `project`, all of it at 1x, with the transcripts that Auto captions keeps: "a" says the words of the
/// captions "a-1", "a-2" and so on.
fn transcribed(mut project: Project) -> Project {
    let clips = || project.layers.iter().flat_map(|l| &l.clips);
    let transcript = |clip: &Arc<Clip>| {
        let to_media_us = clip.source.as_ref()?.in_point_us - clip.start_us;
        let made_on_it = format!("{}-", clip.id);
        let words: Vec<Word> = clips()
            .filter(|c| c.id.starts_with(&made_on_it))
            .flat_map(|c| {
                let words = c.caption.iter().flat_map(|spec| &spec.words);
                words.map(|w| Word {
                    start_us: c.start_us + w.start_us + to_media_us,
                    end_us: c.start_us + w.end_us + to_media_us,
                    ..w.clone()
                })
            })
            .collect();
        (!words.is_empty()).then(|| Transcript::new(&clip.id, "en", words))
    };
    let transcripts: Vec<Transcript> = clips().filter_map(transcript).collect();
    project.transcripts = shared(transcripts);
    project
}

/// `project` with music from a file of its own, 0-10 s, on L1 below everything or on the top layer.
fn with_music(mut project: Project, lowest: bool) -> Project {
    let layer = Layer {
        clips: shared([sound("music", "m9", 0.0, 10.0)]),
        ..Layer::new("music")
    };
    let at = if lowest { 0 } else { project.layers.len() };
    project.layers.insert(at, layer);
    project
}

/// The captions of `scenes` are where they are with the music not linked when each of `picks` changes
/// along with the music, and where they were when the music changes alone.
fn assert_music_takes_no_captions(scenes: &Project, picks: &[&[&str]], what: &str) {
    for lowest in [true, false] {
        let project = with_music(in_one_group(scenes.clone()), lowest);
        let linked = in_one_group(project.clone());
        for speed in [reversed(), rate(2.0), rate(0.5)] {
            for picked in picks {
                assert_eq!(
                    caption_spans(&at_speed(&project, picked, speed.clone())),
                    caption_spans(&at_speed(&linked, picked, speed.clone())),
                    "{what}, music on L1 {lowest}: {picked:?} at {speed:?}"
                );
            }
            assert_eq!(
                caption_spans(&linked),
                caption_spans(&at_speed(&linked, &["music"], speed.clone())),
                "{what}, music on L1 {lowest}: the music alone at {speed:?}"
            );
        }
    }
}

#[test]
fn linked_music_that_changes_too_takes_no_captions_along() {
    let picks: [&[&str]; 2] = [&["a", "b", "c", "d", "music"], &["c", "d", "music"]];
    for second in SECOND_FILE {
        let scenes = captioned(two_scenes(second, (5.0, 5.0)), &ON_PICTURES);
        assert_music_takes_no_captions(&scenes, &picks, second);
        for lowest in [true, false] {
            let linked = in_one_group(with_music(scenes.clone(), lowest));
            assert_eq!(
                vec![
                    ("a-2", 0.0, 3.0),
                    ("a-1", 3.0, 5.0),
                    ("c-2", 5.0, 8.0),
                    ("c-1", 8.0, 10.0),
                ],
                caption_spans(&at_speed(&linked, picks[0], reversed())),
                "{second}, music on L1 {lowest}"
            );
        }
    }
}

/// The scenes have their sounds still in them, so no sound but the music is linked.
#[test]
fn linked_music_takes_no_captions_from_pictures_with_their_sounds() {
    for second in SECOND_FILE {
        let mut scenes = two_scenes(second, (5.0, 5.0));
        scenes.layers.pop();
        scenes.links.clear();
        assert_music_takes_no_captions(
            &captioned(scenes, &ON_PICTURES),
            &[&["a", "c", "music"], &["c", "music"]],
            second,
        );
    }
}

/// Two photos are no videos: any sound can say the captions by its place, the music too. The
/// transcript of the voice-over tells that they are its own.
#[test]
fn a_voice_over_with_music_over_photos_keeps_its_captions() {
    let photo = |id: &str, start_s: f64| Clip {
        r#type: ClipType::Photo,
        ..picture(id, "photo", start_s, start_s + 5.0)
    };
    let voice_over = timeline(
        vec![
            vec![photo("p1", 0.0), photo("p2", 5.0)],
            vec![sound("v", "m3", 0.5, 9.5)],
        ],
        &[],
    );
    let project = transcribed(captioned(voice_over, &[("v", &[0.5, 4.0, 9.5])]));
    for lowest in [true, false] {
        let linked = in_one_group(with_music(project.clone(), lowest));
        for (speed, captions) in [
            (reversed(), vec![("v-2", 0.5, 6.0), ("v-1", 6.0, 9.5)]),
            (rate(2.0), vec![("v-1", 0.5, 2.25), ("v-2", 2.25, 5.0)]),
        ] {
            assert_eq!(
                captions,
                caption_spans(&at_speed(&linked, &["v", "music"], speed.clone())),
                "music on L1 {lowest}: {speed:?}"
            );
            assert_eq!(
                caption_spans(&linked),
                caption_spans(&at_speed(&linked, &["music"], speed.clone())),
                "music on L1 {lowest}: the music alone at {speed:?}"
            );
        }
    }
}

/// "a" with its sound "b", then "c", from another file, with the voice-over "v" from a third one over
/// it, to 9.5 s. "c" has its sound still in it, or the detached sound "d". The clips have the
/// `captions` and their transcripts.
fn voice_over(detached: bool, from_s: f64, captions: &[(&str, &[f64])]) -> Project {
    let mut project = two_scenes("m2", (5.0, 5.0));
    if !detached {
        project = without(&project, "d");
        project.links.pop();
    }
    let voice = playing("v", ClipType::Audio, "m3", from_s, 9.5, 20.0);
    let project = with_link(with_layer(project, "voice", [voice]), "voice", &["c", "v"]);
    transcribed(captioned(project, captions))
}

/// The captions of [`voice_over`] where only "a" and the voice-over have some.
const ON_VOICE: [(&str, &[f64]); 2] = [("a", &[0.0, 2.0, 5.0]), ("v", &[5.5, 7.0, 9.5])];

/// `project` as it is linked, and with every clip in one link group.
fn both_ways(project: Project) -> [(&'static str, Project); 2] {
    let grouped = in_one_group(project.clone());
    [("scene by scene", project), ("one group", grouped)]
}

/// The captions made on `source_id` with their starts and ends in seconds.
fn captions_of<'a>(project: &'a Project, source_id: &str) -> Vec<(&'a str, f64, f64)> {
    let made_on_it = format!("{source_id}-");
    let mut spans = caption_spans(project);
    spans.retain(|(id, ..)| id.starts_with(&made_on_it));
    spans
}

/// How much later than the voice-over each of its captions starts, and how long it is.
fn on_the_voice_over(project: &Project) -> Vec<(i64, i64)> {
    let voice_us = clip(project, "v").start_us;
    let captions = captions_of(project, "v").into_iter();
    captions
        .map(|(id, ..)| clip(project, id))
        .map(|c| (c.start_us - voice_us, c.duration_us))
        .collect()
}

/// "c" and "d" at each of `speeds`: the voice-over and its captions stay.
fn assert_the_voice_over_stays(project: &Project, speeds: &[Speed], what: &str) {
    for speed in speeds {
        let edited = at_speed(project, &["c", "d"], speed.clone());
        assert_eq!(clip(project, "v"), clip(&edited, "v"), "{what}: {speed:?}");
        assert_eq!(
            captions_of(project, "v"),
            captions_of(&edited, "v"),
            "{what}: {speed:?}"
        );
    }
}

#[test]
fn a_voice_over_with_a_transcript_takes_its_captions_along() {
    for detached in [false, true] {
        let with_scene: &[&str] = if detached {
            &["c", "d", "v"]
        } else {
            &["c", "v"]
        };
        for (linked, project) in both_ways(voice_over(detached, 5.5, &ON_VOICE)) {
            for (speed, captions) in [
                (reversed(), [("v-2", 5.5, 8.0), ("v-1", 8.0, 9.5)]),
                (rate(2.0), [("v-1", 5.5, 6.25), ("v-2", 6.25, 7.5)]),
            ] {
                for picked in [&["v"], with_scene] {
                    assert_eq!(
                        captions.to_vec(),
                        captions_of(&at_speed(&project, picked, speed.clone()), "v"),
                        "{linked}, detached {detached}: {picked:?} at {speed:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_scene_that_changes_alone_leaves_the_captions_of_its_voice_over() {
    for (linked, project) in both_ways(voice_over(true, 5.5, &ON_VOICE)) {
        assert_the_voice_over_stays(&project, &[reversed(), rate(2.0)], linked);
    }
    for (linked, project) in both_ways(voice_over(false, 5.5, &ON_VOICE)) {
        for speed in [reversed(), rate(2.0)] {
            let edited = at_speed(&project, &["c"], speed.clone());
            assert_eq!(
                caption_spans(&project),
                caption_spans(&edited),
                "{linked}, the sound in \"c\": {speed:?}"
            );
        }
    }
}

/// The voice-over talks while "c" does, each with captions on a layer of its own.
#[test]
fn of_two_that_talk_at_once_each_keeps_its_captions() {
    let on_scenes: [(&str, &[f64]); 2] = [("a", &[0.0, 2.0, 5.0]), ("c", &[5.0, 6.8, 10.0])];
    let mut project = voice_over(true, 5.5, &on_scenes);
    project.layers.last_mut().unwrap().id = "captions of the scenes".into();
    let project = transcribed(captioned(project, &[("v", &[5.5, 7.3, 9.5])]));
    for (linked, project) in both_ways(project) {
        for (speed, of_the_scene, of_the_voice) in [
            (
                reversed(),
                [("c-2", 5.0, 8.2), ("c-1", 8.2, 10.0)],
                [("v-2", 5.5, 7.7), ("v-1", 7.7, 9.5)],
            ),
            (
                rate(2.0),
                [("c-1", 5.0, 5.9), ("c-2", 5.9, 7.5)],
                [("v-1", 5.5, 6.4), ("v-2", 6.4, 7.5)],
            ),
        ] {
            let what = format!("{linked}: {speed:?}");
            let scene = at_speed(&project, &["c", "d"], speed.clone());
            assert_eq!(of_the_scene.to_vec(), captions_of(&scene, "c"), "{what}");
            assert_eq!(
                captions_of(&project, "v"),
                captions_of(&scene, "v"),
                "{what}"
            );
            let voice = at_speed(&project, &["v"], speed.clone());
            assert_eq!(
                captions_of(&project, "c"),
                captions_of(&voice, "c"),
                "{what}"
            );
            assert_eq!(of_the_voice.to_vec(), captions_of(&voice, "v"), "{what}");
        }
    }
}

/// "v" runs from the middle of "a" to the middle of "c". It moves with one of them, and its captions
/// with it, though the pictures play as much of them.
#[test]
fn a_voice_over_across_a_cut_keeps_its_captions() {
    let project = timeline(
        vec![
            vec![picture("a", "m1", 0.0, 5.0), picture("c", "m2", 5.0, 10.0)],
            vec![playing("v", ClipType::Audio, "m3", 3.0, 8.0, 20.0)],
        ],
        &[&["a", "c", "v"]],
    );
    let project = transcribed(captioned(project, &[("v", &[3.0, 4.5, 6.5, 8.0])]));
    for (linked, project) in both_ways(project) {
        for (picked, speed) in [["a"].as_slice(), &["c"], &["a", "c"]]
            .into_iter()
            .flat_map(|picked| [reversed(), rate(2.0), rate(0.5)].map(|s| (picked, s)))
        {
            let edited = at_speed(&project, picked, speed.clone());
            assert_eq!(
                on_the_voice_over(&project),
                on_the_voice_over(&edited),
                "{linked}: {picked:?} at {speed:?}"
            );
        }
    }
}

/// `project` with one long word in every caption, so that no other word of it tells whose it is.
fn one_word_each(mut project: Project) -> Project {
    for clip in project.layers.iter_mut().flat_map(|l| &mut l.clips) {
        let clip = Arc::make_mut(clip);
        if let Some(spec) = &mut clip.caption {
            spec.words = vec![Word::new("x", 0, clip.duration_us)];
        }
    }
    transcribed(project)
}

/// The first word of "v" began 0.2 s before the clip does, and its caption starts with the clip.
#[test]
fn a_voice_over_that_starts_inside_a_word_keeps_its_captions() {
    let mut project = in_one_group(one_word_each(voice_over(true, 5.5, &ON_VOICE)));
    let of_the_voice = project.transcripts.iter_mut().find(|t| t.clip_id == "v");
    Arc::make_mut(of_the_voice.unwrap()).words[0].start_us -= 200_000;
    assert_the_voice_over_stays(&project, &[reversed(), rate(2.0)], "a cut word");
}

/// Reversed, a word starts on the timeline where it ends in the file.
#[test]
fn a_voice_over_at_a_speed_of_its_own_keeps_its_captions() {
    let project = in_one_group(one_word_each(voice_over(true, 5.5, &ON_VOICE)));
    let backwards_and_fast = Speed {
        reverse: true,
        ..rate(1.7)
    };
    for own in [reversed(), rate(1.7), backwards_and_fast, ramp("hero")] {
        let project = at_speed(&project, &["v"], own.clone());
        let what = format!("the voice-over at {own:?}");
        assert_the_voice_over_stays(&project, &[reversed(), rate(2.0)], &what);
    }
}

/// The last word of "a" ends where "v" starts. "c" was trimmed at its start, to 5 s of its file, and its
/// transcript still has the word that ended there and the one before it.
#[test]
fn a_word_that_ends_where_a_caption_starts_says_nothing() {
    let captions: [(&str, &[f64]); 2] = [("a", &[0.0, 2.0, 5.0]), ("v", &[5.0, 7.0, 9.5])];
    let mut project = voice_over(true, 5.0, &captions);
    let trimmed = [(4_000_000, 4_500_000), (4_500_000, 5_000_000)];
    let words = trimmed.map(|(from, to)| Word::new("trimmed", from, to));
    let of_c = Transcript::new("c", "en", words.to_vec());
    project.transcripts.push(Arc::new(of_c));
    let project = in_one_group(project);
    let speeds = [reversed(), rate(2.0)];
    assert_the_voice_over_stays(&project, &speeds, "with \"c\" trimmed");
    for (picked, speed) in [["a", "b"].as_slice(), &["a", "b", "c", "d"]]
        .into_iter()
        .flat_map(|picked| speeds.clone().map(|speed| (picked, speed)))
    {
        let edited = at_speed(&project, picked, speed.clone());
        assert_eq!(
            on_the_voice_over(&project),
            on_the_voice_over(&edited),
            "{picked:?} at {speed:?}"
        );
    }
}

/// Every speed rounds the captions to a microsecond once more, and the words only once.
#[test]
fn a_voice_over_keeps_its_captions_after_several_speeds() {
    let captions: [(&str, &[f64]); 2] = [
        ("a", &[0.0, 2.0, 5.0]),
        ("v", &[5.5, 6.123457, 7.234569, 9.5]),
    ];
    let project = in_one_group(one_word_each(voice_over(true, 5.5, &captions)));
    for (first, second) in [(1.1, 1.3), (1.3, 0.7), (1.7, 1.2), (3.0, 1.1), (3.0, 1.0)] {
        let once = at_speed(&project, &["v"], rate(first));
        let twice = at_speed(&once, &["v"], rate(second));
        let what = format!("{first}x, then {second}x");
        assert_the_voice_over_stays(&twice, &[reversed(), rate(2.0)], &what);
    }
}

/// The start of "v" is trimmed by 0.3 s after its captions were made, inside the first word of "v-1".
/// The second one still tells whose the caption is, though "c" plays more of it than "v" does.
#[test]
fn a_voice_over_trimmed_at_its_start_keeps_its_captions() {
    let project = voice_over(true, 5.5, &ON_VOICE);
    let trim = TrimClip::new("v", Edge::Start, 5_800_000);
    for (linked, project) in both_ways(trim.apply(&project).unwrap()) {
        for (speed, captions) in [
            (rate(2.0), [("v-1", 5.65, 6.4), ("v-2", 6.4, 7.65)]),
            (reversed(), [("v-2", 5.8, 8.3), ("v-1", 8.3, 9.8)]),
        ] {
            assert_eq!(
                captions.to_vec(),
                captions_of(&at_speed(&project, &["v"], speed.clone()), "v"),
                "{linked}: {speed:?}"
            );
        }
        assert_the_voice_over_stays(&project, &[reversed(), rate(2.0)], linked);
    }
}

/// "c" is linked with the captions of "d" too. The transcript tells which of the two they were made on.
#[test]
fn a_sound_alone_takes_the_captions_along_that_have_its_words() {
    let on_sounds: [(&str, &[f64]); 2] = [("b", &[0.0, 2.0, 4.5]), ("d", &[4.5, 7.0, 10.0])];
    for second in SECOND_FILE {
        let scenes = two_scenes(second, (4.5, 4.5));
        let project = in_one_group(transcribed(captioned(scenes.clone(), &on_sounds)));
        assert_eq!(
            vec![("d-1", 4.5, 5.75), ("d-2", 5.75, 7.25)],
            captions_of(&at_speed(&project, &["d"], rate(2.0)), "d"),
            "{second}, made on the sounds"
        );
        let project = in_one_group(transcribed(captioned(scenes, &ON_PICTURES)));
        assert_eq!(
            caption_spans(&project),
            caption_spans(&at_speed(&project, &["d"], rate(2.0))),
            "{second}, made on the pictures"
        );
    }
}
