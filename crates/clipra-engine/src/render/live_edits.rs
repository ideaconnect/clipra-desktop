//! Values that override a clip's own while a gesture is still going.
//!
//! Ported from the mobile `LiveEdits.kt`. The mobile one is a set of concurrent maps the UI
//! thread writes and the GL thread reads; this one is plain data, and the player shares it
//! between its threads (behind a lock, or by swapping in a new copy).

use std::collections::HashMap;
use std::sync::Arc;

use clipra_model::cube_lut::CubeLut;
use clipra_model::{ColorGrade, Cutout, Effect, Mask, Transform};

/// Values that override a clip's own while a gesture is still going: a transform being dragged
/// (#19), an opacity being slid (#20), the effects while a filter's strength is slid or the
/// original is held for comparison (#25), or a mask being dragged (#27). The preview follows the
/// pointer without rebuilding the render timeline. The UI writes them and the compositor reads
/// them.
#[derive(Clone, Debug, Default)]
pub struct LiveEdits {
    transforms: HashMap<String, Transform>,
    opacities: HashMap<String, f32>,
    effects: HashMap<String, Vec<Effect>>,
    masks: HashMap<String, Mask>,
    colors: HashMap<String, LiveColor>,
    splits: HashMap<String, f32>,
    cutouts: HashMap<String, Cutout>,
}

/// A grade being changed (#28), with its LUT already read.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveColor {
    pub grade: ColorGrade,
    pub lut: Option<Arc<CubeLut>>,
}

/// Sets `key` to `value`, or removes it for `None`.
fn put<T>(map: &mut HashMap<String, T>, key: &str, value: Option<T>) {
    match value {
        Some(value) => {
            map.insert(key.to_string(), value);
        }
        None => {
            map.remove(key);
        }
    }
}

impl LiveEdits {
    /// The cutout's settings while the Cutout board's sliders move (#50).
    pub fn cutout(&self, clip_id: &str) -> Option<&Cutout> {
        self.cutouts.get(clip_id)
    }

    pub fn set_cutout(&mut self, clip_id: &str, cutout: Option<Cutout>) {
        put(&mut self.cutouts, clip_id, cutout);
    }

    pub fn color(&self, clip_id: &str) -> Option<&LiveColor> {
        self.colors.get(clip_id)
    }

    pub fn set_color(&mut self, clip_id: &str, color: Option<LiveColor>) {
        put(&mut self.colors, clip_id, color);
    }

    /// Where the Color board's before and after divide `clip_id`, across its picture.
    pub fn split(&self, clip_id: &str) -> Option<f32> {
        self.splits.get(clip_id).copied()
    }

    pub fn set_split(&mut self, clip_id: &str, split: Option<f32>) {
        put(&mut self.splits, clip_id, split);
    }

    pub fn transform(&self, clip_id: &str) -> Option<Transform> {
        self.transforms.get(clip_id).copied()
    }

    pub fn opacity(&self, clip_id: &str) -> Option<f32> {
        self.opacities.get(clip_id).copied()
    }

    pub fn set_transform(&mut self, clip_id: &str, transform: Transform) {
        self.transforms.insert(clip_id.to_string(), transform);
    }

    pub fn set_opacity(&mut self, clip_id: &str, opacity: f32) {
        self.opacities.insert(clip_id.to_string(), opacity);
    }

    pub fn effects(&self, clip_id: &str) -> Option<&[Effect]> {
        self.effects.get(clip_id).map(Vec::as_slice)
    }

    pub fn mask(&self, clip_id: &str) -> Option<&Mask> {
        self.masks.get(clip_id)
    }

    pub fn set_mask(&mut self, clip_id: &str, mask: Mask) {
        self.masks.insert(clip_id.to_string(), mask);
    }

    /// Draws `clip_id` with `list` instead of its effects; `None` goes back to its own.
    pub fn set_effects(&mut self, clip_id: &str, list: Option<Vec<Effect>>) {
        put(&mut self.effects, clip_id, list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_override_until_they_are_cleared() {
        let mut live = LiveEdits::default();
        assert_eq!(None, live.effects("a"));
        live.set_effects("a", Some(vec![Effect::new("vivid", 0.5)]));
        live.set_split("a", Some(0.3));
        live.set_opacity("a", 0.4);
        assert_eq!(Some(0.3), live.split("a"));
        assert_eq!(Some(0.4), live.opacity("a"));
        assert_eq!("vivid", live.effects("a").unwrap()[0].r#type);
        assert_eq!(None, live.effects("b"));
        live.set_effects("a", None);
        live.set_split("a", None);
        assert_eq!(None, live.effects("a"));
        assert_eq!(None, live.split("a"));
    }
}
