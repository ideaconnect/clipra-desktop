//! Auto-reframe (#53) on the machine, ported from mobile `Reframer`: where the subject is along
//! each shot that gets a crop path. Face follows the face as Follow face finds it (#52, with the
//! full-range detector, #182); Subject follows the people that person cutout finds (#50), by the
//! middle of their mask, and makes those masks first where they aren't made. On a steadied clip
//! (#54) both are where the steadied picture shows them. Nothing leaves the machine.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clipra_ml::onnx::{ModelOptions, OnnxError};
use clipra_ml::vision::{FaceDetector, Picture, Range, SelfieSegmenter, resize};
use clipra_model::reframe::{Follow, Reframe, TitleBox};
use clipra_model::stabilizing::Stabilizing;
use clipra_model::{
    AspectRatio, Clip, ClipType, FaceBox, Format, MediaAsset, MediaKind, Point, Project,
};
use clipra_platform::uri_path;
use thiserror::Error;

use crate::cache::MediaCache;
use crate::cutouts::{CutoutError, Cutouts};
use crate::face_tracks::{FaceQuery, FaceTrackError, FaceTracks};
use crate::render::media::{CutoutMasks, MASK_SIZE};

/// Making the masks is about this share of following the people in a clip.
const MASKS_SHARE: f32 = 0.9;
/// The share of a mask (0 to 255 per cell) that has to be a person to count.
const PERSON: u8 = 128;
/// Less of the picture than this (5 %) is nobody to follow, such as a hand in a corner.
const FEWEST_SHARE: f32 = 0.05;
/// A clip that plays less than this share of a video without masks follows the people on its
/// own frames: masks of the whole video (which Cutout shares) would take many times longer, as
/// for a minute cut from a ten-minute film.
const MASK_WHOLE_FROM: f64 = 1.0 / 3.0;

/// Where the subject is along a clip: clip time, and fractions of its picture, or `None` where
/// none was seen.
pub type SubjectPath = Vec<(i64, Option<Point>)>;

