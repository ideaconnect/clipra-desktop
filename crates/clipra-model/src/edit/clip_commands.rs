//! Clip commands (#15). New clips, layers and link groups get ids from [`NewId`], so tests can
//! predict them; the editor uses random ids.
//!
//! Ported from the mobile `edit/ClipCommands.kt`.

use std::cell::LazyCell;
use std::cmp::Reverse;
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::captions::CaptionSpec;
use crate::clip::{
    Animation, AudioSettings, BlendMode, Clip, ClipType, Keyframed, MediaRef, Speed, Transform,
    VoiceCleanup,
};
use crate::edit::caption_commands::SpokenWords;
use crate::edit::edit_command::{EditCommand, EditRejected, LayerTarget, NewId, Reason, rejected};
use crate::edit::layer_commands::AddClip;
use crate::edit::links::{Stretch, id_set, is_scene};
use crate::kotlin::{coerce_in, round_to_long};
use crate::project::{CaptionOptions, MediaKind, Project, Transcript, Word};
use crate::speed_curve::SpeedCurve;

/// The shortest a clip can get by trimming or splitting: about one frame at 30 fps.
pub const MIN_CLIP_US: i64 = 33_334;

/// How far past its media's start or end a trim can come out and still mean that end: a speed
/// and the window of a ramp round by microseconds. A window with only an `f32`'s digits, from a
/// file saved before #301, can round by more than this. Also how far apart the media of two clips
/// in step can be ([`plays_in_step`]).
const ROUNDING_US: i64 = 1_000;

/// A random id for clips, layers and link groups: a version 4 UUID, as the mobile app makes
/// them. The randomness is the standard library's (the keys of its hash maps), so the model
/// needs no dependency for it.
pub fn random_id() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let half = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(count);
        hasher.write_u64(salt);
        hasher.finish()
    };
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&half(0).to_be_bytes());
    bytes[8..].copy_from_slice(&half(1).to_be_bytes());
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Which edge a trim moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Edge {
    Start,
    End,
}

impl Clip {
    /// The clip cut down to what plays from `from_us` to `to_us` of it (offsets from its start):
    /// its media and its window of a speed ramp (#22), forwards or reversed. A part that plays to
    /// the end of the clip ends with the clip's own media: length times speed can be a microsecond
    /// off it, which would part the clips behind it at the next speed (#283). Stills have no media
    /// to cut.
    pub(crate) fn played(&self, from_us: i64, to_us: i64) -> Clip {
        let mut clip = self.clone();
        clip.duration_us = to_us - from_us;
        let Some(media) = &self.source else {
            return clip;
        };
        if self.speed.rate <= 0.0 && self.speed.ramp.is_none() {
            return clip;
        }
        let span = media.out_point_us - media.in_point_us;
        let from = SpeedCurve::forward_offset(&self.speed, span, from_us);
        // A clip kept at the least length can be longer than its media: a part past the end of that
        // has none of it.
        let to = if to_us == self.duration_us && from < span {
            span
        } else {
            SpeedCurve::forward_offset(&self.speed, span, to_us)
        };
        let cut = if self.speed.reverse {
            MediaRef {
                in_point_us: media.out_point_us - to,
                out_point_us: media.out_point_us - from,
                ..media.clone()
            }
        } else {
            MediaRef {
                in_point_us: media.in_point_us + from,
                out_point_us: media.in_point_us + to,
                ..media.clone()
            }
        };
        clip.source = Some(cut);
        clip.speed = SpeedCurve::window(&self.speed, span, from, to);
        clip
    }

    /// Shares a clip's two ends out between the `left` and `right` part of a cut inside it, both
    /// still holding the whole clip's fades and animation (#33, #275): the fade in and the
    /// animation in stay at the start, the fade out and the animation out at the end, and a loop
    /// stays on both. A fade longer than its part lasts the whole part, as [`SetAudio`] fits it.
    pub(crate) fn share_ends(left: &mut Clip, right: &mut Clip) {
        left.audio.fade_in_us = left.audio.fade_in_us.min(left.duration_us);
        left.audio.fade_out_us = 0;
        right.audio.fade_in_us = 0;
        right.audio.fade_out_us = right.audio.fade_out_us.min(right.duration_us);
        left.animation = left
            .animation
            .take()
            .map(|a| Animation {
                exit: None,
                exit_us: None,
                ..a
            })
            .filter(|a| !a.is_empty());
        right.animation = right
            .animation
            .take()
            .map(|a| Animation {
                enter: None,
                enter_us: None,
                ..a
            })
            .filter(|a| !a.is_empty());
    }
}

/// Splits a clip at `at_us` into two, and its linked partners with it. The right parts get new
/// ids and a new link group of their own. Partners across the cut are cut too; one the cut
/// misses goes with the part it mostly plays in, so a caption after the cut moves and goes with
/// the right part (#147). A caption part left without words goes. Of each clip cut, the left
/// part keeps the fade in and the animation in, and the right one the fade out and the animation
/// out (#275).
#[derive(Clone, Debug)]
pub struct SplitClip {
    pub clip_id: String,
    pub at_us: i64,
    pub new_id: NewId,
}

impl SplitClip {
    pub fn new(clip_id: impl Into<String>, at_us: i64) -> Self {
        Self {
            clip_id: clip_id.into(),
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

    fn split_at(clip: &Clip, at_us: i64, right_id: String) -> (Clip, Clip) {
        // A caption's words are timed from its start: each part keeps its own (#45).
        let cut = at_us - clip.start_us;
        let mut left = clip.played(0, cut);
        if let Some(c) = &mut left.caption {
            c.words.retain(|w| w.start_us < cut);
        }
        // Both parts keep every keyframe (#21), so the animation goes on where it was.
        let mut right = clip
            .played(cut, clip.duration_us)
            .with_keyframes_shifted(-cut);
        right.id = right_id;
        right.start_us = at_us;
        Clip::share_ends(&mut left, &mut right);
        if let Some(c) = &mut right.caption {
            c.words.retain(|w| w.start_us >= cut);
            for w in &mut c.words {
                w.start_us -= cut;
                w.end_us -= cut;
            }
        }
        (left, right)
    }
}

impl SplitClip {
    /// Whether `clip` can be split at `at_us`: at least [`MIN_CLIP_US`] of it on each side.
    pub fn can_split(clip: &Clip, at_us: i64) -> bool {
        at_us - clip.start_us >= MIN_CLIP_US && clip.end_us() - at_us >= MIN_CLIP_US
    }

    /// Splits `pieces` at `at_us` into `edited`, each on its own layer, and links their right
    /// parts in one new group (#147):
    ///
    /// 1. A clip linked to a piece that the cut misses (one [`Self::can_split`] refuses at
    ///    `at_us`) is not cut. It goes with the part it mostly plays in: when its middle is at or
    ///    after `at_us`, it leaves every link group that holds a piece and joins the right parts'
    ///    group. A group left with one clip goes.
    /// 2. A caption part left without words (the time a caption stays up after its last word)
    ///    has nothing to show, and goes.
    fn split_together(
        project: &Project,
        mut edited: Project,
        pieces: &[&Clip],
        at_us: i64,
        new_id: &NewId,
    ) -> Result<Project, EditRejected> {
        let mut right_ids = Vec::new();
        let mut wordless = HashSet::new();
        for piece in pieces {
            let piece_layer = project.clip_with_layer(&piece.id)?.0.require_unlocked()?;
            let (left, right) = Self::split_at(piece, at_us, new_id.next());
            edited = edited
                .replace_clip(&left)
                .with_clip_on(&piece_layer.id, &right)?;
            // The transcript is in media time, so the right part keeps the same one (#44).
            if let Some(transcript) = project.transcripts.iter().find(|t| t.clip_id == piece.id) {
                edited.transcripts.push(Arc::new(Transcript {
                    clip_id: right.id.clone(),
                    ..Transcript::clone(transcript)
                }));
            }
            for part in [&left, &right] {
                if part.caption.as_ref().is_some_and(|c| c.words.is_empty()) {
                    wordless.insert(part.id.clone());
                }
            }
            right_ids.push(right.id);
        }
        // Missed by the cut and mostly after it: its middle is there.
        let mut after: Vec<String> = Vec::new();
        for piece in pieces {
            for id in project.linked_partners(&piece.id) {
                if let Some((_, c)) = project.find_clip(&id)
                    && !Self::can_split(c, at_us)
                    && c.start_us + c.end_us() >= 2 * at_us
                    && !after.contains(&id)
                {
                    after.push(id);
                }
            }
        }
        if !after.is_empty() {
            for group in &mut edited.links {
                if pieces.iter().any(|p| group.clip_ids.contains(&p.id))
                    && group.clip_ids.iter().any(|id| after.contains(id))
                {
                    Arc::make_mut(group)
                        .clip_ids
                        .retain(|id| !after.contains(id));
                }
            }
            edited.links.retain(|g| g.clip_ids.len() > 1);
        }
        right_ids.extend(after);
        if right_ids.len() > 1 {
            edited = edited.add_link(new_id.next(), right_ids);
        }
        if wordless.is_empty() {
            Ok(edited)
        } else {
            edited.remove_clips(&wordless)
        }
    }
}

impl EditCommand for SplitClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let at_us = self.at_us;
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if !Self::can_split(clip, at_us) {
            return rejected(Reason::OutOfRange);
        }
        let partners = project.linked_partners(&self.clip_id);
        let pieces: Vec<&Clip> = std::iter::once(clip)
            .chain(
                partners
                    .iter()
                    .filter_map(|id| project.find_clip(id).map(|(_, c)| c))
                    .filter(|c| Self::can_split(c, at_us)),
            )
            .collect();
        Self::split_together(project, project.clone(), &pieces, at_us, &self.new_id)
    }
}

