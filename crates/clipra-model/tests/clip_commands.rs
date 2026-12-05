//! The mobile `ClipCommandsTest`: split, move, delete, duplicate, trim, freeze, extract audio
//! and replace media (#15), through the undo history.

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

fn video(id: &str, start: i64, duration: i64, in_point: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("sunset", in_point, in_point + duration)),
        ..Clip::new(id, ClipType::Video, start, duration)
    }
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips,
        ..Layer::new(id)
    }
}

fn asset(id: &str, uri: &str, kind: MediaKind, duration: i64) -> MediaAsset {
    MediaAsset {
        duration_us: duration,
        ..MediaAsset::new(id, uri, kind)
    }
}

// L1: sunset (0-4 s, media 1-5 s) then tram (4-6 s). L2: a caption linked to sunset.
// L3: music.
fn project() -> Project {
    Project {
        media: vec![
            asset("sunset", "content://1", MediaKind::Video, 10 * SEC),
            asset("tram", "content://2", MediaKind::Video, 3 * SEC),
            MediaAsset::new("stamp", "content://3", MediaKind::Photo),
        ],
        layers: vec![
            layer(
                "L1",
                vec![
                    video("sunset", 0, 4 * SEC, SEC),
                    Clip {
                        source: Some(MediaRef::new("tram", 0, 2 * SEC)),
                        ..video("tram", 4 * SEC, 2 * SEC, 0)
                    },
                ],
            ),
            layer(
                "L2",
                vec![Clip {
                    text: Some(TextSpec::new("We made it")),
                    ..Clip::new("cap", ClipType::Caption, SEC, 2 * SEC)
                }],
            ),
            Layer::new("L3"),
        ],
        links: vec![LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["sunset".into(), "cap".into()],
        }],
        ..Project::new("p", "Lisbon weekend")
    }
}

/// Applies through the history and checks that undo and redo give back both projects.
fn apply_and_check_inverse(command: impl EditCommand) -> Project {
    apply_and_check_inverse_on(command, project())
}

/// [`apply_and_check_inverse`] on `project`.
fn apply_and_check_inverse_on(command: impl EditCommand, project: Project) -> Project {
    let mut history = EditHistory::new(project.clone());
    let edited = history.apply(command).unwrap();
    assert!(history.can_undo());
    assert_eq!(project, *history.undo());
    assert!(history.can_redo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

fn clip<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn layer_of<'a>(project: &'a Project, id: &str) -> &'a str {
    &project.find_clip(id).unwrap().0.id
}

#[test]
fn split_at_the_playhead_cuts_the_source_and_the_linked_caption() {
    let edited = apply_and_check_inverse(
        SplitClip::new("sunset", 2 * SEC).ids(ids(&["sunset-2", "cap-2", "g2"])),
    );

    assert_eq!(2 * SEC, clip(&edited, "sunset").duration_us);
    assert_eq!(
        Some(MediaRef::new("sunset", SEC, 3 * SEC)),
        clip(&edited, "sunset").source
    );
    assert_eq!(2 * SEC, clip(&edited, "sunset-2").start_us);
    assert_eq!(
        Some(MediaRef::new("sunset", 3 * SEC, 5 * SEC)),
        clip(&edited, "sunset-2").source
    );
    // The caption is cut with its source, and the right halves are linked to each other.
    assert_eq!(SEC, clip(&edited, "cap").duration_us);
    assert_eq!(2 * SEC, clip(&edited, "cap-2").start_us);
    assert_eq!(vec!["cap-2"], edited.linked_partners("sunset-2"));
    assert_eq!(vec!["cap"], edited.linked_partners("sunset"));
}

#[test]
fn splits_too_close_to_an_edge_are_refused() {
    assert!(SplitClip::new("sunset", 10_000).apply(&project()).is_err());
}

#[test]
fn moving_a_clip_moves_its_linked_caption() {
    let edited = apply_and_check_inverse(MoveClip::new("sunset", 7 * SEC));
    assert_eq!(7 * SEC, clip(&edited, "sunset").start_us);
    assert_eq!(8 * SEC, clip(&edited, "cap").start_us);
    assert_eq!("L2", layer_of(&edited, "cap"));
}

#[test]
fn ripple_delete_closes_the_gap_and_takes_the_linked_caption() {
    let edited = apply_and_check_inverse(DeleteClip::new("sunset"));
    assert!(edited.find_clip("sunset").is_none());
    assert!(edited.find_clip("cap").is_none());
    assert_eq!(0, clip(&edited, "tram").start_us);
    assert!(edited.links.is_empty());
}

#[test]
fn delete_without_ripple_leaves_the_gap() {
    let edited = apply_and_check_inverse(DeleteClip {
        ripple: false,
        ..DeleteClip::new("tram")
    });
    assert!(edited.find_clip("tram").is_none());
    assert_eq!(4 * SEC, clip(&edited, "sunset").duration_us);
}

