//! `Filters` (#25), from the mobile `EffectCommandsTest`: the catalogue. Its other tests drive
//! `SetFilter`, `SetMask` and `SetEffectParam` and are ported with the edit commands.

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
