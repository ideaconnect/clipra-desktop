//! The Filters library and the effect stack (#23, #25, #29, spec section 6; mobile
//! `FiltersLibraryPanel`, `FiltersViewModel`, `EffectStackPanel` and `EffectStackViewModel`):
//! the 24 filters by category as pictures of the selected clip at the playhead, a click gives it
//! the filter; the stack beside shows its effects in order, each with its strength, switched
//! off, moved, removed, added, copied and pasted. Adjustment clips grade the layers below.

use std::cell::RefCell;
use std::rc::Rc;

use clipra_engine::import::uri_path;
use clipra_engine::tiles::{filter_tiles, still};
use clipra_model::{
    AddAdjustment, AddEffect, ApplyFilterToAll, Clip, ClipType, Effect, Filters, MaskShape,
    MediaKind, MoveEffect, PasteEffects, RemoveEffect, SetEffectEnabled, SetEffectParam,
    SetEffectStrength, SetFilter, random_id,
};
use slint::{ComponentHandle, Image, SharedString};

use super::{asset_of, clip_name};
use crate::app::Ui;
use crate::editor::{EditorVm, update_rows, with_editor};
use crate::tr::{tr, trf};
use crate::{EffectView, LibraryState, TileView};

/// Filter tiles: 50 px high and three across the library, drawn at twice that.
const TILE: (u32, u32) = (172, 100);
/// A new adjustment clip's length (mobile `ADJUSTMENT_US`).
const ADJUSTMENT_US: i64 = 5_000_000;

thread_local! {
    /// Copied effects, to paste on another clip; kept while the app runs (mobile
    /// `EffectClipboard`).
    static COPIED: RefCell<Option<Vec<Effect>>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(super) struct EffectsPanel {
    /// The clip whose filter tiles show, and the moment they show: the playhead when it was
    /// selected (mobile `thumbnailsAt`).
    tiles_of: Option<(String, i64)>,
    /// What the add picker offers, by id: Looks, then Stylized.
    addable_looks: Vec<&'static str>,
    addable_stylized: Vec<&'static str>,
}

/// The filters a category shows, after None (mobile `FilterCategory`).
pub(crate) fn filters_of(category: i32) -> Vec<Option<&'static str>> {
    let list: &[&'static str] = match category {
        1 => &Filters::LOOKS,
        2 => &Filters::STYLIZED,
        _ => &Filters::ALL,
    };
    std::iter::once(None)
        .chain(list.iter().copied().map(Some))
        .collect()
}

/// A filter's name; `None` is None (mobile `filterName`).
pub(crate) fn filter_name(r#type: Option<&str>) -> String {
    match r#type {
        Some("vivid") => tr("Vivid"),
        Some("warm") => tr("Warm"),
        Some("cool") => tr("Cool"),
        Some("cinematic") => tr("Cinematic"),
        Some("matte") => tr("Matte"),
        Some("mono") => tr("Mono"),
        Some("noir") => tr("Noir"),
        Some("sepia") => tr("Sepia"),
        Some("vintage") => tr("Vintage"),
        Some("film") => tr("Film"),
        Some("night") => tr("Night"),
        Some("neon") => tr("Neon"),
        Some("pastel") => tr("Pastel"),
        Some("mosaic") => tr("Mosaic"),
        Some("blur") => tr("Blur"),
        Some("glitch") => tr("Glitch"),
        Some("vhs") => tr("VHS"),
        Some("grain") => tr("Grain"),
        Some("vignette") => tr("Vignette"),
        Some("rgb-split") => tr("RGB split"),
        Some("light-leak") => tr("Light leak"),
        Some("halftone") => tr("Halftone"),
        Some("duotone") => tr("Duotone"),
        Some("soft-glow") => tr("Soft glow"),
        _ => tr("None"),
    }
}

