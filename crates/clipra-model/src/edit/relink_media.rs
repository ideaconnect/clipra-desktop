//! Relinking missing media (#216). Ported from the mobile `edit/RelinkMedia.kt`.

use std::sync::Arc;

use crate::clip::{Clip, MediaRef};
use crate::edit::clip_commands::MIN_CLIP_US;
use crate::edit::edit_command::{EditCommand, EditRejected, Reason, rejected};
use crate::project::{MediaAsset, MediaKind, Project};
use crate::speed_curve::SpeedCurve;

/// Points the project's media `media_id`, whose file went missing, at `asset`: a file picked to
/// stand for it (#216). This works on the media, not on a clip, so one step brings back every
/// clip of it, on every layer.
///
/// The same content (the same fingerprint, so the same id) changes only the link: every clip
/// comes back with its in and out points, speed and effects, and nothing else changes. Other
/// content takes the missing media's place in every clip that played it: each clip keeps its
/// place, speed and effects, and its in point where `asset` is long enough (see
/// [`RelinkMedia::fit`]); the missing media leaves the project.
#[derive(Clone, Debug, PartialEq)]
pub struct RelinkMedia {
    pub media_id: String,
    pub asset: MediaAsset,
}

impl RelinkMedia {
    pub fn new(media_id: impl Into<String>, asset: MediaAsset) -> Self {
        Self {
            media_id: media_id.into(),
            asset,
        }
    }

    /// `clip` playing `asset` instead of its media, in the same place, at the same speed and
    /// with the same effects. Where `asset` is long enough for the clip's out point, it plays the
    /// same part; where it is long enough for the part's length only, the part moves back just
    /// enough to end with `asset`; where it is shorter still, the clip plays all of it and gets
    /// shorter. A photo has no part to fit. A freeze frame's still fits the part it was frozen
    /// from (#143, mobile #318) by the same rule, so that it stays the part the left part plays
    /// in `asset`; the still itself is a held frame and keeps its length.
    pub fn fit(clip: &Clip, asset: &MediaAsset) -> Clip {
        let Some(source) = &clip.source else {
            return clip.clone();
        };
        let fitted = Clip {
            source: Some(Self::fit_part(source, asset)),
            frozen_from: clip
                .frozen_from
                .as_ref()
                .map(|part| Self::fit_part(part, asset)),
            ..clip.clone()
        };
        let length = asset.duration_us;
        if asset.kind == MediaKind::Photo
            || source.out_point_us - source.in_point_us <= length
            // Shorter than the part, so it plays all of `asset`: a held frame (speed 0) keeps its
            // length, anything else gets shorter.
            || (clip.speed.ramp.is_none() && clip.speed.rate <= 0.0)
        {
            fitted
        } else {
            Clip {
                duration_us: clip
                    .duration_us
                    .min(MIN_CLIP_US.max(SpeedCurve::timeline_duration(&clip.speed, length))),
                ..fitted
            }
        }
    }

    /// `part` of the missing media in `asset`: the same points where `asset` is long enough for
    /// its out point, moved back just enough to end with `asset` where it is long enough for its
    /// length, all of `asset` where it is shorter still. A photo keeps the points.
    fn fit_part(part: &MediaRef, asset: &MediaAsset) -> MediaRef {
        let length = asset.duration_us;
        let span = part.out_point_us - part.in_point_us;
        if asset.kind == MediaKind::Photo || part.out_point_us <= length {
            MediaRef {
                media_id: asset.id.clone(),
                ..part.clone()
            }
        } else if span <= length {
            MediaRef::new(asset.id.clone(), length - span, length)
        } else {
            MediaRef::new(asset.id.clone(), 0, length)
        }
    }

    /// How many clips of `media_id` in `project` would play another part than their own if
    /// `asset` took its place, and how many clips it has.
    pub fn refitted(project: &Project, media_id: &str, asset: &MediaAsset) -> (i32, i32) {
        let clips: Vec<&Clip> = project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| c.source.as_ref().is_some_and(|s| s.media_id == media_id))
            .collect();
        let moved = clips
            .iter()
            .filter(|clip| {
                let fitted = Self::fit(clip, asset);
                fitted.source.as_ref().map(|s| s.in_point_us)
                    != clip.source.as_ref().map(|s| s.in_point_us)
                    || fitted.duration_us != clip.duration_us
            })
            .count();
        (moved as i32, clips.len() as i32)
    }
}

impl EditCommand for RelinkMedia {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let asset = &self.asset;
        let Some(missing) = project.asset(&self.media_id) else {
            return rejected(Reason::ClipNotFound);
        };
        if asset.kind != missing.kind {
            return rejected(Reason::WrongKind);
        }
        if asset.id == self.media_id {
            let relinked = MediaAsset {
                uri: asset.uri.clone(),
                // The same content has the same size; a project from before #216 learns it now.
                size_bytes: if missing.size_bytes > 0 {
                    missing.size_bytes
                } else {
                    asset.size_bytes
                },
                taken_at_millis: if missing.taken_at_millis > 0 {
                    missing.taken_at_millis
                } else {
                    asset.taken_at_millis
                },
                ..missing.clone()
            };
            let mut edited = project.clone();
            for m in edited.media.iter_mut().filter(|m| m.id == self.media_id) {
                *m = relinked.clone();
            }
            return Ok(edited);
        }
        // The picked file may be in the project already; then its clips share that media.
        let known = project.media.iter().any(|m| m.id == asset.id);
        let mut edited = project.clone();
        edited.media = project
            .media
            .iter()
            .filter_map(|existing| {
                if existing.id != self.media_id {
                    Some(existing.clone())
                } else if known {
                    None
                } else {
                    Some(asset.clone())
                }
            })
            .collect();
        for clip in edited.layers.iter_mut().flat_map(|l| &mut l.clips) {
            if clip
                .source
                .as_ref()
                .is_some_and(|s| s.media_id == self.media_id)
            {
                *clip = Arc::new(Self::fit(clip, asset));
            }
        }
        Ok(edited)
    }
}
