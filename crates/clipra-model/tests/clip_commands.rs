//! The mobile `ClipCommandsTest`: split, move, delete, duplicate, trim, freeze, extract audio
//! and replace media (#15), through the undo history.

use std::collections::VecDeque;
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

fn video(id: &str, start: i64, duration: i64, in_point: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("sunset", in_point, in_point + duration)),
        ..Clip::new(id, ClipType::Video, start, duration)
    }
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips: shared(clips),
        ..Layer::new(id)
    }
}

/// A video has a sound track.
fn asset(id: &str, uri: &str, kind: MediaKind, duration: i64) -> MediaAsset {
    MediaAsset {
        duration_us: duration,
        has_audio: kind == MediaKind::Video,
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
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["sunset".into(), "cap".into()],
        })],
        ..Project::new("p", "Lisbon weekend")
    }
}

/// A video clip of its own media asset "talk", playing `in_point`-relative media of `duration`.
fn talk_clip(start: i64, in_point: i64, duration: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("talk", in_point, in_point + duration)),
        ..Clip::new("talk", ClipType::Video, start, duration)
    }
}

/// A caption clip with `words` timed from its own start.
fn caption_with_words(id: &str, start: i64, end: i64, words: Vec<Word>) -> Clip {
    Clip {
        caption: Some(CaptionSpec::new(words)),
        ..Clip::new(id, ClipType::Caption, start, end - start)
    }
}

fn caption(clip: &Clip) -> &CaptionSpec {
    clip.caption.as_ref().unwrap()
}

fn ids_of(group: &LinkGroup) -> std::collections::BTreeSet<&str> {
    group.clip_ids.iter().map(String::as_str).collect()
}

// L1: talk (10-20 s, its own media 0-10 s) then tram (20-22 s). L2: c0 (10-11.5 s, "Hi"), c1
// (11.5-13 s, "We made it") and c2 (13-15 s, "Finally here"), all linked to talk in one group.
fn captioned() -> Project {
    Project {
        media: vec![
            asset("talk", "content://talk", MediaKind::Video, 10 * SEC),
            asset("tram", "content://tram", MediaKind::Video, 2 * SEC),
        ],
        layers: vec![
            layer(
                "L1",
                vec![
                    talk_clip(10 * SEC, 0, 10 * SEC),
                    Clip {
                        source: Some(MediaRef::new("tram", 0, 2 * SEC)),
                        ..Clip::new("tram", ClipType::Video, 20 * SEC, 2 * SEC)
                    },
                ],
            ),
            layer(
                "L2",
                vec![
                    caption_with_words(
                        "c0",
                        10 * SEC,
                        11_500_000,
                        vec![Word::new("Hi", 0, 500_000)],
                    ),
                    caption_with_words(
                        "c1",
                        11_500_000,
                        13 * SEC,
                        vec![
                            Word::new("We", 0, 400_000),
                            Word::new("made", 400_000, 800_000),
                            Word::new("it", 1_200_000, 1_400_000),
                        ],
                    ),
                    caption_with_words(
                        "c2",
                        13 * SEC,
                        15 * SEC,
                        vec![
                            Word::new("Finally", 0, 900_000),
                            Word::new("here", 900_000, 1_600_000),
                        ],
                    ),
                ],
            ),
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["talk".into(), "c0".into(), "c1".into(), "c2".into()],
        })],
        ..Project::new("p", "Lisbon talk")
    }
}

