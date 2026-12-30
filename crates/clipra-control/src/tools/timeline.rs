//! The timeline: importing media, placing, moving, trimming, splitting, replacing the media of
//! and deleting clips, speed, freeze frames, detaching sound, links, cutting time ranges, Edit by
//! text, and the layers.
//!
//! Each tool is the command the editor's own button applies (`clipra-model`'s `edit`), so it is
//! refused for the same reasons (a locked layer, an overlap) and undone the same way.

use std::collections::BTreeSet;
use std::path::Path;

use clipra_engine::import::inspect;
use clipra_model::{
    AddClip, AddLayer, AddSound, AddToMosaic, AllOf, Clip, ClipType, CutChoices, CutTimeRanges,
    DeleteClips, DeleteLayer, DuplicateClip, Edge, EditCommand, ExtractAudio, FreezeFrame,
    LayerTarget, LinkClips, MediaAsset, MediaKind, MoveClip, MoveClips, MoveLayer, Project,
    ReplaceMedia, SetCell, SetLayerHidden, SetLayerLocked, SetLayerMuted, SetLayout, SetSpeed,
    Speed, SpeedCurve, SplitClip, SplitClips, TextCuts, TrimClip, UnlinkClip, random_id,
};
use serde_json::{Value, json};

use super::{
    Args, Call, Effect, Outcome, Tool, ToolError, ToolResult, boolean, integer, number, one_of,
    schema, string, strings, time,
};
use crate::describe::{self, LAYOUTS};

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "import_media",
            title: "Import media",
            description: "Imports video, photo and sound files into the open project. With place \
                (the default) they go on the timeline as Import media puts them: pictures after \
                the main layer's clips (or into the next empty mosaic cell), sounds at the \
                playhead on a layer of their own. Answers with each file's media_id and clip_id.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("paths", strings("The files, as absolute paths")),
                    ("place", boolean("Put them on the timeline (default true)")),
                ],
                &["paths"],
            ),
            run: import_media,
        },
        Tool {
            name: "add_clip",
            title: "Add clip",
            description: "Puts imported media on the timeline: all of it, or the part from in_us \
                to out_us of the media's own time. Without layer_id it goes on the lowest \
                unlocked layer with room at that time, or on a new layer on top.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "media_id",
                        string("From import_media or get_project's media"),
                    ),
                    (
                        "start_us",
                        time("Where it starts on the timeline (default: the playhead)"),
                    ),
                    ("layer_id", string("The layer to put it on")),
                    ("new_layer", boolean("Put it on a new layer on top")),
                    ("in_us", time("Where in the media it starts (default 0)")),
                    (
                        "out_us",
                        time("Where in the media it ends (default: its end)"),
                    ),
                ],
                &["media_id"],
            ),
            run: add_clip,
        },
        Tool {
            name: "move_clip",
            title: "Move clip",
            description: "Moves a clip to another time, and to another layer or a new one on \
                top. Everything linked to it, as far as the links reach, moves with it (a \
                detached sound and that sound's own captions too).",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    ("start_us", time("Its new start on the timeline")),
                    ("layer_id", string("The layer to move it to")),
                    ("new_layer", boolean("Move it to a new layer on top")),
                ],
                &["clip_id", "start_us"],
            ),
            run: move_clip,
        },
        Tool {
            name: "move_clips",
            title: "Move clips",
            description: "Moves several clips together, as a selection dragged in the editor \
                moves: each by the same offset along the timeline and the same number of layers \
                up or down, as one undo step. They all leave their places before any lands, so \
                clips next to each other can move along together. Everything linked to them, as \
                far as the links reach, follows in time on its own layer. Refused when a clip \
                would start before 0, go below L1, land on a clip that stays, or leave or land \
                on a locked layer; past the top layer, new layers are made.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_ids", strings("The clips")),
                    (
                        "offset_us",
                        integer("How far along they move, in microseconds (negative: earlier)"),
                    ),
                    (
                        "layers",
                        integer("How many layers up they move (negative: down; default 0)"),
                    ),
                ],
                &["clip_ids", "offset_us"],
            ),
            run: move_clips,
        },
        Tool {
            name: "trim_clip",
            title: "Trim clip",
            description: "Moves a clip's start or end edge to a time on the timeline, showing \
                more or less of its media (never past the media's own ends). A caption keeps \
                each word where it is said: the words left outside it go, and a trim that would \
                take its last word is refused.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    ("edge", one_of(&["start", "end"], "Which edge")),
                    ("to_us", time("Where the edge goes on the timeline")),
                ],
                &["clip_id", "edge", "to_us"],
            ),
            run: trim_clip,
        },
        Tool {
            name: "split_clip",
            title: "Split clip",
            description: "Splits a clip in two at a time on the timeline, with the clips linked \
                to it (a detached sound, auto captions, Linked). Without clip_id it splits every \
                clip under that time on the unlocked layers, except a clip that starts or ends \
                less than 33 ms from it, and refuses only when no clip is left.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip (default: every clip at at_us)")),
                    ("at_us", time("Where to split (default: the playhead)")),
                ],
                &[],
            ),
            run: split_clip,
        },
        Tool {
            name: "delete_clips",
            title: "Delete clips",
            description: "Deletes clips and everything linked to them, as far as the links \
                reach (a detached sound and that sound's own captions, auto captions, Linked); \
                a caption goes alone. With ripple, the clips after each on its layer, and \
                everything linked to them, move up to close the gap. An id another clip's delete \
                already took is skipped.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_ids", strings("The clips")),
                    ("ripple", boolean("Close the gaps (default false)")),
                ],
                &["clip_ids"],
            ),
            run: delete_clips,
        },
        Tool {
            name: "duplicate_clip",
            title: "Duplicate clip",
            description: "Puts a copy of a clip right after it, with everything set on it.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![("clip_id", string("The clip"))], &["clip_id"]),
            run: duplicate_clip,
        },
        Tool {
            name: "replace_media",
            title: "Replace media",
            description: "Plays another file, or other media of the project, in a video, photo \
                or sound clip, as the editor's Replace does: the clip keeps its place and its \
                length (a shorter video or sound shortens it), its effects, color and the rest; \
                its speed goes back to normal and the new media plays from its start. Other \
                media takes the clip's transcript away (auto_captions makes a new one); the \
                captions made from it stay. A loudnessTarget stays, and the export measures the \
                clip on the new media. Give path (imported in the same undo step) or media_id.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("A video, photo or sound clip")),
                    ("path", string("The new file, as an absolute path")),
                    (
                        "media_id",
                        string("Media already in the project instead (get_project lists it)"),
                    ),
                ],
                &["clip_id"],
            ),
            run: replace_media,
        },
        Tool {
            name: "freeze_frame",
            title: "Freeze frame",
            description: "Holds a video clip's frame at a time for 2 seconds. The clip is cut \
                there with the clips linked to it, as split_clip cuts it, and the right part, \
                the rest of the layer and everything linked to them move later. Refused less \
                than 33 ms from either end of the clip.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("A video clip")),
                    (
                        "at_us",
                        time("The frame to hold, on the timeline (default: the playhead)"),
                    ),
                ],
                &["clip_id"],
            ),
            run: freeze_frame,
        },
        Tool {
            name: "detach_audio",
            title: "Detach audio",
            description: "Puts a video clip's sound on a layer of its own as an audio clip, \
                linked to the video, and mutes the video. Refused when there is no sound to take: \
                a clip that is not a video, a video without sound or at volume 0 (as after a \
                detach), or a clip that holds a frame.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![("clip_id", string("A video clip with sound"))],
                &["clip_id"],
            ),
            run: detach_audio,
        },
        Tool {
            name: "link_clips",
            title: "Link clips",
            description: "Links two clips so they move and get deleted together (a video and \
                its sound).",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("One clip")),
                    ("other_clip_id", string("The other")),
                ],
                &["clip_id", "other_clip_id"],
            ),
            run: link_clips,
        },
        Tool {
            name: "unlink_clip",
            title: "Unlink clip",
            description: "Takes a clip out of its link group.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![("clip_id", string("The clip"))], &["clip_id"]),
            run: unlink_clip,
        },
        Tool {
            name: "set_speed",
            title: "Set speed",
            description: "Plays a video or sound clip faster, slower or backwards, with its \
                pitch kept: a constant rate, or a ramp preset (list_catalog speed). The clip's \
                length follows, and the clips after it on its layer move to keep their places. \
                Keyframes (transform, opacity, mask) stay on the pictures they were set for, \
                also a video's when its detached sound is the clip given, and a linked \
                caption's own go with its words; on a ramp the values between two keyframes far \
                apart are only near the old ones.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    ("rate", number("Times real speed, 0.1 to 4 (1 is normal)")),
                    ("reverse", boolean("Play it backwards")),
                    (
                        "ramp",
                        string(
                            "A ramp preset (montage, hero, bullet, flash_in, flash_out), \
                            custom, or \"none\" for a constant rate",
                        ),
                    ),
                    (
                        "custom",
                        json!({"type": "array", "items": {"type": "number"}, "description":
                            "The speeds of a custom ramp, start to end"}),
                    ),
                ],
                &["clip_id"],
            ),
            run: set_speed,
        },
        Tool {
            name: "cut_ranges",
            title: "Cut time ranges",
            description: "Removes stretches of time from every unlocked layer and closes the \
                gaps, so everything after each cut (captions, music, overlays) moves up and \
                stays in sync. Clips across a cut are split around it.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![(
                    "ranges",
                    json!({
                        "type": "array",
                        "description": "The stretches to remove, on the timeline",
                        "items": {
                            "type": "object",
                            "properties": {
                                "start_us": {"type": "integer", "minimum": 0},
                                "end_us": {"type": "integer", "minimum": 0},
                            },
                            "required": ["start_us", "end_us"],
                        },
                    }),
                )],
                &["ranges"],
            ),
            run: cut_ranges,
        },
        Tool {
            name: "edit_by_text",
            title: "Edit by text",
            description: "Cuts what was said by its words: the tokens of get_transcript given \
                by id, and with fillers or pauses on, every filler (um, uh) or every pause \
                longer than the threshold, except the ids in keep. The words of a locked clip \
                (one on a locked layer, or whose detached sound or video is on one) are never \
                cut. One undo step.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "cut",
                        strings("Token ids to cut (words, fillers or pauses)"),
                    ),
                    ("fillers", boolean("Cut every filler (default false)")),
                    ("pauses", boolean("Cut every long pause (default false)")),
                    (
                        "pause_threshold_us",
                        integer(
                            "A pause longer than this is long (300000 to 2000000, default 500000)",
                        ),
                    ),
                    ("keep", strings("Fillers or pauses not to cut")),
                ],
                &[],
            ),
            run: edit_by_text,
        },
        Tool {
            name: "add_layer",
            title: "Add layer",
            description: "Adds an empty layer on top.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![], &[]),
            run: add_layer,
        },
        Tool {
            name: "delete_layer",
            title: "Delete layer",
            description: "Deletes an empty layer (not the last one); delete_clips empties it \
                first.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![("layer_id", string("The layer"))], &["layer_id"]),
            run: delete_layer,
        },
        Tool {
            name: "move_layer",
            title: "Move layer",
            description: "Moves a layer up or down: index 0 is L1, the bottom one.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("layer_id", string("The layer")),
                    ("to_index", integer("Its new place, 0 for L1")),
                ],
                &["layer_id", "to_index"],
            ),
            run: move_layer,
        },
        Tool {
            name: "set_layer",
            title: "Set layer",
            description: "Hides, mutes or locks a layer, or undoes that. Layers have only these \
                three; everything else is set per clip.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("layer_id", string("The layer")),
                    ("hidden", boolean("Hide it")),
                    ("muted", boolean("Mute it")),
                    ("locked", boolean("Lock it against edits")),
                ],
                &["layer_id"],
            ),
            run: set_layer,
        },
        Tool {
            name: "set_layout",
            title: "Set layout",
            description: "Splits the frame into a mosaic of cells (split2, split3, grid2x2, \
                grid3x3) or makes it single again. set_cell puts a clip in a cell.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![("layout", one_of(&LAYOUTS, "The layout"))],
                &["layout"],
            ),
            run: set_layout,
        },
        Tool {
            name: "set_cell",
            title: "Set cell",
            description: "Puts a picture clip in a cell of the mosaic (0 is the first), or takes \
                it out of the cells with no cell.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    (
                        "cell",
                        integer("The cell, from 0; leave out to take it out"),
                    ),
                ],
                &["clip_id"],
            ),
            run: set_cell,
        },
    ]
}