/// Splits several clips at one time as one undo step: the agent's `split_clip` without
/// `clip_id` (#139).
///
/// 1. Every id must be a clip on an unlocked layer that [`SplitClip`] can split at `at_us`,
///    checked before anything is split; otherwise the whole edit is refused, as `SplitClip`
///    refuses it.
/// 2. Each clip is split with every clip linked to it that can be split at `at_us`, directly or
///    through another such clip, and their right parts get one new link group; a clip linked to
///    one of the split pieces that the time misses goes with the part it mostly plays in, as
///    [`SplitClip`] does (#147). A clip an earlier id already took (linked to it, or given
///    twice) is skipped, so the result does not depend on the order of the ids. `AllOf` of
///    `SplitClip` refuses the partner an earlier split has already cut, and skipping that
///    partner is not enough: a caption linked to a detached sound (not to its video) would be
///    split alone when the video comes first.
#[derive(Clone, Debug)]
pub struct SplitClips {
    pub clip_ids: Vec<String>,
    pub at_us: i64,
    pub new_id: NewId,
}

impl SplitClips {
    pub fn new(clip_ids: Vec<String>, at_us: i64) -> Self {
        Self {
            clip_ids,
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

impl EditCommand for SplitClips {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let at_us = self.at_us;
        for id in &self.clip_ids {
            let (layer, clip) = project.clip_with_layer(id)?;
            layer.require_unlocked()?;
            if !SplitClip::can_split(clip, at_us) {
                return rejected(Reason::OutOfRange);
            }
        }
        let mut edited = project.clone();
        let mut taken: HashSet<String> = HashSet::new();
        for id in &self.clip_ids {
            if taken.contains(id) {
                continue;
            }
            // The clip and every clip linked to it that can be split here, directly or through
            // another one.
            let mut pieces: Vec<&Clip> = vec![project.clip_with_layer(id)?.1];
            let mut next = 0;
            while next < pieces.len() {
                for partner in project.linked_partners(&pieces[next].id) {
                    if let Some((_, c)) = project.find_clip(&partner)
                        && SplitClip::can_split(c, at_us)
                        && !pieces.iter().any(|p| p.id == c.id)
                    {
                        pieces.push(c);
                    }
                }
                next += 1;
            }
            taken.extend(pieces.iter().map(|p| p.id.clone()));
            edited = SplitClip::split_together(project, edited, &pieces, at_us, &self.new_id)?;
        }
        Ok(edited)
    }
}

/// Deletes a clip and everything linked to it, as far as the links reach (#208). With `ripple`
/// (on by default in the editor), the clips after it on its layer close the gap, and everything
/// linked to them moves with them. A caption goes alone and never ripples: its source and the
/// other captions stay on their words (#179).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteClip {
    pub clip_id: String,
    pub ripple: bool,
}

impl DeleteClip {
    pub fn new(clip_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
            ripple: true,
        }
    }
}

impl EditCommand for DeleteClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if clip.r#type == ClipType::Caption {
            return project
                .clone()
                .remove_clips(&HashSet::from([self.clip_id.clone()]));
        }
        let mut gone = id_set(&project.taken_along(clip));
        gone.insert(self.clip_id.clone());
        let removed = project.clone().remove_clips(&gone)?;
        if !self.ripple {
            return Ok(removed);
        }
        let later: Vec<String> = removed
            .layer(&layer.id)?
            .clips
            .iter()
            .filter(|c| c.start_us >= clip.end_us())
            .map(|c| c.id.clone())
            .collect();
        let mut with_partners = id_set(&later);
        for id in &later {
            with_partners.extend(removed.linked_chain(id));
        }
        removed.shift_clips(&with_partners, -clip.duration_us)
    }
}

/// Deletes several clips as one undo step: Ctrl+A then Delete, Backspace, Ctrl+X and the clip
/// menu's Cut and Delete, and the agent's `delete_clips`.
///
/// 1. An id the project does not hold refuses the whole edit with [`Reason::ClipNotFound`],
///    checked before anything is deleted.
/// 2. The clips go latest start first, with a stable sort, so clips that start together keep
///    the order given. Deleting them in the order given (and skipping an id an earlier delete
///    already took) is not enough: with ripple on, an earlier clip's gap can move a later one's
///    linked partner onto another clip before its own turn comes, and the whole edit is refused.
///    Taking the latest start first avoids that.
/// 3. A clip an earlier delete of this command already removed (linked to another clip, or an
///    id given twice) is skipped; every other one gets [`DeleteClip`] with `ripple`, unchanged:
///    everything linked to it, as far as the links reach, goes with it, and with ripple on it
///    closes its own gap on its own layer. Since a skipped clip went with its whole chain, the
///    clips removed don't depend on which of them comes first (#208).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteClips {
    pub clip_ids: Vec<String>,
    pub ripple: bool,
}

impl EditCommand for DeleteClips {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut order = Vec::new();
        for id in &self.clip_ids {
            let (_, clip) = project.clip_with_layer(id)?;
            order.push((clip.start_us, id));
        }
        // Latest start first; a stable sort keeps the given order for clips that start together.
        order.sort_by_key(|(start, _)| std::cmp::Reverse(*start));
        let mut edited = project.clone();
        for (_, id) in order {
            // An earlier delete of this command already took it: a linked clip, or an id given
            // twice.
            if edited.find_clip(id).is_none() {
                continue;
            }
            edited = DeleteClip {
                clip_id: id.clone(),
                ripple: self.ripple,
            }
            .apply(&edited)?;
        }
        Ok(edited)
    }
}

/// Duplicates a clip right after itself on its layer, or, when that space is taken, at the same
/// time on a new layer above the top one.
#[derive(Clone, Debug)]
pub struct DuplicateClip {
    pub clip_id: String,
    pub new_id: NewId,
}

impl DuplicateClip {
    pub fn new(clip_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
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

impl EditCommand for DuplicateClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let after = Clip {
            id: self.new_id.next(),
            start_us: clip.end_us(),
            ..clip.clone()
        };
        match project.clone().with_clip_on(&layer.id, &after) {
            Ok(edited) => Ok(edited),
            Err(_) => AddClip::new(
                Clip {
                    start_us: clip.start_us,
                    ..after
                },
                LayerTarget::NewOnTop(self.new_id.next()),
            )
            .apply(project),
        }
    }
}