/// Freezes talk's frame at 12.5 s for 1 s. c1 (across the point) is cut too, so the right
/// parts and c2 (wholly after it) get their own link group (#149); this is mobile's
/// `freezeTalk()`.
fn freeze_talk() -> FreezeFrame {
    FreezeFrame {
        duration_us: SEC,
        ..FreezeFrame::new("talk", 12_500_000)
    }
    .ids(ids(&["talk-2", "c1-2", "g2", "still"]))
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
fn split_hands_each_linked_caption_to_the_part_it_plays_in() {
    let edited = apply_and_check_inverse_on(
        SplitClip::new("talk", 12_500_000).ids(ids(&["talk-2", "c1-2", "g2"])),
        captioned(),
    );
    // c0 is wholly before the cut: untouched, still with talk's own group.
    assert_eq!(
        vec!["c0".to_string(), "c1".to_string()],
        edited.linked_partners("talk")
    );
    assert_eq!("We made", caption(clip(&edited, "c1")).text());
    assert_eq!("it", caption(clip(&edited, "c1-2")).text());
    // c2 is wholly after the cut: it is not split, and it joins the right parts' group.
    assert_eq!(2 * SEC, clip(&edited, "c2").duration_us);
    assert_eq!(
        vec!["c1-2".to_string(), "c2".to_string()],
        edited.linked_partners("talk-2")
    );
}

#[test]
fn a_caption_part_left_without_words_goes() {
    let edited = apply_and_check_inverse_on(
        SplitClip::new("talk", 12_950_000).ids(ids(&["talk-2", "c1-2", "g2"])),
        captioned(),
    );
    // c1's right part keeps no word past 12.95 s, so it goes.
    assert!(edited.find_clip("c1-2").is_none());
    assert_eq!("We made it", caption(clip(&edited, "c1")).text());
    assert_eq!(
        vec!["c0".to_string(), "c1".to_string()],
        edited.linked_partners("talk")
    );
    assert_eq!(vec!["c2".to_string()], edited.linked_partners("talk-2"));
}

#[test]
fn a_partner_the_cut_barely_misses_goes_with_the_part_it_mostly_plays_in() {
    let edited = apply_and_check_inverse_on(
        SplitClip::new("talk", 13_020_000).ids(ids(&["talk-2", "g2"])),
        captioned(),
    );
    // c1 ends just before the cut and c2 starts just after it: neither can be split there, and
    // c2's middle is after the cut, so only c2 moves.
    assert_eq!(
        vec!["c0".to_string(), "c1".to_string()],
        edited.linked_partners("talk")
    );
    assert_eq!(vec!["c2".to_string()], edited.linked_partners("talk-2"));
    assert_eq!(2 * SEC, clip(&edited, "c2").duration_us);
}

#[test]
fn a_clip_can_be_split_only_a_frame_inside_it() {
    let c = Clip::new("c", ClipType::Video, 0, 1_000_000);
    assert!(SplitClip::can_split(&c, MIN_CLIP_US));
    assert!(!SplitClip::can_split(&c, MIN_CLIP_US - 1));
    assert!(SplitClip::can_split(&c, 1_000_000 - MIN_CLIP_US));
    assert!(!SplitClip::can_split(&c, 1_000_000 - MIN_CLIP_US + 1));
    assert!(!SplitClip::can_split(&c, 0));
    assert!(!SplitClip::can_split(&c, 1_000_000));
    assert!(SplitClip::can_split(&c, 500_000));
}

/// The default frame rate's frame lands exactly on the first place Split works (#184).
#[test]
fn a_frame_at_thirty_fps_lands_where_split_works() {
    let project = captioned();
    let talk = clip(&project, "talk");
    let frame_us = FrameRate::Fps30.frame_us();
    assert!(SplitClip::can_split(talk, talk.start_us + frame_us));
    assert!(SplitClip::can_split(talk, talk.end_us() - frame_us));
}

/// The other side of
/// [`a_partner_the_cut_barely_misses_goes_with_the_part_it_mostly_plays_in`]: a partner that
/// ends just after the cut is not split either, but its middle is before the cut, so it stays.
#[test]
fn a_partner_that_ends_just_after_the_cut_stays_where_it_is() {
    let edited = apply_and_check_inverse_on(
        SplitClip::new("talk", 12_980_000).ids(ids(&["talk-2", "g2"])),
        captioned(),
    );
    // c1 (11.5-13 s) mostly plays before the cut and is not split: it stays at its full length.
    assert_eq!(1_500_000, clip(&edited, "c1").duration_us);
    assert_eq!(
        vec!["c0".to_string(), "c1".to_string()],
        edited.linked_partners("talk")
    );
    // c2 (13-15 s) is missed too, but its middle is after the cut: it goes right.
    assert_eq!(vec!["c2".to_string()], edited.linked_partners("talk-2"));
}

/// The issue's own ask (#147): after the 12.5 s split, the right part's captions follow it
/// through delete, move and ripple delete, instead of staying with the left part.
#[test]
fn deleting_moving_or_rippling_the_right_part_takes_its_captions_with_it() {
    let split = SplitClip::new("talk", 12_500_000)
        .ids(ids(&["talk-2", "c1-2", "g2"]))
        .apply(&captioned())
        .unwrap();

    let deleted = apply_and_check_inverse_on(
        DeleteClip {
            ripple: false,
            ..DeleteClip::new("talk")
        },
        split.clone(),
    );
    assert!(deleted.find_clip("talk").is_none());
    assert!(deleted.find_clip("c1-2").is_some());
    assert!(deleted.find_clip("c2").is_some());

    let moved = apply_and_check_inverse_on(MoveClip::new("talk-2", 30 * SEC), split.clone());
    assert_eq!(30 * SEC, clip(&moved, "c1-2").start_us);
    assert_eq!(30_500_000, clip(&moved, "c2").start_us);

    let rippled = apply_and_check_inverse_on(DeleteClip::new("talk-2"), split);
    assert!(rippled.find_clip("c1-2").is_none());
    assert!(rippled.find_clip("c2").is_none());
    assert_eq!(12_500_000, clip(&rippled, "tram").start_us);
}

/// A left part without words goes, even when it is the only part split (#147).
#[test]
fn a_left_part_without_words_goes() {
    let base = Project {
        media: vec![asset("talk", "content://talk", MediaKind::Video, 10 * SEC)],
        layers: vec![
            layer("L1", vec![talk_clip(10 * SEC, 0, 10 * SEC)]),
            layer(
                "L2",
                vec![caption_with_words(
                    "lw",
                    10 * SEC,
                    12 * SEC,
                    vec![Word::new("x", 500_000, 1_000_000)],
                )],
            ),
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["talk".into(), "lw".into()],
        })],
        ..Project::new("p", "LeftWordless")
    };
    let edited = apply_and_check_inverse_on(
        SplitClip::new("lw", 10_250_000).ids(ids(&["lw-2", "talk-2", "g2"])),
        base,
    );
    assert!(edited.find_clip("lw").is_none());
    let right = clip(&edited, "lw-2");
    assert_eq!(1, caption(right).words.len());
    assert_eq!(250_000, caption(right).words[0].start_us);
    assert_eq!(750_000, caption(right).words[0].end_us);
    assert_eq!(1, edited.links.len());
    assert_eq!(
        std::collections::BTreeSet::from(["lw-2", "talk-2"]),
        ids_of(&edited.links[0])
    );
}

