//! The mobile `SnappingTest`: snapping while dragging.

use std::sync::Arc;

use clipra_model::*;

const SEC: i64 = 1_000_000;
const THRESHOLD: i64 = 150_000;

fn project() -> Project {
    Project {
        layers: vec![Layer {
            clips: vec![
                Arc::new(Clip::new("a", ClipType::Photo, 0, 2 * SEC)),
                Arc::new(Clip::new("b", ClipType::Photo, 3 * SEC, 2 * SEC)),
            ],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Snap")
    }
}

#[test]
fn targets_are_the_playhead_cuts_and_beats_but_not_the_dragged_clip() {
    let targets = Snapping::targets(&project(), 7 * SEC, Some("b"), &[6 * SEC]);
    assert_eq!(vec![0, 2 * SEC, 6 * SEC, 7 * SEC], targets);
}

#[test]
fn snaps_within_the_threshold_only() {
    let targets = [0, 2 * SEC, 7 * SEC];
    assert_eq!(
        2 * SEC,
        Snapping::snap(2 * SEC + 100_000, &targets, THRESHOLD)
    );
    assert_eq!(
        2 * SEC + 200_000,
        Snapping::snap(2 * SEC + 200_000, &targets, THRESHOLD)
    );
}

#[test]
fn a_moved_clip_snaps_by_whichever_edge_is_nearer() {
    let targets = [0, 2 * SEC, 7 * SEC];
    // Start 2.1 s is 0.1 s from the cut at 2 s; the end 4.1 s is near nothing.
    assert_eq!(
        2 * SEC,
        Snapping::snap_move(2 * SEC + 100_000, 2 * SEC, &targets, THRESHOLD)
    );
    // End 6.95 s is 0.05 s from the playhead at 7 s.
    assert_eq!(
        5 * SEC,
        Snapping::snap_move(4 * SEC + 950_000, 2 * SEC, &targets, THRESHOLD)
    );
    // Nothing close: unchanged.
    assert_eq!(
        3 * SEC + 500_000,
        Snapping::snap_move(3 * SEC + 500_000, 2 * SEC, &targets, THRESHOLD)
    );
}

#[test]
fn a_selection_dragged_leaves_out_each_clip_and_what_is_linked_to_it() {
    // c on L2, linked to a: a dragged with b leaves out all three.
    let mut linked = project();
    linked.layers.push(Layer {
        clips: vec![Arc::new(Clip::new("c", ClipType::Photo, 6 * SEC, SEC))],
        ..Layer::new("L2")
    });
    linked.links = vec![Arc::new(LinkGroup {
        id: "g".into(),
        clip_ids: vec!["a".into(), "c".into()],
    })];
    let dragged = ["a", "b"].map(String::from);
    assert_eq!(
        vec![0, 8 * SEC],
        Snapping::targets_without(&linked, 8 * SEC, &dragged, &[])
    );
    // One clip dragged: as `targets`.
    assert_eq!(
        Snapping::targets(&linked, 8 * SEC, Some("b"), &[]),
        Snapping::targets_without(&linked, 8 * SEC, &dragged[1..], &[])
    );
}
