//! The mobile `LayerCommandsTest`: layers (#12) are added, reordered, deleted, hidden, muted and
//! locked, and clips move between them without overlapping.

use clipra_model::*;

fn clip(id: &str, start: i64, duration: i64) -> Clip {
    Clip::new(id, ClipType::Photo, start, duration)
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips: shared(clips),
        ..Layer::new(id)
    }
}

fn project() -> Project {
    Project {
        layers: vec![
            layer("L1", vec![clip("a", 0, 5_000_000)]),
            layer("L2", vec![clip("b", 1_000_000, 2_000_000)]),
            Layer::new("L3"),
        ],
        ..Project::new("p", "Layers")
    }
}

fn rejected(reason: Reason, command: impl EditCommand) {
    let error = command.apply(&project()).unwrap_err();
    assert_eq!(reason, error.reason);
}

fn ids(project: &Project) -> Vec<&str> {
    project.layers.iter().map(|l| l.id.as_str()).collect()
}

#[test]
fn layers_are_added_above_the_top() {
    let edited = AddLayer::new("L4").apply(&project()).unwrap();
    assert_eq!(vec!["L1", "L2", "L3", "L4"], ids(&edited));
}

#[test]
fn layers_reorder() {
    let edited = MoveLayer::new("L1", 2).apply(&project()).unwrap();
    assert_eq!(vec!["L2", "L3", "L1"], ids(&edited));
    rejected(Reason::OutOfRange, MoveLayer::new("L1", 3));
    rejected(Reason::LayerNotFound, MoveLayer::new("L9", 0));
}

#[test]
fn only_empty_layers_are_deleted() {
    assert_eq!(
        vec!["L1", "L2"],
        ids(&DeleteLayer::new("L3").apply(&project()).unwrap())
    );
    rejected(Reason::OutOfRange, DeleteLayer::new("L1"));
}

#[test]
fn hide_mute_and_lock_are_per_layer() {
    let commands: Vec<Box<dyn EditCommand>> = vec![
        Box::new(SetLayerHidden::new("L1", true)),
        Box::new(SetLayerMuted::new("L2", true)),
        Box::new(SetLayerLocked::new("L3", true)),
    ];
    let edited = commands
        .iter()
        .fold(project(), |p, command| command.apply(&p).unwrap());
    let flags = |f: fn(&Layer) -> bool| edited.layers.iter().map(f).collect::<Vec<_>>();
    assert_eq!(vec![true, false, false], flags(|l| l.hidden));
    assert_eq!(vec![false, true, false], flags(|l| l.muted));
    assert_eq!(vec![false, false, true], flags(|l| l.locked));
}

#[test]
fn moving_a_clip_to_a_higher_layer_puts_it_on_top() {
    let edited = MoveClip::new("a", 4_000_000)
        .to(LayerTarget::existing("L3"))
        .apply(&project())
        .unwrap();
    assert!(edited.layers[0].clips.is_empty());
    assert_eq!(1, edited.layers[2].clips.len());
    assert_eq!("a", edited.layers[2].clips[0].id);
    assert_eq!(4_000_000, edited.layers[2].clips[0].start_us);
}

#[test]
fn dropping_above_the_top_layer_creates_a_layer() {
    let edited = MoveClip::new("b", 0)
        .to(LayerTarget::new_on_top("L4"))
        .apply(&project())
        .unwrap();
    assert_eq!(vec!["L1", "L2", "L3", "L4"], ids(&edited));
    let top: Vec<&str> = edited
        .layers
        .last()
        .unwrap()
        .clips
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(vec!["b"], top);
}

#[test]
fn clips_on_a_layer_never_overlap() {
    rejected(
        Reason::Overlap,
        MoveClip::new("b", 0).to(LayerTarget::existing("L1")),
    );
    rejected(
        Reason::Overlap,
        AddClip::new(clip("c", 2_000_000, 500_000), LayerTarget::existing("L2")),
    );
}

#[test]
fn locked_layers_reject_edits() {
    let locked = SetLayerLocked::new("L1", true)
        .apply(&SetLayerLocked::new("L3", true).apply(&project()).unwrap())
        .unwrap();
    let rejected_on = |command: &dyn EditCommand| {
        let error = command.apply(&locked).unwrap_err();
        assert_eq!(Reason::LayerLocked, error.reason);
    };
    // Moving a clip off a locked layer, onto one, or adding to one.
    rejected_on(&MoveClip::new("a", 6_000_000));
    rejected_on(&MoveClip::new("b", 0).to(LayerTarget::existing("L3")));
    rejected_on(&AddClip::new(
        clip("c", 9_000_000, 1_000_000),
        LayerTarget::existing("L1"),
    ));
    rejected_on(&DeleteLayer::new("L3"));
    // Hide, mute and unlock still work on a locked layer.
    assert!(
        SetLayerHidden::new("L1", true)
            .apply(&locked)
            .unwrap()
            .layers[0]
            .hidden
    );
}

// Several clips moved together (#261): a selection dragged in the editor, `move_clips`.

/// The clip `id` of `project`: its layer's place (0 = L1) and its start.
fn place(project: &Project, id: &str) -> (i32, i64) {
    let (layer, clip) = project.find_clip(id).unwrap();
    (project.layer_index_of(&layer.id), clip.start_us)
}

#[test]
fn a_selection_moves_each_clip_by_the_same_offset() {
    let edited = MoveClips::new(vec!["a".into(), "b".into()], 2_000_000)
        .apply(&project())
        .unwrap();
    assert_eq!((0, 2_000_000), place(&edited, "a"));
    assert_eq!((1, 3_000_000), place(&edited, "b"));
    // Back to 0, and an id given twice counts once.
    let back = MoveClips::new(vec!["a".into(), "b".into(), "a".into()], -1_000_000)
        .apply(&project())
        .unwrap_err();
    assert_eq!(Reason::OutOfRange, back.reason, "a would start before 0");
    let twice = MoveClips::new(vec!["b".into(), "b".into()], -1_000_000)
        .apply(&project())
        .unwrap();
    assert_eq!((1, 0), place(&twice, "b"));
}

