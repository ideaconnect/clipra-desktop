//! Keyframes (#21): a property's value at moments of a clip, in clip time (from the clip's
//! start). Between two keyframes the value moves from one to the other, shaped by the easing of
//! the earlier one (linear or ease in-out); before the first and after the last it holds. A
//! property without keyframes has its plain value.
//!
//! Preview and export both draw with these functions, so a keyframed clip moves the same in both.

use crate::clip::{Clip, ClipType, Keyframe, Keyframed, Mask, Transform};
use crate::project::Easing;
use crate::transitions::Transitions;

pub struct Keyframes;

impl Keyframes {
    /// How near a time a keyframe counts as at it: under one frame at 50 fps.
    pub const SNAP_US: i64 = 20_000;

    pub fn transform(a: &Transform, b: &Transform, t: f32) -> Transform {
        Transform {
            x: lerp(a.x, b.x, t),
            y: lerp(a.y, b.y, t),
            scale: lerp(a.scale, b.scale, t),
            rotation: lerp(a.rotation, b.rotation, t),
            crop_left: lerp(a.crop_left, b.crop_left, t),
            crop_top: lerp(a.crop_top, b.crop_top, t),
            crop_right: lerp(a.crop_right, b.crop_right, t),
            crop_bottom: lerp(a.crop_bottom, b.crop_bottom, t),
            ..*a
        }
    }

    pub fn opacity(a: &f32, b: &f32, t: f32) -> f32 {
        lerp(*a, *b, t)
    }

