//! The mobile `TextCommandsTest`: text clips and cards (#31).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use clipra_model::*;

const SEC: i64 = 1_000_000;

fn video() -> Clip {
    Clip {
        source: Some(MediaRef::new("v", 0, 10 * SEC)),
        ..Clip::new("v", ClipType::Video, 0, 10 * SEC)
    }
}

fn text(id: &str, start: i64) -> Clip {
    Clip {
        text: Some(TextSpec::new("Day two")),
        ..Clip::new(id, ClipType::Text, start, 3 * SEC)
    }
}

fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(video())],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(text("title", 0))],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "p")
    }
}

#[test]
fn text_goes_on_the_first_free_layer_above_the_video() {
    let later = AddText::new(text("t", 5 * SEC)).apply(&project()).unwrap();
    let on_l2: Vec<&str> = later.layers[1]
        .clips
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(vec!["title", "t"], on_l2);

    let overlapping = AddText::new(text("t", SEC))
        .ids(|| "L3".to_string())
        .apply(&project())
        .unwrap();
    let top = overlapping.layers.last().unwrap();
    assert_eq!("L3", top.id);
    assert_eq!(1, top.clips.len());
    assert_eq!("t", top.clips[0].id);
}

/// Desktop: text goes above the pictures shown with it, such as a mosaic's cells on higher
/// layers, so nothing covers it.
#[test]
fn text_goes_above_the_pictures_it_shows_with() {
    let photo = |id: &str, cell: i32| Clip {
        source: Some(MediaRef::new(id, 0, 10 * SEC)),
        cell: Some(cell),
        ..Clip::new(id, ClipType::Photo, 0, 10 * SEC)
    };
    let mosaic = Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(photo("forest", 0))],
                ..Layer::new("L1")
            },
            Layer::new("L2"),
            Layer {
                clips: vec![Arc::new(photo("mountain", 1))],
                ..Layer::new("L3")
            },
            Layer::new("L4"),
        ],
        ..Project::new("p", "p")
    };
    let titled = AddText::new(text("t", SEC)).apply(&mosaic).unwrap();
    assert_eq!(
        "t", titled.layers[3].clips[0].id,
        "on L4, above the mountain"
    );
    assert!(titled.layers[1].clips.is_empty());
    // After the pictures end, the first free layer above L1 again.
    let later = AddText::new(text("t", 20 * SEC)).apply(&mosaic).unwrap();
    assert_eq!("t", later.layers[1].clips[0].id);
}

#[test]
fn a_background_makes_a_card() {
    let card = SetText::new(
        "title",
        TextSpec {
            background: Some(0xFF000000),
            ..TextSpec::new("Day two")
        },
    )
    .apply(&project())
    .unwrap();
    assert_eq!(
        ClipType::TextCard,
        card.find_clip("title").unwrap().1.r#type
    );
    let overlay = SetText::new("title", TextSpec::new("Day two"))
        .apply(&card)
        .unwrap();
    let title = overlay.find_clip("title").unwrap().1;
    assert_eq!(ClipType::Text, title.r#type);
    assert_eq!(
        Some("Day two"),
        title.text.as_ref().map(|t| t.text.as_str())
    );
}

#[test]
fn only_text_clips_take_text() {
    assert!(
        SetText::new("v", TextSpec::new("No"))
            .apply(&project())
            .is_err()
    );
    // The mobile `require` throws `IllegalArgumentException`; here the command panics.
    let project = project();
    assert!(catch_unwind(AssertUnwindSafe(|| AddText::new(video()).apply(&project))).is_err());
}