/// Moves a clip's start or end edge to `to_us` on the timeline, taking or giving back source
/// media. A video or sound clip can't reach past its media; no clip gets shorter than
/// [`MIN_CLIP_US`] or overlaps its neighbours. A caption keeps each word where it is said, by
/// the rule [`SplitClip`] uses, and a trim that would take its last word is refused (#253).
/// On a speed ramp the clip gets the media the ramp plays there, and an edge up to a millisecond
/// past the media's end lands on it (#291).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrimClip {
    pub clip_id: String,
    pub edge: Edge,
    pub to_us: i64,
}

impl TrimClip {
    pub fn new(clip_id: impl Into<String>, edge: Edge, to_us: i64) -> Self {
        Self {
            clip_id: clip_id.into(),
            edge,
            to_us,
        }
    }
}

impl EditCommand for TrimClip {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let start = if self.edge == Edge::Start {
            self.to_us
        } else {
            clip.start_us
        };
        let end = if self.edge == Edge::End {
            self.to_us
        } else {
            clip.end_us()
        };
        if start < 0 || end - start < MIN_CLIP_US {
            return rejected(Reason::OutOfRange);
        }
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id));
        // Keyframes stay where they are on the timeline (#21); the media and any ramp follow the
        // edge (#22).
        let mut keyed = clip.clone().with_keyframes_shifted(clip.start_us - start);
        // A caption's words are timed from its start: each moves by the same distance, and only
        // the words `split_at` would keep in the part between the new edges stay (#253, the
        // phone's #412).
        if let Some(c) = &mut keyed.caption {
            let had_words = !c.words.is_empty();
            for w in &mut c.words {
                w.start_us += clip.start_us - start;
                w.end_us += clip.start_us - start;
            }
            c.words
                .retain(|w| w.start_us >= 0 && w.start_us < end - start);
            if had_words && c.words.is_empty() {
                return rejected(Reason::OutOfRange);
            }
        }
        let trimmed = match asset {
            // A still has no source length to respect.
            Some(asset) if asset.kind != MediaKind::Photo => {
                let mut played = keyed.played(start - clip.start_us, end - clip.start_us);
                let media = played.source.as_mut().expect("a clip with media");
                if media.in_point_us < -ROUNDING_US
                    || media.out_point_us > asset.duration_us + ROUNDING_US
                {
                    return rejected(Reason::OutOfRange);
                }
                // What is cut off the media leaves the clip's window of a ramp too (#301).
                let span = media.out_point_us - media.in_point_us;
                let head = (-media.in_point_us).max(0);
                let tail = (media.out_point_us - asset.duration_us).max(0);
                media.in_point_us += head;
                media.out_point_us -= tail;
                // A reversed clip plays its media from the end.
                let (before, after) = if played.speed.reverse {
                    (tail, head)
                } else {
                    (head, tail)
                };
                played.speed = SpeedCurve::window(&played.speed, span, before, span - after);
                played.start_us = start;
                played
            }
            _ => Clip {
                start_us: start,
                duration_us: end - start,
                ..keyed
            },
        };
        project.clone().with_clip_on(&layer.id, &trimmed)
    }
}

/// Holds the frame at `at_us` for `duration_us`: cuts the clip there as [`SplitClips`] cuts one
/// clip (its linked clips across the time and theirs, the transcript, the way in kept on the
/// left part and the way out on the right) and inserts a still of that frame (speed 0, no way in
/// or out). The right parts, the rest of the clip's layer and of an in-step detached sound's
/// layer, and everything linked to them, as far as the links reach, move later (#149, #208).
/// Refused where Split is.
#[derive(Clone, Debug)]
pub struct FreezeFrame {
    pub clip_id: String,
    pub at_us: i64,
    pub duration_us: i64,
    pub new_id: NewId,
}