/// Reads `paths` as media, every one or none.
pub(super) fn inspect_files(paths: &[String]) -> Result<Vec<MediaAsset>, ToolError> {
    paths
        .iter()
        .map(|p| {
            let path = Path::new(p);
            if !path.is_absolute() {
                return Err(format!("{p:?} is not an absolute path.").into());
            }
            if !path.is_file() {
                return Err(format!("There is no file {p:?}.").into());
            }
            inspect(path).map_err(|e| format!("{p:?} can't be imported: {e}").into())
        })
        .collect()
}

/// Adds `assets` to the open project and, with `place`, puts each on the timeline as the
/// editor's Import media does: one undo step per file, as there.
pub(super) fn place_assets(
    call: &Call<'_>,
    assets: Vec<MediaAsset>,
    place: bool,
) -> Result<Value, ToolError> {
    let mut imported = Vec::new();
    for asset in assets {
        let playhead = call.host.view()?.playhead_us;
        let edited = call.apply(Import {
            asset: asset.clone(),
            place,
            playhead,
        })?;
        let mut item = describe::media(&asset);
        if let Some(clip) = edited.added_clips().first() {
            item["clip_id"] = clip.clone().into();
        }
        imported.push(item);
    }
    Ok(imported.into())
}

/// Adds an imported file to the project, placed or not (the editor's `place_imported`).
struct Import {
    asset: MediaAsset,
    place: bool,
    playhead: i64,
}