    pub fn mask(a: &Mask, b: &Mask, t: f32) -> Mask {
        Mask {
            feather: lerp(a.feather, b.feather, t),
            corner_radius: lerp(a.corner_radius, b.corner_radius, t),
            x: lerp(a.x, b.x, t),
            y: lerp(a.y, b.y, t),
            width: lerp(a.width, b.width, t),
            height: lerp(a.height, b.height, t),
            rotation: lerp(a.rotation, b.rotation, t),
            ..a.clone()
        }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl<T: Clone + PartialEq> Keyframed<T> {
    /// The value at `time_us` (clip time), interpolated between keyframes with `lerp`.
    pub fn at(&self, time_us: i64, lerp: impl Fn(&T, &T, f32) -> T) -> T {
        let (Some(first), Some(last)) = (self.keyframes.first(), self.keyframes.last()) else {
            return self.value.clone();
        };
        if time_us <= first.time_us {
            return first.value.clone();
        }
        if time_us >= last.time_us {
            return last.value.clone();
        }
        let next = self
            .keyframes
            .iter()
            .position(|k| k.time_us > time_us)
            .expect("a keyframe after the time, since the last one is");
        let from = &self.keyframes[next - 1];
        let to = &self.keyframes[next];
        let progress = (time_us - from.time_us) as f32 / (to.time_us - from.time_us) as f32;
        lerp(
            &from.value,
            &to.value,
            Transitions::ease(from.easing, progress),
        )
    }

    /// The keyframe at `time_us`, within [`Keyframes::SNAP_US`], if there is one.
    pub fn keyframe_at(&self, time_us: i64) -> Option<&Keyframe<T>> {
        self.keyframes
            .iter()
            .filter(|k| (k.time_us - time_us).abs() <= Keyframes::SNAP_US)
            .min_by_key(|k| (k.time_us - time_us).abs())
    }

    /// Sets the value at `time_us`: the plain value while there are no keyframes, else the
    /// keyframe there, added if there is none (so editing an animated clip animates it further).
    pub fn set(&self, time_us: i64, value: T) -> Keyframed<T> {
        if self.keyframes.is_empty() {
            Keyframed::with_keyframes(value, Vec::new())
        } else {
            self.with_keyframe(time_us, value, None)
        }
    }

    /// Adds a keyframe at `time_us`, or replaces the one there, keeping its easing.
    pub fn with_keyframe(&self, time_us: i64, value: T, easing: Option<Easing>) -> Keyframed<T> {
        let existing = self.keyframe_at(time_us);
        let time = existing.map_or(time_us, |k| k.time_us);
        let easing = easing
            .or(existing.map(|k| k.easing))
            .unwrap_or(Easing::EaseInOut);
        let mut keyframes: Vec<Keyframe<T>> = self
            .keyframes
            .iter()
            .filter(|k| existing.is_none_or(|e| *k != e))
            .cloned()
            .collect();
        keyframes.push(Keyframe::with_easing(time, value, easing));
        keyframes.sort_by_key(|k| k.time_us);
        Keyframed::with_keyframes(self.value.clone(), keyframes)
    }

    /// Removes the keyframe at `time_us`; the last one leaves its value as the plain value.
    pub fn without_keyframe(&self, time_us: i64) -> Keyframed<T> {
        let Some(existing) = self.keyframe_at(time_us) else {
            return self.clone();
        };
        let rest = without_first(&self.keyframes, existing);
        if rest.is_empty() {
            Keyframed::new(existing.value.clone())
        } else {
            Keyframed::with_keyframes(self.value.clone(), rest)
        }
    }

    /// Moves the keyframe at `from_us` to `to_us`; one already at `to_us` gives way.
    pub fn moved_keyframe(&self, from_us: i64, to_us: i64) -> Keyframed<T> {
        let Some(moving) = self.keyframe_at(from_us) else {
            return self.clone();
        };
        let mut keyframes: Vec<Keyframe<T>> = without_first(&self.keyframes, moving)
            .into_iter()
            .filter(|k| (k.time_us - to_us).abs() > Keyframes::SNAP_US)
            .collect();
        keyframes.push(Keyframe {
            time_us: to_us,
            ..moving.clone()
        });
        keyframes.sort_by_key(|k| k.time_us);
        Keyframed::with_keyframes(self.value.clone(), keyframes)
    }
}

impl<T: Clone> Keyframed<T> {
    /// Every keyframe `by_us` later (earlier when negative), for trims and splits.
    pub fn shifted(&self, by_us: i64) -> Keyframed<T> {
        if self.keyframes.is_empty() {
            return self.clone();
        }
        Keyframed::with_keyframes(
            self.value.clone(),
            self.keyframes
                .iter()
                .map(|k| Keyframe {
                    time_us: k.time_us + by_us,
                    ..k.clone()
                })
                .collect(),
        )
    }
}

/// `keyframes` without the first one equal to `keyframe` (Kotlin's `List - element`).
fn without_first<T: Clone + PartialEq>(
    keyframes: &[Keyframe<T>],
    keyframe: &Keyframe<T>,
) -> Vec<Keyframe<T>> {
    let mut rest = keyframes.to_vec();
    if let Some(i) = rest.iter().position(|k| k == keyframe) {
        rest.remove(i);
    }
    rest
}

impl Clip {
    /// The clip's place in the frame at `clip_time_us`, its keyframes applied.
    pub fn transform_at(&self, clip_time_us: i64) -> Transform {
        self.transform.at(clip_time_us, Keyframes::transform)
    }

    /// The clip's opacity at `clip_time_us`, its keyframes applied.
    pub fn opacity_at(&self, clip_time_us: i64) -> f32 {
        self.opacity.at(clip_time_us, Keyframes::opacity)
    }

    /// The clip's mask as keyframes, with the plain mask as the value.
    pub fn mask_keyframed(&self) -> Option<Keyframed<Mask>> {
        self.mask
            .as_ref()
            .map(|m| Keyframed::with_keyframes(m.clone(), self.mask_keyframes.clone()))
    }

    /// The clip's mask at `clip_time_us`, its keyframes applied.
    pub fn mask_at(&self, clip_time_us: i64) -> Option<Mask> {
        self.mask_keyframed()
            .map(|k| k.at(clip_time_us, Keyframes::mask))
    }

    /// Where the clip has keyframes of any property, in clip time, for the markers. A sound shows
    /// none: one detached up to v1.1.0 still holds its video's (#322).
    pub fn keyframe_times(&self) -> Vec<i64> {
        if self.r#type == ClipType::Audio {
            return Vec::new();
        }
        let mut times: Vec<i64> = self
            .transform
            .keyframes
            .iter()
            .map(|k| k.time_us)
            .chain(self.opacity.keyframes.iter().map(|k| k.time_us))
            .chain(self.mask_keyframes.iter().map(|k| k.time_us))
            .collect();
        times.sort_unstable();
        times.dedup();
        times
    }
}