/// An effect's name in the stack: "Look: Cinematic" for a look.
fn stack_name(r#type: &str) -> String {
    let name = filter_name(Some(r#type));
    if Filters::LOOKS.contains(&r#type) {
        trf("Look: {}", &[&name])
    } else {
        name
    }
}

/// Whether the clip's mask limits effect `index`: the type it names, else the first filter
/// (mobile `masked`).
pub(crate) fn masked(clip: &Clip, index: usize) -> bool {
    let Some(mask) = clip.mask.as_ref().filter(|m| m.shape != MaskShape::None) else {
        return false;
    };
    let named = mask.effect.clone().or_else(|| {
        clip.effects
            .iter()
            .find(|e| Filters::is_filter(&e.r#type))
            .map(|e| e.r#type.clone())
    });
    clip.effects
        .get(index)
        .is_some_and(|e| Some(&e.r#type) == named.as_ref())
}

/// The effects the clip doesn't have yet, Looks then Stylized, which Add offers.
pub(crate) fn addable(clip: &Clip) -> (Vec<&'static str>, Vec<&'static str>) {
    let free = |list: &[&'static str]| -> Vec<&'static str> {
        list.iter()
            .copied()
            .filter(|t| clip.effects.iter().all(|e| e.r#type != *t))
            .collect()
    };
    (free(&Filters::LOOKS), free(&Filters::STYLIZED))
}

impl EditorVm {
    /// The filter tiles of `clip` at `at_us`: None and the 24 filters, in [`Filters::ALL`]'s
    /// order; `None` while they are drawn or when the clip has no picture of its own.
    fn filter_tiles(&mut self, ui: &Rc<Ui>, clip: &Clip, at_us: i64) -> Option<Vec<Image>> {
        let project = self.project();
        let asset = asset_of(&project, clip)?.clone();
        let path = uri_path(&asset.uri).filter(|p| p.is_file())?;
        let media_us = match asset.kind {
            MediaKind::Photo => 0,
            _ => clip
                .media_time_at((at_us - clip.start_us).clamp(0, clip.duration_us))
                .unwrap_or(0),
        };
        let key = format!("filters {} {media_us}", asset.id);
        let (gpu, importer, cache) = (
            ui.ctx.gpu.clone(),
            ui.ctx.importer.clone(),
            ui.ctx.cache.clone(),
        );
        self.library.tiles(ui, &key, move || {
            let still = still(&cache, &asset.id, &path, media_us, TILE.0, TILE.1)
                .map_err(|e| log::warn!("no filter tiles for {}: {e}", path.display()))
                .ok()?;
            Some(filter_tiles(&gpu, &importer, &still, TILE.0, TILE.1))
        })
    }

    pub(super) fn refresh_filters(&mut self, ui: &Rc<Ui>, clip: Option<&Clip>) {
        let state = ui.window.global::<LibraryState>();
        let clip = clip.filter(|c| c.takes_filters());
        state.set_can_filter(clip.is_some());
        let Some(clip) = clip else {
            self.library.effects.tiles_of = None;
            update_rows(&self.library.models.filters, Vec::new());
            return;
        };
        let at = match &self.library.effects.tiles_of {
            Some((id, at)) if *id == clip.id => *at,
            _ => {
                let at = self.playhead();
                self.library.effects.tiles_of = Some((clip.id.clone(), at));
                at
            }
        };
        let tiles = self.filter_tiles(ui, clip, at).unwrap_or_default();
        let selected = clip.filter().map(|f| f.r#type.as_str());
        let rows: Vec<TileView> = filters_of(state.get_filter_category())
            .into_iter()
            .map(|t| {
                let index = t.map_or(0, |t| {
                    Filters::ALL
                        .iter()
                        .position(|f| *f == t)
                        .map_or(0, |i| i + 1)
                });
                TileView {
                    name: filter_name(t).into(),
                    tile: tiles.get(index).cloned().unwrap_or_default(),
                    selected: t == selected,
                }
            })
            .collect();
        update_rows(&self.library.models.filters, rows);
    }

    pub(super) fn refresh_stack(&mut self, ui: &Rc<Ui>, clip: &Clip) {
        let state = ui.window.global::<LibraryState>();
        let project = self.project();
        state.set_stack_clip(clip_name(&project, clip).into());
        let rows: Vec<EffectView> = clip
            .effects
            .iter()
            .enumerate()
            .map(|(i, e)| EffectView {
                name: stack_name(&e.r#type).into(),
                enabled: e.enabled,
                strength: e.strength,
                masked: masked(clip, i),
                mosaic: e.r#type == "mosaic",
                block: e
                    .params
                    .get(Filters::MOSAIC_SIZE)
                    .copied()
                    .unwrap_or(Filters::DEFAULT_MOSAIC_SIZE),
            })
            .collect();
        update_rows(&self.library.models.effects, rows);
        let (looks, stylized) = addable(clip);
        let names = |list: &[&str]| -> Vec<SharedString> {
            list.iter().map(|t| filter_name(Some(t)).into()).collect()
        };
        update_rows(&self.library.models.addable_looks, names(&looks));
        update_rows(&self.library.models.addable_stylized, names(&stylized));
        self.library.effects.addable_looks = looks;
        self.library.effects.addable_stylized = stylized;
        state.set_can_paste(COPIED.with(|c| c.borrow().is_some()));
        self.refresh_mask(ui);
    }

    // Edits.

    /// Filter `index` of the shown category (0: None), keeping the current strength or starting
    /// at 80% (mobile `FiltersViewModel.pick`).
    fn filter_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(clip) = self.library_clip().filter(|c| c.takes_filters()) else {
            return;
        };
        let category = ui.window.global::<LibraryState>().get_filter_category();
        let Some(r#type) = usize::try_from(index)
            .ok()
            .and_then(|i| filters_of(category).get(i).copied())
        else {
            return;
        };
        let strength = clip
            .filter()
            .map_or(Filters::DEFAULT_STRENGTH, |f| f.strength);
        self.edit(ui, SetFilter::new(clip.id, r#type, strength));
    }

    /// Gives every video and photo this clip's filter.
    fn apply_filter_to_all(&mut self, ui: &Rc<Ui>) {
        let Some(clip) = self.library_clip().filter(|c| c.takes_filters()) else {
            return;
        };
        let filter = clip.filter();
        self.edit(
            ui,
            ApplyFilterToAll::new(
                filter.map(|f| f.r#type.as_str()),
                filter.map_or(0.0, |f| f.strength),
            ),
        );
    }

    /// Adds an adjustment clip (#23) at the playhead, over every layer, and selects it, ready
    /// for a grade or a filter (mobile `addAdjustment`).
    fn add_adjustment(&mut self, ui: &Rc<Ui>) {
        let clip = Clip::new(
            random_id(),
            ClipType::Adjustment,
            self.playhead(),
            ADJUSTMENT_US,
        );
        let id = clip.id.clone();
        if self.edit(ui, AddAdjustment::new(clip, random_id())) {
            self.select(ui, id);
        }
    }

    fn effect_added(&mut self, ui: &Rc<Ui>, stylized: bool, index: i32) {
        let list = if stylized {
            &self.library.effects.addable_stylized
        } else {
            &self.library.effects.addable_looks
        };
        let Some(r#type) = usize::try_from(index)
            .ok()
            .and_then(|i| list.get(i))
            .copied()
        else {
            return;
        };
        self.on_selected(ui, |id| AddEffect::new(id, r#type));
    }

    fn copy_effects(&mut self, ui: &Rc<Ui>) {
        let Some(clip) = self.library_clip() else {
            return;
        };
        COPIED.with(|c| *c.borrow_mut() = Some(clip.effects.clone()));
        self.refresh_library(ui);
    }

    fn paste_effects(&mut self, ui: &Rc<Ui>) {
        let Some(copied) = COPIED.with(|c| c.borrow().clone()) else {
            return;
        };
        self.on_selected(ui, |id| PasteEffects::new(id, copied));
    }
}

pub(super) fn bind(s: &LibraryState<'_>) {
    s.on_filter_category_changed(|_| with_editor(|e, ui| e.refresh_library(ui)));
    s.on_filter_clicked(|i| with_editor(|e, ui| e.filter_clicked(ui, i)));
    s.on_apply_filter_to_all(|| with_editor(|e, ui| e.apply_filter_to_all(ui)));
    s.on_add_adjustment(|| with_editor(|e, ui| e.add_adjustment(ui)));
    s.on_effect_enabled(|i, on| {
        with_editor(|e, ui| e.on_selected(ui, |id| SetEffectEnabled::new(id, i, on)));
    });
    s.on_effect_strength(|i, strength| {
        with_editor(|e, ui| {
            e.on_selected(ui, |id| {
                SetEffectStrength::new(id, i, strength.clamp(0.0, 1.0))
            })
        });
    });
    s.on_effect_block(|_, size| {
        with_editor(|e, ui| {
            e.on_selected(ui, |id| {
                SetEffectParam::new(id, "mosaic", Filters::MOSAIC_SIZE, size.clamp(0.02, 0.2))
            })
        });
    });
    s.on_effect_moved(|from, to| {
        with_editor(|e, ui| e.on_selected(ui, |id| MoveEffect::new(id, from, to)))
    });
    s.on_effect_removed(|i| with_editor(|e, ui| e.on_selected(ui, |id| RemoveEffect::new(id, i))));
    s.on_effect_added(|stylized, i| with_editor(|e, ui| e.effect_added(ui, stylized, i)));
    s.on_copy_effects(|| with_editor(|e, ui| e.copy_effects(ui)));
    s.on_paste_effects(|| with_editor(|e, ui| e.paste_effects(ui)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::Mask;

    fn clip_with(effects: &[&str]) -> Clip {
        let mut clip = Clip::new("sunset", ClipType::Video, 0, 9_200_000);
        clip.effects = effects.iter().map(|t| Effect::new(*t, 0.8)).collect();
        clip
    }

    /// Mobile `EffectStackScreenTest.twoEffects`: Cinematic, then Mosaic limited by an oval mask;
    /// the stack offers the 22 effects the clip doesn't have.
    #[test]
    fn two_effects() {
        let mut clip = clip_with(&["cinematic", "mosaic"]);
        clip.mask = Some(Mask {
            shape: MaskShape::Oval,
            effect: Some("mosaic".into()),
            ..Mask::default()
        });
        assert_eq!(stack_name("cinematic"), "Look: Cinematic");
        assert_eq!(stack_name("mosaic"), "Mosaic");
        assert!(!masked(&clip, 0));
        assert!(masked(&clip, 1));
        let (looks, stylized) = addable(&clip);
        assert_eq!(looks.len(), 12);
        assert_eq!(stylized.len(), 10);
        assert!(!looks.contains(&"cinematic"));
        assert!(!stylized.contains(&"mosaic"));
    }

    /// A mask without an effect of its own limits the first filter.
    #[test]
    fn masks_limit_the_first_filter() {
        let mut clip = clip_with(&["vivid", "blur"]);
        clip.mask = Some(Mask {
            shape: MaskShape::Rectangle,
            ..Mask::default()
        });
        assert!(masked(&clip, 0));
        assert!(!masked(&clip, 1));
        clip.mask = None;
        assert!(!masked(&clip, 0));
    }

    /// Mobile `FiltersScreenTest`: None first, then all 24, the 13 looks or the 11 stylized.
    #[test]
    fn categories() {
        assert_eq!(filters_of(0).len(), 25);
        assert_eq!(filters_of(1).len(), 14);
        assert_eq!(filters_of(2).len(), 12);
        assert_eq!(filters_of(0)[0], None);
        assert_eq!(filters_of(1)[1], Some("vivid"));
        assert_eq!(filter_name(None), "None");
        assert_eq!(filter_name(Some("rgb-split")), "RGB split");
        for t in Filters::ALL {
            assert_ne!(filter_name(Some(t)), "None", "{t} has a name");
        }
    }
}