impl EditCommand for Import {
    fn apply(&self, project: &Project) -> Result<Project, clipra_model::EditRejected> {
        let with_asset = project.with_asset(self.asset.clone());
        if !self.place {
            return Ok(with_asset);
        }
        // The media it already had keeps its id (the same content).
        let asset = with_asset
            .asset(&self.asset.id)
            .cloned()
            .unwrap_or_else(|| self.asset.clone());
        if asset.kind == MediaKind::Audio {
            return AddSound::new(asset.clip_at(random_id(), self.playhead)).apply(&with_asset);
        }
        // Shown whole on a Blur background (#93).
        let clip = asset.clip_on(random_id(), 0, project.format.background);
        AddToMosaic::new(clip, random_id()).apply(&with_asset)
    }
}

fn import_media(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.project()?;
    let paths = args.strs("paths")?;
    if paths.is_empty() {
        return Err("paths is empty.".into());
    }
    let assets = inspect_files(&paths)?;
    let imported = place_assets(call, assets, args.bool_or("place", true))?;
    Ok(ToolResult::json(&json!({ "imported": imported })))
}

/// The lowest unlocked layer with room for `clip`, or a new one on top (the editor's
/// `add_to_timeline`).
fn free_layer(project: &Project, clip: &Clip) -> LayerTarget {
    project
        .layers
        .iter()
        .find(|l| !l.locked && l.clips.iter().all(|c| !c.overlaps(clip)))
        .map_or_else(
            || LayerTarget::new_on_top(random_id()),
            |l| LayerTarget::existing(l.id.clone()),
        )
}

