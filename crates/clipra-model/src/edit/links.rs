//! Linked clips (a caption and its source, detached audio and its video) move and get cut
//! together. These helpers find a clip's partners and move clips together.
//!
//! Ported from the mobile `edit/Links.kt`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::clip::{Clip, ClipType};
use crate::edit::caption_commands::SpokenWords;
use crate::edit::clip_commands::{media_of, over_middle, plays_in_step, together_us};
use crate::edit::edit_command::{EditRejected, Reason, rejected};
use crate::project::{Layer, LinkGroup, Project};

impl Project {
    /// The other clips in `clip_id`'s link groups: a set, in the order the groups list them.
    pub fn linked_partners(&self, clip_id: &str) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::from([clip_id]);
        let mut partners: Vec<String> = Vec::new();
        for group in self
            .links
            .iter()
            .filter(|g| g.clip_ids.iter().any(|id| id == clip_id))
        {
            for id in &group.clip_ids {
                if seen.insert(id) {
                    partners.push(id.clone());
                }
            }
        }
        partners
    }

    /// Every clip reached from `clip_id` through [`Self::linked_partners`], chained as far as
    /// the links go, without `clip_id` itself (#208, the phone's #352): a caption linked to a
    /// detached sound, not to its video, is reached from the video through the sound. Breadth
    /// first, so the direct partners come first, in their order. Each link group is read once,
    /// so a source with hundreds of captions costs no more than its groups' length.
    pub fn linked_chain(&self, clip_id: &str) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::from([clip_id]);
        let mut chain: Vec<&str> = Vec::new();
        let mut read = vec![false; self.links.len()];
        let mut current = clip_id;
        let mut next = 0;
        loop {
            for (group, read) in self.links.iter().zip(read.iter_mut()) {
                if *read || !group.clip_ids.iter().any(|id| id == current) {
                    continue;
                }
                *read = true;
                for id in &group.clip_ids {
                    if seen.insert(id) {
                        chain.push(id);
                    }
                }
            }
            let Some(id) = chain.get(next) else { break };
            current = id;
            next += 1;
        }
        chain.into_iter().map(String::from).collect()
    }

    /// The clips that go with `clip` when it is deleted: everything linked to it, as far as the
    /// links reach ([`Self::linked_chain`], #208), or none for a caption, which goes alone
    /// (#179). Copy and Cut take the same clips along (#196).
    pub(crate) fn taken_along(&self, clip: &Clip) -> Vec<String> {
        if clip.r#type == ClipType::Caption {
            Vec::new()
        } else {
            self.linked_chain(&clip.id)
        }
    }

    /// `clip`'s detached sound, or the video a detached sound came from (#41): linked partners
    /// that play in step with it ([`plays_in_step`]: same start and length, and the same media at
    /// the same speed, to what a trim back and a split round). A speed change keeps them in step.
    /// Trims don't change what plays when, so a partner trimmed apart (a J or L cut) stays in sync
    /// but no longer counts as in step: it keeps its speed when `clip` alone changes, and stays in
    /// sync when both change at once ([`crate::edit::SetSpeeds`], #278).
    pub(crate) fn in_step(&self, clip: &Clip) -> Vec<&Clip> {
        let linked = id_set(&self.linked_partners(&clip.id));
        self.layers
            .iter()
            .flat_map(|l| &l.clips)
            .map(|c| &**c)
            .filter(|it| {
                (it.r#type == ClipType::Audio || it.r#type == ClipType::Video)
                    && plays_in_step(it, clip)
                    && linked.contains(&it.id)
            })
            .collect()
    }

    /// Every clip by its id.
    pub(crate) fn clips_by_id(&self) -> HashMap<&str, &Clip> {
        self.layers
            .iter()
            .flat_map(|l| &l.clips)
            .map(|c| (c.id.as_str(), &**c))
            .collect()
    }

    /// How far each clip moves when the clips of `changes` get longer or shorter (#277). A clip
    /// that is not in the result stays. Each move is the smallest one that keeps these rules:
    ///
    /// 1. On a layer, from its first changed clip on, a clip moves at least as far as the clip in
    ///    front of it, plus what that one grows: the gap between them never gets smaller, except
    ///    for a clip that gives way (below). A clip that lies on top of the one in front is not
    ///    behind it: only its links move it. When it changes too, nothing says where it belongs,
    ///    and the edit is refused.
    /// 2. The linked clips of one scene, as far as the links reach, move together, by the largest of
    ///    their moves. A changed clip among them parts them: what it grows goes between the clips
    ///    behind it ([`plays_after`]) and the others.
    /// 3. A clip that neither rule moves goes with the linked clips of its scene when it is
    ///    unchanged, and keeps its start when it is changed.
    ///
    /// A scene is a picture with the linked clips that play with it, or a sound with them where no
    /// picture is linked ([`scenes`]). One link group can hold several (#293): each moves on its own,
    /// as if it were linked alone.
    ///
    /// A sound that stays in sync with its picture ([`Stretch::with`], #278) moves with that one,
    /// and by [`Stretch::start_us`] besides. So it is where its picture is for rule 2, and does
    /// not part the clips itself. To start earlier it uses the gap in front of it. What is missing
    /// there, down to 0 s for the first clip of a layer, rule 1 adds to its move: its picture
    /// waits for it, with everything linked to it in its scene. When it starts later, that comes
    /// off its move only when its picture is led: otherwise it would pull the picture forward.
    ///
    /// With `give_way`, a gap on another layer doesn't hold a picture back (#283). A picture
    /// ([`is_scene`]) is led when a changed clip is in front of it on its own layer: that layer
    /// says where it goes. The clips that rule 2 moves with it give way: they give up the gap in
    /// front of them, and only must not land on the clip there ([`Self::giving_way`]).
    pub(crate) fn ripple<'a>(
        &'a self,
        changes: &HashMap<&'a str, Stretch<'a>>,
        spoken: &SpokenWords,
        give_way: bool,
    ) -> Result<HashMap<&'a str, i64>, EditRejected> {
        let by_id = self.clips_by_id();
        let scenes = self.linked_parts(changes, &by_id, spoken);
        let led = self.behind_a_change(changes);
        let giving_way = if give_way {
            self.giving_way(&scenes, &led)
        } else {
            HashSet::new()
        };
        // Rule 1. `pushed` are the clips it moves.
        let mut pushes: Vec<Push> = Vec::new();
        let mut pushed: HashSet<&str> = HashSet::new();
        for layer in &self.layers {
            let unchanged = |c: &&Arc<Clip>| !changes.contains_key(c.id.as_str());
            let first = layer.clips.iter().take_while(unchanged).count();
            let (still, rest) = layer.clips.split_at(first);
            let mut in_front = still
                .last()
                .map(|c| Run::new(std::slice::from_ref(c), changes));
            let runs = rest.chunk_by(|a, b| place_of(&a.id, changes) == place_of(&b.id, changes));
            for (i, clips) in runs.enumerate() {
                let run = Run::new(clips, changes);
                let gap_us = run.start_us - in_front.as_ref().map_or(0, |front| front.end_us);
                let missing_us = (-run.later_us - gap_us).max(0);
                if i > 0 && gap_us < 0 {
                    // On top of it, as v1.1.0 could leave a clip linked to those behind a slowed
                    // one. If each pushed the other, neither would have a start to move from.
                    if changes.contains_key(run.id) {
                        return rejected(Reason::Overlap);
                    }
                    continue;
                }
                // Nothing in front of the first changed clip pushes it: only a sound without
                // enough room there has to wait.
                if i > 0 || (gap_us >= 0 && missing_us > 0) {
                    let grown_us = in_front.as_ref().map_or(0, |front| front.grown_us);
                    let more_us = if i > 0 && giving_way.contains(run.id) {
                        grown_us - gap_us - run.later_us
                    } else if led.contains(place_of(run.id, changes)) {
                        grown_us - run.later_us.max(0) + missing_us
                    } else {
                        grown_us + missing_us
                    };
                    pushes.push(Push {
                        leaders: in_front.iter().map(|front| front.id).collect(),
                        followers: vec![run.id],
                        more_us,
                    });
                    pushed.insert(run.id);
                }
                in_front = Some(run);
            }
        }
        // Rules 2 and 3, for every scene of linked clips with one that rule 1 moves.
        for parts in &scenes {
            let mut leading: Vec<&str> = Vec::new();
            let mut left: Vec<&str> = Vec::new();
            for part in parts {
                let ids = part.iter().map(|c| c.id.as_str());
                let leaders: Vec<&str> = ids.clone().filter(|id| pushed.contains(id)).collect();
                if leaders.is_empty() {
                    left.extend(ids.filter(|id| !changes.contains_key(id)));
                } else {
                    leading.extend(&leaders);
                    pushes.push(Push {
                        leaders,
                        followers: ids.collect(),
                        more_us: 0,
                    });
                }
            }
            if leading.is_empty() {
                continue;
            }
            pushes.push(Push {
                leaders: leading,
                followers: left,
                more_us: 0,
            });
        }
        // The clips that follow nothing keep their start: changed ones, and one in front of the
        // first changed clip of its layer. The other moves come from theirs: each round takes
        // them at least one push further.
        let followers: HashSet<&str> = pushes.iter().flat_map(|p| &p.followers).copied().collect();
        let mut moves: HashMap<&str, i64> = pushes
            .iter()
            .flat_map(|p| &p.leaders)
            .chain(changes.keys())
            .filter(|id| !followers.contains(*id))
            .map(|id| (*id, 0))
            .collect();
        for _ in 0..=by_id.len() {
            let mut settled = true;
            for push in &pushes {
                let furthest = if push.leaders.is_empty() {
                    Some(0)
                } else {
                    let known = push.leaders.iter().filter_map(|id| moves.get(id));
                    known.max().copied()
                };
                let Some(by) = furthest.map(|us| us + push.more_us) else {
                    continue;
                };
                for id in &push.followers {
                    if moves.get(id).is_none_or(|us| *us < by) {
                        moves.insert(id, by);
                        settled = false;
                    }
                }
            }
            if settled {
                for (id, change) in changes {
                    *moves.entry(id).or_insert(0) += change.start_us;
                }
                return Ok(moves);
            }
        }
        // Links that cross around a clip that gets longer push each other on without end: no
        // places keep the rules.
        rejected(Reason::Overlap)
    }

    /// Every scene of linked clips ([`scenes`]) in its parts: the clips behind the same changed
    /// ones, which rule 2 of [`Self::ripple`] moves together. Clips without links are in none.
    ///
    /// Linked clips stay one scene when one of them lies on top of another clip of its layer, as
    /// v1.1.0 could leave it: only the links put it right again.
    fn linked_parts<'a>(
        &'a self,
        changes: &HashMap<&'a str, Stretch<'a>>,
        by_id: &HashMap<&'a str, &'a Clip>,
        spoken: &SpokenWords,
    ) -> Vec<Vec<Vec<&'a Clip>>> {
        let mut in_parts = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let layer_of = self.layer_of();
        let on_top = self.on_top();
        let at = |c: &Clip| by_id[place_of(&c.id, changes)];
        for id in self.links.iter().flat_map(|g| &g.clip_ids) {
            let Some(&clip) = by_id.get(id.as_str()) else {
                continue;
            };
            if seen.contains(clip.id.as_str()) {
                continue;
            }
            let mut chain: Vec<&Clip> = vec![clip];
            let linked = self.linked_chain(id);
            chain.extend(linked.iter().filter_map(|id| by_id.get(id.as_str())));
            seen.extend(chain.iter().map(|c| c.id.as_str()));
            let scenes = if chain.iter().any(|c| on_top.contains(c.id.as_str())) {
                vec![chain]
            } else {
                scenes(chain, &layer_of, spoken, at)
            };
            for scene in scenes {
                let changed: Vec<&Clip> = scene
                    .iter()
                    .copied()
                    .filter(|c| changes.contains_key(c.id.as_str()) && at(c).id == c.id)
                    .collect();
                let mut parts: BTreeMap<Vec<bool>, Vec<&Clip>> = BTreeMap::new();
                for clip in scene {
                    let place = changed.iter().map(|c| plays_after(at(clip), c)).collect();
                    parts.entry(place).or_default().push(clip);
                }
                in_parts.push(parts.into_values().collect());
            }
        }
        in_parts
    }

    /// The layer of every clip by the clip's id, counted from L1 up.
    fn layer_of(&self) -> HashMap<&str, usize> {
        let layers = self.layers.iter().enumerate();
        layers
            .flat_map(|(i, layer)| layer.clips.iter().map(move |c| (c.id.as_str(), i)))
            .collect()
    }

    /// The clips that lie on top of another one of their layer, and those they lie on.
    fn on_top(&self) -> HashSet<&str> {
        let mut on_top = HashSet::new();
        for layer in &self.layers {
            // The clip that ends last so far: one can lie on it with others between them.
            let mut last: Option<&Clip> = None;
            for clip in &layer.clips {
                if let Some(under) = last.filter(|c| c.overlaps(clip)) {
                    on_top.extend([under.id.as_str(), clip.id.as_str()]);
                }
                if last.is_none_or(|c| c.end_us() < clip.end_us()) {
                    last = Some(clip);
                }
            }
        }
        on_top
    }

    /// The clips with one of `changes` in front of them on their own layer, at any distance.
    fn behind_a_change<'a>(&'a self, changes: &HashMap<&'a str, Stretch<'a>>) -> HashSet<&'a str> {
        self.layers
            .iter()
            .flat_map(|layer| {
                let unchanged = |c: &&Arc<Clip>| !changes.contains_key(c.id.as_str());
                layer.clips.iter().skip_while(unchanged).skip(1)
            })
            .map(|c| c.id.as_str())
            .collect()
    }

    /// The clips that give up the gap in front of them in [`Self::ripple`] (#283): those in one
    /// part of `scenes` with a picture that is `led`, whatever they are and whether they change or
    /// not. A picture gives way only to one on a lower layer.
    fn giving_way<'a>(
        &self,
        scenes: &[Vec<Vec<&'a Clip>>],
        led: &HashSet<&str>,
    ) -> HashSet<&'a str> {
        let layer_of = self.layer_of();
        let on = |clip: &Clip| layer_of[clip.id.as_str()];
        let mut giving_way = HashSet::new();
        for part in scenes.iter().flatten() {
            let leading = part
                .iter()
                .filter(|c| is_scene(c) && led.contains(c.id.as_str()));
            let Some(lowest) = leading.map(|c| on(c)).min() else {
                continue;
            };
            let gives_way = |c: &&&'a Clip| !is_scene(c) || on(c) > lowest;
            giving_way.extend(part.iter().filter(gives_way).map(|c| c.id.as_str()));
        }
        giving_way
    }

    /// Shifts `clip_ids` by `delta_us` on their own layers, refusing overlaps and locked layers.
    pub(crate) fn shift_clips(
        mut self,
        clip_ids: &HashSet<String>,
        delta_us: i64,
    ) -> Result<Project, EditRejected> {
        if clip_ids.is_empty() || delta_us == 0 {
            return Ok(self);
        }
        for layer in &mut self.layers {
            if !layer.clips.iter().any(|c| clip_ids.contains(&c.id)) {
                continue;
            }
            layer.require_unlocked()?;
            for clip in &mut layer.clips {
                if !clip_ids.contains(&clip.id) {
                    continue;
                }
                let start = clip.start_us + delta_us;
                if start < 0 {
                    return rejected(Reason::OutOfRange);
                }
                Arc::make_mut(clip).start_us = start;
            }
            layer.clips.sort_by_key(|c| c.start_us);
            if layer.clips.windows(2).any(|w| w[0].overlaps(&w[1])) {
                return rejected(Reason::Overlap);
            }
        }
        Ok(self)
    }

    /// Puts `moved` in their new places on their own layers, refusing overlaps, locked layers
    /// and a start before 0 (#148), the same way [`Self::shift_clips`] does.
    pub(crate) fn place_clips(mut self, moved: &[Clip]) -> Result<Project, EditRejected> {
        if moved.is_empty() {
            return Ok(self);
        }
        let ids: HashSet<&str> = moved.iter().map(|c| c.id.as_str()).collect();
        for layer in &mut self.layers {
            let mine: Vec<&Clip> = moved
                .iter()
                .filter(|m| layer.clips.iter().any(|c| c.id == m.id))
                .collect();
            if mine.is_empty() {
                continue;
            }
            layer.require_unlocked()?;
            if mine.iter().any(|c| c.start_us < 0) {
                return rejected(Reason::OutOfRange);
            }
            let mut placed = Layer {
                clips: layer
                    .clips
                    .iter()
                    .filter(|c| !ids.contains(c.id.as_str()))
                    .cloned()
                    .collect(),
                ..layer.clone()
            };
            for clip in mine {
                placed = placed.with_clip(clip.clone())?;
            }
            *layer = placed;
        }
        Ok(self)
    }

    /// Removes clips everywhere, and from link groups; groups left with one clip are dropped.
    pub(crate) fn remove_clips(
        mut self,
        clip_ids: &HashSet<String>,
    ) -> Result<Project, EditRejected> {
        for layer in &mut self.layers {
            if layer.clips.iter().any(|c| clip_ids.contains(&c.id)) {
                layer.require_unlocked()?;
            }
            layer.clips.retain(|c| !clip_ids.contains(&c.id));
        }
        for group in &mut self.links {
            if group.clip_ids.iter().any(|id| clip_ids.contains(id)) {
                Arc::make_mut(group)
                    .clip_ids
                    .retain(|id| !clip_ids.contains(id));
            }
        }
        self.links.retain(|g| g.clip_ids.len() > 1);
        self.transcripts.retain(|t| !clip_ids.contains(&t.clip_id));
        Ok(self)
    }

    /// The project with `updated` in place of the clip with its id, wherever it is.
    pub fn replace_clip(mut self, updated: &Clip) -> Project {
        for layer in &mut self.layers {
            for clip in &mut layer.clips {
                if clip.id == updated.id {
                    *clip = Arc::new(updated.clone());
                }
            }
        }
        self
    }

    pub(crate) fn add_link(mut self, group_id: String, clip_ids: Vec<String>) -> Project {
        self.links.push(Arc::new(LinkGroup {
            id: group_id,
            clip_ids,
        }));
        self
    }

    /// `clip` put on the layer `layer_id` ([`crate::project::Layer::with_clip`]).
    pub(crate) fn with_clip_on(self, layer_id: &str, clip: &Clip) -> Result<Project, EditRejected> {
        self.try_update_layer(layer_id, |layer| layer.with_clip(clip.clone()))
    }
}

