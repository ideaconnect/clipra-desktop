//! Copy, Cut and Paste of clips (#196, ported from the phone's #340): `CopiedClips::of` takes
//! exactly the clips [`DeleteClips`] would remove with the selection, and `PasteClips` puts them
//! back at the playhead, keeping their spacing and their own layers where it can.

use std::collections::{BTreeSet, VecDeque};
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

fn caption_clip(id: &str, start: i64, end: i64) -> Clip {
    Clip {
        caption: Some(CaptionSpec::new(vec![
            Word::new("x", 0, (end - start) / 2),
            Word::new("y", (end - start) / 2, end - start),
        ])),
        ..Clip::new(id, ClipType::Caption, start, end - start)
    }
}

// L1: "intro" (0-2 s) then "street" (2-8 s, media 1-7 s). L2: music at 0-1 s and 9-10 s. The
// same layout as `detached_sound.rs`'s fixture.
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

/// `project()` with "street"'s sound detached onto L2 as "sound" (group "g", street first),
/// its own captions "cap1" (2-5 s) and "cap2" (5-8 s) on L3 linked to `source_id` (group
/// "gcap", `source_id` first), and a transcript of "street". Seven clips in all: intro,
/// street, sound, song, outro, cap1, cap2.
fn captioned_fixture(source_id: &str) -> Project {
    let mut p = ExtractAudio::new("street")
        .ids(ids(&["sound", "g"]))
        .apply(&project())
        .unwrap();
    p.layers.push(Layer {
        clips: vec![
            caption_clip("cap1", 2 * SEC, 5 * SEC),
            caption_clip("cap2", 5 * SEC, 8 * SEC),
        ],
        ..Layer::new("L3")
    });
    p.links.push(LinkGroup {
        id: "gcap".into(),
        clip_ids: vec![source_id.to_string(), "cap1".into(), "cap2".into()],
    });
    p.transcripts.push(Transcript::new(
        "street",
        "en",
        vec![Word::new("hi", 0, SEC), Word::new("there", SEC, 2 * SEC)],
    ));
    p
}

/// The fixture: captions linked to "street" directly.
fn fixture() -> Project {
    captioned_fixture("street")
}

/// The fixture's second shape for test 12: captions reached only through "sound".
fn fixture_captions_on_sound() -> Project {
    captioned_fixture("sound")
}

fn clip<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn layer_of<'a>(project: &'a Project, id: &str) -> &'a str {
    &project.find_clip(id).unwrap().0.id
}

fn without_layer(mut project: Project, layer_id: &str) -> Project {
    project.layers.retain(|l| l.id != layer_id);
    project
}

/// `project` with every clip id, link group id and transcript clip id in `map` (from, to)
/// replaced, so a result built with predictable new ids can be compared with the project it
/// came from.
fn rename(mut project: Project, map: &[(&str, &str)]) -> Project {
    let renamed = |id: &str| -> String {
        map.iter()
            .find(|(from, _)| *from == id)
            .map(|(_, to)| to.to_string())
            .unwrap_or_else(|| id.to_string())
    };
    for layer in &mut project.layers {
        for clip in &mut layer.clips {
            clip.id = renamed(&clip.id);
        }
    }
    for group in &mut project.links {
        group.id = renamed(&group.id);
        for id in &mut group.clip_ids {
            *id = renamed(id);
        }
    }
    for transcript in &mut project.transcripts {
        transcript.clip_id = renamed(&transcript.clip_id);
    }
    project
}

fn ids_of(copied: &CopiedClips) -> BTreeSet<String> {
    copied.clips.iter().map(|(_, c)| c.id.clone()).collect()
}

fn all_clip_ids(project: &Project) -> BTreeSet<String> {
    project
        .layers
        .iter()
        .flat_map(|l| l.clips.iter().map(|c| c.id.clone()))
        .collect()
}