/// The layer `layer_id` or `new_layer` ask for, checked; `None` when neither is given.
fn target_of(project: &Project, args: &Args<'_>) -> Result<Option<LayerTarget>, ToolError> {
    match (args.opt_str("layer_id"), args.bool_or("new_layer", false)) {
        (Some(_), true) => Err("Give layer_id or new_layer, not both.".into()),
        (Some(id), false) => {
            if project.layer_index_of(id) < 0 {
                return Err(format!("There is no layer {id:?}; get_project lists them.").into());
            }
            Ok(Some(LayerTarget::existing(id)))
        }
        (None, true) => Ok(Some(LayerTarget::new_on_top(random_id()))),
        (None, false) => Ok(None),
    }
}

fn add_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let media_id = args.str("media_id")?;
    let asset = project
        .asset(media_id)
        .ok_or_else(|| format!("There is no media {media_id:?}; get_project lists the media."))?;
    let start = match args.opt_i64("start_us") {
        Some(t) => t,
        None => call.host.view()?.playhead_us,
    };
    let mut clip = asset.clip_on(random_id(), start.max(0), project.format.background);
    if asset.kind != MediaKind::Photo {
        let end = asset.duration_us;
        let from = args.opt_i64("in_us").unwrap_or(0);
        let to = args.opt_i64("out_us").unwrap_or(end);
        if !(0 <= from && from < to && to <= end) {
            return Err(format!(
                "in_us and out_us must be within the media (0 to {end}), in_us before out_us."
            )
            .into());
        }
        if let Some(source) = clip.source.as_mut() {
            source.in_point_us = from;
            source.out_point_us = to;
        }
        clip.duration_us = to - from;
    } else if args.has("in_us") || args.has("out_us") {
        return Err("A photo has no in_us or out_us: trim_clip sets how long it lasts.".into());
    }
    let target = match target_of(&project, args)? {
        Some(target) => target,
        None => free_layer(&project, &clip),
    };
    let id = clip.id.clone();
    let edited = call.apply(AddClip::new(clip, target))?;
    call.host.select(vec![id.clone()])?;
    let mut answer = edited.summary();
    answer["clip_id"] = id.into();
    Ok(ToolResult::json(&answer))
}