impl FreezeFrame {
    /// A freeze of the frame at `at_us` for 2 s.
    pub fn new(clip_id: impl Into<String>, at_us: i64) -> Self {
        Self {
            clip_id: clip_id.into(),
            at_us,
            duration_us: 2_000_000,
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

impl EditCommand for FreezeFrame {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (at_us, duration_us) = (self.at_us, self.duration_us);
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        // Where Split can't cut, the still would run into the clip itself.
        if clip.r#type != ClipType::Video || !SplitClip::can_split(clip, at_us) {
            return rejected(Reason::OutOfRange);
        }
        let cut = at_us - clip.start_us;
        // The frame on screen at the cut, at any speed, forwards or reversed (#22): backwards it is
        // the one that shows up to there (#446).
        let before = clip.played(0, cut).source;
        let frame = before
            .as_ref()
            .map(|b| {
                if clip.speed.plays_backwards() {
                    (b.in_point_us - SpeedCurve::BACKWARDS_US).max(0)
                } else if clip.speed.reverse {
                    b.in_point_us
                } else {
                    b.out_point_us
                }
            })
            .unwrap_or(0);
        // The detached sound (#41) holds still too: it is cut there and the rest of its layer
        // waits.
        let mut layer_ids = HashSet::from([layer.id.clone()]);
        for sound in project
            .in_step(clip)
            .iter()
            .filter(|c| c.r#type == ClipType::Audio)
        {
            layer_ids.insert(project.clip_with_layer(&sound.id)?.0.id.clone());
        }
        // Cut as Split cuts: linked clips across the time, the transcript, the way in and the fade
        // in on the left part, the way out and the fade out on the right; a detached sound's own
        // captions too (#149).
        let split = SplitClips {
            clip_ids: vec![self.clip_id.clone()],
            at_us,
            new_id: self.new_id.clone(),
        }
        .apply(project)?;
        // The right parts and what comes after them wait, with everything linked to them (#208).
        // Read the links after the split: the right parts' link group exists only there.
        let waiting: HashSet<String> = split
            .layers
            .iter()
            .filter(|l| layer_ids.contains(&l.id))
            .flat_map(|l| &l.clips)
            .filter(|c| c.start_us >= at_us)
            .map(|c| c.id.clone())
            .collect();
        let mut moving = waiting.clone();
        for id in &waiting {
            moving.extend(split.linked_chain(id));
        }
        let edited = split.shift_clips(&moving, duration_us)?;
        // The still holds the clip as it looks at the cut, and its steadied look: it is stabilized
        // over what the left part plays (#143), or over the first part when the clip is a still
        // already, since its own part is a single moment. It keeps a loop, as both parts do, but
        // neither comes in nor goes out, and has no fade (#275).
        let still = Clip {
            id: self.new_id.next(),
            start_us: at_us,
            duration_us,
            source: clip.source.as_ref().map(|s| MediaRef {
                in_point_us: frame,
                out_point_us: frame,
                ..s.clone()
            }),
            speed: Speed {
                rate: 0.0,
                ..Speed::default()
            },
            transform: Keyframed::new(clip.transform_at(cut)),
            opacity: Keyframed::new(clip.opacity_at(cut)),
            mask: clip.mask_at(cut),
            mask_keyframes: Vec::new(),
            audio: AudioSettings {
                fade_in_us: 0,
                fade_out_us: 0,
                ..clip.audio.clone()
            },
            animation: clip
                .animation
                .as_ref()
                .map(|a| Animation {
                    enter: None,
                    enter_us: None,
                    exit: None,
                    exit_us: None,
                    ..a.clone()
                })
                .filter(|a| !a.is_empty()),
            frozen_from: clip.frozen_from.clone().or(before),
            ..clip.clone()
        };
        edited.with_clip_on(&layer.id, &still)
    }
}

/// Detaches a video clip's sound onto its own audio clip, linked to the video, on the first free
/// layer above it (or a new layer on top). The video clip goes silent. The sound takes no
/// keyframes (#322): its transform and opacity keep their plain values. Refused for a clip with no
/// sound to take ([`Project::can_detach_audio`], #349).
#[derive(Clone, Debug)]
pub struct ExtractAudio {
    pub clip_id: String,
    pub new_id: NewId,
}

impl ExtractAudio {
    pub fn new(clip_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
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

impl EditCommand for ExtractAudio {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if !project.can_detach_audio(clip) {
            return rejected(Reason::OutOfRange);
        }
        let audio = Clip {
            id: self.new_id.next(),
            r#type: ClipType::Audio,
            effects: Vec::new(),
            transform: Keyframed::new(clip.transform.value),
            opacity: Keyframed::new(clip.opacity.value),
            mask: None,
            mask_keyframes: Vec::new(),
            color: None,
            stabilize: None,
            cutout: None,
            ..clip.clone()
        };
        let above = (project.layer_index_of(&layer.id) + 1) as usize;
        let free = project.layers.iter().skip(above).find(|candidate| {
            !candidate.locked && !candidate.clips.iter().any(|c| c.overlaps(&audio))
        });
        let target = match free {
            Some(l) => LayerTarget::Existing(l.id.clone()),
            None => LayerTarget::NewOnTop(self.new_id.next()),
        };
        let silent = Clip {
            audio: AudioSettings {
                volume: 0.0,
                ..clip.audio.clone()
            },
            ..clip.clone()
        };
        let ids = vec![clip.id.clone(), audio.id.clone()];
        Ok(AddClip::new(audio, target)
            .apply(&project.clone().replace_clip(&silent))?
            .add_link(self.new_id.next(), ids))
    }
}

/// Swaps a clip's media for `media_id`, keeping its place and length; a shorter video or sound
/// shortens the clip to fit. With other media the clip's transcript goes (the captions made from
/// it stay), and with another file or stretch its measured loudness goes; the loudness target
/// stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceMedia {
    pub clip_id: String,
    pub media_id: String,
}

impl ReplaceMedia {
    pub fn new(clip_id: impl Into<String>, media_id: impl Into<String>) -> Self {
        Self {
            clip_id: clip_id.into(),
            media_id: media_id.into(),
        }
    }
}

impl EditCommand for ReplaceMedia {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let Some(asset) = project.asset(&self.media_id) else {
            return rejected(Reason::ClipNotFound);
        };
        let r#type = match asset.kind {
            MediaKind::Video => ClipType::Video,
            MediaKind::Photo => ClipType::Photo,
            MediaKind::Audio => ClipType::Audio,
        };
        let length = if asset.kind == MediaKind::Photo {
            clip.duration_us
        } else {
            clip.duration_us.min(asset.duration_us)
        };
        let source = Some(MediaRef::new(
            self.media_id.clone(),
            0,
            if asset.kind == MediaKind::Photo {
                0
            } else {
                length
            },
        ));
        // A loudness measurement is of one file and one stretch of it.
        let mut audio = clip.audio.clone();
        if source != clip.source {
            audio.measured_lufs = None;
            audio.true_peak_db = None;
        }
        let replaced = Clip {
            r#type,
            duration_us: length,
            source,
            audio,
            speed: Speed::default(),
            // It plays the new media from its start: no longer a still (#143).
            frozen_from: None,
            // Stabilization (#54) is for video only.
            stabilize: clip.stabilize.filter(|_| r#type == ClipType::Video),
            ..clip.clone()
        };
        let mut edited = project.clone().replace_clip(&replaced);
        // The words are timed on the media, so they stay only with that media.
        if clip.source.as_ref().map(|s| &s.media_id) != Some(&self.media_id) {
            edited.transcripts.retain(|t| t.clip_id != self.clip_id);
        }
        Ok(edited)
    }
}

/// Sets where a clip sits in the frame (#19). At `at_us` (timeline time) on an animated clip, it
/// sets the keyframe there, adding one if needed (#21).
#[derive(Clone, Debug, PartialEq)]
pub struct SetTransform {
    pub clip_id: String,
    pub transform: Transform,
    pub at_us: Option<i64>,
}

impl SetTransform {
    pub fn new(clip_id: impl Into<String>, transform: Transform) -> Self {
        Self {
            clip_id: clip_id.into(),
            transform,
            at_us: None,
        }
    }

    /// The command setting the keyframe at `at_us` (timeline time) of an animated clip.
    pub fn at(self, at_us: i64) -> Self {
        Self {
            at_us: Some(at_us),
            ..self
        }
    }
}

impl EditCommand for SetTransform {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let keyed = match self.at_us {
            None => Keyframed {
                value: self.transform,
                ..clip.transform.clone()
            },
            Some(at_us) => clip.transform.set(at_us - clip.start_us, self.transform),
        };
        Ok(project.clone().replace_clip(&Clip {
            transform: keyed,
            ..clip.clone()
        }))
    }
}

/// Sets how a clip blends with the layers below it and its opacity, 0 to 1 (#20). At `at_us`
/// (timeline time) on an animated clip, the opacity goes into the keyframe there (#21).
#[derive(Clone, Debug, PartialEq)]
pub struct SetBlend {
    pub clip_id: String,
    pub blend: BlendMode,
    pub opacity: f32,
    pub at_us: Option<i64>,
}

impl SetBlend {
    pub fn new(clip_id: impl Into<String>, blend: BlendMode, opacity: f32) -> Self {
        Self {
            clip_id: clip_id.into(),
            blend,
            opacity,
            at_us: None,
        }
    }

    /// The command setting the keyframe at `at_us` (timeline time) of an animated clip.
    pub fn at(self, at_us: i64) -> Self {
        Self {
            at_us: Some(at_us),
            ..self
        }
    }
}

impl EditCommand for SetBlend {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let value = coerce_in(self.opacity, 0.0, 1.0);
        let keyed = match self.at_us {
            None => Keyframed {
                value,
                ..clip.opacity.clone()
            },
            Some(at_us) => clip.opacity.set(at_us - clip.start_us, value),
        };
        Ok(project.clone().replace_clip(&Clip {
            blend: self.blend,
            opacity: keyed,
            ..clip.clone()
        }))
    }
}

/// "Apply to all clips with speech" (#39): gives every video clip with sound on an unlocked layer
/// `cleanup`, or turns it off with `None`; one undo step. Sounds from the music picker are left
/// alone.
#[derive(Clone, Debug, PartialEq)]
pub struct ApplyVoiceCleanupToAll {
    pub cleanup: Option<VoiceCleanup>,
}

impl ApplyVoiceCleanupToAll {
    pub fn new(cleanup: Option<VoiceCleanup>) -> Self {
        Self { cleanup }
    }
}

impl EditCommand for ApplyVoiceCleanupToAll {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let fitted = self.cleanup.map(|c| VoiceCleanup {
            strength: coerce_in(c.strength, 0.0, 1.0),
            ..c
        });
        let mut edited = project.clone();
        for layer in &mut edited.layers {
            if layer.locked {
                continue;
            }
            for clip in &mut layer.clips {
                let has_audio = clip
                    .source
                    .as_ref()
                    .and_then(|s| project.asset(&s.media_id))
                    .is_some_and(|a| a.has_audio);
                if clip.r#type == ClipType::Video && has_audio {
                    Arc::make_mut(clip).audio.voice_cleanup = fitted;
                }
            }
        }
        Ok(edited)
    }
}

/// Sets a clip's volume (0 to 2), fades and other sound settings (#36).
#[derive(Clone, Debug, PartialEq)]
pub struct SetAudio {
    pub clip_id: String,
    pub audio: AudioSettings,
}

impl SetAudio {
    pub fn new(clip_id: impl Into<String>, audio: AudioSettings) -> Self {
        Self {
            clip_id: clip_id.into(),
            audio,
        }
    }
}

impl EditCommand for SetAudio {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let fitted = AudioSettings {
            volume: coerce_in(self.audio.volume, 0.0, 2.0),
            fade_in_us: self.audio.fade_in_us.clamp(0, clip.duration_us),
            fade_out_us: self.audio.fade_out_us.clamp(0, clip.duration_us),
            voice_cleanup: self.audio.voice_cleanup.map(|c| VoiceCleanup {
                strength: coerce_in(c.strength, 0.0, 1.0),
                ..c
            }),
            ..self.audio.clone()
        };
        Ok(project.clone().replace_clip(&Clip {
            audio: fitted,
            ..clip.clone()
        }))
    }
}

