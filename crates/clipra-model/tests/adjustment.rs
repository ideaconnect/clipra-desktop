//! The mobile `AdjustmentTest`: adjustment clips (#23) grade every layer below them.

use std::sync::Arc;

use clipra_model::*;

const SEC: i64 = 1_000_000;

fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(Clip {
                    source: Some(MediaRef::new("m", 0, 10 * SEC)),
                    ..Clip::new("v", ClipType::Video, 0, 10 * SEC)
                })],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(Clip::new("t", ClipType::Text, 6 * SEC, 2 * SEC))],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "Lisbon")
    }
}

fn adjustment(start: i64) -> Clip {
    Clip::new("fx", ClipType::Adjustment, start, 3 * SEC)
}

fn ids(clips: &[Arc<Clip>]) -> Vec<&str> {
    clips.iter().map(|c| c.id.as_str()).collect()
}

#[test]
fn it_goes_on_the_top_layer_when_there_is_room() {
    let added = AddAdjustment::new(adjustment(0), "new")
        .apply(&project())
        .unwrap();
    assert_eq!(2, added.layers.len());
    // Clips on a layer are in time order.
    assert_eq!(vec!["fx", "t"], ids(&added.layers.last().unwrap().clips));
}

#[test]
fn otherwise_on_a_new_layer_on_top() {
    // The text on L2 is in the way at 6 s.
    let added = AddAdjustment::new(adjustment(5 * SEC), "new")
        .apply(&project())
        .unwrap();
    let layers: Vec<&str> = added.layers.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(vec!["L1", "L2", "new"], layers);
    assert_eq!(vec!["fx"], ids(&added.layers.last().unwrap().clips));
}

#[test]
fn it_takes_a_grade_and_filters_but_no_cutout() {
    let added = AddAdjustment::new(adjustment(0), "new")
        .apply(&project())
        .unwrap();
    let graded = SetColor::new(
        "fx",
        Some(ColorGrade {
            saturation: -100.0,
            ..ColorGrade::default()
        }),
    )
    .apply(&added)
    .unwrap();
    assert_eq!(
        -100.0,
        graded
            .find_clip("fx")
            .unwrap()
            .1
            .color
            .as_ref()
            .unwrap()
            .saturation
    );
    let filtered = SetFilter::new("fx", Some("warm"), 0.8)
        .apply(&graded)
        .unwrap();
    assert!(
        filtered
            .find_clip("fx")
            .unwrap()
            .1
            .effects
            .iter()
            .any(|e| e.r#type == "warm")
    );
    assert!(
        SetCutout::new("fx", Some(Cutout::default()))
            .apply(&filtered)
            .is_err()
    );
}

#[test]
fn only_adjustment_clips_are_added_this_way() {
    let video = Clip {
        source: Some(MediaRef::new("m", 0, SEC)),
        ..Clip::new("x", ClipType::Video, 0, SEC)
    };
    assert!(AddAdjustment::new(video, "new").apply(&project()).is_err());
}