fn move_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let mut command = MoveClip::new(args.str("clip_id")?, args.i64("start_us")?);
    if let Some(target) = target_of(&project, args)? {
        command = command.to(target);
    }
    call.edit(command)
}

fn move_clips(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let clip_ids = args.strs("clip_ids")?;
    if clip_ids.is_empty() {
        return Err("clip_ids is empty.".into());
    }
    let layers = i32::try_from(args.opt_i64("layers").unwrap_or(0))
        .map_err(|_| ToolError::from("layers is out of range."))?;
    call.edit(MoveClips::new(clip_ids, args.i64("offset_us")?).layers(layers))
}

fn trim_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let edge = match args.str("edge")? {
        "start" => Edge::Start,
        _ => Edge::End,
    };
    call.edit(TrimClip::new(
        args.str("clip_id")?,
        edge,
        args.i64("to_us")?,
    ))
}

fn split_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let at = match args.opt_i64("at_us") {
        Some(t) => t,
        None => call.host.view()?.playhead_us,
    };
    if let Some(id) = args.opt_str("clip_id") {
        return call.edit(SplitClip::new(id, at));
    }
    let ids: Vec<String> = project
        .layers
        .iter()
        .filter(|l| !l.locked)
        .flat_map(|l| &l.clips)
        .filter(|c| SplitClip::can_split(c, at))
        .map(|c| c.id.clone())
        .collect();
    if ids.is_empty() {
        return Err(format!(
            "No clip on an unlocked layer can be split at {at} µs: a split leaves at least \
             {} µs of the clip on each side.",
            clipra_model::MIN_CLIP_US
        )
        .into());
    }
    call.edit(SplitClips::new(ids, at))
}