/// A group left with one clip goes (#147).
#[test]
fn a_group_left_with_one_clip_goes() {
    let base = Project {
        media: vec![asset("talk", "content://talk", MediaKind::Video, 10 * SEC)],
        layers: vec![
            layer("L1", vec![talk_clip(10 * SEC, 0, 10 * SEC)]),
            layer(
                "L2",
                vec![caption_with_words(
                    "c",
                    13 * SEC,
                    15 * SEC,
                    vec![Word::new("x", 0, 2 * SEC)],
                )],
            ),
        ],
        links: vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["talk".into(), "c".into()],
        })],
        ..Project::new("p", "OneLeft")
    };
    let edited = apply_and_check_inverse_on(
        SplitClip::new("talk", 12 * SEC).ids(ids(&["talk-2", "g2"])),
        base,
    );
    assert_eq!(1, edited.links.len());
    assert_eq!(
        std::collections::BTreeSet::from(["talk-2", "c"]),
        ids_of(&edited.links[0])
    );
}

#[test]
fn moving_a_clip_moves_its_linked_caption() {
    let edited = apply_and_check_inverse(MoveClip::new("sunset", 7 * SEC));
    assert_eq!(7 * SEC, clip(&edited, "sunset").start_us);
    assert_eq!(8 * SEC, clip(&edited, "cap").start_us);
    assert_eq!("L2", layer_of(&edited, "cap"));
}

/// [`captioned`] without tram, so nothing follows talk.
fn captioned_without_tram() -> Project {
    let mut project = captioned();
    project.layers[0].clips.retain(|c| c.id != "tram");
    project
}

/// A caption can move into the places its linked clips leave (#265).
#[test]
fn moving_a_caption_by_less_than_its_length_moves_its_video_and_the_other_captions() {
    for (project, to_us, talk_us, captions_us) in [
        (
            captioned(),
            10_500_000,
            9 * SEC,
            [9 * SEC, 10_500_000, 12 * SEC],
        ),
        (
            captioned_without_tram(),
            12 * SEC,
            10_500_000,
            [10_500_000, 12 * SEC, 13_500_000],
        ),
    ] {
        let edited = apply_and_check_inverse_on(MoveClip::new("c1", to_us), project);
        assert_eq!(talk_us, clip(&edited, "talk").start_us);
        assert_eq!(
            captions_us,
            ["c0", "c1", "c2"].map(|id| clip(&edited, id).start_us)
        );
    }
}