/// How far the start and the end of a changed clip move, for [`Project::ripple`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stretch<'a> {
    /// The clip whose place it keeps, by its id: the picture a sound stays in sync with (#278),
    /// or the clip itself.
    pub with: &'a str,
    /// How much later than that place it starts: less than 0 is earlier, and 0 for every clip
    /// that keeps its own place.
    pub start_us: i64,
    /// How much later than that place it ends: what a clip grows that keeps its own place.
    pub end_us: i64,
}

/// The clip whose place the clip `id` keeps ([`Stretch::with`]), by its id.
fn place_of<'a>(id: &'a str, changes: &HashMap<&'a str, Stretch<'a>>) -> &'a str {
    changes.get(id).map_or(id, |change| change.with)
}

/// Clips that follow each other on a layer and keep the same place: one clip, or the parts of a
/// split sound that stay in sync with one picture ([`Stretch::with`]). Reversed, the parts change
/// their order, so they never push each other.
struct Run<'a> {
    /// The first of them: they all move as it does.
    id: &'a str,
    start_us: i64,
    end_us: i64,
    /// How much later the first of them starts then.
    later_us: i64,
    /// How much later the last of them ends then.
    grown_us: i64,
}

impl<'a> Run<'a> {
    /// `clips` are at least one.
    fn new(clips: &'a [Arc<Clip>], changes: &HashMap<&'a str, Stretch<'a>>) -> Self {
        let start_us = clips[0].start_us;
        let end_us = clips[clips.len() - 1].end_us();
        let change = |c: &Clip| {
            let change = changes.get(c.id.as_str());
            change.map_or((0, 0), |change| (change.start_us, change.end_us))
        };
        let starts = clips.iter().map(|c| c.start_us + change(c).0).min();
        let ends = clips.iter().map(|c| c.end_us() + change(c).1).max();
        Self {
            id: &clips[0].id,
            start_us,
            end_us,
            later_us: starts.map_or(0, |us| us - start_us),
            grown_us: ends.map_or(0, |us| us - end_us),
        }
    }
}