fn delete_clips(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let ripple = args.bool_or("ripple", false);
    let clip_ids = args.strs("clip_ids")?;
    if clip_ids.is_empty() {
        return Err("clip_ids is empty.".into());
    }
    call.edit(DeleteClips { clip_ids, ripple })
}

fn duplicate_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(DuplicateClip::new(args.str("clip_id")?))
}

/// Adds an imported file to the project and plays it in clip `clip_id` instead of its media, as
/// one edit (the editor's Replace).
struct ReplaceWithFile {
    clip_id: String,
    asset: MediaAsset,
}

impl EditCommand for ReplaceWithFile {
    fn apply(&self, project: &Project) -> Result<Project, clipra_model::EditRejected> {
        ReplaceMedia::new(self.clip_id.clone(), self.asset.id.clone())
            .apply(&project.with_asset(self.asset.clone()))
    }
}

fn replace_media(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?;
    let (_, clip) = project
        .find_clip(id)
        .ok_or_else(|| format!("There is no clip {id:?}; get_project lists them."))?;
    if !matches!(
        clip.r#type,
        ClipType::Video | ClipType::Photo | ClipType::Audio
    ) {
        return Err(format!(
            "Replace takes a video, photo or sound clip; {id:?} is a {} clip.",
            describe::clip_type(clip.r#type)
        )
        .into());
    }
    let edited = match (args.opt_str("path"), args.opt_str("media_id")) {
        (Some(_), Some(_)) => return Err("Give path or media_id, not both.".into()),
        (None, None) => {
            return Err("Give path (a file to import) or media_id (media of the project).".into());
        }
        (Some(path), None) => {
            let asset = inspect_files(&[path.to_string()])?.remove(0);
            call.apply(ReplaceWithFile {
                clip_id: id.to_string(),
                asset,
            })?
        }
        (None, Some(media_id)) => {
            if project.asset(media_id).is_none() {
                return Err(format!(
                    "There is no media {media_id:?}; get_project lists the media."
                )
                .into());
            }
            call.apply(ReplaceMedia::new(id, media_id))?
        }
    };
    let mut answer = edited.summary();
    if let Some((_, clip)) = edited.after.find_clip(id) {
        answer["clip"] = describe::clip(&edited.after, clip);
    }
    Ok(ToolResult::json(&answer))
}

fn freeze_frame(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let at = match args.opt_i64("at_us") {
        Some(t) => t,
        None => call.host.view()?.playhead_us,
    };
    call.edit(FreezeFrame::new(args.str("clip_id")?, at))
}

fn detach_audio(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?;
    // The command only says that it is out of range, so say here what the clip is missing. An
    // unknown id is left to the command.
    if let Some((_, clip)) = project.find_clip(id)
        && !project.can_detach_audio(clip)
    {
        return Err(no_sound_to_detach(&project, clip).into());
    }
    call.edit(ExtractAudio::new(id))
}

/// Why [`Project::can_detach_audio`] is false for `clip`. The volume comes last: it is the one
/// reason `update_clip` can take away.
fn no_sound_to_detach(project: &Project, clip: &Clip) -> String {
    let id = &clip.id;
    if clip.r#type != ClipType::Video {
        let kind = describe::clip_type(clip.r#type);
        return format!("Detach audio takes a video clip; {id:?} is of type {kind}.");
    }
    let asset = clip
        .source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id));
    let why = if !asset.is_some_and(|a| a.has_audio) {
        "its video has no sound"
    } else if clip.speed.ramp.is_none() && clip.speed.rate <= 0.0 {
        "it holds a frame"
    } else {
        "it is at volume 0, as after Detach audio; update_clip's audio.volume turns it up"
    };
    format!("There is no sound to detach from {id:?}: {why}.")
}

