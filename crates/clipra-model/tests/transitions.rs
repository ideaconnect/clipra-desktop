//! The mobile `TransitionCommandsTest` (#26): cuts, easing, `SetTransition` and
//! `ApplyTransitionToAll`, and the undo history keeping transitions on their cuts (#218).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use clipra_model::shared;
use clipra_model::transitions::Transitions;
use clipra_model::*;

const SEC: i64 = 1_000_000;

fn clip(id: &str, start: i64, length: i64, r#type: ClipType) -> Clip {
    let mut clip = Clip::new(id, r#type, start, length);
    clip.source = Some(MediaRef::new(id, 0, length));
    clip
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips: shared(clips),
        ..Layer::new(id)
    }
}

/// L1: a | b | (gap) c. L2: music | music2 (no picture). L3 (locked): d | e.
fn project() -> Project {
    let mut project = Project::new("p", "p");
    project.layers = vec![
        layer(
            "L1",
            vec![
                clip("a", 0, 4 * SEC, ClipType::Video),
                clip("b", 4 * SEC, SEC, ClipType::Photo),
                clip("c", 6 * SEC, 2 * SEC, ClipType::Video),
            ],
        ),
        layer(
            "L2",
            vec![
                clip("music", 0, 3 * SEC, ClipType::Audio),
                clip("music2", 3 * SEC, 3 * SEC, ClipType::Audio),
            ],
        ),
        Layer {
            locked: true,
            ..layer(
                "L3",
                vec![
                    clip("d", 0, 2 * SEC, ClipType::Video),
                    clip("e", 2 * SEC, 2 * SEC, ClipType::Video),
                ],
            )
        },
    ];
    project
}

#[test]
fn cuts_are_adjacent_picture_clips() {
    let project = project();
    let cuts = project.cuts();
    assert_eq!(
        vec![("a", "b"), ("d", "e")],
        cuts.iter()
            .map(|c| (c.from.id.as_str(), c.to.id.as_str()))
            .collect::<Vec<_>>()
    );
    assert_eq!(4 * SEC, project.cut_after("a").unwrap().time_us());
    assert!(project.cut_after("b").is_none());
    assert!(project.cut_after("music").is_none());
}

#[test]
fn easing_shapes_progress() {
    assert_eq!(0.5, Transitions::ease(Easing::Linear, 0.5));
    assert!((0.5 - Transitions::ease(Easing::EaseInOut, 0.5)).abs() <= 1e-6);
    assert!((0.104 - Transitions::ease(Easing::EaseInOut, 0.2)).abs() <= 1e-6);
    // A tenth of the way in already shows (a cubic curve showed 0.4%).
    assert!(Transitions::ease(Easing::EaseInOut, 0.1) > 0.02);
    assert_eq!(0.75, Transitions::ease(Easing::EaseOut, 0.5));
    assert_eq!(1.0, Transitions::ease(Easing::EaseOut, 2.0));
    let mut all = Transitions::ALL.to_vec();
    all.sort_unstable();
    all.dedup();
    assert_eq!(24, all.len());
}