#[test]
fn moving_a_caption_is_refused_when_it_or_a_linked_clip_has_no_room() {
    // L3 holds a clip where c1 would land, while its linked clips have room.
    let mut taken = captioned_without_tram();
    taken.layers.push(layer(
        "L3",
        vec![Clip::new("title", ClipType::Text, 13 * SEC, SEC)],
    ));
    for (project, command) in [
        // tram follows talk.
        (captioned(), MoveClip::new("c1", 12 * SEC)),
        // c1 has room at 16.5 s, but talk would run into tram.
        (captioned(), MoveClip::new("c1", 16_500_000)),
        (
            taken,
            MoveClip::new("c1", 12 * SEC).to(LayerTarget::existing("L3")),
        ),
    ] {
        let error = command.apply(&project).unwrap_err();
        assert_eq!(Reason::Overlap, error.reason);
    }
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
fn trimming_a_captions_start_drops_the_words_no_longer_in_it_and_keeps_the_rest_on_their_speech() {
    let edited =
        apply_and_check_inverse_on(TrimClip::new("c1", Edge::Start, 12 * SEC), captioned());
    assert_eq!(12 * SEC, clip(&edited, "c1").start_us);
    assert_eq!(
        vec![Word::new("it", 700_000, 900_000)],
        caption(clip(&edited, "c1")).words
    );
}

#[test]
fn trimming_a_captions_end_drops_the_words_no_longer_in_it() {
    let edited = apply_and_check_inverse_on(TrimClip::new("c1", Edge::End, 12 * SEC), captioned());
    assert_eq!(
        vec![
            Word::new("We", 0, 400_000),
            Word::new("made", 400_000, 800_000),
        ],
        caption(clip(&edited, "c1")).words
    );
}

#[test]
fn pulling_a_captions_start_out_keeps_the_words_on_their_speech() {
    let edited =
        apply_and_check_inverse_on(TrimClip::new("c0", Edge::Start, 9_500_000), captioned());
    assert_eq!(
        vec![Word::new("Hi", 500_000, 1_000_000)],
        caption(clip(&edited, "c0")).words
    );
}

#[test]
fn trimming_past_a_captions_last_word_is_refused() {
    let error = TrimClip::new("c2", Edge::Start, 14 * SEC)
        .apply(&captioned())
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, error.reason);
}

#[test]
fn trimming_a_captions_start_fixes_its_srt_cue() {
    let edited = TrimClip::new("c1", Edge::Start, 12 * SEC)
        .apply(&captioned())
        .unwrap();
    assert_eq!(Cue::new(12 * SEC, 13 * SEC, "it"), Srt::cues(&edited)[1]);
}

#[test]
fn a_word_right_on_the_new_edge_goes_with_one_side_only() {
    let start =
        apply_and_check_inverse_on(TrimClip::new("c1", Edge::Start, 12_700_000), captioned());
    assert_eq!(
        vec![Word::new("it", 0, 200_000)],
        caption(clip(&start, "c1")).words
    );

    let end = apply_and_check_inverse_on(TrimClip::new("c1", Edge::End, 12_700_000), captioned());
    assert_eq!(
        vec![
            Word::new("We", 0, 400_000),
            Word::new("made", 400_000, 800_000),
        ],
        caption(clip(&end, "c1")).words
    );
}

#[test]
fn trim_leaves_a_wordless_caption_and_a_plain_clip_as_they_were() {
    let mut project = captioned();
    project.layers[1].clips.push(Arc::new(caption_with_words(
        "w",
        16 * SEC,
        17 * SEC,
        vec![],
    )));
    project.layers.push(layer(
        "L3",
        vec![Clip {
            text: Some(TextSpec::new("Title")),
            ..Clip::new("title", ClipType::Text, 0, 3 * SEC)
        }],
    ));

    let trimmed_w =
        apply_and_check_inverse_on(TrimClip::new("w", Edge::Start, 16_500_000), project.clone());
    assert_eq!(16_500_000, clip(&trimmed_w, "w").start_us);
    assert_eq!(500_000, clip(&trimmed_w, "w").duration_us);
    assert!(caption(clip(&trimmed_w, "w")).words.is_empty());

    let trimmed_title =
        apply_and_check_inverse_on(TrimClip::new("title", Edge::Start, SEC), project);
    assert_eq!(SEC, clip(&trimmed_title, "title").start_us);
    assert_eq!(2 * SEC, clip(&trimmed_title, "title").duration_us);
    assert_eq!(
        Some(TextSpec::new("Title")),
        clip(&trimmed_title, "title").text
    );
}

#[test]
fn freeze_frame_holds_a_frame_and_pushes_the_rest() {
    let edited = apply_and_check_inverse(
        FreezeFrame {
            duration_us: SEC,
            ..FreezeFrame::new("sunset", 2 * SEC)
        }
        .ids(ids(&["sunset-2", "cap-2", "g2", "still"])),
    );
    let still = clip(&edited, "still");
    assert_eq!(2 * SEC, still.start_us);
    assert_eq!(0.0, still.speed.rate);
    assert_eq!(
        Some(MediaRef::new("sunset", 3 * SEC, 3 * SEC)),
        still.source
    );
    assert_eq!(3 * SEC, clip(&edited, "sunset-2").start_us);
    // The caption linked to sunset is cut at the freeze point too, and its right part follows
    // sunset's right part (#149).
    assert_eq!(3 * SEC, clip(&edited, "cap-2").start_us);
    assert_eq!(vec!["cap-2"], edited.linked_partners("sunset-2"));
    assert_eq!(5 * SEC, clip(&edited, "tram").start_us);
}

