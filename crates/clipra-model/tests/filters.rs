//! The mobile `EffectCommandsTest` (#25, #27): the filter catalogue, and `SetFilter`,
//! `ApplyFilterToAll`, `SetMask` and `SetEffectParam`.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use clipra_model::filters::Filters;
use clipra_model::*;

#[test]
fn the_catalog_has_24_filters() {
    assert_eq!(13, Filters::LOOKS.len());
    assert_eq!(11, Filters::STYLIZED.len());
    let mut all = Filters::ALL.to_vec();
    all.sort_unstable();
    all.dedup();
    assert_eq!(24, all.len());
}

// Not in the mobile tests.

#[test]
fn the_lists_make_up_all_in_order_and_the_board_picks_the_first_filter() {
    let joined: Vec<&str> = Filters::LOOKS
        .iter()
        .chain(&Filters::STYLIZED)
        .copied()
        .collect();
    assert_eq!(Filters::ALL.to_vec(), joined);
    let mut clip = Clip::new("c", ClipType::Video, 0, 1_000_000);
    assert_eq!(None, clip.filter());
    clip.effects = vec![
        Effect::new("not-a-filter", 1.0),
        Effect::new("mosaic", Filters::MASK_STRENGTH),
        Effect::new("warm", Filters::DEFAULT_STRENGTH),
    ];
    assert_eq!(Some("mosaic"), clip.filter().map(|e| e.r#type.as_str()));
}

fn clip(id: &str, r#type: ClipType) -> Clip {
    Clip {
        source: Some(MediaRef::new(id, 0, 1_000_000)),
        ..Clip::new(id, r#type, 0, 1_000_000)
    }
}

fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![
                    Arc::new(Clip {
                        effects: vec![Effect::new("chroma-key", 0.8)],
                        ..clip("a", ClipType::Video)
                    }),
                    Arc::new(clip("music", ClipType::Audio)),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(clip("b", ClipType::Photo))],
                locked: true,
                ..Layer::new("L2")
            },
            Layer {
                clips: vec![Arc::new(clip("c", ClipType::Photo))],
                ..Layer::new("L3")
            },
        ],
        ..Project::new("p", "p")
    }
}

