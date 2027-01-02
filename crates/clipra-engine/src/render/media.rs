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
use clipra_model::{Clip, ClipType, Transitions};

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

    /// `clip` steadied for drawing: as [`Self::over`] does it, and also the frames beyond its in
    /// and out points that a transition can show, as far as the clip's zoom covers them (#445).
    /// A freeze frame's still holds one frame, of the part it was frozen from or, when that plays
    /// backwards, the one before it (#446).
    pub fn shown(&self, clip: &Clip) -> Option<Stabilized> {
        let settings = clip.stabilize.filter(|_| clip.r#type == ClipType::Video)?;
        let source = clip.source.as_ref()?;
        let part = clip.frozen_from.as_ref().unwrap_or(source);
        let from = part.in_point_us.min(part.out_point_us);
        let to = part.in_point_us.max(part.out_point_us);
        let around = if clip.frozen_from.is_some() {
            let held = self
                .steps
                .iter()
                .rfind(|step| step.time_us <= source.in_point_us);
            let held = held.map_or(source.in_point_us, |step| step.time_us);
            held..=held
        } else {
            // The media a transition of the longest kind shows before the clip and after it.
            let reach = Transitions::MAX_DURATION_US / 2;
            clip.media_range_of(-reach, clip.duration_us + reach)?
        };
        let steps = self.between(from.min(*around.start()), to.max(*around.end()));
        let played = steps.partition_point(|step| step.time_us < from)
            ..steps.partition_point(|step| step.time_us <= to);
        Some(Stabilizing::stabilize_around(
            &steps,
            played,
            settings.strength,
            self.aspect,
        ))
    }

    /// When the frame showing at `media_us` begins: the time of the last step at or before it,
    /// or of the first one.
    pub fn frame_at(&self, media_us: i64) -> i64 {
        let after = self.steps.partition_point(|step| step.time_us <= media_us);
        (self.steps.get(after.saturating_sub(1))).map_or(media_us, |step| step.time_us)
    }

    /// The steps into the frames `clip` plays, or, for a freeze frame's still, those of the part
    /// it was frozen from (#143).
    pub fn played_by(&self, clip: &Clip) -> Vec<CameraStep> {
        let Some(source) = clip.frozen_from.as_ref().or(clip.source.as_ref()) else {
            return Vec::new();
        };
        let from = source.in_point_us.min(source.out_point_us);
        let to = source.in_point_us.max(source.out_point_us);
        self.between(from, to)
    }

    /// The steps into the frames from `from` to `to` of the media.
    fn between(&self, from: i64, to: i64) -> Vec<CameraStep> {
        self.steps
            .iter()
            .filter(|step| step.time_us >= from && step.time_us <= to)
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use clipra_model::stabilizing::Correction;
    use clipra_model::{
        EditCommand, FreezeFrame, Layer, MediaAsset, MediaKind, MediaRef, Project, ReplaceMedia,
        SetStabilize, Speed, Stabilization,
    };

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

    // Ported from the mobile `CameraMotionTest`: a freeze frame's still (#143, mobile #318) is
    // steadied over the part it was frozen from, so it looks as that part's last frame does.

    const SEC: i64 = 1_000_000;

    /// 10 s at 30 fps of a camera shaking sideways, 16:9.
    fn shaking() -> CameraMotion {
        CameraMotion {
            aspect: 16.0 / 9.0,
            steps: (0..300i64)
                .map(|i| {
                    CameraStep::new(i * SEC / 30, 0.02 * (0.9 * i as f32).sin(), 0.0, 0.0, 1.0)
                })
                .collect(),
        }
    }

    /// walk: 0-4 s playing media 1-5 s, steadied at 50.
    fn walk(speed: Speed) -> Project {
        let mut media = MediaAsset::new("walk", "content://1", MediaKind::Video);
        media.duration_us = 10 * SEC;
        let mut walk = Clip::new("walk", ClipType::Video, 0, 4 * SEC);
        walk.source = Some(MediaRef::new("walk", SEC, 5 * SEC));
        walk.speed = speed;
        walk.stabilize = Some(Stabilization { strength: 50 });
        let mut layer = Layer::new("L1");
        layer.clips.push(Arc::new(walk));
        Project {
            media: vec![media],
            layers: vec![layer],
            ..Project::new("p", "Walk")
        }
    }

    /// walk frozen at 1 s for 2 s: the left part is "walk", the still "still".
    fn frozen(speed: Speed) -> Project {
        frozen_at(SEC, speed)
    }

    fn frozen_at(at_us: i64, speed: Speed) -> Project {
        let ids = Mutex::new(VecDeque::from(["walk-2", "still"]));
        FreezeFrame {
            duration_us: 2 * SEC,
            ..FreezeFrame::new("walk", at_us)
        }
        .ids(move || ids.lock().unwrap().pop_front().unwrap().to_string())
        .apply(&walk(speed))
        .unwrap()
    }

    fn clip<'a>(project: &'a Project, id: &str) -> &'a Clip {
        project.find_clip(id).unwrap().1
    }

    #[test]
    fn a_still_is_steadied_as_the_part_it_was_frozen_from() {
        let motion = shaking();
        let reversed = Speed {
            reverse: true,
            ..Speed::default()
        };
        for speed in [Speed::default(), reversed] {
            let edited = frozen(speed);
            let left = clip(&edited, "walk");
            let still = clip(&edited, "still");

            assert_eq!(motion.played_by(left), motion.played_by(still));
            assert_eq!(motion.over(left), motion.over(still));
            // Only a shaky part needs a zoom, so a motion without shake can't pass.
            let steadied = motion.over(still).unwrap();
            assert!(steadied.zoom > 1.05, "zoom {}", steadied.zoom);
            let held = still.source.as_ref().unwrap().in_point_us;
            assert_ne!(Correction::NONE, steadied.at(held));
        }
    }

    /// A reversed clip's still holds the picture that comes after the last one of the part it was
    /// frozen from (#446): it is drawn where that part leaves off, not a shake beside it.
    #[test]
    fn a_reversed_still_goes_on_from_the_part_it_was_frozen_from() {
        let motion = shaking();
        let mut across = 0.0;
        let places: Vec<f32> = (motion.steps.iter())
            .map(|step| {
                across += step.dx;
                across
            })
            .collect();
        let reversed = Speed {
            reverse: true,
            ..Speed::default()
        };
        // Cut where a picture of the media begins, and between two.
        for at_us in [SEC, SEC + 10_000] {
            let edited = frozen_at(at_us, reversed.clone());
            let (left, still) = (clip(&edited, "walk"), clip(&edited, "still"));
            // Where a clip draws the picture that shows at `media_us`.
            let drawn = |clip: &Clip, media_us: i64| {
                let steadied = motion.shown(clip).unwrap();
                let i = motion.steps.partition_point(|s| s.time_us <= media_us) - 1;
                (i, places[i] + steadied.at(motion.steps[i].time_us).dx)
            };
            let (last, from) = drawn(left, left.source.as_ref().unwrap().in_point_us + 32_000);
            let (held, to) = drawn(still, still.source.as_ref().unwrap().in_point_us);
            assert_eq!(held + 1, last, "frozen at {at_us}");
            let (moved, camera) = ((to - from).abs(), (places[held] - places[last]).abs());
            assert!(
                moved < camera / 3.0,
                "frozen at {at_us}: {moved} of the camera's {camera}"
            );
            let zoom = |steadied: Option<Stabilized>| steadied.unwrap().zoom;
            assert_eq!(zoom(motion.over(left)), zoom(motion.shown(still)));
        }
    }

    #[test]
    fn a_still_keeps_its_part_when_stabilize_changes() {
        let motion = shaking();
        let edited = frozen(Speed::default());
        let left = clip(&edited, "walk");

        // The Stabilize panel's slider sends a new strength.
        let stronger = SetStabilize::new("still", Some(Stabilization { strength: 70 }))
            .apply(&edited)
            .unwrap();
        assert_eq!(
            motion.over(&Clip {
                stabilize: Some(Stabilization { strength: 70 }),
                ..left.clone()
            }),
            motion.over(clip(&stronger, "still"))
        );

        // Its switch turns it off and on again with the default.
        let off = SetStabilize::new("still", None).apply(&edited).unwrap();
        let on = SetStabilize::new("still", Some(Stabilization::default()))
            .apply(&off)
            .unwrap();
        assert_eq!(motion.over(left), motion.over(clip(&on, "still")));
    }

    #[test]
    fn a_replaced_still_is_steadied_over_what_it_plays() {
        let motion = shaking();
        // The same media: the clip plays its first 2 s now, not the frame.
        let replaced = ReplaceMedia::new("still", "walk")
            .apply(&frozen(Speed::default()))
            .unwrap();

        let steps = motion.played_by(clip(&replaced, "still"));

        let first: Vec<CameraStep> = motion
            .steps
            .iter()
            .filter(|s| (0..=2 * SEC).contains(&s.time_us))
            .copied()
            .collect();
        assert_eq!(first, steps);
        assert_eq!(61, steps.len());
    }

    // For drawing, a clip is also steadied where a transition shows it (#445).

    /// A stabilized clip of `duration_us` that plays media 3-5 s at `rate`.
    fn playing(rate: f64, duration_us: i64) -> Clip {
        let mut clip = Clip::new("walk", ClipType::Video, 0, duration_us);
        clip.source = Some(MediaRef::new("walk", 3 * SEC, 5 * SEC));
        clip.speed = Speed {
            rate,
            ..Speed::default()
        };
        clip.stabilize = Some(Stabilization::default());
        clip
    }

    #[test]
    fn a_clip_is_steadied_as_far_as_the_longest_transition_shows_it() {
        let motion = shaking();
        let reach = |clip: &Clip| {
            let times = motion.shown(clip).unwrap().times_us;
            (times[0], times[times.len() - 1])
        };
        // The longest transition shows 1 s of the timeline before the clip and after it: 1 s of
        // media at 1x, 2 s at 2x.
        assert_eq!((2 * SEC, 6 * SEC), reach(&playing(1.0, 2 * SEC)));
        assert_eq!((SEC, 7 * SEC), reach(&playing(2.0, SEC)));
        // Only video is steadied.
        let mut photo = playing(1.0, 2 * SEC);
        photo.r#type = ClipType::Photo;
        assert_eq!(None, motion.shown(&photo));
    }

    #[test]
    fn a_clip_that_holds_a_frame_is_steadied_over_all_of_its_part() {
        // It shows one moment of its media, so nothing is beyond its part.
        let motion = shaking();
        let held = playing(0.0, 2 * SEC);
        assert_eq!(motion.over(&held), motion.shown(&held));
    }
}