/// One step of [`Project::ripple`]: every one of `followers` moves at least as far as the
/// furthest of `leaders`, and `more_us` further. Without leaders it is the start of the timeline
/// that they follow, which stays.
struct Push<'a> {
    leaders: Vec<&'a str>,
    followers: Vec<&'a str>,
    more_us: i64,
}

/// The linked clips `chain` by scene (#293). Edit by text up to v1.1.0 left all parts of a take in
/// one link group, and Link joins the groups of two scenes.
///
/// Every picture ([`is_scene`]) of the lowest layer that has one is a scene, or without any picture
/// every sound of the lowest layer: a recording cut in parts. The other clips are in the first scene
/// whose middle they play over, so music under a whole talk keeps its start (#304). Over none, they
/// are in the scene they play with longest, or else the nearest one. A sound from the file of a
/// picture it plays with stays with that picture, and with several of them with the one it plays with
/// longest. A caption goes with the clip whose transcript has its words, as `spoken` tells (#296), or
/// else with the sound or picture that plays most of it, and with the sound when both play as much
/// (#287). `at` tells the clip whose place a clip keeps: a sound that stays in sync with its picture
/// counts where that one is.
fn scenes<'a>(
    chain: Vec<&'a Clip>,
    layer_of: &HashMap<&str, usize>,
    spoken: &SpokenWords,
    at: impl Fn(&Clip) -> &'a Clip,
) -> Vec<Vec<&'a Clip>> {
    let is_sound = |c: &Clip| c.r#type == ClipType::Audio;
    let on_the_lowest_layer = |is_one: &dyn Fn(&Clip) -> bool| -> Vec<&Clip> {
        let clips = chain.iter().copied().filter(|c| is_one(c));
        let layer = |c: &Clip| layer_of[c.id.as_str()];
        let lowest = clips.clone().map(layer).min();
        clips.filter(|c| Some(layer(c)) == lowest).collect()
    };
    let mut firsts = on_the_lowest_layer(&is_scene);
    if firsts.is_empty() {
        firsts = on_the_lowest_layer(&is_sound);
    }
    if firsts.len() < 2 {
        return vec![chain];
    }
    firsts.sort_by_key(|c| c.start_us);
    // Music plays under every caption, and says nothing about whose they are.
    let videos = chain.iter().filter(|c| c.r#type == ClipType::Video);
    let files: HashSet<_> = videos.map(|c| media_of(c)).collect();
    let speaks = |c: &Clip| is_sound(c) && (files.is_empty() || files.contains(&media_of(c)));
    let sounds = chain.iter().filter(|c| speaks(c));
    let sources: Vec<&Clip> = sounds
        .chain(chain.iter().filter(|c| is_scene(c)))
        .copied()
        .collect();
    let mut scenes = vec![Vec::new(); firsts.len()];
    for &clip in &chain {
        let with = if clip.r#type == ClipType::Caption {
            let most = |c: &&Clip| Reverse(together_us(c, clip));
            let said_by = spoken.speaker(clip, &chain);
            said_by
                .or_else(|| sources.iter().copied().min_by_key(most))
                .unwrap_or(clip)
        } else {
            clip
        };
        let with = at(with);
        let nearest = |i: &usize| {
            let first = firsts[*i];
            let us = together_us(first, with);
            let own = is_sound(with) && us > 0 && media_of(first) == media_of(with);
            // Scenes whose middle it plays over rank the same, so the first of them counts.
            let over = !own && over_middle(with, first);
            Reverse((own, over, if over { 0 } else { us }))
        };
        let scene = (0..firsts.len()).min_by_key(nearest).unwrap_or(0);
        scenes[scene].push(clip);
    }
    scenes
}

/// Whether `clip` is behind `other`: it starts after `other` does and plays mostly after its end
/// (its middle is there, the rule a split goes by, #147).
fn plays_after(clip: &Clip, other: &Clip) -> bool {
    clip.start_us > other.start_us && clip.start_us + clip.end_us() >= 2 * other.end_us()
}

/// Whether `clip` is a scene of its own: a video, a photo or a text card. The sounds, titles and
/// captions linked to it go where it goes (#283).
pub(crate) fn is_scene(clip: &Clip) -> bool {
    matches!(
        clip.r#type,
        ClipType::Video | ClipType::Photo | ClipType::TextCard
    )
}

/// A set of ids, as the Kotlin `Set<String>` the link helpers take.
pub(crate) fn id_set<'a>(ids: impl IntoIterator<Item = &'a String>) -> HashSet<String> {
    ids.into_iter().cloned().collect()
}
