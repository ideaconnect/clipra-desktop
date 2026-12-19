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
