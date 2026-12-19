//! The clips an export leaves out because their media can't be read (#212). Ported from the
//! mobile `LeftOutTest`.

use std::sync::Arc;

use clipra_model::export::left_out::{LeftOut, LeftOutClip};
use clipra_model::{Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Project, TextSpec};

const SEC: i64 = 1_000_000;

fn asset(id: &str, uri: &str, kind: MediaKind, name: &str, has_audio: bool) -> MediaAsset {
    MediaAsset {
        display_name: name.to_string(),
        has_audio,
        ..MediaAsset::new(id, uri, kind)
    }
}

fn tram() -> MediaAsset {
    asset("tram", "content://1", MediaKind::Video, "tram.mp4", true)
}

fn alfama() -> MediaAsset {
    asset(
        "alfama",
        "content://2",
        MediaKind::Video,
        "alfama.mp4",
        false,
    )
}

fn stamp() -> MediaAsset {
    asset("stamp", "content://3", MediaKind::Photo, "stamp.png", false)
}

fn fado() -> MediaAsset {
    asset("fado", "content://4", MediaKind::Audio, "fado.mp3", false)
}

fn clip(id: &str, r#type: ClipType, start: i64, media: Option<&str>) -> Clip {
    let mut clip = Clip::new(id, r#type, start * SEC, 4 * SEC);
    clip.source = media.map(|m| MediaRef::new(m, 0, 4 * SEC));
    if media.is_none() {
        clip.text = Some(TextSpec::new("Lisbon"));
    }
    clip
}

fn layer(id: &str, hidden: bool, muted: bool) -> Layer {
    Layer {
        hidden,
        muted,
        ..Layer::new(id)
    }
}

/// The issue's project in small: video on L1, a photo and a text on L2, music on L3.
fn project_with(l2: Layer, l3: Layer) -> Project {
    let mut l1 = Layer::new("L1");
    l1.clips = vec![
        Arc::new(clip("a", ClipType::Video, 0, Some("tram"))),
        Arc::new(clip("b", ClipType::Video, 4, Some("tram"))),
    ];
    let l2 = Layer {
        clips: vec![
            Arc::new(clip("photo", ClipType::Photo, 2, Some("stamp"))),
            Arc::new(clip("title", ClipType::Text, 0, None)),
        ],
        ..l2
    };
    let l3 = Layer {
        clips: vec![Arc::new(clip("music", ClipType::Audio, 1, Some("fado")))],
        ..l3
    };
    Project {
        media: vec![tram(), alfama(), stamp(), fado()],
        layers: vec![l1, l2, l3],
        ..Project::new("lisbon", "Lisbon weekend")
    }
}

fn project() -> Project {
    project_with(Layer::new("L2"), Layer::new("L3"))
}

fn ids(left: &[LeftOutClip]) -> Vec<&str> {
    left.iter().map(|c| c.clip_id.as_str()).collect()
}

#[test]
fn one_unreadable_file_gives_one_finding() {
    let left = LeftOut::clips(&project(), |a| a.id != "stamp");

    assert_eq!(
        vec![LeftOutClip {
            clip_id: "photo".to_string(),
            r#type: ClipType::Photo,
            layer: 2,
            start_us: 2 * SEC,
            end_us: 6 * SEC,
            media_id: "stamp".to_string(),
            file_name: "stamp.png".to_string(),
        }],
        left,
    );
}

#[test]
fn everything_readable_leaves_nothing_out() {
    assert!(LeftOut::clips(&project(), |_| true).is_empty());
}

#[test]
fn every_clip_of_a_missing_file_is_listed_in_time_order_and_each_file_is_asked_once() {
    let mut asked = Vec::new();
    let left = LeftOut::clips(&project(), |a| {
        asked.push(a.id.clone());
        a.id == "stamp"
    });

    assert_eq!(vec!["a", "music", "b"], ids(&left));
    assert_eq!(
        vec![1, 3, 1],
        left.iter().map(|c| c.layer).collect::<Vec<_>>()
    );
    assert_eq!(
        vec!["tram.mp4", "fado.mp3", "tram.mp4"],
        left.iter()
            .map(|c| c.file_name.as_str())
            .collect::<Vec<_>>()
    );
    // Text has no media to read; tram is asked once for both of its clips.
    assert_eq!(vec!["tram", "stamp", "fado"], asked);
}

#[test]
fn clips_that_add_nothing_to_the_video_dont_count() {
    let nothing_readable = |_: &MediaAsset| false;

    // A hidden layer draws nothing: its photo isn't missed, but its sound still plays.
    let hidden = LeftOut::clips(
        &project_with(layer("L2", true, false), layer("L3", true, false)),
        nothing_readable,
    );
    assert_eq!(vec!["a", "music", "b"], ids(&hidden));

    // A muted layer adds no sound, so its music isn't missed.
    let muted = LeftOut::clips(
        &project_with(Layer::new("L2"), layer("L3", false, true)),
        nothing_readable,
    );
    assert_eq!(vec!["a", "photo", "b"], ids(&muted));
}

#[test]
fn a_video_counts_while_it_shows_or_plays_sound() {
    let left_out = |layer: Layer, asset: MediaAsset| -> Vec<String> {
        let project = Project {
            layers: vec![Layer {
                clips: vec![Arc::new(clip("v", ClipType::Video, 0, Some(&asset.id)))],
                ..layer
            }],
            media: vec![asset],
            ..Project::new("p", "p")
        };
        LeftOut::clips(&project, |_| false)
            .into_iter()
            .map(|c| c.clip_id)
            .collect()
    };

    assert_eq!(vec!["v"], left_out(layer("L1", false, true), alfama()));
    assert_eq!(vec!["v"], left_out(layer("L1", true, false), tram()));
    assert!(left_out(layer("L1", true, false), alfama()).is_empty());
    assert!(left_out(layer("L1", true, true), tram()).is_empty());
}

#[test]
fn a_clip_whose_media_is_not_in_the_project_is_left_out_too() {
    let mut project = project();
    project.media.retain(|m| *m != stamp());
    let mut asked = Vec::new();

    let left = LeftOut::clips(&project, |a| {
        asked.push(a.id.clone());
        true
    });

    assert_eq!(
        vec![LeftOutClip {
            clip_id: "photo".to_string(),
            r#type: ClipType::Photo,
            layer: 2,
            start_us: 2 * SEC,
            end_us: 6 * SEC,
            media_id: "stamp".to_string(),
            file_name: String::new(),
        }],
        left,
    );
    assert!(!asked.contains(&"stamp".to_string()));
}