fn selection(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

// Tests 1-4: the layer rule, on a project with a clip "a" (0-2 s) on L2, L1 below it and L3,
// L4 above, with a blocking clip at the paste target (10-12 s) on each layer named in
// `blocked`.
fn layers_project(blocked: &[&str]) -> Project {
    let mut layers = vec![
        Layer::new("L1"),
        Layer {
            clips: vec![Clip::new("a", ClipType::Video, 0, 2 * SEC)],
            ..Layer::new("L2")
        },
        Layer::new("L3"),
        Layer::new("L4"),
    ];
    for layer in &mut layers {
        if blocked.contains(&layer.id.as_str()) {
            layer
                .clips
                .push(Clip::new("blocker", ClipType::Video, 10 * SEC, 2 * SEC));
        }
    }
    Project {
        layers,
        ..Project::new("p", "p")
    }
}

fn paste_a(base: &Project, at_us: i64) -> Project {
    let copied = CopiedClips::of(base, &selection(&["a"])).unwrap();
    PasteClips::new(copied, at_us)
        .ids(ids(&["a2", "newlayer"]))
        .apply(base)
        .unwrap()
}

#[test]
fn own_layer_free_with_a_free_layer_below_stays_on_its_own_layer() {
    let pasted = paste_a(&layers_project(&[]), 10 * SEC);
    assert_eq!("L2", layer_of(&pasted, "a2"));
}

#[test]
fn own_layer_taken_there_with_room_below_and_above_goes_above() {
    let pasted = paste_a(&layers_project(&["L2"]), 10 * SEC);
    assert_eq!("L3", layer_of(&pasted, "a2"));
}

#[test]
fn own_layer_locked_goes_above() {
    let locked = SetLayerLocked::new("L2", true)
        .apply(&layers_project(&[]))
        .unwrap();
    let pasted = paste_a(&locked, 10 * SEC);
    assert_eq!("L3", layer_of(&pasted, "a2"));
}

#[test]
fn no_room_on_or_above_makes_a_new_layer_on_top() {
    let pasted = paste_a(&layers_project(&["L2", "L3", "L4"]), 10 * SEC);
    assert_eq!(5, pasted.layers.len());
    assert_eq!("newlayer", layer_of(&pasted, "a2"));
    assert_eq!(10 * SEC, clip(&pasted, "a2").start_us);
}

/// Test 5: copying "street" takes its sound and both its captions along; pasted at 12 s, each
/// keeps its distance from "street"'s old start (2 s), on the layer it came from.
#[test]
fn copying_street_takes_its_sound_and_captions_and_keeps_their_spacing() {
    let base = fixture();
    let copied = CopiedClips::of(&base, &selection(&["street"])).unwrap();
    let pasted = PasteClips::new(copied, 12 * SEC)
        .ids(ids(&[
            "street2", "sound2", "cap1-2", "cap2-2", "g2", "gcap2",
        ]))
        .apply(&base)
        .unwrap();
    assert_eq!(12 * SEC, clip(&pasted, "street2").start_us);
    assert_eq!("L1", layer_of(&pasted, "street2"));
    assert_eq!(12 * SEC, clip(&pasted, "sound2").start_us);
    assert_eq!("L2", layer_of(&pasted, "sound2"));
    assert_eq!(12 * SEC, clip(&pasted, "cap1-2").start_us);
    assert_eq!("L3", layer_of(&pasted, "cap1-2"));
    assert_eq!(15 * SEC, clip(&pasted, "cap2-2").start_us);
    assert_eq!("L3", layer_of(&pasted, "cap2-2"));

    let mut copy_partners = pasted.linked_partners("street2");
    copy_partners.sort();
    assert_eq!(vec!["cap1-2", "cap2-2", "sound2"], copy_partners);

    let mut original_partners = pasted.linked_partners("street");
    original_partners.sort();
    assert_eq!(vec!["cap1", "cap2", "sound"], original_partners);

    let copied_transcript = pasted
        .transcripts
        .iter()
        .find(|t| t.clip_id == "street2")
        .unwrap();
    assert_eq!(clip(&base, "street").id, "street"); // sanity: the original is untouched
    let original_transcript = base
        .transcripts
        .iter()
        .find(|t| t.clip_id == "street")
        .unwrap();
    assert_eq!(original_transcript.words, copied_transcript.words);
}

/// Test 6: Copy, then `DeleteClips` with ripple, then Paste at "street"'s old start gives the
/// project back, ids aside.
#[test]
fn copy_delete_and_paste_at_the_old_start_gives_the_project_back() {
    let original = fixture();
    let copied = CopiedClips::of(&original, &selection(&["street"])).unwrap();
    let deleted = DeleteClips {
        clip_ids: selection(&["street"]),
        ripple: true,
    }
    .apply(&original)
    .unwrap();
    let pasted = PasteClips::new(copied, 2 * SEC)
        .ids(ids(&[
            "street2", "sound2", "cap1-2", "cap2-2", "g2", "gcap2",
        ]))
        .apply(&deleted)
        .unwrap();
    let back = rename(
        pasted,
        &[
            ("street2", "street"),
            ("sound2", "sound"),
            ("cap1-2", "cap1"),
            ("cap2-2", "cap2"),
            ("g2", "g"),
            ("gcap2", "gcap"),
        ],
    );
    assert_eq!(original, back);
}

/// Test 7: a linked title 1 s before its clip; Paste puts both at their new distance from the
/// playhead, and refuses when the title would start before 0.
#[test]
fn a_linked_title_keeps_its_distance_and_refuses_before_zero() {
    let base = Project {
        layers: vec![
            Layer {
                clips: vec![Clip::new("title", ClipType::Text, SEC, SEC)],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Clip::new("clip", ClipType::Video, 2 * SEC, 3 * SEC)],
                ..Layer::new("L2")
            },
        ],
        links: vec![LinkGroup {
            id: "g".into(),
            clip_ids: vec!["clip".into(), "title".into()],
        }],
        ..Project::new("p", "p")
    };
    let copied = CopiedClips::of(&base, &selection(&["clip"])).unwrap();
    let pasted = PasteClips::new(copied.clone(), 5 * SEC)
        .ids(ids(&["clip2", "title2", "g2"]))
        .apply(&base)
        .unwrap();
    assert_eq!(5 * SEC, clip(&pasted, "clip2").start_us);
    assert_eq!(4 * SEC, clip(&pasted, "title2").start_us);

    let refused = PasteClips::new(copied, 500_000)
        .ids(ids(&["clip3", "title3", "g3"]))
        .apply(&base)
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, refused.reason);
}

