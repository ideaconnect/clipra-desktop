//! Copy, Cut and Paste of clips (#196, the phone's #340). Cut is Copy, then Delete, so a copy
//! takes along exactly the clips that Delete removes with the selected ones.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::clip::Clip;
use crate::edit::edit_command::{EditCommand, EditRejected, LayerTarget, NewId, Reason, rejected};
use crate::edit::layer_commands::AddClip;
use crate::project::{MediaAsset, Project, Transcript};

/// What Copy and Cut keep for Paste: the selected clips ([`Self::clip_ids`], in the order given)
/// and the clips Delete takes along with them, each with the id of the layer it was on, bottom
/// layer first ([`Self::clips`]); the link groups among them; their transcripts; and the media
/// they play. A snapshot: later edits don't change it, and it can be pasted again and again.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedClips {
    pub clip_ids: Vec<String>,
    pub clips: Vec<(String, Clip)>,
    pub links: Vec<Vec<String>>,
    pub transcripts: Vec<Transcript>,
    pub media: Vec<MediaAsset>,
}

impl CopiedClips {
    /// `clip_ids` and the clips that go with them, as `project` has them now: the clips
    /// [`crate::DeleteClips`] removes with the same ids, taken in its order (latest start first,
    /// a stable sort), each id an earlier one took along skipped. An unknown id is
    /// [`Reason::ClipNotFound`]. A locked layer's clips can be copied: nothing changes.
    pub fn of(project: &Project, clip_ids: &[String]) -> Result<CopiedClips, EditRejected> {
        let mut order = Vec::new();
        for id in clip_ids {
            let (_, clip) = project.clip_with_layer(id)?;
            order.push((clip.start_us, clip));
        }
        order.sort_by_key(|(start, _)| std::cmp::Reverse(*start));
        let mut ids: HashSet<String> = HashSet::new();
        for (_, clip) in order {
            if ids.contains(&clip.id) {
                continue;
            }
            ids.insert(clip.id.clone());
            ids.extend(project.taken_along(clip));
        }
        let mut selected: Vec<String> = Vec::new();
        for id in clip_ids {
            if !selected.contains(id) {
                selected.push(id.clone());
            }
        }
        let clips: Vec<(String, Clip)> = project
            .layers
            .iter()
            .flat_map(|layer| {
                layer
                    .clips
                    .iter()
                    .filter(|c| ids.contains(&c.id))
                    .map(|c| (layer.id.clone(), Clip::clone(c)))
            })
            .collect();
        // A still's frozen_from names the same media as its source.
        let played: HashSet<&str> = clips
            .iter()
            .filter_map(|(_, c)| c.source.as_ref().map(|s| s.media_id.as_str()))
            .collect();
        Ok(CopiedClips {
            clip_ids: selected,
            links: project
                .links
                .iter()
                .map(|g| {
                    g.clip_ids
                        .iter()
                        .filter(|id| ids.contains(*id))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .filter(|g| g.len() > 1)
                .collect(),
            transcripts: project
                .transcripts
                .iter()
                .filter(|t| ids.contains(&t.clip_id))
                .map(|t| Transcript::clone(t))
                .collect(),
            media: project
                .media
                .iter()
                .filter(|m| played.contains(m.id.as_str()))
                .cloned()
                .collect(),
            clips,
        })
    }
}

/// Paste: a copy of [`CopiedClips`] with the earliest of the selected clips at `at_us` and every
/// other copied clip at the same distance from it, as one undo step. Nothing else moves. Each
/// copy goes on the layer it was copied from when that layer is unlocked and free for its whole
/// length, else on the first such layer above it, else on a new layer on top, so it never lands
/// below where it was. A copy whose layer is gone goes on a new layer on top, which the other
/// copies from that layer share. A copy that would start before 0 refuses the paste
/// ([`Reason::OutOfRange`], as Move refuses it for a partner). Every copy gets a new id: the
/// copies of the selected clips the first ones `new_id` gives, in their order. The link groups
/// are made again among the copies, and the transcripts are copied to them. Media a copy plays
/// that has left the project since the copy comes back as it was copied; media the project still
/// has keeps its own link and name.
#[derive(Clone, Debug)]
pub struct PasteClips {
    pub copied: CopiedClips,
    pub at_us: i64,
    pub new_id: NewId,
}

impl PasteClips {
    pub fn new(copied: CopiedClips, at_us: i64) -> Self {
        Self {
            copied,
            at_us,
            new_id: NewId::random(),
        }
    }

    /// The command with its new ids from `new_id`.
    pub fn ids(self, new_id: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            new_id: NewId::from_fn(new_id),
            ..self
        }
    }
}

impl EditCommand for PasteClips {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let copied = &self.copied;
        let Some(anchor) = copied
            .clips
            .iter()
            .filter(|(_, c)| copied.clip_ids.contains(&c.id))
            .map(|(_, c)| c.start_us)
            .min()
        else {
            return rejected(Reason::ClipNotFound);
        };
        let shift = self.at_us - anchor;
        if copied.clips.iter().any(|(_, c)| c.start_us + shift < 0) {
            return rejected(Reason::OutOfRange);
        }
        let mut ids: HashMap<&str, String> = HashMap::new();
        for id in &copied.clip_ids {
            ids.entry(id.as_str()).or_insert_with(|| self.new_id.next());
        }
        for (_, clip) in &copied.clips {
            ids.entry(clip.id.as_str())
                .or_insert_with(|| self.new_id.next());
        }
        // The new layer made for each layer that is gone, so its clips stay together.
        let mut made_for: HashMap<&str, String> = HashMap::new();
        let mut edited = project.clone();
        for (layer_id, clip) in &copied.clips {
            let placed = Clip {
                id: ids[clip.id.as_str()].clone(),
                start_us: clip.start_us + shift,
                ..clip.clone()
            };
            let own_id = made_for.get(layer_id.as_str()).unwrap_or(layer_id);
            let own = edited.layers.iter().position(|l| &l.id == own_id);
            let free = own.and_then(|i| {
                edited.layers[i..]
                    .iter()
                    .find(|l| !l.locked && !l.clips.iter().any(|c| c.overlaps(&placed)))
                    .map(|l| l.id.clone())
            });
            let target = match free {
                Some(id) => LayerTarget::Existing(id),
                None => {
                    let layer = self.new_id.next();
                    if own.is_none() {
                        made_for.insert(layer_id, layer.clone());
                    }
                    LayerTarget::NewOnTop(layer)
                }
            };
            edited = AddClip::new(placed, target).apply(&edited)?;
        }
        for group in &copied.links {
            let group_ids = group.iter().map(|id| ids[id.as_str()].clone()).collect();
            edited = edited.add_link(self.new_id.next(), group_ids);
        }
        edited
            .transcripts
            .extend(copied.transcripts.iter().map(|t| {
                Arc::new(Transcript {
                    clip_id: ids[t.clip_id.as_str()].clone(),
                    ..t.clone()
                })
            }));
        // Not `with_asset`: for media the project has, that would put the copy's link back.
        for media in &copied.media {
            if edited.asset(&media.id).is_none() {
                edited.media.push(media.clone());
            }
        }
        Ok(edited)
    }
}