/// Stores Auto captions' result (#44): `transcripts` replace the ones of the same clips, and
/// `options` become the project's caption options. One undo step.
#[derive(Clone, Debug, PartialEq)]
pub struct SetTranscripts {
    pub transcripts: Vec<Transcript>,
    pub options: CaptionOptions,
}

impl SetTranscripts {
    pub fn new(transcripts: Vec<Transcript>, options: CaptionOptions) -> Self {
        Self {
            transcripts,
            options,
        }
    }
}

impl EditCommand for SetTranscripts {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let clips: HashSet<&str> = self
            .transcripts
            .iter()
            .map(|t| t.clip_id.as_str())
            .collect();
        let mut edited = project.clone();
        edited
            .transcripts
            .retain(|t| !clips.contains(t.clip_id.as_str()));
        edited
            .transcripts
            .extend(self.transcripts.iter().cloned().map(Arc::new));
        edited.caption_options = self.options;
        Ok(edited)
    }
}

/// Plays a clip at `speed` (#22): a constant speed or a ramp, forwards or reversed, with its
/// pitch kept. The clip's length follows from its media, and the clips after it on its layer
/// (with everything linked to them in their scenes, #208, #293) move to keep their places after it.
/// It is [`SetSpeeds`] with one clip.
#[derive(Clone, Debug, PartialEq)]
pub struct SetSpeed {
    pub clip_id: String,
    pub speed: Speed,
}

impl SetSpeed {
    pub fn new(clip_id: impl Into<String>, speed: Speed) -> Self {
        Self {
            clip_id: clip_id.into(),
            speed,
        }
    }
}

impl EditCommand for SetSpeed {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        SetSpeeds::new(vec![(self.clip_id.clone(), self.speed.clone())]).apply(project)
    }
}

/// Plays several clips, each at its own speed, as one undo step (#277): a speed picked with
/// several clips selected.
///
/// 1. An id the project does not hold refuses the whole edit with [`Reason::ClipNotFound`], and a
///    clip without moving pictures or sound with [`Reason::OutOfRange`]. A clip in step with one
///    given (its detached sound, or the video it came from) changes with it; when it is given too,
///    or an id is given twice, the first speed counts.
/// 2. Every clip gets its new speed and length before anything moves. Then the clips behind them
///    move once, with everything linked to them in their scenes (`Project::ripple`, #293). One
///    [`SetSpeed`] after the other is not enough: when the clips are on two layers, a linked pair
///    behind them moves once for each, or is pulled onto a clip that has not got shorter yet.
/// 3. A sound and its picture that play in sync and get the same speed stay in sync, also after a
///    J or an L cut (#278, `sounds_in_sync`): the picture keeps its place and the sound moves,
///    earlier or later. It starts earlier in the gap in front of it, and only for what is missing
///    there the picture waits. A ramp is the picture's, as if it changed alone, and the sound goes
///    on with it before and after the picture (#282). Where this would refuse the edit, the sounds
///    keep their starts, each with a ramp of its own.
/// 4. A gap in front of a clip doesn't hold back a picture that moves with it and is behind a
///    changed clip on its own layer (#283): the clip gives up that gap, so pictures that touch stay
///    so. Where this would refuse the edit, the gap stays.
/// 5. Reverse alone moves no picture and keeps every clip's length (#283), except for a sound on a
///    ramp that was trimmed apart from its picture: it plays another part of the ramp then, as its
///    lead comes last (#282). A sound still moves to stay in sync, with whatever is behind it, but
///    when a picture would have to move for that, every clip stays as long as it is and where it is,
///    also one that v1.1.0 left on top of another. Only where the captions have no place then, a
///    picture waits for its sound after all.
/// 6. The captions said in the clips go where their words play now: with the sounds that change,
///    or with the pictures where that would refuse the edit (`pictures_first`). When a link group
///    holds several scenes, a voice-over or music, each goes with the clip whose transcript has its
///    words (#296), or without one with the scene that plays most of it (#287,
///    `captions_said_in`). What of a caption is outside its sound goes with the picture the sound
///    is and stays in sync with (`retimed`).
/// 7. A clip that changes or moves on a locked layer refuses the whole edit with
///    [`Reason::LayerLocked`]. So do, with every clip in its new place, an overlap
///    ([`Reason::Overlap`]) and a start before 0 ([`Reason::OutOfRange`]).
/// 8. The keyframes of a changed clip (transform, opacity and mask) go where it plays their
///    pictures now (#312, `with_keyframes_retimed`), and a caption's own go with its words
///    (#338, `retimed`). On a ramp the values between two keyframes far apart are only near the
///    old ones.
#[derive(Clone, Debug, PartialEq)]
pub struct SetSpeeds {
    /// The clips' ids with their new speeds.
    pub speeds: Vec<(String, Speed)>,
}

impl SetSpeeds {
    pub fn new(speeds: Vec<(String, Speed)>) -> Self {
        Self { speeds }
    }
}

impl EditCommand for SetSpeeds {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let by_id = project.clips_by_id();
        let mut changed: HashMap<&str, Clip> = HashMap::new();
        // Whether the change is Reverse alone, by the clips given: a clip in step with one of
        // them takes its speed, a rounding off its own.
        let mut turned = true;
        for (id, speed) in &self.speeds {
            let (layer, clip) = project.clip_with_layer(id)?;
            layer.require_unlocked()?;
            if changed.contains_key(id.as_str()) {
                continue;
            }
            let (speed, duration_us) = fresh_speed(clip, speed)?;
            turned &= only_turned(clip, &speed);
            // A detached sound (#41), or the video it came from, keeps in step at the same speed.
            for piece in std::iter::once(clip).chain(project.in_step(clip)) {
                project.clip_with_layer(&piece.id)?.0.require_unlocked()?;
                changed.entry(&piece.id).or_insert_with(|| {
                    Clip {
                        speed: speed.clone(),
                        duration_us,
                        ..piece.clone()
                    }
                    .with_keyframes_retimed(piece)
                });
            }
        }
        // Every clip keeps its own place (#277), or the sounds keep their pictures' (#278).
        let alone: HashMap<&str, Stretch> = changed
            .iter()
            .map(|(&id, clip)| {
                let stretch = Stretch {
                    with: id,
                    start_us: 0,
                    end_us: clip.duration_us - by_id[id].duration_us,
                };
                (id, stretch)
            })
            .collect();
        // The clip each caption goes with. The second map puts those over a changed picture on it, and
        // leaves the others as in the first. Few changes need it, and it takes a while in a long talk.
        let spoken = SpokenWords::new(project, &by_id);
        let by_sound = captions_said_in(project, &by_id, &spoken, &changed, false);
        let by_picture = LazyCell::new(|| {
            let mut said_in = by_sound.clone();
            said_in.extend(captions_said_in(project, &by_id, &spoken, &changed, true));
            said_in
        });
        let first = turned && pictures_first(&by_id, &by_sound, |id| by_picture[id]);
        let edited = |changed: &HashMap<_, Clip>, stretches: &HashMap<_, _>, give_way: bool| {
            let said_by = |picture: bool| {
                let said_in = if picture { &*by_picture } else { &by_sound };
                let changed = changed.clone();
                with_speeds(
                    project, &by_id, &spoken, changed, said_in, stretches, give_way,
                )
            };
            said_by(first).or_else(|refused| said_by(!first).map_err(|_| refused))
        };
        let in_sync = sounds_in_sync(project, &by_id, &changed);
        let mut waits = None;
        if !in_sync.is_empty() {
            // These sounds get their pictures' ramps (#282), here only: where they keep their own
            // starts below, they keep their own ramps too.
            let (mut one_ramp, mut together) = (changed.clone(), alone.clone());
            for (id, (stretch, speed)) in in_sync {
                one_ramp.entry(id).and_modify(|sound| sound.speed = speed);
                together.insert(id, stretch);
            }
            for give_way in [true, false] {
                let Ok(synced) = edited(&one_ramp, &together, give_way) else {
                    continue;
                };
                // Reverse alone moves no picture (#283).
                if !turned || pictures_stay(project, &synced) {
                    return Ok(synced);
                }
                waits = waits.or(Some(synced));
            }
        }
        // A gap that is given up (#283) is no reason to refuse the edit. Nor is a caption without a
        // place where nothing moves: then a picture waits for its sound at Reverse too.
        edited(&changed, &alone, true)
            .or_else(|_| edited(&changed, &alone, false))
            .or_else(|refused| waits.ok_or(refused))
    }
}