/// Test 8: through `EditHistory`, one Undo after a Paste gives the project back.
#[test]
fn undo_after_a_paste_gives_the_project_back() {
    let base = fixture();
    let copied = CopiedClips::of(&base, &selection(&["street"])).unwrap();
    let mut history = EditHistory::new(base.clone());
    history
        .apply(PasteClips::new(copied, 12 * SEC).ids(ids(&[
            "street2", "sound2", "cap1-2", "cap2-2", "g2", "gcap2",
        ])))
        .unwrap();
    assert!(history.can_undo());
    let undone = history.undo();
    assert_eq!(base, *undone);
    assert!(!history.can_undo());
}

/// Test 9: a caption copied alone makes no link group.
#[test]
fn a_caption_is_copied_alone_with_no_group() {
    let base = fixture();
    let copied = CopiedClips::of(&base, &selection(&["cap1"])).unwrap();
    assert_eq!(selection(&["cap1"]), copied.clip_ids);
    assert_eq!(1, copied.clips.len());
    assert!(copied.links.is_empty());
    assert!(copied.transcripts.is_empty());
    assert!(copied.media.is_empty());
}

/// Test 10: both captions copied, pasted where their own layer is gone and the lower layers are
/// free: both still land on the same new layer on top, never below where they were.
#[test]
fn both_captions_land_on_one_new_layer_when_theirs_is_gone() {
    let base = fixture();
    let copied = CopiedClips::of(&base, &selection(&["cap1", "cap2"])).unwrap();
    let without_l3 = without_layer(base, "L3");
    let pasted = PasteClips::new(copied, 20 * SEC)
        .ids(ids(&["cap1-2", "cap2-2", "newlayer", "gcap2"]))
        .apply(&without_l3)
        .unwrap();
    assert_eq!(layer_of(&pasted, "cap1-2"), layer_of(&pasted, "cap2-2"));
    assert_eq!("newlayer", layer_of(&pasted, "cap1-2"));
}