#[test]
fn freeze_frame_cuts_the_captions_and_keeps_the_later_ones_on_their_words() {
    let edited = apply_and_check_inverse_on(freeze_talk(), captioned());
    let mut talk_partners = edited.linked_partners("talk");
    talk_partners.sort();
    assert_eq!(vec!["c0", "c1"], talk_partners);
    let mut right_partners = edited.linked_partners("talk-2");
    right_partners.sort();
    assert_eq!(vec!["c1-2", "c2"], right_partners);
    assert_eq!(
        vec![
            Word::new("We", 0, 400_000),
            Word::new("made", 400_000, 800_000),
        ],
        caption(clip(&edited, "c1")).words
    );
    assert_eq!(12_500_000, clip(&edited, "c1").end_us());
    assert_eq!(
        vec![Word::new("it", 200_000, 400_000)],
        caption(clip(&edited, "c1-2")).words
    );
    assert_eq!(13_500_000, clip(&edited, "c1-2").start_us);
    assert_eq!(14 * SEC, clip(&edited, "c2").start_us);
    assert_eq!(21 * SEC, clip(&edited, "tram").start_us);
}

#[test]
fn freeze_frame_keeps_the_right_parts_words_for_edit_by_text() {
    let mut project = captioned();
    project.transcripts.push(Arc::new(Transcript::new(
        "talk",
        "en",
        vec![
            Word::new("Hi", 0, 500_000),
            Word::new("We", 1_500_000, 1_900_000),
            Word::new("made", 1_900_000, 2_300_000),
            Word::new("it", 2_700_000, 2_900_000),
            Word::new("Finally", 3_000_000, 3_900_000),
            Word::new("here", 3_900_000, 4_600_000),
        ],
    )));
    let edited = apply_and_check_inverse_on(freeze_talk(), project);

    let mut transcript_ids: Vec<&str> = edited
        .transcripts
        .iter()
        .map(|t| t.clip_id.as_str())
        .collect();
    transcript_ids.sort();
    assert_eq!(vec!["talk", "talk-2"], transcript_ids);
    let words = |id: &str| -> &Vec<Word> {
        &edited
            .transcripts
            .iter()
            .find(|t| t.clip_id == id)
            .unwrap()
            .words
    };
    assert_eq!(words("talk"), words("talk-2"));

    let sources = TextCuts::sources(&edited);
    let right = sources.iter().find(|s| s.clip.id == "talk-2").unwrap();
    let tokens: Vec<(&str, i64)> = right
        .tokens
        .iter()
        .map(|t| (t.text.as_str(), t.start_us))
        .collect();
    assert_eq!(
        vec![
            ("it", 13_700_000),
            ("Finally", 14_000_000),
            ("here", 14_900_000)
        ],
        tokens
    );
}

#[test]
fn freeze_frame_keeps_the_way_in_on_the_left_and_the_way_out_on_the_right() {
    // Mobile's two cases.
    for (animation, left, right, still_animation) in [
        (
            Animation {
                enter: Some("fade".into()),
                exit: Some("fade".into()),
                r#loop: Some("ken_burns".into()),
                ..Default::default()
            },
            Animation {
                enter: Some("fade".into()),
                r#loop: Some("ken_burns".into()),
                ..Default::default()
            },
            Animation {
                exit: Some("fade".into()),
                r#loop: Some("ken_burns".into()),
                ..Default::default()
            },
            Some(Animation {
                r#loop: Some("ken_burns".into()),
                ..Default::default()
            }),
        ),
        (
            Animation {
                enter: Some("fade".into()),
                exit: Some("zoom_out".into()),
                ..Default::default()
            },
            Animation {
                enter: Some("fade".into()),
                ..Default::default()
            },
            Animation {
                exit: Some("zoom_out".into()),
                ..Default::default()
            },
            None,
        ),
    ] {
        let edited = apply_and_check_inverse_on(
            freeze_sunset(),
            sunset_as(|c| Clip {
                animation: Some(animation.clone()),
                ..c
            }),
        );
        assert_eq!(Some(left), clip(&edited, "sunset").animation);
        assert_eq!(Some(right), clip(&edited, "sunset-2").animation);
        assert_eq!(still_animation, clip(&edited, "still").animation);
    }

    // enter_us and exit_us (crates/clipra-model/src/clip.rs:792-798) split the same way; a loop
    // keeps the still's animation from being dropped entirely, so this is the only case that
    // catches a still that keeps the lengths.
    let desktop = Animation {
        enter: Some("fade".into()),
        enter_us: Some(400_000),
        exit: Some("zoom_out".into()),
        exit_us: Some(300_000),
        r#loop: Some("ken_burns".into()),
    };
    let edited = apply_and_check_inverse_on(
        freeze_sunset(),
        sunset_as(|c| Clip {
            animation: Some(desktop.clone()),
            ..c
        }),
    );
    assert_eq!(
        Some(Animation {
            enter: Some("fade".into()),
            enter_us: Some(400_000),
            r#loop: Some("ken_burns".into()),
            ..Default::default()
        }),
        clip(&edited, "sunset").animation
    );
    assert_eq!(
        Some(Animation {
            exit: Some("zoom_out".into()),
            exit_us: Some(300_000),
            r#loop: Some("ken_burns".into()),
            ..Default::default()
        }),
        clip(&edited, "sunset-2").animation
    );
    assert_eq!(
        Some(Animation {
            r#loop: Some("ken_burns".into()),
            ..Default::default()
        }),
        clip(&edited, "still").animation
    );
}

