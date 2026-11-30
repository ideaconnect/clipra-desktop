//! `Transitions`, cuts and the keep-on-cut rule, from the mobile `TransitionCommandsTest`. The
//! tests of `SetTransition`, `ApplyTransitionToAll` and of the undo history keeping transitions
//! on their cuts are ported with the edit commands.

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
        clips,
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
    // As an insert would leave it: x, new and of other media, now meets b. `before` is the
    // project after `SetTransition("L1", 4 s, "dissolve")`.
    let mut before = project();
    before.transitions = vec![Transition::new("t", "L1", 4 * SEC, "dissolve")];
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
        clip("a", 0, 3 * SEC, ClipType::Video),
        clip("b", 3 * SEC, 300_000, ClipType::Photo),
    ];
    let kept = after.keep_transitions_on_their_cuts(&before);
    assert_eq!(1, kept.transitions.len());
    assert_eq!(3 * SEC, kept.transitions[0].cut_time_us);
    assert_eq!(600_000, kept.transitions[0].duration_us);
    let cut = kept.cut_after("a").unwrap();
    assert_eq!(600_000, cut.max_transition_us());
    assert_eq!(Some("t"), kept.transition_on(&cut).map(|t| t.id.as_str()));
}