/// Whether every picture of `before` still starts where it did.
fn pictures_stay(before: &Project, after: &Project) -> bool {
    let after = after.clips_by_id();
    let mut clips = before.layers.iter().flat_map(|l| &l.clips);
    clips.all(|c| !is_scene(c) || after[c.id.as_str()].start_us == c.start_us)
}

/// `project` with the clips of `changed`, which have their new speeds already, as long as
/// `stretches` makes them. Every clip goes where [`Project::ripple`] moves it (with `give_way`), and
/// a caption where the clip that `said_in` names for it plays its words.
fn with_speeds<'a>(
    project: &'a Project,
    by_id: &HashMap<&'a str, &'a Clip>,
    spoken: &SpokenWords,
    mut changed: HashMap<&'a str, Clip>,
    said_in: &HashMap<&'a str, &'a str>,
    stretches: &HashMap<&'a str, Stretch<'a>>,
    give_way: bool,
) -> Result<Project, EditRejected> {
    // Nothing moves then, and a clip on top of another is no reason to refuse the edit.
    let in_place = stretches
        .values()
        .all(|stretch| stretch.start_us == 0 && stretch.end_us == 0);
    let moves = if in_place {
        HashMap::new()
    } else {
        project.ripple(stretches, spoken, give_way)?
    };
    let new_start = |c: &Clip| c.start_us + moves.get(c.id.as_str()).copied().unwrap_or(0);
    for (id, clip) in &mut changed {
        let stretch = &stretches[id];
        clip.start_us = new_start(clip);
        clip.duration_us = by_id[id].duration_us + stretch.end_us - stretch.start_us;
    }
    let mut edited = project.clone();
    if in_place {
        for clip in changed.values() {
            edited = edited.replace_clip(clip);
        }
    }
    let placed: Vec<Clip> = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter_map(|clip| {
            let id = clip.id.as_str();
            if let Some(changed) = changed.get(id) {
                (!in_place).then(|| changed.clone())
            } else if let Some(source) = said_in.get(id) {
                let with = stretches[source].with;
                let with = if in_sync_throughout(by_id[with], by_id[source]) {
                    with
                } else {
                    source
                };
                Some(retimed(
                    clip,
                    (by_id[source], &changed[source]),
                    (by_id[with], &changed[with]),
                ))
            } else {
                let start_us = new_start(clip);
                (start_us != clip.start_us).then(|| Clip {
                    start_us,
                    ..Clip::clone(clip)
                })
            }
        })
        .collect();
    edited.place_clips(&placed)
}

/// The sounds of `changed` that play in sync with a picture linked to them and get the same speed
/// as it, with how they stay in sync (#278, [`stretch_in_sync`]) and the speed they do it at. A sound
/// under several such pictures goes with the one it plays under longest.
fn sounds_in_sync<'a>(
    project: &'a Project,
    by_id: &HashMap<&'a str, &'a Clip>,
    changed: &HashMap<&'a str, Clip>,
) -> HashMap<&'a str, (Stretch<'a>, Speed)> {
    let mut in_sync = HashMap::new();
    for (&id, sound) in changed {
        if sound.r#type != ClipType::Audio {
            continue;
        }
        let was = by_id[id];
        let longest = project
            .linked_partners(id)
            .iter()
            .filter_map(|partner| {
                let picture = by_id.get(partner.as_str()).copied()?;
                let new_picture = changed.get(partner.as_str())?;
                let together_us = together_us(picture, was);
                let synced = stretch_in_sync(picture, new_picture, was, &sound.speed)?;
                (together_us > 0).then_some((together_us, synced))
            })
            .min_by_key(|(together_us, _)| Reverse(*together_us));
        if let Some((_, synced)) = longest {
            in_sync.insert(id, synced);
        }
    }
    in_sync
}

/// How far apart a picture and its sound may play a moment and still count as in sync: more than
/// roundings make, and less than anybody notices.
pub(crate) const IN_SYNC_US: i64 = 1_000;

/// Whether `a` and `b` play `media_us` of their media at the same time.
fn in_sync_at(media_us: i64, a: &Clip, b: &Clip) -> bool {
    a.timeline_at(media_us)
        .zip(b.timeline_at(media_us))
        .is_some_and(|(a, b)| (a - b).abs() <= IN_SYNC_US)
}

/// Whether `a` and `b` play all the media they share at the same time: its first moment and its last
/// one. Two clips that got a speed each, one after the other, do so at one moment only.
fn in_sync_throughout(a: &Clip, b: &Clip) -> bool {
    let (Some(of_a), Some(of_b)) = (&a.source, &b.source) else {
        return false;
    };
    let from = of_a.in_point_us.max(of_b.in_point_us);
    let to = of_a.out_point_us.min(of_b.out_point_us);
    in_sync_at(from, a, b) && in_sync_at(to, a, b)
}

/// How `sound` stretches and stays in sync with `picture`, which gets to `new_picture` (#278), and
/// the speed it plays at then; `None` when they are not in sync before, or `new_speed` of the sound
/// is not the picture's.
///
/// The sound starts where it plays what the picture plays then, counted in media from the start of
/// the picture. The start is rounded up and the end to the nearest microsecond, so two sounds that
/// touched never need a microsecond more than there is, which would part their pictures, and a sound
/// still ends with its picture. On a ramp the end is counted from the picture's, which is rounded
/// already.
///
/// A ramp stays the picture's own, and the sound plays the part of it that belongs to its media
/// (#282). What it leads by and what it runs on for lie outside the picture, where the ramp goes on.
/// One ramp over both would take a slow motion away from a short scene under a long sound.
fn stretch_in_sync<'a>(
    picture: &'a Clip,
    new_picture: &Clip,
    sound: &Clip,
    new_speed: &Speed,
) -> Option<(Stretch<'a>, Speed)> {
    let (seen, heard) = (picture.source.as_ref()?, sound.source.as_ref()?);
    let speed = &new_picture.speed;
    if picture.r#type != ClipType::Video
        || seen.media_id != heard.media_id
        || !same_speed(speed, new_speed)
        || (speed.ramp.is_none() && speed.rate <= 0.0)
    {
        return None;
    }
    // Two clips in step stay so: placed by its media, the sound would start a rounding off.
    if plays_in_step(picture, sound) {
        let stretch = Stretch {
            with: &picture.id,
            start_us: 0,
            end_us: new_picture.duration_us - picture.duration_us,
        };
        return Some((stretch, speed.clone()));
    }
    // One moment tells: the out point they share, or else the later of their in points. Two clips
    // with a ramp each over its own length, as up to v1.1.0, can be in sync there and nowhere else.
    // The next ramp puts them right.
    let moment = if seen.out_point_us == heard.out_point_us {
        seen.out_point_us
    } else {
        seen.in_point_us.max(heard.in_point_us)
    };
    if !in_sync_at(moment, picture, sound) {
        return None;
    }
    // The media the sound plays, in playing order from where the picture starts.
    let from = if speed.reverse {
        seen.out_point_us - heard.out_point_us
    } else {
        heard.in_point_us - seen.in_point_us
    };
    let to = from + heard.out_point_us - heard.in_point_us;
    // The speed for it, and where the sound starts and ends then, from the start of the picture.
    let (speed, new_from, new_to) = if speed.ramp.is_some() {
        let span = seen.out_point_us - seen.in_point_us;
        let lasts = |from, to| SpeedCurve::window_duration(speed, span, from, to);
        let starts = if from < 0 {
            -lasts(from, 0)
        } else {
            lasts(0, from)
        };
        let runs_on_us = if to < span {
            -round_to_long(lasts(to, span))
        } else {
            round_to_long(lasts(span, to))
        };
        (
            SpeedCurve::window(speed, span, from, to),
            starts.ceil() as i64,
            new_picture.duration_us + runs_on_us,
        )
    } else {
        (
            speed.clone(),
            (from as f64 / speed.rate).ceil() as i64,
            round_to_long(to as f64 / speed.rate),
        )
    };
    let start_us = new_from - (sound.start_us - picture.start_us);
    // A sound that is only turned round keeps its length, as its picture does ([`fresh_speed`]).
    let end_us = if only_turned(sound, &speed) {
        start_us
    } else {
        new_to.max(new_from + MIN_CLIP_US) - (sound.end_us() - picture.start_us)
    };
    let stretch = Stretch {
        with: &picture.id,
        start_us,
        end_us,
    };
    Some((stretch, speed))
}