/// talk (0-10 s) alone, with these fades, both animations and a loop.
fn talk_with_ends(fade_in_us: i64, fade_out_us: i64) -> Project {
    let talk = Clip {
        audio: AudioSettings {
            volume: 0.8,
            fade_in_us,
            fade_out_us,
            ..AudioSettings::default()
        },
        animation: Some(Animation {
            enter: Some("fade".into()),
            enter_us: Some(400_000),
            exit: Some("zoom_out".into()),
            exit_us: Some(300_000),
            r#loop: Some("pulse".into()),
        }),
        ..talk_clip(0, 0, 10 * SEC)
    };
    Project {
        layers: vec![layer("L1", vec![talk])],
        ..Project::new("p", "p")
    }
}

fn fades(project: &Project, id: &str) -> (f32, i64, i64) {
    let audio = &clip(project, id).audio;
    (audio.volume, audio.fade_in_us, audio.fade_out_us)
}

#[test]
fn split_and_freeze_frame_leave_each_fade_at_its_own_end() {
    let both = || talk_with_ends(500_000, 700_000);
    let split = apply_and_check_inverse_on(
        SplitClip::new("talk", 5 * SEC).ids(ids(&["talk-2"])),
        both(),
    );
    let split_several = apply_and_check_inverse_on(
        SplitClips::new(vec!["talk".into()], 5 * SEC).ids(ids(&["talk-2"])),
        both(),
    );
    let frozen = apply_and_check_inverse_on(
        FreezeFrame::new("talk", 5 * SEC).ids(ids(&["talk-2", "still"])),
        both(),
    );
    let looped = Animation {
        r#loop: Some("pulse".into()),
        ..Animation::default()
    };
    for edited in [&split, &split_several, &frozen] {
        assert_eq!((0.8, 500_000, 0), fades(edited, "talk"));
        assert_eq!((0.8, 0, 700_000), fades(edited, "talk-2"));
        assert_eq!(
            Some(Animation {
                enter: Some("fade".into()),
                enter_us: Some(400_000),
                ..looped.clone()
            }),
            clip(edited, "talk").animation
        );
        assert_eq!(
            Some(Animation {
                exit: Some("zoom_out".into()),
                exit_us: Some(300_000),
                ..looped.clone()
            }),
            clip(edited, "talk-2").animation
        );
    }
    assert_eq!((0.8, 0, 0), fades(&frozen, "still"));
    assert_eq!(Some(looped), clip(&frozen, "still").animation);

    // A fade longer than its part lasts the whole part.
    for (at_us, left, right) in [
        (2 * SEC, (2 * SEC, 0), (0, 4 * SEC)),
        (9 * SEC, (3 * SEC, 0), (0, SEC)),
    ] {
        let edited = apply_and_check_inverse_on(
            SplitClip::new("talk", at_us).ids(ids(&["talk-2"])),
            talk_with_ends(3 * SEC, 4 * SEC),
        );
        assert_eq!((0.8, left.0, left.1), fades(&edited, "talk"));
        assert_eq!((0.8, right.0, right.1), fades(&edited, "talk-2"));
    }
}

#[test]
fn freeze_frame_is_refused_where_split_is() {
    for at_us in [0, 10_000, 4 * SEC - 10_000] {
        let error = FreezeFrame::new("sunset", at_us)
            .apply(&project())
            .unwrap_err();
        assert_eq!(Reason::OutOfRange, error.reason);
    }
}

#[test]
fn freeze_frame_is_refused_when_its_captions_are_locked() {
    let locked = SetLayerLocked::new("L2", true).apply(&captioned()).unwrap();
    let error = freeze_talk().apply(&locked).unwrap_err();
    assert_eq!(Reason::LayerLocked, error.reason);
}