/// Why the shots could not be tracked.
#[derive(Debug, Error)]
pub enum ReframeError {
    #[error(transparent)]
    Faces(#[from] FaceTrackError),
    #[error(transparent)]
    Cutout(#[from] CutoutError),
    #[error(transparent)]
    Model(#[from] OnnxError),
}

/// What the board's preview follows in a frame: where, and for a face its box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sighting {
    pub at: Point,
    pub face: Option<TitleBox>,
}

/// Tracks the shots of a project for a reframed copy.
pub struct Reframer {
    cache: MediaCache,
    faces: Arc<FaceTracks>,
    cutouts: Arc<Cutouts>,
    options: ModelOptions,
}

impl Reframer {
    /// Faces from `faces`, people from `cutouts`, kept in `cache`; the preview's models on
    /// `options`.
    pub fn new(
        cache: MediaCache,
        faces: Arc<FaceTracks>,
        cutouts: Arc<Cutouts>,
        options: ModelOptions,
    ) -> Self {
        Self {
            cache,
            faces,
            cutouts,
            options,
        }
    }

    /// For each clip of `project` that gets a crop path ([`Reframe::follows`]), where its subject
    /// is ten times a second (clip time, fractions of its picture; `None` where none was seen).
    /// Fixed follows nothing. `on_progress` gets 0 to 1 over all the clips; `stopped` ends it
    /// early (`Ok(None)` comes back).
    pub fn track(
        &self,
        project: &Project,
        follow: Follow,
        on_progress: &(dyn Fn(f32) + Sync),
        stopped: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<HashMap<String, SubjectPath>>, ReframeError> {
        let mut found = HashMap::new();
        if follow == Follow::Fixed {
            on_progress(1.0);
            return Ok(Some(found));
        }
        let clips: Vec<&Clip> = project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| Reframe::follows(c, project.format.background))
            .collect();
        let count = clips.len().max(1) as f32;
        for (index, clip) in clips.into_iter().enumerate() {
            if stopped() {
                return Ok(None);
            }
            let Some(asset) = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
            else {
                continue;
            };
            let share = |done: f32| on_progress((index as f32 + done) / count);
            let samples = match follow {
                // The full-range face detector: people a few metres away too (#182).
                Follow::Face => {
                    let query = FaceQuery {
                        range: Range::Full,
                        ..FaceQuery::new(asset.clone(), clip.clone())
                    };
                    let mut progress = |p: f32| share(p);
                    self.faces
                        .find(&query, &mut progress, stopped)?
                        .map(|samples| {
                            samples
                                .into_iter()
                                .map(|s| (s.time_us, s.r#box.map(|b| Point::new(b.x, b.y))))
                                .collect()
                        })
                }
                _ => match self.people(asset, clip, &share, stopped)? {
                    Some(samples) => Some(samples),
                    None if stopped() => return Ok(None),
                    None => None,
                },
            };
            if stopped() {
                return Ok(None);
            }
            if let Some(samples) = samples {
                found.insert(clip.id.clone(), samples);
            }
        }
        on_progress(1.0);
        Ok(Some(found))
    }

    /// Where the people are along `clip`, by the middle of their masks; the masks are made
    /// first unless they are (`None` when that stopped or the media can't be read).
    fn people(
        &self,
        asset: &MediaAsset,
        clip: &Clip,
        on_progress: &(dyn Fn(f32) + Sync),
        stopped: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<SubjectPath>, ReframeError> {
        let Some(path) = uri_path(&asset.uri).filter(|p| p.is_file()) else {
            // A missing original: its masks may still be there from before.
            return Ok(self.cached_people_of(asset, clip));
        };
        if plays_little_of(clip, asset) && self.cutouts.masks(&asset.id).is_none() {
            return self.people_along(asset, clip, &path, on_progress, stopped);
        }
        // Making the masks is most of the work; their progress shows meanwhile.
        let done = AtomicBool::new(false);
        let made = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    if let Some(p) = self.cutouts.progress().get(&asset.id) {
                        on_progress(p * MASKS_SHARE);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let made = self.cutouts.prepare(asset, &path, stopped);
            done.store(true, Ordering::Relaxed);
            made
        })?;
        if !made {
            return Ok(None);
        }
        Ok(self.cached_people_of(asset, clip))
    }

    /// Where the people are along `clip`, by the middle of masks made of the frames it shows at
    /// the sample times only (see [`Cutouts::masks_at`]); `None` when stopped.
    fn people_along(
        &self,
        asset: &MediaAsset,
        clip: &Clip,
        path: &std::path::Path,
        on_progress: &(dyn Fn(f32) + Sync),
        stopped: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<SubjectPath>, ReframeError> {
        let times: Vec<i64> = (0..clip.duration_us.max(0))
            .step_by(Reframe::SAMPLE_US as usize)
            .collect();
        let media: Vec<i64> = times
            .iter()
            .map(|&t| clip.media_time_at(t).unwrap_or(0))
            .collect();
        let Some(masks) = self.cutouts.masks_at(path, &media, on_progress, stopped)? else {
            return Ok(None);
        };
        let mut mask = vec![0u8; MASK_SIZE * MASK_SIZE];
        Ok(Some(
            times
                .into_iter()
                .map(|t| (t, self.people_at(asset, clip, &masks, t, &mut mask)))
                .collect(),
        ))
    }

    /// Where the people are along `clip` of `project`, as [`Reframer::track`] finds them, when
    /// their masks are already made; `None` otherwise. The board's preview takes this first, so
    /// it shows what the copy will do.
    pub fn cached_people(&self, project: &Project, clip: &Clip) -> Option<SubjectPath> {
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))?;
        self.cached_people_of(asset, clip)
    }

    fn cached_people_of(&self, asset: &MediaAsset, clip: &Clip) -> Option<SubjectPath> {
        let masks = self.cutouts.masks(&asset.id)?;
        let times: Vec<i64> = if asset.kind == MediaKind::Photo {
            vec![0]
        } else {
            (0..clip.duration_us.max(0))
                .step_by(Reframe::SAMPLE_US as usize)
                .collect()
        };
        let mut mask = vec![0u8; MASK_SIZE * MASK_SIZE];
        Some(
            times
                .into_iter()
                .map(|t| (t, self.people_at(asset, clip, &masks, t, &mut mask)))
                .collect(),
        )
    }

    /// Where the people of `clip` are at `time_us` (clip time) by its finished masks, in
    /// fractions of its picture as shown (steadied, #54); `None` when there is hardly anyone.
    fn people_at(
        &self,
        asset: &MediaAsset,
        clip: &Clip,
        masks: &dyn CutoutMasks,
        time_us: i64,
        mask: &mut [u8],
    ) -> Option<Point> {
        let media_us = clip.media_time_at(time_us).unwrap_or(0);
        masks.frame_at(media_us, mask);
        let middle = middle(mask)?;
        let Some(motion) = crate::stabilize::cached(&self.cache.stabilize(&asset.id)) else {
            return Some(middle);
        };
        let Some(steadied) = motion.over(clip) else {
            return Some(middle);
        };
        let face = Stabilizing::steady(
            &FaceBox::new(middle.x, middle.y, 0.0, 0.0),
            &steadied.at(media_us),
            steadied.zoom,
            motion.aspect,
        );
        Some(Point::new(face.x, face.y))
    }

    /// Where the subject is in one finished `frame` (fractions of it), for the board's preview:
    /// the largest face, or the middle of the people. `None` when there is none, or for Fixed.
    pub fn subject_in(
        &self,
        frame: &Picture<'_>,
        follow: Follow,
    ) -> Result<Option<Sighting>, OnnxError> {
        match follow {
            Follow::Fixed => Ok(None),
            Follow::Face => {
                let mut detector = FaceDetector::new(Range::Full, self.options)?;
                let faces = detector.detect(frame)?;
                let largest = faces.into_iter().max_by(|a, b| {
                    let area = |f: &clipra_ml::vision::Face| f.bounds.width() * f.bounds.height();
                    area(a).total_cmp(&area(b))
                });
                Ok(largest.map(|f| {
                    let b = f.bounds;
                    Sighting {
                        at: Point::new(b.center_x(), b.center_y()),
                        face: Some(TitleBox::new(b.left, b.top, b.right, b.bottom)),
                    }
                }))
            }
            Follow::Subject => {
                let mut segmenter = SelfieSegmenter::new(self.options)?;
                let side = SelfieSegmenter::SIZE;
                let small = resize(frame, side, side);
                let mut confidence = vec![0f32; side * side];
                segmenter.segment(&small, &mut confidence)?;
                let mask: Vec<u8> = confidence
                    .iter()
                    .map(|c| (c * 255.0).clamp(0.0, 255.0) as u8)
                    .collect();
                Ok(middle(&mask).map(|at| Sighting { at, face: None }))
            }
        }
    }
}

/// Where each title of `project` shows in a frame of `ratio` before its transform, for keeping
/// titles inside (#53). Text cards fill the frame, so they have none.
pub fn title_boxes(project: &Project, ratio: AspectRatio) -> HashMap<String, TitleBox> {
    let frame = Format {
        ratio,
        ..project.format
    }
    .output_size();
    let mut layouter = clipra_text::layout::Layouter::new();
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| c.r#type == ClipType::Text)
        .filter_map(|clip| {
            let spec = clip.text.as_ref()?;
            let [left, top, right, bottom] = clipra_text::text_bounds(
                &mut layouter,
                spec,
                frame.width.max(1) as u32,
                frame.height.max(1) as u32,
            )?;
            Some((clip.id.clone(), TitleBox::new(left, top, right, bottom)))
        })
        .collect()
}

/// The middle of the person in `mask` (a square grid of confidences, 0 to 255), in fractions of
/// the picture; `None` when there is hardly anyone.
pub fn middle(mask: &[u8]) -> Option<Point> {
    let side = (mask.len() as f64).sqrt() as usize;
    let mut x = 0u64;
    let mut y = 0u64;
    let mut count = 0usize;
    for row in 0..side {
        for column in 0..side {
            if mask[row * side + column] < PERSON {
                continue;
            }
            x += column as u64;
            y += row as u64;
            count += 1;
        }
    }
    if (count as f32) < mask.len() as f32 * FEWEST_SHARE {
        return None;
    }
    Some(Point::new(
        (x as f32 / count as f32 + 0.5) / side as f32,
        (y as f32 / count as f32 + 0.5) / side as f32,
    ))
}

/// Whether `clip` plays only a small part of its video (less than [`MASK_WHOLE_FROM`]).
fn plays_little_of(clip: &Clip, asset: &MediaAsset) -> bool {
    let Some(media) = clip.source.as_ref() else {
        return false;
    };
    let span = (media.out_point_us - media.in_point_us).max(0) as f64;
    asset.kind == MediaKind::Video && span < asset.duration_us as f64 * MASK_WHOLE_FROM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_clip_of_a_long_video_follows_its_own_frames() {
        let mut film = MediaAsset::new("film", "file:///film.mp4", MediaKind::Video);
        film.duration_us = 634_000_000;
        let clip = |from_s: i64, to_s: i64| {
            let mut c = Clip::new("c", ClipType::Video, 0, (to_s - from_s) * 1_000_000);
            c.source = Some(clipra_model::MediaRef::new(
                "film",
                from_s * 1_000_000,
                to_s * 1_000_000,
            ));
            c
        };
        // Twelve seconds of a ten-minute film: its own frames.
        assert!(plays_little_of(&clip(60, 72), &film));
        // Most of it: masks of the whole film, which Cutout shares.
        assert!(!plays_little_of(&clip(0, 600), &film));
        let photo = MediaAsset::new("p", "file:///p.jpg", MediaKind::Photo);
        assert!(!plays_little_of(&clip(0, 3), &photo));
    }

    #[test]
    fn the_middle_of_the_people_is_where_most_of_them_are() {
        // A person over the right half of a 10 × 10 mask: the middle of columns 5 to 9.
        let mut mask = vec![0u8; 100];
        for row in 0..10 {
            for column in 5..10 {
                mask[row * 10 + column] = 200;
            }
        }
        let middle = middle(&mask).unwrap();
        assert!((middle.x - 0.75).abs() < 1e-6, "{middle:?}");
        assert!((middle.y - 0.5).abs() < 1e-6, "{middle:?}");
        // Unsure cells don't count; four of a hundred are nobody.
        let mut few = vec![127u8; 100];
        few[..4].fill(255);
        assert_eq!(None, super::middle(&few));
        few[4] = 128;
        assert!(super::middle(&few).is_some());
    }
}
