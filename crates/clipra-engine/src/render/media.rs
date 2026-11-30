//! What the render timeline reads from media analysis: the person masks of a media (#50) and its
//! camera motion (#54). The jobs that make them and the cache that keeps them live elsewhere;
//! here they are a trait and plain data, so the render timeline stays pure and is tested without
//! files.
//!
//! Ported from the mobile `CutoutMasks.kt` (its reading side) and `Stabilizer.kt`
//! (`CameraMotion`).

use std::fmt::Debug;

use clipra_model::cutout_math::CutoutMath;
use clipra_model::stabilizing::{CameraStep, Stabilized, Stabilizing};
use clipra_model::{Clip, ClipType};

/// The side of a person mask, in cells.
pub const MASK_SIZE: usize = CutoutMath::MASK_SIZE as usize;

/// The person masks of one media (#50), made once and kept in the cache: for each frame, a
/// [`MASK_SIZE`] × [`MASK_SIZE`] grid (top row first) of confidences, 0 to 255, that the pixel
/// shows a person, upright as the picture is drawn, with the frame's media time and the share of
/// the picture the people take. Frames are stored compressed; [`CutoutMasks::frame_at`]
/// unpacks the one on screen.
///
/// The compositor holds them in an `Arc` and tells one set from another by pointer, as the
/// mobile one does by identity.
pub trait CutoutMasks: Send + Sync + Debug {
    /// Each frame's media time, in order.
    fn times_us(&self) -> &[i64];

    /// Whether any frame shows a person (a few per cent of the picture or more).
    fn found(&self) -> bool;

    /// Writes into `out` ([`MASK_SIZE`] × [`MASK_SIZE`]) the mask of frame `index`.
    fn frame(&self, index: usize, out: &mut [u8]);

    fn frames(&self) -> usize {
        self.times_us().len()
    }

    /// The frame showing at `media_us`: the last frame at or before it, or the first.
    fn index_at(&self, media_us: i64) -> usize {
        let times = self.times_us();
        let found = match times.binary_search(&media_us) {
            Ok(index) => index,
            Err(insertion) => insertion.saturating_sub(1),
        };
        found.min(times.len().saturating_sub(1))
    }

    /// Writes into `out` ([`MASK_SIZE`] × [`MASK_SIZE`]) the mask showing at `media_us`: the last
    /// frame at or before it, or the first. Returns its index.
    fn frame_at(&self, media_us: i64, out: &mut [u8]) -> usize {
        let index = self.index_at(media_us);
        self.frame(index, out);
        index
    }
}

/// A media's camera motion (#54): the picture's shape, and a step into each frame.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraMotion {
    pub aspect: f32,
    pub steps: Vec<CameraStep>,
}

impl CameraMotion {
    /// `clip` steadied over the part of the media it plays; `None` when it isn't stabilized.
    pub fn over(&self, clip: &Clip) -> Option<Stabilized> {
        let settings = clip.stabilize.filter(|_| clip.r#type == ClipType::Video)?;
        Some(Stabilizing::stabilize(
            &self.played_by(clip),
            settings.strength,
            self.aspect,
        ))
    }

    /// The steps into the frames `clip` plays.
    pub fn played_by(&self, clip: &Clip) -> Vec<CameraStep> {
        let Some(source) = &clip.source else {
            return Vec::new();
        };
        let from = source.in_point_us.min(source.out_point_us);
        let to = source.in_point_us.max(source.out_point_us);
        self.steps
            .iter()
            .filter(|step| step.time_us >= from && step.time_us <= to)
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use clipra_model::{MediaRef, Stabilization};

    use super::*;

    #[derive(Debug)]
    struct Masks(Vec<i64>);

    impl CutoutMasks for Masks {
        fn times_us(&self) -> &[i64] {
            &self.0
        }

        fn found(&self) -> bool {
            true
        }

        fn frame(&self, index: usize, out: &mut [u8]) {
            out.fill(index as u8);
        }
    }

    #[test]
    fn the_mask_on_screen_is_the_last_at_or_before_the_time() {
        let masks = Masks(vec![0, 40_000, 80_000]);
        assert_eq!(0, masks.index_at(-5));
        assert_eq!(0, masks.index_at(39_999));
        assert_eq!(1, masks.index_at(40_000));
        assert_eq!(1, masks.index_at(79_999));
        assert_eq!(2, masks.index_at(1_000_000));
        let mut out = vec![0u8; MASK_SIZE * MASK_SIZE];
        assert_eq!(2, masks.frame_at(90_000, &mut out));
        assert!(out.iter().all(|&b| b == 2));
    }

    #[test]
    fn a_clip_is_steadied_over_the_frames_it_plays() {
        let motion = CameraMotion {
            aspect: 16.0 / 9.0,
            steps: (0..10)
                .map(|i| CameraStep::new(i * 100_000, 0.01, 0.0, 0.0, 1.0))
                .collect(),
        };
        let mut clip = Clip::new("c", ClipType::Video, 0, 400_000);
        clip.source = Some(MediaRef::new("m", 200_000, 500_000));
        let times: Vec<i64> = motion.played_by(&clip).iter().map(|s| s.time_us).collect();
        assert_eq!(vec![200_000, 300_000, 400_000, 500_000], times);
        assert_eq!(None, motion.over(&clip));
        clip.stabilize = Some(Stabilization::default());
        assert!(motion.over(&clip).is_some());
        // Only video is steadied.
        clip.r#type = ClipType::Photo;
        assert_eq!(None, motion.over(&clip));
    }
}
