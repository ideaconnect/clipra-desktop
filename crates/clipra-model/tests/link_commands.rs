//! The mobile `LinkCommandsTest`: the Linked tool (#184) makes and breaks links.

use std::collections::BTreeSet;
use std::sync::Arc;

use clipra_model::*;

const SEC: i64 = 1_000_000;

fn clip(id: &str, start: i64, r#type: ClipType) -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 0, 2 * SEC)),
        ..Clip::new(id, r#type, start, 2 * SEC)
    }
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips: shared(clips),
        ..Layer::new(id)
    }
}

fn group(id: &str, clip_ids: &[&str]) -> LinkGroup {
    LinkGroup {
        id: id.into(),
        clip_ids: clip_ids.iter().map(|c| c.to_string()).collect(),
    }
}

// L1: a video and its detached sound (linked) on L2; a music clip on L3, on its own.
fn project() -> Project {
    Project {
        layers: vec![
            layer("L1", vec![clip("video", 0, ClipType::Video)]),
            layer("L2", vec![clip("sound", 0, ClipType::Audio)]),
            layer("L3", vec![clip("music", 4 * SEC, ClipType::Audio)]),
        ],
        links: vec![Arc::new(group("g", &["video", "sound"]))],
        ..Project::new("p", "p")
    }
}

fn apply_and_check_inverse(command: impl EditCommand, from: &Project) -> Project {
    let mut history = EditHistory::new(from.clone());
    let edited = history.apply(command).unwrap();
    assert_eq!(*from, *history.undo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

#[test]
fn an_unlinked_clip_moves_on_its_own() {
    let unlinked = apply_and_check_inverse(UnlinkClip::new("sound"), &project());
    assert!(unlinked.links.is_empty());
    let moved = MoveClip::new("video", SEC).apply(&unlinked).unwrap();
    assert_eq!(0, moved.find_clip("sound").unwrap().1.start_us);
}

#[test]
fn linking_joins_the_clips_either_is_linked_with() {
    let linked = apply_and_check_inverse(
        LinkClips::new("music", "video").ids(|| "new".to_string()),
        &project(),
    );
    // One group, the existing one, with all three.
    assert_eq!(1, linked.links.len());
    assert_eq!("g", linked.links[0].id);
    assert_eq!(
        BTreeSet::from(["video", "sound", "music"]),
        linked.links[0]
            .clip_ids
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
    );
    let moved = MoveClip::new("video", SEC).apply(&linked).unwrap();
    assert_eq!(5 * SEC, moved.find_clip("music").unwrap().1.start_us);

    // Two clips linked with nothing make a new group.
    let alone = UnlinkClip::new("sound").apply(&project()).unwrap();
    let paired = LinkClips::new("music", "sound")
        .ids(|| "new".to_string())
        .apply(&alone)
        .unwrap();
    assert_eq!(shared([group("new", &["music", "sound"])]), paired.links);
    assert!(LinkClips::new("video", "video").apply(&project()).is_err());
}
