//! Which clips an export leaves out because their media can't be read (#212).
//!
//! Ported from the mobile `export/LeftOut.kt`.

use std::collections::HashMap;

use crate::clip::{Clip, ClipType};
use crate::project::{Layer, MediaAsset, Project};

/// A clip that an export leaves out because its media can't be read (#212): the file was moved
/// or deleted, or Clipra lost access to it. `layer` counts from 1 (L1 is the bottom layer);
/// `file_name` is the media's name as imported, empty when unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOutClip {
    pub clip_id: String,
    pub r#type: ClipType,
    pub layer: i32,
    pub start_us: i64,
    pub end_us: i64,
    pub media_id: String,
    pub file_name: String,
}

/// Which clips an export leaves out (#212). The render skips a clip whose media resolves to
/// nothing, so the video just has a hole there: no picture, no sound, and no transition next to
/// it. Before the export starts, the user is told which clips those are.
pub struct LeftOut;

impl LeftOut {
    /// The clips of `project` that would add a picture or a sound to the video but whose media
    /// `readable` says can't be read, in time order, then by layer. `readable` is asked once per
    /// media, however many clips play it; a clip whose media isn't in the project at all counts
    /// too. A clip that adds nothing doesn't count: a photo on a hidden layer, a sound on a muted
    /// one, a video on a layer that is both (or hidden, when the video has no sound).
    pub fn clips(
        project: &Project,
        mut readable: impl FnMut(&MediaAsset) -> bool,
    ) -> Vec<LeftOutClip> {
        let mut answers: HashMap<&str, bool> = HashMap::new();
        let mut left = Vec::new();
        for (index, layer) in project.layers.iter().enumerate() {
            for clip in &layer.clips {
                let Some(source) = &clip.source else {
                    continue;
                };
                let asset = project.asset(&source.media_id);
                if !adds(layer, clip, asset) {
                    continue;
                }
                let ok = asset.is_some_and(|asset| {
                    *answers
                        .entry(asset.id.as_str())
                        .or_insert_with(|| readable(asset))
                });
                if ok {
                    continue;
                }
                left.push(LeftOutClip {
                    clip_id: clip.id.clone(),
                    r#type: clip.r#type,
                    layer: index as i32 + 1,
                    start_us: clip.start_us,
                    end_us: clip.end_us(),
                    media_id: source.media_id.clone(),
                    file_name: asset.map(|a| a.display_name.clone()).unwrap_or_default(),
                });
            }
        }
        left.sort_by_key(|c| (c.start_us, c.layer));
        left
    }
}

/// Whether `clip` adds a picture or a sound to the video, as `layer` is set.
fn adds(layer: &Layer, clip: &Clip, asset: Option<&MediaAsset>) -> bool {
    match clip.r#type {
        ClipType::Photo => !layer.hidden,
        ClipType::Audio => !layer.muted,
        ClipType::Video => !layer.hidden || (!layer.muted && asset.is_none_or(|a| a.has_audio)),
        _ => false,
    }
}