/// Whether `speed` is the one `clip` has, the same way round or the other one (Reverse).
fn only_turned(clip: &Clip, speed: &Speed) -> bool {
    let turned = Speed {
        reverse: speed.reverse,
        ..clip.speed.clone()
    };
    turned == *speed
}

/// Whether `a` and `b` are in step, as a picture and its detached sound are: the same start and
/// length, and the same media at the same speed. A length times a speed is rounded, so a trim back
/// and a split can leave their media some microseconds apart, and their parts of a ramp in the
/// last digits (#298): up to [`ROUNDING_US`] and a thousandth of the ramp count as the same.
pub(crate) fn plays_in_step(a: &Clip, b: &Clip) -> bool {
    let (Some(of_a), Some(of_b)) = (&a.source, &b.source) else {
        return false;
    };
    let near = |a: i64, b: i64| (a - b).abs() <= ROUNDING_US;
    let near_on_ramp = |a: f64, b: f64| (a - b).abs() <= 0.001;
    let at_the_part_of_b = Speed {
        ramp_from: b.speed.ramp_from,
        ramp_to: b.speed.ramp_to,
        ..a.speed.clone()
    };
    a.start_us == b.start_us
        && a.duration_us == b.duration_us
        && of_a.media_id == of_b.media_id
        && near(of_a.in_point_us, of_b.in_point_us)
        && near(of_a.out_point_us, of_b.out_point_us)
        && at_the_part_of_b == b.speed
        && near_on_ramp(a.speed.ramp_from, b.speed.ramp_from)
        && near_on_ramp(a.speed.ramp_to, b.speed.ramp_to)
}

/// Whether `a` and `b` play media at the same speed: the same constant one or the same ramp, the
/// same way round. Which part of the ramp each plays, and in how many steps, doesn't count.
fn same_speed(a: &Speed, b: &Speed) -> bool {
    a.reverse == b.reverse
        && a.ramp == b.ramp
        && match (SpeedCurve::points(a), SpeedCurve::points(b)) {
            (None, None) => a.rate == b.rate,
            (a, b) => a == b,
        }
}

/// The speed `clip` gets when it is set to `speed`, and the clip's length at it. A clip that is
/// only turned round keeps its length: after a split that can be a microsecond off its media's.
fn fresh_speed(clip: &Clip, speed: &Speed) -> Result<(Speed, i64), EditRejected> {
    // Only moving pictures and sound have a speed.
    let Some(media) = clip
        .source
        .as_ref()
        .filter(|_| clip.r#type == ClipType::Video || clip.r#type == ClipType::Audio)
    else {
        return rejected(Reason::OutOfRange);
    };
    let span = media.out_point_us - media.in_point_us;
    if span <= 0 {
        return rejected(Reason::OutOfRange);
    }
    // A new ramp runs over the whole clip, in steps for its length.
    let fresh = if speed.ramp.is_none() {
        speed.clone()
    } else if speed.ramp != clip.speed.ramp {
        Speed {
            ramp_from: 0.0,
            ramp_to: 1.0,
            ramp_steps: SpeedCurve::steps_for(span),
            ..speed.clone()
        }
    } else if speed.ramp_from == 0.0 && speed.ramp_to == 1.0 {
        Speed {
            ramp_steps: SpeedCurve::steps_for(span),
            ..speed.clone()
        }
    } else {
        speed.clone()
    };
    let duration_us = if only_turned(clip, &fresh) {
        clip.duration_us
    } else {
        SpeedCurve::timeline_duration(&fresh, span).max(MIN_CLIP_US)
    };
    Ok((fresh, duration_us))
}

/// Whether the captions of clips that are only turned round go with their pictures first, and with
/// the sounds of `by_sound` only where that would refuse the edit (#283). `by_picture` tells the
/// clip a caption goes with then ([`captions_said_in`]). It makes a difference only where a sound is
/// not in sync with its picture afterwards.
///
/// At any other change the sounds come first, as they are what is heard. A caption made before a J
/// or L cut can be longer than its trimmed sound, though. Turned round with it, it would stick out
/// of its scene at the other end, over the captions there. The picture holds all of it, and the way
/// back forwards finds it where it was.
fn pictures_first<'a>(
    by_id: &HashMap<&'a str, &'a Clip>,
    by_sound: &HashMap<&'a str, &'a str>,
    by_picture: impl Fn(&str) -> &'a str,
) -> bool {
    by_sound.iter().any(|(id, source)| {
        let (caption, sound) = (by_id[id], by_id[source]);
        let sticks_out = caption.start_us < sound.start_us || caption.end_us() > sound.end_us();
        sticks_out && by_picture(id) != *source
    })
}

/// The file a clip plays.
pub(crate) fn media_of(clip: &Clip) -> Option<&str> {
    clip.source.as_ref().map(|s| s.media_id.as_str())
}

/// How long two clips play at the same time; below 0 when they don't.
pub(crate) fn together_us(a: &Clip, b: &Clip) -> i64 {
    a.end_us().min(b.end_us()) - a.start_us.max(b.start_us)
}

/// Whether `a` plays over the middle of `b`.
pub(crate) fn over_middle(a: &Clip, b: &Clip) -> bool {
    let middle_twice = b.start_us + b.end_us();
    2 * a.start_us <= middle_twice && middle_twice <= 2 * a.end_us()
}

/// Whether `a` and `b` are a picture and a sound of one scene (#287), whichever is which: they play
/// the same media, and one plays over the middle of the other, or none of the other `pictures` of
/// that media is as near to the sound. The lead of a J cut under the scene in front is no reason.
fn in_one_scene(a: &Clip, b: &Clip, pictures: &[&Clip]) -> bool {
    let (picture, sound) = match (a.r#type, b.r#type) {
        (ClipType::Video, ClipType::Audio) => (a, b),
        (ClipType::Audio, ClipType::Video) => (b, a),
        _ => return false,
    };
    let mut others = pictures
        .iter()
        .filter(|p| p.id != picture.id && media_of(p) == media_of(sound));
    media_of(picture) == media_of(sound)
        && (over_middle(a, b)
            || over_middle(b, a)
            || others.all(|p| together_us(p, sound) < together_us(picture, sound)))
}