/// Test 11: several selected clips take each partner once, and the selected clips' copies get
/// the first new ids.
#[test]
fn several_selected_clips_take_each_partner_once() {
    let base = ExtractAudio::new("intro")
        .ids(ids(&["introsound", "gi"]))
        .apply(&fixture())
        .unwrap();
    let picked = selection(&["street", "intro", "sound"]);
    let copied = CopiedClips::of(&base, &picked).unwrap();
    assert_eq!(picked, copied.clip_ids);
    assert_eq!(
        BTreeSet::from([
            "street".to_string(),
            "intro".to_string(),
            "sound".to_string(),
            "introsound".to_string(),
            "cap1".to_string(),
            "cap2".to_string(),
        ]),
        ids_of(&copied)
    );

    let pasted = PasteClips::new(copied, 20 * SEC)
        .ids(ids(&[
            "street2",
            "intro2",
            "sound2",
            "introsound2",
            "cap1-2",
            "cap2-2",
            "g2",
            "gcap2",
            "gi2",
        ]))
        .apply(&base)
        .unwrap();
    assert_eq!(20 * SEC, clip(&pasted, "intro2").start_us);
    assert_eq!(22 * SEC, clip(&pasted, "street2").start_us);
    assert_eq!(22 * SEC, clip(&pasted, "sound2").start_us);

    let mut intro_partners = pasted.linked_partners("intro2");
    intro_partners.sort();
    assert_eq!(vec!["introsound2"], intro_partners);
    let mut street_partners = pasted.linked_partners("street2");
    street_partners.sort();
    assert_eq!(vec!["cap1-2", "cap2-2", "sound2"], street_partners);
}

/// Test 12: for every subset of the fixture's seven clips, in the listed order and reversed,
/// `CopiedClips::of` takes exactly what `DeleteClips { ripple: false }` removes. Run on the
/// fixture and on a second one whose captions are reached only through "sound".
#[test]
fn copy_takes_exactly_what_delete_removes() {
    const CLIPS: [&str; 7] = ["intro", "street", "sound", "song", "outro", "cap1", "cap2"];
    for base in [fixture(), fixture_captions_on_sound()] {
        for mask in 1u32..(1 << CLIPS.len()) {
            let picked: Vec<String> = CLIPS
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, id)| id.to_string())
                .collect();
            let mut reversed = picked.clone();
            reversed.reverse();
            for order in [picked, reversed] {
                let copied = CopiedClips::of(&base, &order).unwrap();
                let deleted = DeleteClips {
                    clip_ids: order.clone(),
                    ripple: false,
                }
                .apply(&base)
                .unwrap();
                let removed: BTreeSet<String> = all_clip_ids(&base)
                    .difference(&all_clip_ids(&deleted))
                    .cloned()
                    .collect();
                assert_eq!(removed, ids_of(&copied), "selection {order:?}");
            }
        }
    }
}