#[test]
fn a_new_clip_of_other_media_before_the_incoming_clip_gets_no_transition() {
    // As an insert would leave it: x, new and of other media, now meets b.
    let before = SetTransition::new("L1", 4 * SEC, Some("dissolve"))
        .apply(&project())
        .unwrap();
    let mut after = before.clone();
    after.layers = vec![layer(
        "L1",
        vec![
            clip("a", 0, 4 * SEC, ClipType::Video),
            clip("x", 4 * SEC, SEC, ClipType::Video),
            clip("b", 5 * SEC, SEC, ClipType::Photo),
        ],
    )];
    assert!(
        after
            .keep_transitions_on_their_cuts(&before)
            .transitions
            .is_empty()
    );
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

fn video(id: &str, start: i64, length: i64) -> Clip {
    clip(id, start, length, ClipType::Video)
}

fn set(layer_id: &str, cut_time_us: i64, r#type: &str) -> SetTransition {
    SetTransition::new(layer_id, cut_time_us, Some(r#type))
}

fn lasting(layer_id: &str, cut_time_us: i64, r#type: &str, duration_us: i64) -> SetTransition {
    SetTransition {
        duration_us,
        ..set(layer_id, cut_time_us, r#type)
    }
}

/// The project with only `l1` as its layer L1.
fn with_l1(l1: Vec<Clip>) -> Project {
    Project {
        layers: vec![layer("L1", l1)],
        ..project()
    }
}

#[test]
fn set_replace_and_remove() {
    let dissolve = set("L1", 4 * SEC, "dissolve")
        .ids(ids(&["t1"]))
        .apply(&project())
        .unwrap();
    let cut = dissolve.cut_after("a").unwrap();
    assert_eq!(
        Some("dissolve"),
        dissolve.transition_on(&cut).map(|t| t.r#type.as_str())
    );

    let spin = SetTransition {
        duration_us: 800_000,
        easing: Easing::Linear,
        ..set("L1", 4 * SEC, "spin")
    }
    .apply(&dissolve)
    .unwrap();
    assert_eq!(1, spin.transitions.len());
    assert_eq!("t1", spin.transitions[0].id);
    assert_eq!("spin", spin.transitions[0].r#type);
    assert_eq!(Easing::Linear, spin.transitions[0].easing);

    let none = SetTransition::new("L1", 4 * SEC, None)
        .apply(&spin)
        .unwrap();
    assert!(none.transitions.is_empty());
}

#[test]
fn duration_stays_within_limits_and_the_clips() {
    // b is 1 s long, so at most 2 s; the range caps at 2 s anyway.
    let long = lasting("L1", 4 * SEC, "dissolve", 5 * SEC)
        .apply(&project())
        .unwrap();
    assert_eq!(
        Transitions::MAX_DURATION_US,
        long.transitions[0].duration_us
    );
    let short = lasting("L1", 4 * SEC, "dissolve", 10_000)
        .apply(&project())
        .unwrap();
    assert_eq!(
        Transitions::MIN_DURATION_US,
        short.transitions[0].duration_us
    );
    let tight = with_l1(vec![video("x", 0, 300_000), video("y", 300_000, SEC)]);
    let fitted = lasting("L1", 300_000, "dissolve", 2 * SEC)
        .apply(&tight)
        .unwrap();
    assert_eq!(1, fitted.transitions.len());
    assert_eq!(600_000, fitted.transitions[0].duration_us);
}

#[test]
fn apply_to_all_skips_locked_layers() {
    let edited = ApplyTransitionToAll::new(Some("flash"))
        .apply(&project())
        .unwrap();
    assert_eq!(
        vec!["L1"],
        edited
            .transitions
            .iter()
            .map(|t| t.layer_id.as_str())
            .collect::<Vec<_>>()
    );
    let cleared = ApplyTransitionToAll::new(None).apply(&edited).unwrap();
    assert!(cleared.transitions.is_empty());
}

#[test]
fn refusals() {
    let project = project();
    assert!(set("L1", 5 * SEC, "dissolve").apply(&project).is_err());
    assert!(set("L3", 2 * SEC, "dissolve").apply(&project).is_err());
    // The mobile `require` throws `IllegalArgumentException`; here the command panics.
    assert!(
        catch_unwind(AssertUnwindSafe(
            || set("L1", 4 * SEC, "sparkle").apply(&project)
        ))
        .is_err()
    );
}

// After every edit the undo history keeps transitions on their cuts (#218).

fn transition_after<'a>(project: &'a Project, clip_id: &str) -> Option<&'a Transition> {
    project
        .cut_after(clip_id)
        .and_then(|cut| project.transition_on(&cut))
}

fn id_after(project: &Project, clip_id: &str) -> Option<String> {
    transition_after(project, clip_id).map(|t| t.id.clone())
}

#[test]
fn moving_a_clip_off_a_cut_removes_its_transition() {
    let mut history = EditHistory::new(project());
    history
        .apply(lasting("L1", 4 * SEC, "glitch", 2 * SEC).ids(ids(&["t1"])))
        .unwrap();
    history
        .apply(MoveClip::new("b", 4 * SEC).to(LayerTarget::new_on_top("L4")))
        .unwrap();
    assert!(history.project().transitions.is_empty());
    // Undo brings back the whole project, the transition with it.
    history.undo();
    assert_eq!(Some("t1".to_string()), id_after(history.project(), "a"));
}

#[test]
fn the_reported_case_leaves_no_transition_on_other_clips() {
    // A video, a photo and a video on L1: Glitch on the first cut, Film burn on the second.
    let start = with_l1(vec![
        video("v1", 0, 4 * SEC),
        clip("photo", 4 * SEC, 3 * SEC, ClipType::Photo),
        video("v2", 7 * SEC, 4 * SEC),
    ]);
    let mut history = EditHistory::new(start);
    history
        .apply(set("L1", 4 * SEC, "glitch").ids(ids(&["t1"])))
        .unwrap();
    history
        .apply(lasting("L1", 7 * SEC, "film-burn", 1_300_000).ids(ids(&["t2"])))
        .unwrap();
    // The photo goes up a layer: both cuts are gone, and their transitions with them.
    history
        .apply(MoveClip::new("photo", 4 * SEC).to(LayerTarget::new_on_top("L2")))
        .unwrap();
    assert!(history.project().transitions.is_empty());
    // The next video snaps to the first cut's time, and is split at the second's.
    history.apply(MoveClip::new("v2", 4 * SEC)).unwrap();
    assert!(transition_after(history.project(), "v1").is_none());
    history
        .apply(SplitClip::new("v2", 7 * SEC).ids(ids(&["v3"])))
        .unwrap();
    assert!(transition_after(history.project(), "v2").is_none());
    assert!(history.project().transitions.is_empty());
}

#[test]
fn a_clip_split_at_an_old_cut_gets_no_transition() {
    let mut history = EditHistory::new(project());
    history
        .apply(lasting("L1", 4 * SEC, "glitch", 2 * SEC))
        .unwrap();
    history
        .apply(MoveClip::new("b", 4 * SEC).to(LayerTarget::new_on_top("L4")))
        .unwrap();
    history
        .apply(TrimClip::new("a", Edge::End, 6 * SEC))
        .unwrap();
    history
        .apply(SplitClip::new("a", 4 * SEC).ids(ids(&["a2"])))
        .unwrap();
    assert_eq!(4 * SEC, history.project().cut_after("a").unwrap().time_us());
    assert!(transition_after(history.project(), "a").is_none());
}

#[test]
fn a_short_clip_snapped_to_an_old_cut_gets_no_transition() {
    let mut history = EditHistory::new(project());
    history
        .apply(lasting("L1", 4 * SEC, "glitch", 2 * SEC))
        .unwrap();
    history
        .apply(MoveClip::new("b", 4 * SEC).to(LayerTarget::new_on_top("L4")))
        .unwrap();
    history
        .apply(AddClip::new(
            video("x", 4 * SEC, 300_000),
            LayerTarget::existing("L1"),
        ))
        .unwrap();
    let project = history.project();
    let cut = project.cut_after("a").unwrap();
    assert_eq!("x", cut.to.id);
    assert_eq!(600_000, project.max_transition_us(&cut, &project.cuts()));
    assert!(project.transition_on(&cut).is_none());
}

#[test]
fn a_transition_saved_off_its_cut_is_dropped_at_the_next_edit() {
    // Saved by an older version after its cut was gone: b ends at 5 s, c starts at 6 s.
    let saved = Project {
        transitions: vec![Transition {
            duration_us: 1_300_000,
            ..Transition::new("old", "L1", 5 * SEC, "film-burn")
        }],
        ..project()
    };
    let mut history = EditHistory::new(saved);
    history.apply(MoveClip::new("c", 5 * SEC)).unwrap();
    assert!(transition_after(history.project(), "b").is_none());
    assert!(history.project().transitions.is_empty());
}

#[test]
fn deleting_a_clip_takes_its_transitions_along() {
    // L1: a | b | c, with a transition on both cuts. The ripple brings c to a.
    let start = with_l1(vec![
        video("a", 0, 4 * SEC),
        video("b", 4 * SEC, SEC),
        video("c", 5 * SEC, 2 * SEC),
    ]);
    let mut history = EditHistory::new(start);
    history
        .apply(ApplyTransitionToAll::new(Some("flash")))
        .unwrap();
    assert_eq!(2, history.project().transitions.len());
    history.apply(DeleteClip::new("b")).unwrap();
    assert_eq!("c", history.project().cut_after("a").unwrap().to.id);
    assert!(history.project().transitions.is_empty());
}

#[test]
fn deleting_the_split_part_at_a_cut_takes_its_transition_along() {
    let mut history = EditHistory::new(project());
    history
        .apply(SplitClip::new("a", 2 * SEC).ids(ids(&["a2"])))
        .unwrap();
    history.apply(set("L1", 4 * SEC, "dissolve")).unwrap();
    // The ripple brings b to a, the other part of the same media.
    history.apply(DeleteClip::new("a2")).unwrap();
    assert_eq!("b", history.project().cut_after("a").unwrap().to.id);
    assert!(history.project().transitions.is_empty());
}

#[test]
fn a_transition_follows_its_clips_when_their_cut_moves() {
    // L1: x | a | b, with a transition on a | b at 5 s.
    let start = with_l1(vec![
        video("x", 0, SEC),
        video("a", SEC, 4 * SEC),
        video("b", 5 * SEC, SEC),
    ]);
    let mut history = EditHistory::new(start);
    history
        .apply(set("L1", 5 * SEC, "spin").ids(ids(&["t1"])))
        .unwrap();
    // A ripple delete before the cut moves it 1 s earlier.
    history.apply(DeleteClip::new("x")).unwrap();
    assert_eq!(Some("t1".to_string()), id_after(history.project(), "a"));
    assert_eq!(1, history.project().transitions.len());
    assert_eq!(4 * SEC, history.project().transitions[0].cut_time_us);
    // A faster a ends earlier, and b moves up with it.
    history
        .apply(SetSpeed::new(
            "a",
            Speed {
                rate: 2.0,
                ..Speed::default()
            },
        ))
        .unwrap();
    let project = history.project();
    let cut = project.cut_after("a").unwrap();
    assert_eq!(2 * SEC, cut.time_us());
    assert_eq!(
        Some("t1"),
        project.transition_on(&cut).map(|t| t.id.as_str())
    );
    assert_eq!(1, project.transitions.len());
}

/// #277: both sides of a cut change speed in one edit, and the cuts behind them move by the sum.
#[test]
fn transitions_follow_their_cuts_when_several_clips_change_speed() {
    let start = with_l1(vec![
        video("x", 0, 4 * SEC),
        video("a", 4 * SEC, 4 * SEC),
        video("b", 8 * SEC, 4 * SEC),
    ]);
    let mut history = EditHistory::new(start);
    history
        .apply(set("L1", 4 * SEC, "spin").ids(ids(&["t1"])))
        .unwrap();
    history
        .apply(set("L1", 8 * SEC, "flash").ids(ids(&["t2"])))
        .unwrap();
    let fast = Speed {
        rate: 2.0,
        ..Speed::default()
    };
    let speeds = vec![("a".to_string(), fast.clone()), ("x".to_string(), fast)];
    history.apply(SetSpeeds::new(speeds)).unwrap();
    let project = history.project();
    assert_eq!(Some("t1".to_string()), id_after(project, "x"));
    assert_eq!(Some("t2".to_string()), id_after(project, "a"));
    let cuts: Vec<i64> = project.transitions.iter().map(|t| t.cut_time_us).collect();
    assert_eq!(vec![2 * SEC, 4 * SEC], cuts);
}

#[test]
fn splitting_either_clip_keeps_the_transition() {
    let mut history = EditHistory::new(project());
    history
        .apply(set("L1", 4 * SEC, "dissolve").ids(ids(&["t1"])))
        .unwrap();
    // The outgoing clip's right part now ends at the cut.
    history
        .apply(SplitClip::new("a", 2 * SEC).ids(ids(&["a2"])))
        .unwrap();
    assert_eq!(Some("t1".to_string()), id_after(history.project(), "a2"));
    assert!(transition_after(history.project(), "a").is_none());
    history
        .apply(SplitClip::new("b", 4_500_000).ids(ids(&["b2"])))
        .unwrap();
    assert_eq!(Some("t1".to_string()), id_after(history.project(), "a2"));
    assert_eq!(1, history.project().transitions.len());
    // A freeze frame in the outgoing clip pushes the cut 1 s later.
    history
        .apply(
            FreezeFrame {
                duration_us: SEC,
                ..FreezeFrame::new("a2", 3 * SEC)
            }
            .ids(ids(&["a3", "still"])),
        )
        .unwrap();
    assert_eq!(Some("t1".to_string()), id_after(history.project(), "a3"));
    assert_eq!(1, history.project().transitions.len());
    assert_eq!(5 * SEC, history.project().transitions[0].cut_time_us);
}

#[test]
fn trimming_fits_the_duration_to_the_clips() {
    let mut history = EditHistory::new(project());
    history
        .apply(lasting("L1", 4 * SEC, "dissolve", 2 * SEC))
        .unwrap();
    assert_eq!(2 * SEC, history.project().transitions[0].duration_us);
    // b is 0.3 s long now: at most 0.6 s fits.
    history
        .apply(TrimClip::new("b", Edge::End, 4_300_000))
        .unwrap();
    assert_eq!(1, history.project().transitions.len());
    assert_eq!(600_000, history.project().transitions[0].duration_us);
}

#[test]
fn an_edit_that_changes_nothing_is_still_not_recorded() {
    let with_transition = set("L1", 4 * SEC, "dissolve").apply(&project()).unwrap();
    let mut history = EditHistory::new(with_transition.clone());
    history.apply(SetLayerHidden::new("L1", false)).unwrap();
    assert!(!history.can_undo());
    assert_eq!(with_transition, **history.project());
}

#[test]
fn a_transition_the_edit_puts_on_a_new_cut_stays_there() {
    // One undo step that makes the cut b | c and puts a transition on it.
    let mut history = EditHistory::new(project());
    history
        .apply(all_of![
            MoveClip::new("c", 5 * SEC),
            set("L1", 5 * SEC, "flash").ids(ids(&["t2"])),
        ])
        .unwrap();
    assert_eq!(Some("t2".to_string()), id_after(history.project(), "b"));
}

#[test]
fn the_edits_own_transition_wins_the_cut_another_one_follows() {
    // L1: x | a | b, with t1 on a | b. One step deletes x and puts t2 on a | b's new time.
    let start = with_l1(vec![
        video("x", 0, SEC),
        video("a", SEC, 4 * SEC),
        video("b", 5 * SEC, SEC),
    ]);
    let mut history = EditHistory::new(start);
    history
        .apply(set("L1", 5 * SEC, "spin").ids(ids(&["t1"])))
        .unwrap();
    history
        .apply(all_of![
            DeleteClip::new("x"),
            set("L1", 4 * SEC, "flash").ids(ids(&["t2"])),
        ])
        .unwrap();
    assert_eq!(
        vec!["t2"],
        history
            .project()
            .transitions
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
    );
}

// Not in the mobile tests, which check these through the edit commands.

#[test]
fn the_lists_make_up_all_in_order() {
    let joined: Vec<&str> = Transitions::BASIC
        .iter()
        .chain(&Transitions::MOTION)
        .chain(&Transitions::STYLIZED)
        .copied()
        .collect();
    assert_eq!(Transitions::ALL.to_vec(), joined);
    assert!(Transitions::is_transition("film-burn"));
    assert!(!Transitions::is_transition("sparkle"));
}

#[test]
fn a_transition_follows_its_clips_and_is_fitted_to_them() {
    let mut before = project();
    before.transitions = vec![Transition {
        duration_us: 2 * SEC,
        ..Transition::new("t", "L1", 4 * SEC, "spin")
    }];
    // a gets a second shorter and b moves up with it; b is now 0.3 s long.
    let mut after = before.clone();
    after.layers[0].clips = vec![
        Arc::new(clip("a", 0, 3 * SEC, ClipType::Video)),
        Arc::new(clip("b", 3 * SEC, 300_000, ClipType::Photo)),
    ];
    let kept = after.keep_transitions_on_their_cuts(&before);
    assert_eq!(1, kept.transitions.len());
    assert_eq!(3 * SEC, kept.transitions[0].cut_time_us);
    assert_eq!(600_000, kept.transitions[0].duration_us);
    let cut = kept.cut_after("a").unwrap();
    assert_eq!(600_000, kept.max_transition_us(&cut, &kept.cuts()));
    assert_eq!(Some("t"), kept.transition_on(&cut).map(|t| t.id.as_str()));
}

// An adjustment clip has no picture of its own, so it never takes a transition (#160, mobile
// #307). L1: a | b (two videos). L2: v (video) | fx | fx2 (adjustments) | w (video).
fn adjustment_project() -> Project {
    Project {
        layers: vec![
            layer(
                "L1",
                vec![video("a", 0, 4 * SEC), video("b", 4 * SEC, 4 * SEC)],
            ),
            layer(
                "L2",
                vec![
                    video("v", 0, 3 * SEC),
                    Clip::new("fx", ClipType::Adjustment, 3 * SEC, 2 * SEC),
                    Clip::new("fx2", ClipType::Adjustment, 5 * SEC, SEC),
                    video("w", 6 * SEC, 2 * SEC),
                ],
            ),
        ],
        ..project()
    }
}

#[test]
fn an_adjustment_clip_meets_no_cut() {
    let project = adjustment_project();
    assert_eq!(
        vec![("a", "b")],
        project
            .cuts()
            .iter()
            .map(|c| (c.from.id.as_str(), c.to.id.as_str()))
            .collect::<Vec<_>>()
    );
    assert!(project.cut_after("v").is_none());
    assert!(project.cut_after("fx").is_none());
    assert!(project.cut_after("fx2").is_none());
    for time_us in [3 * SEC, 5 * SEC, 6 * SEC] {
        assert!(set("L2", time_us, "dissolve").apply(&project).is_err());
    }
}

#[test]
fn apply_to_all_puts_no_transition_next_to_an_adjustment_clip() {
    let edited = ApplyTransitionToAll::new(Some("dissolve"))
        .apply(&adjustment_project())
        .unwrap();
    let [transition] = edited.transitions.as_slice() else {
        panic!("one transition");
    };
    assert_eq!("L1", transition.layer_id);
    assert_eq!(4 * SEC, transition.cut_time_us);
}

#[test]
fn a_transition_saved_next_to_an_adjustment_clip_is_dropped_at_the_next_edit() {
    // Saved by a version that let a transition onto the cut v | fx.
    let saved = Project {
        transitions: vec![Transition::new("old", "L2", 3 * SEC, "dissolve")],
        ..adjustment_project()
    };
    let mut history = EditHistory::new(saved);
    history
        .apply(SetColor::new(
            "fx",
            Some(ColorGrade {
                saturation: -100.0,
                ..ColorGrade::default()
            }),
        ))
        .unwrap();
    assert!(history.project().transitions.is_empty());
}

// A clip between two transitions (#318, mobile #516). L1: a (3 s) | b | c (3 s); the lengths
// below are of the transition on a | b, then of the one on b | c.

fn around(b: i64) -> Project {
    with_l1(vec![
        video("a", 0, 3 * SEC),
        video("b", 3 * SEC, b),
        video("c", 3 * SEC + b, 3 * SEC),
    ])
}

fn saved(b: i64, first: i64, second: i64) -> Project {
    Project {
        transitions: vec![
            Transition {
                duration_us: first,
                ..Transition::new("t1", "L1", 3 * SEC, "dissolve")
            },
            Transition {
                duration_us: second,
                ..Transition::new("t2", "L1", 3 * SEC + b, "dissolve")
            },
        ],
        ..around(b)
    }
}

fn dissolve(cut_us: i64, duration_us: i64) -> SetTransition {
    lasting("L1", cut_us, "dissolve", duration_us)
}

fn dissolve_all() -> ApplyTransitionToAll {
    ApplyTransitionToAll {
        duration_us: 600_000,
        ..ApplyTransitionToAll::new(Some("dissolve"))
    }
}

fn lengths(project: &Project) -> [Option<i64>; 2] {
    ["a", "b"].map(|id| transition_after(project, id).map(|t| t.duration_us))
}

#[test]
fn apply_to_all_shares_a_short_clip_between_its_two_transitions() {
    let mut history = EditHistory::new(around(400_000));
    history.apply(dissolve_all()).unwrap();
    assert_eq!([Some(400_000), Some(400_000)], lengths(history.project()));
}

#[test]
fn a_second_transition_shortens_the_first_in_the_same_undo_step() {
    let first = dissolve(3 * SEC, 600_000);
    let second = dissolve(3_400_000, 600_000);
    for order in [[&first, &second], [&second, &first]] {
        let mut history = EditHistory::new(around(400_000));
        for command in order {
            history.apply(command.clone()).unwrap();
        }
        assert_eq!([Some(400_000), Some(400_000)], lengths(history.project()));
        history.undo();
        assert_eq!(
            vec![(order[0].cut_time_us, 600_000)],
            history
                .project()
                .transitions
                .iter()
                .map(|t| (t.cut_time_us, t.duration_us))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn the_transition_commands_fit_without_the_history_too() {
    let all = dissolve_all().apply(&around(400_000)).unwrap();
    assert_eq!([Some(400_000), Some(400_000)], lengths(&all));
    let one = dissolve(3 * SEC, 600_000).apply(&around(400_000)).unwrap();
    let both = dissolve(3_400_000, 600_000).apply(&one).unwrap();
    assert_eq!([Some(400_000), Some(400_000)], lengths(&both));
}

#[test]
fn a_clip_made_shorter_shares_itself_between_its_two_transitions() {
    // Each leaves b 0.4 s long and both its cuts in place.
    let faster: fn(&mut EditHistory) = |history| {
        history
            .apply(SetSpeed::new(
                "b",
                Speed {
                    rate: 2.5,
                    ..Speed::default()
                },
            ))
            .unwrap();
    };
    // Edit by text's cut; mobile trims with Cut right, which the desktop doesn't have.
    let cut: fn(&mut EditHistory) = |history| {
        let tail = 3_400_000..=4 * SEC;
        history.apply(CutTimeRanges::new(vec![tail])).unwrap();
    };
    for edit in [faster, cut] {
        let mut history = EditHistory::new(around(SEC));
        history.apply(dissolve_all()).unwrap();
        edit(&mut history);
        let cut = history.project().cut_after("b").map(|c| c.time_us());
        assert_eq!(Some(3_400_000), cut);
        assert_eq!([Some(400_000), Some(400_000)], lengths(history.project()));
        history.undo();
        assert_eq!([Some(600_000), Some(600_000)], lengths(history.project()));
    }
}

#[test]
fn a_clip_long_enough_for_both_transitions_keeps_them() {
    let mut history = EditHistory::new(around(800_000));
    history.apply(dissolve_all()).unwrap();
    assert_eq!([Some(600_000), Some(600_000)], lengths(history.project()));
}

#[test]
fn a_clip_with_one_transition_gives_it_all_of_itself() {
    let mut into = EditHistory::new(around(300_000));
    into.apply(dissolve(3 * SEC, 600_000)).unwrap();
    assert_eq!([Some(600_000), None], lengths(into.project()));
    let mut out = EditHistory::new(around(300_000));
    out.apply(dissolve(3_300_000, 600_000)).unwrap();
    assert_eq!([None, Some(600_000)], lengths(out.project()));
}

#[test]
fn lengths_that_fit_together_stay_as_they_are() {
    // 0.1 s and 0.8 s of b, which is 1 s long.
    let mut history = EditHistory::new(saved(SEC, 200_000, 1_600_000));
    history.apply(SetLayerHidden::new("L1", true)).unwrap();
    assert_eq!([Some(200_000), Some(1_600_000)], lengths(history.project()));
}

#[test]
fn the_transition_just_set_gets_its_length_and_the_other_what_is_left() {
    let mut history = EditHistory::new(around(SEC));
    history.apply(dissolve(4 * SEC, 1_600_000)).unwrap();
    history.apply(dissolve(3 * SEC, 600_000)).unwrap();
    assert_eq!([Some(600_000), Some(1_400_000)], lengths(history.project()));
}

#[test]
fn a_transition_on_another_layer_takes_none_of_a_clips_room() {
    // L2 has a transition on a cut at the time where b ends; b's own cut there has none.
    let mut start = around(400_000);
    start.layers.push(layer(
        "L2",
        vec![video("d", 0, 3_400_000), video("e", 3_400_000, SEC)],
    ));
    start.transitions = vec![Transition {
        duration_us: 600_000,
        ..Transition::new("t2", "L2", 3_400_000, "dissolve")
    }];
    let mut history = EditHistory::new(start);
    history.apply(dissolve(3 * SEC, 2 * SEC)).unwrap();
    assert_eq!(
        Some(800_000),
        transition_after(history.project(), "a").map(|t| t.duration_us)
    );
}

#[test]
fn the_fit_does_not_depend_on_the_order_the_transitions_are_saved_in() {
    // a (3 s) | b (1 s) | c (0.2 s) | d (3 s), with 1.6 s saved on all three cuts.
    let chain = with_l1(vec![
        video("a", 0, 3 * SEC),
        video("b", 3 * SEC, SEC),
        video("c", 4 * SEC, 200_000),
        video("d", 4_200_000, 3 * SEC),
    ]);
    let saved = [3 * SEC, 4 * SEC, 4_200_000].map(|cut_us| Transition {
        duration_us: 1_600_000,
        ..Transition::new(format!("at{cut_us}"), "L1", cut_us, "dissolve")
    });
    let mut reversed = saved.clone();
    reversed.reverse();
    let [listed, reversed] = [saved, reversed].map(|order| {
        let mut history = EditHistory::new(Project {
            transitions: order.to_vec(),
            ..chain.clone()
        });
        history.apply(SetLayerHidden::new("L1", true)).unwrap();
        let mut lengths: Vec<(i64, i64)> = history
            .project()
            .transitions
            .iter()
            .map(|t| (t.cut_time_us, t.duration_us))
            .collect();
        lengths.sort_unstable();
        lengths
    });
    assert_eq!(listed, reversed);
}

#[test]
fn odd_lengths_do_not_overlap_by_a_microsecond() {
    let mut history = EditHistory::new(around(500_001));
    history.apply(dissolve(3 * SEC, 433_333)).unwrap();
    history.apply(dissolve(3_500_001, 733_333)).unwrap();
    // As the render places them: from half the length before the cut, for the length.
    let mut placed: Vec<(i64, i64)> = history
        .project()
        .transitions
        .iter()
        .map(|t| (t.cut_time_us - t.duration_us / 2, t.duration_us))
        .collect();
    placed.sort_unstable();
    let [first, second] = placed[..] else {
        panic!("two transitions");
    };
    assert_eq!(second.0, first.0 + first.1);
}

#[test]
fn a_transition_takes_no_more_of_a_clip_than_it_plays() {
    // 2 s asked on every cut. Beside a short clip less is played, and the rest is the next one's.
    for (clips, expected) in [
        // 0.1 s of the second clip is taken, and 0.1 s of the fourth.
        (
            vec![3 * SEC, 1_500_000, 200_000, 1_500_000, 3 * SEC],
            vec![2 * SEC, 200_000, 200_000, 2 * SEC],
        ),
        // The last clip gives all of its 0.4 s, so 0.6 s of the 1 s are left.
        (vec![3 * SEC, SEC, 400_000], vec![1_200_000, 800_000]),
    ] {
        let mut at = 0;
        let row = clips.iter().enumerate().map(|(i, &length)| {
            let clip = video(&format!("v{i}"), at, length);
            at += length;
            clip
        });
        let mut history = EditHistory::new(with_l1(row.collect()));
        let all = ApplyTransitionToAll {
            duration_us: 2 * SEC,
            ..ApplyTransitionToAll::new(Some("dissolve"))
        };
        history.apply(all).unwrap();
        let project = history.project();
        let set: Vec<i64> = project.transitions.iter().map(|t| t.duration_us).collect();
        assert_eq!(expected, set);
    }
}

#[test]
fn a_transition_set_beside_a_very_short_clip_leaves_the_next_one_alone() {
    // 0.6 s on a | b plays 0.2 s, so 0.1 s of b. The 1.8 s on b | c take 0.9 s of it and stay.
    let start = with_l1(vec![
        video("a", 0, 100_000),
        video("b", 100_000, SEC),
        video("c", 1_100_000, 3 * SEC),
    ]);
    let mut history = EditHistory::new(start.clone());
    history.apply(dissolve(1_100_000, 1_800_000)).unwrap();
    history.apply(dissolve(100_000, 600_000)).unwrap();
    assert_eq!([Some(200_000), Some(1_800_000)], lengths(history.project()));
    // The render and the slider ask a saved project, where a | b may still have its 0.6 s.
    let saved = Project {
        transitions: vec![Transition {
            duration_us: 600_000,
            ..Transition::new("t1", "L1", 100_000, "dissolve")
        }],
        ..start
    };
    let cuts = saved.cuts();
    assert_eq!(1_800_000, saved.max_transition_us(&cuts[1], &cuts));
}