fn link_clips(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(LinkClips::new(
        args.str("clip_id")?,
        args.str("other_clip_id")?,
    ))
}

fn unlink_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(UnlinkClip::new(args.str("clip_id")?))
}

fn set_speed(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?;
    let (_, clip) = project
        .find_clip(id)
        .ok_or_else(|| format!("There is no clip {id:?}."))?;
    let mut speed: Speed = clip.speed.clone();
    if let Some(rate) = args.opt_f64("rate") {
        let (min, max) = (SpeedCurve::MIN_SPEED, SpeedCurve::MAX_SPEED);
        // As an `f32`, like the limits: 0.1 is a little less than the `f32` 0.1.
        if !(min..=max).contains(&(rate as f32)) {
            return Err(format!("rate is between {min} and {max}.").into());
        }
        speed.rate = rate;
    }
    if let Some(reverse) = args.opt_bool("reverse") {
        speed.reverse = reverse;
    }
    match args.opt_str("ramp") {
        Some("none") => {
            speed.ramp = None;
            speed.custom = None;
        }
        Some(ramp) if ramp == SpeedCurve::CUSTOM => {
            speed.ramp = Some(ramp.to_string());
            if speed.custom.is_none() {
                speed.custom = Some(SpeedCurve::CUSTOM_DEFAULT.to_vec());
            }
        }
        Some(ramp) if SpeedCurve::ramp(ramp).is_some() => speed.ramp = Some(ramp.to_string()),
        Some(other) => {
            return Err(format!("Unknown ramp {other:?}; list_catalog speed lists them.").into());
        }
        None => {}
    }
    if let Some(custom) = args.value("custom").and_then(Value::as_array) {
        let speeds: Option<Vec<f32>> = custom
            .iter()
            .map(|v| v.as_f64().map(|f| f as f32))
            .collect();
        let speeds = speeds
            .filter(|s| s.len() >= 2)
            .ok_or("custom is a list of two or more speeds.")?;
        if speeds
            .iter()
            .any(|s| !(SpeedCurve::MIN_SPEED..=SpeedCurve::MAX_SPEED).contains(s))
        {
            return Err("Each custom speed is between 0.1 and 4.".into());
        }
        speed.ramp = Some(SpeedCurve::CUSTOM.to_string());
        speed.custom = Some(speeds);
    }
    let edited = call.apply(SetSpeed::new(id, speed))?;
    let mut answer = edited.summary();
    if let Some((_, clip)) = edited.after.find_clip(id) {
        answer["clip"] = describe::clip(&edited.after, clip);
    }
    Ok(ToolResult::json(&answer))
}

fn cut_ranges(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let ranges = args
        .value("ranges")
        .and_then(Value::as_array)
        .ok_or("ranges is a list of {start_us, end_us}.")?;
    let mut cuts = Vec::new();
    for range in ranges {
        let start = range.get("start_us").and_then(super::as_integer);
        let end = range.get("end_us").and_then(super::as_integer);
        match (start, end) {
            (Some(s), Some(e)) if 0 <= s && s < e => cuts.push(s..=e),
            _ => return Err("Each range has start_us before end_us, both 0 or more.".into()),
        }
    }
    if cuts.is_empty() {
        return Err("ranges is empty.".into());
    }
    call.edit(CutTimeRanges::new(cuts))
}