#[test]
fn duplicate_goes_after_the_clip_or_on_a_new_layer() {
    let after_tram = apply_and_check_inverse(DuplicateClip::new("tram").ids(ids(&["tram-copy"])));
    assert_eq!(6 * SEC, clip(&after_tram, "tram-copy").start_us);
    assert_eq!("L1", layer_of(&after_tram, "tram-copy"));

    // Right after sunset is tram, so the copy goes on a new top layer at the same time.
    let on_top =
        apply_and_check_inverse(DuplicateClip::new("sunset").ids(ids(&["sunset-copy", "L4"])));
    assert_eq!("L4", layer_of(&on_top, "sunset-copy"));
    assert_eq!(0, clip(&on_top, "sunset-copy").start_us);
}

#[test]
fn trim_takes_and_gives_back_media() {
    let start = apply_and_check_inverse(TrimClip::new("sunset", Edge::Start, SEC));
    assert_eq!(SEC, clip(&start, "sunset").start_us);
    assert_eq!(
        Some(MediaRef::new("sunset", 2 * SEC, 5 * SEC)),
        clip(&start, "sunset").source
    );

    let end = apply_and_check_inverse(TrimClip::new("tram", Edge::End, 5 * SEC));
    assert_eq!(SEC, clip(&end, "tram").duration_us);

    // Past the media, or into the neighbour: refused.
    assert!(
        TrimClip::new("tram", Edge::End, 8 * SEC)
            .apply(&project())
            .is_err()
    );
    assert!(
        TrimClip::new("sunset", Edge::End, 5 * SEC)
            .apply(&project())
            .is_err()
    );
}

#[test]
fn freeze_frame_holds_a_frame_and_pushes_the_rest() {
    let edited = apply_and_check_inverse(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("sunset", 2 * SEC)
        }
        .ids(ids(&["sunset-2", "still"])),
    );
    let still = clip(&edited, "still");
    assert_eq!(2 * SEC, still.start_us);
    assert_eq!(0.0, still.speed.rate);
    assert_eq!(
        Some(MediaRef::new("sunset", 3 * SEC, 3 * SEC)),
        still.source
    );
    assert_eq!(3 * SEC, clip(&edited, "sunset-2").start_us);
    assert_eq!(5 * SEC, clip(&edited, "tram").start_us);
}

/// `project()` with sunset changed by `change`.
fn sunset_as(change: impl Fn(Clip) -> Clip) -> Project {
    let mut project = project();
    for c in project.layers.iter_mut().flat_map(|l| &mut l.clips) {
        if c.id == "sunset" {
            *c = change(c.clone());
        }
    }
    project
}

/// Freezes sunset's frame at 2 s for 1 s; the still is "still".
fn freeze_sunset() -> FreezeFrame {
    FreezeFrame {
        duration_us: SEC,
        ..FreezeFrame::new("sunset", 2 * SEC)
    }
    .ids(ids(&["sunset-2", "still"]))
}

fn reversed(reverse: bool) -> Speed {
    Speed {
        reverse,
        ..Speed::default()
    }
}

#[test]
fn freeze_frame_stabilizes_the_still_over_the_left_part() {
    // Sunset plays media 1-5 s, so the left part plays 1-3 s, or 3-5 s reversed (#143).
    let parts = [
        (false, MediaRef::new("sunset", SEC, 3 * SEC)),
        (true, MediaRef::new("sunset", 3 * SEC, 5 * SEC)),
    ];
    for (reverse, part) in parts {
        let stabilized = sunset_as(|c| Clip {
            stabilize: Some(Stabilization { strength: 50 }),
            speed: reversed(reverse),
            ..c
        });
        let edited = apply_and_check_inverse_on(freeze_sunset(), stabilized);
        let still = clip(&edited, "still");
        assert_eq!(Some(&part), clip(&edited, "sunset").source.as_ref());
        assert_eq!(Some(&part), still.frozen_from.as_ref());
        assert_eq!(Some(Stabilization { strength: 50 }), still.stabilize);
        // The right part is no still.
        assert_eq!(None, clip(&edited, "sunset-2").frozen_from);
    }
}

#[test]
fn freeze_frame_keeps_the_part_for_a_clip_without_stabilize() {
    // So that turning Stabilize on for the still later steadies it as the left part.
    for reverse in [false, true] {
        let edited = apply_and_check_inverse_on(
            freeze_sunset(),
            sunset_as(|c| Clip {
                speed: reversed(reverse),
                ..c
            }),
        );
        let still = clip(&edited, "still");
        assert_eq!(clip(&edited, "sunset").source, still.frozen_from);
        assert_eq!(None, still.stabilize);
    }
}