/// The clip of `changed` that each caption linked to one of them is said in, by the caption's id
/// (#148): the clip's detached sound that the caption plays over, when that changes too, else the
/// clip itself. With `by_picture` only the pictures count, and a caption over none of them is left
/// out. When the clip has a detached sound that keeps its speed (after a J or L cut), a caption that
/// plays over no changed sound is left out: it stays with that sound.
///
/// A link group can hold several scenes (#287), a voice-over and music. A caption is said in the scene
/// of the linked clip whose transcript has its words, as `spoken` tells (#296), and no other clip takes
/// it along. Where no transcript has them, it is the scene whose picture or sound plays most of it,
/// though with a J cut the next scene's sound starts under it. Of two that play as much of it a sound
/// comes first, then the changed clip. Beside a video, a sound from a file of its own doesn't count
/// then: it can be music. While the group holds a sound that keeps its speed, a sound leaves the
/// captions that its picture is linked with too to that picture, unless it has their words: their
/// places don't tell which of the two they were made on.
fn captions_said_in<'a>(
    project: &'a Project,
    by_id: &HashMap<&'a str, &'a Clip>,
    spoken: &SpokenWords,
    changed: &HashMap<&'a str, Clip>,
    by_picture: bool,
) -> HashMap<&'a str, &'a str> {
    let changes = |c: &Clip| changed.contains_key(c.id.as_str());
    let mut said_in: HashMap<&str, &str> = HashMap::new();
    for clip in project.layers.iter().flat_map(|l| &l.clips) {
        if !changes(clip) {
            continue;
        }
        let partners = project.linked_partners(&clip.id);
        let partners = partners.iter().filter_map(|id| by_id.get(id.as_str()));
        // The clip comes first: of two that play as much of a caption, it is the one.
        let linked: Vec<&Clip> = std::iter::once(&&**clip).chain(partners).copied().collect();
        let of = |r#type| linked.iter().copied().filter(move |c| c.r#type == r#type);
        let pictures: Vec<&Clip> = of(ClipType::Video).collect();
        let in_scene = |c: &Clip| in_one_scene(c, clip, &pictures);
        // Music can be linked too, and it plays under every caption: beside a video, the place of a
        // sound from a file of its own says nothing (#296).
        let files: HashSet<_> = if pictures.is_empty() {
            HashSet::from([media_of(clip)])
        } else {
            pictures.iter().map(|c| media_of(c)).collect()
        };
        let sounds: Vec<&Clip> = of(ClipType::Audio)
            .filter(|c| files.contains(&media_of(c)))
            .collect();
        let (changing, keeping): (Vec<&Clip>, Vec<&Clip>) = sounds.iter().partition(|c| changes(c));
        let heard: Vec<&Clip> = changing.into_iter().filter(|c| in_scene(c)).collect();
        let own_sound_keeps = keeping.iter().any(|c| in_scene(c));
        // None for a picture: only a sound is in one scene with one.
        let own_pictures: Vec<&Clip> = pictures
            .iter()
            .copied()
            .filter(|c| !keeping.is_empty() && in_scene(c))
            .collect();
        let leaves = |caption: &Clip, speaker: Option<&Clip>| {
            own_sound_keeps
                || speaker.is_none_or(|c| c.id != clip.id)
                    && project.links.iter().any(|g| {
                        g.clip_ids.contains(&caption.id)
                            && own_pictures.iter().any(|p| g.clip_ids.contains(&p.id))
                    })
        };
        for caption in of(ClipType::Caption) {
            if said_in.contains_key(caption.id.as_str()) {
                continue;
            }
            // The words tell whose it is. Only the captions that the clip plays are looked up.
            let speaker = LazyCell::new(|| spoken.speaker(caption, &linked));
            let own = Some(&**clip).filter(|c| c.overlaps(caption) && !leaves(caption, *speaker));
            let source = if by_picture {
                own.filter(|c| is_scene(c))
            } else {
                heard.iter().copied().find(|c| c.overlaps(caption)).or(own)
            };
            let Some(source) = source else {
                continue;
            };
            // Without the words its place tells, and the sounds come first, as they are what is heard.
            let said_by = speaker.or_else(|| {
                let sources = sounds.iter().chain(&pictures).copied();
                sources.min_by_key(|c| Reverse(together_us(c, caption)))
            });
            if said_by.is_some_and(|c| c.id == clip.id || in_scene(c)) {
                said_in.insert(&caption.id, &source.id);
            }
        }
    }
    said_in
}

/// `caption` with every word and keyframe where the clip it is `said_in` plays the media it
/// played under it (#148, #338). `said_in` and `picture` are a clip before and after the change;
/// `picture` is the one that a sound is in sync with, before ([`in_sync_throughout`]) and after
/// ([`Stretch::with`]), or `said_in` once more. Where the clip keeps its speed and length, the
/// caption only moves as far as the clip does.
///
/// A caption made before a J or L cut can be longer than its trimmed sound. What is outside the sound
/// goes with the picture: that one still plays it, at a speed the sound's own end doesn't tell on a
/// ramp (#282). What is inside a clip stays inside it, for both: the clip's length times its speed
/// can be a microsecond off its media, and that microsecond would be on top of the next clip's
/// caption (#283).
fn retimed(caption: &Clip, said_in: (&Clip, &Clip), picture: (&Clip, &Clip)) -> Clip {
    let moved = |at_us: i64| -> i64 {
        let plays = |clip: &Clip| (clip.start_us..=clip.end_us()).contains(&at_us);
        let (before, after) = if plays(picture.0) && !plays(said_in.0) {
            picture
        } else {
            said_in
        };
        // Rounding alone would move words and keyframes, as an undo step.
        if after.speed == before.speed && after.duration_us == before.duration_us {
            return at_us + after.start_us - before.start_us;
        }
        let to_us = before
            .media_time_at(at_us - before.start_us)
            .and_then(|media| after.timeline_at(media))
            .unwrap_or(at_us);
        [said_in, picture]
            .into_iter()
            .filter(|(before, _)| plays(before))
            .fold(to_us, |us, (_, after)| {
                us.clamp(after.start_us, after.end_us())
            })
    };
    let a = moved(caption.start_us);
    let b = moved(caption.end_us());
    let start = a.min(b);
    let spec = caption.caption.as_ref().map(|spec| {
        let mut words: Vec<Word> = spec
            .words
            .iter()
            .map(|w| {
                let from = moved(caption.start_us + w.start_us);
                let to = moved(caption.start_us + w.end_us);
                Word {
                    start_us: from.min(to) - start,
                    end_us: from.max(to) - start,
                    ..w.clone()
                }
            })
            .collect();
        // A reversed clip says them last first.
        words.sort_by_key(|w| w.start_us);
        CaptionSpec {
            words,
            ..spec.clone()
        }
    });
    // A caption has no speed of its own: the clip it is said in tells which way round it plays.
    let turned = said_in.0.speed.reverse != said_in.1.speed.reverse;
    Clip {
        start_us: start,
        duration_us: (a.max(b) - start).max(1),
        caption: spec,
        ..caption.clone()
    }
    .with_keyframe_times(|time| moved(caption.start_us + time) - start, turned)
}

/// Animates a clip (#33): in, out and loop for pictures, in and out for text. `None`, or an
/// empty animation, takes it away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetAnimation {
    pub clip_id: String,
    pub animation: Option<Animation>,
}

impl SetAnimation {
    pub fn new(clip_id: impl Into<String>, animation: Option<Animation>) -> Self {
        Self {
            clip_id: clip_id.into(),
            animation,
        }
    }
}

impl EditCommand for SetAnimation {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        if clip.r#type == ClipType::Audio || clip.r#type == ClipType::Caption {
            return rejected(Reason::OutOfRange);
        }
        Ok(project.clone().replace_clip(&Clip {
            animation: self.animation.clone().filter(|a| !a.is_empty()),
            ..clip.clone()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_ids_are_version_4_uuids_and_differ() {
        let ids: Vec<String> = (0..100).map(|_| random_id()).collect();
        for id in &ids {
            let parts: Vec<&str> = id.split('-').collect();
            assert_eq!(
                vec![8, 4, 4, 4, 12],
                parts.iter().map(|p| p.len()).collect::<Vec<_>>()
            );
            assert!(id.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
            assert!(parts[2].starts_with('4'));
            assert!(matches!(
                parts[3].chars().next(),
                Some('8' | '9' | 'a' | 'b')
            ));
        }
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(ids.len(), unique.len());
    }
}