#[test]
fn clips_moved_together_never_land_on_each_others_old_places() {
    // Three photos end to end on L1: moved one at a time, the first would land on the second.
    let row = Project {
        layers: vec![layer(
            "L1",
            vec![
                clip("p1", 0, 2_000_000),
                clip("p2", 2_000_000, 2_000_000),
                clip("p3", 4_000_000, 2_000_000),
            ],
        )],
        ..Project::new("p", "Row")
    };
    let ids: Vec<String> = ["p1", "p2", "p3"].map(String::from).to_vec();
    assert_eq!(
        Reason::Overlap,
        MoveClip::new("p1", 1_000_000)
            .apply(&row)
            .unwrap_err()
            .reason
    );
    let later = MoveClips::new(ids.clone(), 1_000_000).apply(&row).unwrap();
    let starts: Vec<i64> = later.layers[0].clips.iter().map(|c| c.start_us).collect();
    assert_eq!(vec![1_000_000, 3_000_000, 5_000_000], starts);
    // Two of them onto the third's place: it stays, so they land on it.
    let onto = MoveClips::new(ids[..2].to_vec(), 1_000_000).apply(&row);
    assert_eq!(Reason::Overlap, onto.unwrap_err().reason);
}

#[test]
fn a_selection_changes_layers_together() {
    // b one layer up, onto the empty L3; a and b one up, a onto L2 where b was.
    let up = MoveClips::new(vec!["b".into()], 0)
        .layers(1)
        .apply(&project())
        .unwrap();
    assert_eq!((2, 1_000_000), place(&up, "b"));
    let both = MoveClips::new(vec!["a".into(), "b".into()], 0)
        .layers(1)
        .apply(&project())
        .unwrap();
    assert_eq!((1, 0), place(&both, "a"));
    assert_eq!((2, 1_000_000), place(&both, "b"));
    assert_eq!(vec!["L1", "L2", "L3"], ids(&both));
    // Down onto a clip that stays, or below L1.
    rejected(
        Reason::Overlap,
        MoveClips::new(vec!["b".into()], 0).layers(-1),
    );
    rejected(
        Reason::OutOfRange,
        MoveClips::new(vec!["a".into(), "b".into()], 0).layers(-1),
    );
    rejected(Reason::ClipNotFound, MoveClips::new(vec!["zzz".into()], 0));
}

#[test]
fn a_selection_moved_past_the_top_layer_gets_new_layers() {
    let next = std::sync::atomic::AtomicUsize::new(4);
    let edited = MoveClips::new(vec!["a".into(), "b".into()], 0)
        .layers(2)
        .ids(move || {
            let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("L{n}")
        })
        .apply(&project())
        .unwrap();
    assert_eq!(vec!["L1", "L2", "L3", "L4"], ids(&edited));
    assert_eq!((2, 0), place(&edited, "a"));
    assert_eq!((3, 1_000_000), place(&edited, "b"));
}

#[test]
fn linked_clips_follow_a_selection_in_time_on_their_own_layers() {
    let linked = Project {
        links: vec![std::sync::Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["a".into(), "b".into()],
        })],
        ..project()
    };
    // a goes up to L3 and 1 s on: b, linked to it, goes 1 s on and stays on L2.
    let edited = MoveClips::new(vec!["a".into()], 1_000_000)
        .layers(2)
        .apply(&linked)
        .unwrap();
    assert_eq!((2, 1_000_000), place(&edited, "a"));
    assert_eq!((1, 2_000_000), place(&edited, "b"));
    // Both selected: both change layers.
    let both = MoveClips::new(vec!["b".into(), "a".into()], 1_000_000)
        .layers(1)
        .apply(&linked)
        .unwrap();
    assert_eq!((1, 1_000_000), place(&both, "a"));
    assert_eq!((2, 2_000_000), place(&both, "b"));
}

#[test]
fn a_locked_layer_refuses_a_selection_leaving_or_landing() {
    let locked = SetLayerLocked::new("L2", true).apply(&project()).unwrap();
    let refused = |command: MoveClips| command.apply(&locked).unwrap_err().reason;
    assert_eq!(
        Reason::LayerLocked,
        refused(MoveClips::new(vec!["a".into(), "b".into()], 1_000_000))
    );
    // a alone moves; up onto the locked L2 it is refused.
    let a = MoveClips::new(vec!["a".into()], 1_000_000)
        .apply(&locked)
        .unwrap();
    assert_eq!((0, 1_000_000), place(&a, "a"));
    let empty = SetLayerLocked::new("L3", true).apply(&project()).unwrap();
    let onto = MoveClips::new(vec!["b".into()], 0).layers(1).apply(&empty);
    assert_eq!(Reason::LayerLocked, onto.unwrap_err().reason);
}

#[test]
fn a_selection_moved_is_one_undo_step() {
    let mut history = EditHistory::new(project());
    history
        .apply(MoveClips::new(vec!["a".into(), "b".into()], 3_000_000).layers(1))
        .unwrap();
    assert_eq!((1, 3_000_000), place(history.project(), "a"));
    assert_eq!((2, 4_000_000), place(history.project(), "b"));
    assert_eq!(project(), *history.undo());
    assert!(!history.can_undo());
    // No offset at all changes nothing.
    let still = MoveClips::new(vec!["a".into()], 0)
        .apply(&project())
        .unwrap();
    assert_eq!(project(), still);
}