#[test]
fn freezing_a_still_again_keeps_the_first_part() {
    let once = freeze_sunset()
        .apply(&sunset_as(|c| Clip {
            stabilize: Some(Stabilization { strength: 50 }),
            ..c
        }))
        .unwrap();
    // The still is at 2-3 s; its own part is the single moment at 3 s.
    let twice = apply_and_check_inverse_on(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("still", 2_500_000)
        }
        .ids(ids(&["still-2", "still-3"])),
        once,
    );
    for id in ["still", "still-2", "still-3"] {
        assert_eq!(
            Some(MediaRef::new("sunset", SEC, 3 * SEC)),
            clip(&twice, id).frozen_from,
            "{id}"
        );
    }
}

#[test]
fn replacing_a_stills_media_makes_it_no_still() {
    let frozen = freeze_sunset()
        .apply(&sunset_as(|c| Clip {
            stabilize: Some(Stabilization { strength: 50 }),
            ..c
        }))
        .unwrap();
    // The same media: the clip now plays it from its start, so the old part is gone.
    let replaced = apply_and_check_inverse_on(ReplaceMedia::new("still", "sunset"), frozen);
    let still = clip(&replaced, "still");
    assert_eq!(Some(MediaRef::new("sunset", 0, SEC)), still.source);
    assert_eq!(Speed::default(), still.speed);
    assert_eq!(None, still.frozen_from);
}

#[test]
fn copies_of_a_still_keep_its_part() {
    // Split and Trim cut the still with `Clip::played`; Duplicate and Extract audio copy it
    // (#143). Each keeps the part it was frozen from.
    let frozen = freeze_sunset().apply(&project()).unwrap();
    let part = Some(MediaRef::new("sunset", SEC, 3 * SEC));

    let split = SplitClip::new("still", 2_500_000)
        .ids(ids(&["still-r"]))
        .apply(&frozen)
        .unwrap();
    assert_eq!(part, clip(&split, "still").frozen_from);
    assert_eq!(part, clip(&split, "still-r").frozen_from);

    let trimmed = TrimClip::new("still", Edge::End, 2_500_000)
        .apply(&frozen)
        .unwrap();
    assert_eq!(500_000, clip(&trimmed, "still").duration_us);
    assert_eq!(part, clip(&trimmed, "still").frozen_from);

    let duplicated = DuplicateClip::new("still")
        .ids(ids(&["still-copy", "L4"]))
        .apply(&frozen)
        .unwrap();
    assert_eq!(part, clip(&duplicated, "still-copy").frozen_from);

    let extracted = ExtractAudio::new("still")
        .ids(ids(&["still-audio", "g9"]))
        .apply(&frozen)
        .unwrap();
    assert_eq!(part, clip(&extracted, "still-audio").frozen_from);
}

#[test]
fn extract_audio_detaches_a_linked_sound_clip() {
    let edited = apply_and_check_inverse(ExtractAudio::new("tram").ids(ids(&["tram-audio", "g2"])));
    let audio = clip(&edited, "tram-audio");
    assert_eq!(ClipType::Audio, audio.r#type);
    assert_eq!(4 * SEC, audio.start_us);
    // L2 is free at 4-6 s, so the sound goes there.
    assert_eq!("L2", layer_of(&edited, "tram-audio"));
    assert_eq!(0.0, clip(&edited, "tram").audio.volume);
    assert_eq!(vec!["tram-audio"], edited.linked_partners("tram"));
}

#[test]
fn replace_media_keeps_the_place_and_fits_the_length() {
    let edited = apply_and_check_inverse(ReplaceMedia::new("sunset", "tram"));
    let replaced = clip(&edited, "sunset");
    assert_eq!(0, replaced.start_us);
    assert_eq!(3 * SEC, replaced.duration_us);
    assert_eq!(Some(MediaRef::new("tram", 0, 3 * SEC)), replaced.source);

    let photo = apply_and_check_inverse(ReplaceMedia::new("sunset", "stamp"));
    assert_eq!(ClipType::Photo, clip(&photo, "sunset").r#type);
    assert_eq!(4 * SEC, clip(&photo, "sunset").duration_us);
}

#[test]
fn a_rejected_edit_changes_nothing_and_is_not_recorded() {
    let mut history = EditHistory::new(SetLayerLocked::new("L1", true).apply(&project()).unwrap());
    assert!(history.apply(DeleteClip::new("tram")).is_err());
    assert!(!history.can_undo());
}

#[test]
fn undo_and_redo_walk_the_whole_session() {
    let project = project();
    let mut history = EditHistory::new(project.clone());
    history.apply(MoveClip::new("tram", 6 * SEC)).unwrap();
    history
        .apply(SplitClip::new("sunset", 2 * SEC).ids(ids(&["s2", "c2", "g2"])))
        .unwrap();
    history.apply(AddLayer::new("L4")).unwrap();
    for _ in 0..3 {
        history.undo();
    }
    assert_eq!(project, **history.project());
    assert!(!history.can_undo());
    for _ in 0..3 {
        history.redo();
    }
    assert_eq!(4, history.project().layers.len());
    assert!(!history.can_redo());
    // A new edit after undo drops the redo steps.
    history.undo();
    history.apply(SetLayerMuted::new("L1", true)).unwrap();
    assert!(!history.can_redo());
}