/// #149: the partners to carry along are read after the split, from the right parts' own link
/// group; a clip that already existed (`tram`) has no partners there before the split.
#[test]
fn freeze_frame_moves_a_later_clips_own_captions_with_it() {
    let mut project = captioned();
    project.layers[1].clips.push(Arc::new(caption_with_words(
        "tc",
        20_500_000,
        21_500_000,
        vec![Word::new("x", 0, 1_000_000)],
    )));
    project.links.push(Arc::new(LinkGroup {
        id: "g-tc".into(),
        clip_ids: vec!["tram".into(), "tc".into()],
    }));
    let edited = apply_and_check_inverse_on(freeze_talk(), project);
    assert_eq!(21 * SEC, clip(&edited, "tram").start_us);
    assert_eq!(21_500_000, clip(&edited, "tc").start_us);
}

/// `project()` with sunset changed by `change`.
fn sunset_as(change: impl Fn(Clip) -> Clip) -> Project {
    let mut project = project();
    for c in project.layers.iter_mut().flat_map(|l| &mut l.clips) {
        if c.id == "sunset" {
            *c = Arc::new(change(Clip::clone(c)));
        }
    }
    project
}

/// Freezes sunset's frame at 2 s for 1 s; the still is "still". The caption linked to sunset
/// (1-3 s) is cut there too, so the right parts get their own link group (#149).
fn freeze_sunset() -> FreezeFrame {
    FreezeFrame {
        duration_us: SEC,
        ..FreezeFrame::new("sunset", 2 * SEC)
    }
    .ids(ids(&["sunset-2", "cap-2", "g2", "still"]))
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
    // Split and Trim cut the still with `Clip::played`; Duplicate copies it (#143). Each keeps
    // the part it was frozen from.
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
fn a_detached_sound_takes_no_keyframes() {
    // Plain values apart from every keyframe's, so neither a default nor a frame passes.
    let mask = Mask {
        shape: MaskShape::Oval,
        ..Mask::default()
    };
    let at_x = |x| Transform {
        x,
        ..Transform::default()
    };
    let keyed = Clip {
        transform: Keyframed::with_keyframes(
            at_x(0.2),
            vec![Keyframe::new(0, at_x(0.1)), Keyframe::new(SEC, at_x(0.6))],
        ),
        opacity: Keyframed::with_keyframes(
            0.8,
            vec![Keyframe::new(0, 0.3), Keyframe::new(SEC, 0.5)],
        ),
        mask: Some(mask.clone()),
        mask_keyframes: vec![
            Keyframe::new(
                0,
                Mask {
                    x: 0.1,
                    ..mask.clone()
                },
            ),
            Keyframe::new(SEC, Mask { x: 0.9, ..mask }),
        ],
        ..clip(&project(), "tram").clone()
    };
    let edited = apply_and_check_inverse_on(
        ExtractAudio::new("tram").ids(ids(&["tram-audio", "g2"])),
        project().replace_clip(&keyed),
    );
    let audio = clip(&edited, "tram-audio");
    assert_eq!(Keyframed::new(at_x(0.2)), audio.transform);
    assert_eq!(Keyframed::new(0.8), audio.opacity);
    assert!(audio.mask_keyframes.is_empty());
    let silent = Clip {
        audio: AudioSettings {
            volume: 0.0,
            ..keyed.audio.clone()
        },
        ..keyed
    };
    assert_eq!(&silent, clip(&edited, "tram"));
}

/// Detach audio on clip `id` is refused, and neither the project nor the undo history changes.
fn detach_is_refused(project: Project, id: &str, row: &str) {
    let mut history = EditHistory::new(project.clone());
    let refused = history.apply(ExtractAudio::new(id)).expect_err(row);
    assert_eq!(Reason::OutOfRange, refused.reason, "{row}");
    assert_eq!(project, **history.project(), "{row}");
    assert!(!history.can_undo(), "{row}");
}

#[test]
fn extract_audio_is_refused_without_a_sound_to_take() {
    // #349: each of these used to add a silent clip.
    let mut silent = project();
    silent.media[1].has_audio = false;
    detach_is_refused(silent, "tram", "a video without a sound track");

    let detached = ExtractAudio::new("tram")
        .ids(ids(&["tram-audio", "g2"]))
        .apply(&project())
        .unwrap();
    detach_is_refused(detached.clone(), "tram", "detached already");
    detach_is_refused(detached.clone(), "tram-audio", "the detached sound itself");
    let unlinked = UnlinkClip::new("tram").apply(&detached).unwrap();
    assert!(unlinked.linked_partners("tram").is_empty());
    detach_is_refused(unlinked, "tram", "detached, then unlinked");

    let frozen = freeze_sunset().apply(&project()).unwrap();
    detach_is_refused(frozen, "still", "a frozen frame");
}

#[test]
fn extract_audio_takes_a_sound_at_any_speed_and_from_a_muted_layer() {
    // The sound goes to another layer, so a muted one doesn't keep it from being heard.
    let ramp = |reverse| Speed {
        ramp: Some("hero".into()),
        ..reversed(reverse)
    };
    let speeds = [
        ("normal speed", reversed(false)),
        ("reversed", reversed(true)),
        ("a ramp", ramp(false)),
        ("a reversed ramp", ramp(true)),
    ];
    for (name, speed) in speeds {
        for muted in [false, true] {
            let row = format!("{name}, muted layer: {muted}");
            let mut project = sunset_as(|c| Clip {
                speed: speed.clone(),
                ..c
            });
            project.layers[0].muted = muted;
            let edited = apply_and_check_inverse_on(
                ExtractAudio::new("sunset").ids(ids(&["sunset-audio", "g2"])),
                project,
            );
            assert_eq!(1.0, clip(&edited, "sunset-audio").audio.volume, "{row}");
            assert_eq!(0.0, clip(&edited, "sunset").audio.volume, "{row}");
        }
    }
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

/// [`captioned`] with a transcript for each of its two videos.
fn transcribed() -> Project {
    let mut project = captioned();
    for id in ["talk", "tram"] {
        project.transcripts.push(Arc::new(Transcript::new(
            id,
            "en",
            vec![Word::new("Hi", 0, 500_000)],
        )));
    }
    project.media.extend([
        asset("sea", "content://sea", MediaKind::Video, 30 * SEC),
        MediaAsset::new("stamp", "content://3", MediaKind::Photo),
    ]);
    project
}

fn transcripts_of(project: &Project) -> Vec<&str> {
    project
        .transcripts
        .iter()
        .map(|t| t.clip_id.as_str())
        .collect()
}

/// #374: the words are the old media's, so Edit by text must not cut the new one by them.
#[test]
fn replacing_the_media_takes_the_clips_transcript_away() {
    for media in ["sea", "stamp"] {
        let edited = apply_and_check_inverse_on(ReplaceMedia::new("talk", media), transcribed());
        assert_eq!(vec!["tram"], transcripts_of(&edited), "{media}");
        let sources: Vec<String> = TextCuts::sources(&edited)
            .into_iter()
            .map(|s| s.clip.id.clone())
            .collect();
        assert_eq!(vec!["tram"], sources, "{media}");
        // The captions made from the old media stay.
        assert_eq!(clip(&transcribed(), "c1"), clip(&edited, "c1"), "{media}");
    }
}

/// #374: the words are timed on the media, so they still fit another stretch of it.
#[test]
fn replacing_the_media_with_itself_keeps_the_transcript() {
    let mut project = transcribed();
    let later = Clip {
        source: Some(MediaRef::new("talk", SEC, 9 * SEC)),
        ..talk_clip(10 * SEC, 0, 8 * SEC)
    };
    project = project.replace_clip(&later);
    let edited = apply_and_check_inverse_on(ReplaceMedia::new("talk", "talk"), project);
    assert_eq!(
        Some(MediaRef::new("talk", 0, 8 * SEC)),
        clip(&edited, "talk").source
    );
    assert_eq!(vec!["talk", "tram"], transcripts_of(&edited));
}

/// #374: a loudness measurement is of one file and one stretch of it.
#[test]
fn a_loudness_measurement_goes_with_the_stretch_it_was_taken_on() {
    let normalized = |clip: Clip| Clip {
        audio: AudioSettings {
            loudness_target: Some(-14),
            measured_lufs: Some(-30.0),
            true_peak_db: Some(-9.0),
            ..AudioSettings::default()
        },
        ..clip
    };
    let measured = sunset_as(normalized);
    for (media, project) in [
        ("tram", measured.clone()),
        ("stamp", measured.clone()),
        // Another part of the same video: the clip played it from 1 s, now from its start.
        ("sunset", measured),
    ] {
        let edited = apply_and_check_inverse_on(ReplaceMedia::new("sunset", media), project);
        let audio = &clip(&edited, "sunset").audio;
        assert_eq!(Some(-14), audio.loudness_target, "{media}");
        assert_eq!(None, audio.measured_lufs, "{media}");
        assert_eq!(None, audio.true_peak_db, "{media}");
        assert_eq!(0.0, audio.normalize_db(), "{media}");
    }

    // The part it plays already: nothing changes, so there is nothing to undo.
    let from_the_start = sunset_as(|c| Clip {
        source: Some(MediaRef::new("sunset", 0, 4 * SEC)),
        ..normalized(c)
    });
    let mut history = EditHistory::new(from_the_start.clone());
    let same = history
        .apply(ReplaceMedia::new("sunset", "sunset"))
        .unwrap();
    assert_eq!(from_the_start, *same);
    assert!(!history.can_undo());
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
