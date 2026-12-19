//! The mobile `EffectStackTest`: a clip's effect stack (#29).

use std::collections::BTreeMap;
use std::sync::Arc;

use clipra_model::filters::Filters;
use clipra_model::*;

fn video() -> Clip {
    Clip {
        source: Some(MediaRef::new("v", 0, 1_000_000)),
        effects: vec![
            Effect::new("cinematic", 0.8),
            Effect {
                params: BTreeMap::from([("size".to_string(), 0.1)]),
                ..Effect::new("mosaic", 0.6)
            },
        ],
        ..Clip::new("v", ClipType::Video, 0, 1_000_000)
    }
}

fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![
                    Arc::new(video()),
                    Arc::new(Clip {
                        text: Some(TextSpec::new("Hi")),
                        ..Clip::new("t", ClipType::Text, 1_000_000, 1_000_000)
                    }),
                ],
                ..Layer::new("L1")
            },
            Layer {
                locked: true,
                clips: vec![Arc::new(Clip {
                    id: "locked".into(),
                    ..video()
                })],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "Stack")
    }
}

fn stack(project: &Project) -> &[Effect] {
    &project.find_clip("v").unwrap().1.effects
}

fn types(project: &Project) -> Vec<&str> {
    stack(project).iter().map(|e| e.r#type.as_str()).collect()
}

#[test]
fn effects_are_added_on_top_once_per_type() {
    let project = project();
    let added = AddEffect::new("v", "grain").apply(&project).unwrap();
    assert_eq!(vec!["cinematic", "mosaic", "grain"], types(&added));
    assert_eq!(
        Filters::DEFAULT_STRENGTH,
        stack(&added).last().unwrap().strength
    );
    // Each type once; only picture clips on unlocked layers.
    assert!(AddEffect::new("v", "mosaic").apply(&project).is_err());
    assert!(AddEffect::new("v", "sparkles").apply(&project).is_err());
    assert!(AddEffect::new("t", "grain").apply(&project).is_err());
    assert!(AddEffect::new("locked", "grain").apply(&project).is_err());
}

#[test]
fn effects_move_turn_off_change_and_go() {
    let project = project();
    let moved = MoveEffect::new("v", 1, 0).apply(&project).unwrap();
    assert_eq!(vec!["mosaic", "cinematic"], types(&moved));
    // Settings travel with the effect.
    assert_eq!(Some(&0.1), stack(&moved)[0].params.get("size"));

    let off = SetEffectEnabled::new("v", 0, false)
        .apply(&project)
        .unwrap();
    assert!(!stack(&off)[0].enabled);
    assert_eq!(types(&project), types(&off));

    let weaker = SetEffectStrength::new("v", 1, 0.3).apply(&project).unwrap();
    assert_eq!(0.3, stack(&weaker)[1].strength);
    assert_eq!(
        vec!["mosaic"],
        types(&RemoveEffect::new("v", 0).apply(&project).unwrap())
    );
    assert!(RemoveEffect::new("v", 2).apply(&project).is_err());
    assert!(MoveEffect::new("v", 0, 5).apply(&project).is_err());
}

#[test]
fn a_stack_is_pasted_in_order() {
    let project = project();
    let copied = vec![
        Effect::new("vhs", 0.5),
        Effect {
            enabled: false,
            ..Effect::new("mono", 1.0)
        },
    ];
    let mut pasting = copied.clone();
    pasting.push(Effect::new("vhs", 0.8));
    pasting.push(Effect::new("unknown", 0.8));
    let pasted = PasteEffects::new("v", pasting).apply(&project).unwrap();
    assert_eq!(copied, stack(&pasted));
    assert!(PasteEffects::new("t", copied).apply(&project).is_err());
}

#[test]
fn the_filters_board_picks_the_first_filter_in_its_place() {
    let project = project();
    // Picking another filter replaces the first and keeps the rest.
    let warm = SetFilter::new("v", Some("warm"), 0.5)
        .apply(&project)
        .unwrap();
    assert_eq!(vec!["warm", "mosaic"], types(&warm));
    // A filter further down moves up with its settings.
    let mosaic = SetFilter::new("v", Some("mosaic"), 0.9)
        .apply(&project)
        .unwrap();
    assert_eq!(vec!["mosaic"], types(&mosaic));
    assert_eq!(Some(&0.1), stack(&mosaic)[0].params.get("size"));
    assert_eq!(
        Some("mosaic"),
        mosaic
            .find_clip("v")
            .unwrap()
            .1
            .filter()
            .map(|e| e.r#type.as_str())
    );
    // None takes only the first away.
    assert_eq!(
        vec!["mosaic"],
        types(&SetFilter::new("v", None, 0.0).apply(&project).unwrap())
    );
}