fn of<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn types(clip: &Clip) -> Vec<&str> {
    clip.effects.iter().map(|e| e.r#type.as_str()).collect()
}

fn oval(effect: &str) -> Mask {
    Mask {
        shape: MaskShape::Oval,
        feather: 0.05,
        effect: Some(effect.into()),
        ..Mask::default()
    }
}

/// Mobile `MasksUiState.effectType`: the mask's own effect, else the clip's filter, else
/// Mosaic. Follow face, in the window and from an agent (#97), gives it to the mask it makes.
#[test]
fn a_mask_limits_its_effect_the_filter_or_mosaic() {
    let mut clip = clip("a", ClipType::Video);
    assert_eq!("mosaic", clip.mask_effect());
    clip.effects = vec![Effect::new("cinematic", 0.8), Effect::new("blur", 0.8)];
    assert_eq!("cinematic", clip.mask_effect());
    clip.mask = Some(oval("blur"));
    assert_eq!("blur", clip.mask_effect());
}

#[test]
fn picking_a_filter_replaces_the_old_one_and_keeps_other_effects() {
    let warm = SetFilter::new("a", Some("warm"), 0.8)
        .apply(&project())
        .unwrap();
    assert_eq!(vec!["warm", "chroma-key"], types(of(&warm, "a")));
    let noir = SetFilter::new("a", Some("noir"), 0.5).apply(&warm).unwrap();
    assert_eq!(vec!["noir", "chroma-key"], types(of(&noir, "a")));
    assert_eq!(0.5, of(&noir, "a").filter().unwrap().strength);
}

#[test]
fn none_removes_the_filter() {
    let mono = SetFilter::new("a", Some("mono"), 1.0)
        .apply(&project())
        .unwrap();
    let edited = SetFilter::new("a", None, 0.0).apply(&mono).unwrap();
    assert!(of(&edited, "a").filter().is_none());
    assert_eq!(vec!["chroma-key"], types(of(&edited, "a")));
}

#[test]
fn the_same_filter_keeps_its_parameters() {
    let mut mosaic = SetFilter::new("a", Some("mosaic"), 0.8)
        .apply(&project())
        .unwrap();
    let sized = Effect {
        params: BTreeMap::from([(Filters::MOSAIC_SIZE.to_string(), 0.2)]),
        ..of(&mosaic, "a").filter().unwrap().clone()
    };
    for layer in &mut mosaic.layers {
        for clip in layer.clips.iter_mut().filter(|c| c.id == "a") {
            Arc::make_mut(clip).effects = vec![sized.clone()];
        }
    }
    let stronger = SetFilter::new("a", Some("mosaic"), 1.0)
        .apply(&mosaic)
        .unwrap();
    assert_eq!(
        Some(&0.2),
        of(&stronger, "a")
            .filter()
            .unwrap()
            .params
            .get(Filters::MOSAIC_SIZE)
    );
}

#[test]
fn apply_to_all_skips_sound_and_locked_layers() {
    let edited = ApplyFilterToAll::new(Some("vivid"), 0.8)
        .apply(&project())
        .unwrap();
    let filter = |id: &str| of(&edited, id).filter().map(|e| e.r#type.clone());
    assert_eq!(Some("vivid".to_string()), filter("a"));
    assert_eq!(Some("vivid".to_string()), filter("c"));
    assert_eq!(None, filter("b"));
    assert_eq!(None, filter("music"));
}

#[test]
fn locked_clips_and_unknown_filters_refuse() {
    let project = project();
    assert!(
        SetFilter::new("b", Some("warm"), 1.0)
            .apply(&project)
            .is_err()
    );
    // The mobile `require` throws `IllegalArgumentException`; here the command panics.
    let unknown = catch_unwind(AssertUnwindSafe(|| {
        SetFilter::new("a", Some("sparkle"), 1.0).apply(&project)
    }));
    assert!(unknown.is_err());
}

#[test]
fn a_mask_adds_the_effect_it_limits_in_one_step() {
    let mask = oval("mosaic");
    let edited = SetMask::new("c", Some(mask.clone()))
        .adding("mosaic")
        .apply(&project())
        .unwrap();
    let clip = of(&edited, "c");
    assert_eq!(Some(&mask), clip.mask.as_ref());
    assert_eq!(Some("mosaic"), clip.filter().map(|e| e.r#type.as_str()));
    // At full strength, so nothing of the picture shows through the blocks (#239).
    assert_eq!(1.0, clip.filter().unwrap().strength);
    // A clip that already has it keeps its filter as it is.
    let again = SetMask::new(
        "c",
        Some(Mask {
            invert: true,
            ..mask
        }),
    )
    .adding("mosaic")
    .apply(&edited)
    .unwrap();
    assert_eq!(clip.filter(), of(&again, "c").filter());
    let removed = SetMask::new("c", None).apply(&again).unwrap();
    assert!(of(&removed, "c").mask.is_none());
}

#[test]
fn a_mask_keeps_the_strength_of_an_effect_the_clip_has() {
    let blurred = SetFilter::new("c", Some("blur"), 0.5)
        .apply(&project())
        .unwrap();
    let masked = SetMask::new("c", Some(oval("blur")))
        .adding("blur")
        .apply(&blurred)
        .unwrap();
    assert_eq!(vec![Effect::new("blur", 0.5)], of(&masked, "c").effects);
}

#[test]
fn effect_parameters_change_only_that_effect() {
    let mosaic = SetFilter::new("a", Some("mosaic"), 0.8)
        .apply(&project())
        .unwrap();
    let sized = SetEffectParam::new("a", "mosaic", Filters::MOSAIC_SIZE, 0.12)
        .apply(&mosaic)
        .unwrap();
    let clip = of(&sized, "a");
    assert_eq!(
        Some(&0.12),
        clip.filter().unwrap().params.get(Filters::MOSAIC_SIZE)
    );
    assert!(clip.effects[1].params.is_empty());
    assert!(
        SetEffectParam::new("c", "mosaic", Filters::MOSAIC_SIZE, 0.1)
            .apply(&project())
            .is_err()
    );
}