fn edit_by_text(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let transcribed = TextCuts::transcribed(&project);
    if transcribed.is_empty() {
        return Err("Nothing is transcribed yet: auto_captions transcribes the clips.".into());
    }
    if TextCuts::all_locked(&transcribed) {
        return Err("The speech is on a locked layer: unlock it first (set_layer).".into());
    }
    let known: BTreeSet<&str> = transcribed
        .iter()
        .flat_map(|s| &s.tokens)
        .map(|t| t.id.as_str())
        .collect();
    let cut: BTreeSet<String> = args
        .opt_strs("cut")?
        .unwrap_or_default()
        .into_iter()
        .collect();
    let keep: BTreeSet<String> = args
        .opt_strs("keep")?
        .unwrap_or_default()
        .into_iter()
        .collect();
    if let Some(unknown) = cut
        .iter()
        .chain(&keep)
        .find(|id| !known.contains(id.as_str()))
    {
        return Err(format!("There is no token {unknown:?}; get_transcript lists them.").into());
    }
    let mut locked = transcribed
        .iter()
        .filter(|s| s.locked)
        .flat_map(|s| &s.tokens);
    if let Some(token) = locked.find(|t| cut.contains(&t.id)) {
        return Err(format!(
            "The token {:?} is on a locked layer: unlock it first (set_layer).",
            token.id
        )
        .into());
    }
    let threshold = args
        .opt_i64("pause_threshold_us")
        .unwrap_or(CutChoices::DEFAULT_THRESHOLD_US);
    if !(CutChoices::MIN_THRESHOLD_US..=CutChoices::MAX_THRESHOLD_US).contains(&threshold) {
        return Err("pause_threshold_us is between 300000 and 2000000.".into());
    }
    let choices = CutChoices {
        fillers: args.bool_or("fillers", false),
        pauses: args.bool_or("pauses", false),
        threshold_us: threshold,
        restored: keep,
        cut,
    };
    let sources = TextCuts::sources(&project);
    let ranges = TextCuts::ranges(&sources, &choices);
    if ranges.is_empty() {
        return Ok(ToolResult::text(
            "Nothing to cut: the project is unchanged.",
        ));
    }
    let summary = TextCuts::summary(&sources, &choices);
    let edited = call.apply(CutTimeRanges::new(ranges))?;
    let mut answer = edited.summary();
    answer["cuts"] = summary.cuts.into();
    answer["cut_us"] = summary.cut_us.into();
    Ok(ToolResult::json(&answer))
}

fn add_layer(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let id = random_id();
    call.apply(AddLayer::new(id.clone()))?;
    Ok(ToolResult::json(&json!({ "done": true, "layer_id": id })))
}

fn delete_layer(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(DeleteLayer::new(args.str("layer_id")?))
}

fn move_layer(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let to = i32::try_from(args.i64("to_index")?).map_err(|_| "to_index is too large.")?;
    call.edit(MoveLayer::new(args.str("layer_id")?, to))
}

fn set_layer(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let id = args.str("layer_id")?;
    let mut commands: Vec<Box<dyn EditCommand>> = Vec::new();
    if let Some(hidden) = args.opt_bool("hidden") {
        commands.push(Box::new(SetLayerHidden::new(id, hidden)));
    }
    if let Some(muted) = args.opt_bool("muted") {
        commands.push(Box::new(SetLayerMuted::new(id, muted)));
    }
    // Unlocking goes first and locking last, so the other changes apply to an unlocked layer.
    if let Some(locked) = args.opt_bool("locked") {
        let lock: Box<dyn EditCommand> = Box::new(SetLayerLocked::new(id, locked));
        if locked {
            commands.push(lock);
        } else {
            commands.insert(0, lock);
        }
    }
    if commands.is_empty() {
        return Err("Give hidden, muted or locked.".into());
    }
    call.edit(AllOf::new(commands))
}

fn set_layout(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let layout = describe::parse_layout(args.str("layout")?).ok_or("Unknown layout.")?;
    call.edit(SetLayout::new(layout))
}

fn set_cell(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let cell = args
        .opt_i64("cell")
        .map(i32::try_from)
        .transpose()
        .map_err(|_| "cell is too large.")?;
    call.edit(SetCell::new(args.str("clip_id")?, cell))
}