/// Test 13: media a copy plays that has left the project since the copy comes back; media the
/// project still has, under a changed link, keeps that link.
#[test]
fn paste_brings_back_dropped_media_but_never_overrides_a_relink() {
    let base = project();
    let copied = CopiedClips::of(&base, &selection(&["intro"])).unwrap();

    let mut undone_import = base.clone();
    undone_import.media.retain(|m| m.id != "i");
    for layer in &mut undone_import.layers {
        layer.clips.retain(|c| c.id != "intro");
    }
    let pasted = PasteClips::new(copied.clone(), 20 * SEC)
        .ids(ids(&["intro2"]))
        .apply(&undone_import)
        .unwrap();
    assert_eq!(base.asset("i"), pasted.asset("i"));
    assert_eq!(undone_import.media.len() + 1, pasted.media.len());

    let mut relinked = base.clone();
    for m in &mut relinked.media {
        if m.id == "i" {
            m.uri = "content://i-moved".to_string();
        }
    }
    let pasted_over_relink = PasteClips::new(copied, 30 * SEC)
        .ids(ids(&["intro3"]))
        .apply(&relinked)
        .unwrap();
    assert_eq!(relinked.asset("i"), pasted_over_relink.asset("i"));
    assert_eq!(relinked.media.len(), pasted_over_relink.media.len());
}

/// Test 14: the copy is a snapshot (a trim of the original after Copy doesn't change the
/// paste's length), and pasting the same copy twice links each paste only among its own.
#[test]
fn the_copy_is_a_snapshot_and_each_paste_is_linked_only_among_its_own() {
    let base = Project {
        layers: vec![
            Layer {
                clips: vec![Clip::new("v", ClipType::Video, 0, 4 * SEC)],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Clip::new("s", ClipType::Audio, 0, 4 * SEC)],
                ..Layer::new("L2")
            },
        ],
        links: vec![LinkGroup {
            id: "g".into(),
            clip_ids: vec!["v".into(), "s".into()],
        }],
        ..Project::new("p", "p")
    };
    let copied = CopiedClips::of(&base, &selection(&["v"])).unwrap();

    let trimmed = TrimClip::new("v", Edge::End, 2 * SEC).apply(&base).unwrap();
    let pasted_once = PasteClips::new(copied.clone(), 10 * SEC)
        .ids(ids(&["v2", "s2", "g2"]))
        .apply(&trimmed)
        .unwrap();
    assert_eq!(4 * SEC, clip(&pasted_once, "v2").duration_us);

    let pasted_twice = PasteClips::new(copied, 20 * SEC)
        .ids(ids(&["v3", "s3", "g3"]))
        .apply(&pasted_once)
        .unwrap();
    assert_eq!(vec!["s2"], pasted_twice.linked_partners("v2"));
    assert_eq!(vec!["s3"], pasted_twice.linked_partners("v3"));
}

/// Test 15: copying "sound", whose partner "street" sits on a lower layer, gives the sound's
/// copy the first id.
#[test]
fn copying_a_clip_whose_partner_sits_lower_gives_the_clip_the_first_id() {
    let base = fixture();
    let copied = CopiedClips::of(&base, &selection(&["sound"])).unwrap();
    let pasted = PasteClips::new(copied, 20 * SEC)
        .ids(ids(&["first", "second", "g2"]))
        .apply(&base)
        .unwrap();
    assert_eq!(20 * SEC, clip(&pasted, "first").start_us);
    assert_eq!("L2", layer_of(&pasted, "first"));
    assert_eq!("L1", layer_of(&pasted, "second"));
}

/// Test 16: Copy works on a locked layer, and takes "street"'s partners along even though
/// `DeleteClips` there is refused.
#[test]
fn copy_works_on_a_locked_layer_but_delete_is_refused() {
    let locked = SetLayerLocked::new("L1", true).apply(&fixture()).unwrap();
    let copied = CopiedClips::of(&locked, &selection(&["street"])).unwrap();
    assert_eq!(selection(&["street"]), copied.clip_ids);
    assert_eq!(
        BTreeSet::from([
            "street".to_string(),
            "sound".to_string(),
            "cap1".to_string(),
            "cap2".to_string(),
        ]),
        ids_of(&copied)
    );
    let refused = DeleteClips {
        clip_ids: selection(&["street"]),
        ripple: true,
    }
    .apply(&locked)
    .unwrap_err();
    assert_eq!(Reason::LayerLocked, refused.reason);
}
