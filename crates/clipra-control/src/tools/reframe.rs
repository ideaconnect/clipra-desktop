//! Follow face (#52) and Auto-reframe (#53) for agents (#97), on the window's own face tracker
//! and reframer ([`crate::engine::Engine::faces`], [`crate::engine::Engine::reframer`]), so a
//! media is never analysed twice whoever asks.
//!
//! `follow_face` finds the face along a clip and makes its mask follow it as keyframes, in one
//! undo step: the `FollowFace` edit the effect stack's Follow face switch makes, only while the
//! path still fits the clip as it is when the job ends (#221). `auto_reframe`
//! makes a copy of the open project in another ratio, every shot cropped to follow its subject,
//! saves it in the library and opens it, as the Reframe screen's Create does; the project itself
//! stays as it was. Both run as jobs.

use std::sync::Arc;

use clipra_engine::face_tracks::{FaceQuery, FaceTrackError};
use clipra_engine::library::new_id;
use clipra_engine::reframer::title_boxes;
use clipra_ml::onnx::OnnxRuntime;
use clipra_model::reframe::{Follow, Reframe};
use clipra_model::{
    AspectRatio, FaceBox, FaceSample, FaceTracking, Filters, FollowFace, FollowFaceIfItFits,
    MaskShape, Project,
};
use serde_json::json;

use super::{
    Args, Call, Effect, Outcome, Tool, ToolResult, boolean, integer, one_of, schema, string, time,
    wait_argument, wait_seconds,
};
use crate::describe;
use crate::host::HostError;
use crate::jobs::JobEnd;

/// The ratios a copy can take: the Reframe board's 9:16, 1:1 and 4:5, then 16:9
/// ([`Reframe::ratios`], never the project's own).
const RATIOS: [&str; 4] = ["9:16", "1:1", "4:5", "16:9"];
/// What the crop follows, in the board's order.
const FOLLOWS: [&str; 3] = ["subject", "face", "fixed"];

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "follow_face",
            title: "Follow face",
            description: "Makes a video or photo clip's mask follow a face, as the effect \
                stack's Follow face does: on-device AI finds the face along the clip ten times a \
                second (a job), and the mask follows it as keyframes, which stay editable. The \
                face under the mask at at_us is followed, else the surest one. A clip without a \
                mask gets an oval over the face limiting effect, which is added if the clip \
                doesn't have it, so the face is hidden or styled. off stops following and \
                leaves the mask where it is at at_us.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("A video or photo clip")),
                    (
                        "at_us",
                        time(
                            "Where the face to follow is, and the mask kept, on the timeline \
                             (default: the playhead, kept within the clip)",
                        ),
                    ),
                    (
                        "effect",
                        string(
                            "For a clip without a mask: the effect the new mask limits \
                             (list_catalog filters; default the clip's filter, else mosaic)",
                        ),
                    ),
                    ("off", boolean("Stop following")),
                    ("wait_seconds", wait_argument()),
                ],
                &["clip_id"],
            ),
            run: follow_face,
        },
        Tool {
            name: "auto_reframe",
            title: "Auto-reframe",
            description: "Makes a copy of the open project in another ratio, every shot \
                cropped to follow what matters in it, as the Reframe screen does: subject \
                follows the people (on-device AI), face the face, fixed keeps the middle. The \
                crop is a path of transform keyframes, which stay editable; titles are kept \
                inside the new frame. Runs as a job: every shot is tracked, the copy is saved \
                in the library (\"<name> · Shorts\" for 9:16, Square, Portrait or Wide) and \
                opened. The project itself stays as it was.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "aspect_ratio",
                        one_of(&RATIOS, "The copy's ratio, other than the project's"),
                    ),
                    (
                        "follow",
                        one_of(&FOLLOWS, "What the crop follows (default subject)"),
                    ),
                    (
                        "motion",
                        integer(&format!(
                            "Camera motion, 0 (smooth) to 100 (quick); default {}",
                            Reframe::DEFAULT_MOTION
                        )),
                    ),
                    (
                        "keep_titles_inside",
                        boolean("Keep titles inside the new frame (default true)"),
                    ),
                    ("name", string("The copy's name")),
                    (
                        "open",
                        boolean(
                            "Open the copy once it is made (default true); false leaves the \
                             project open",
                        ),
                    ),
                    ("wait_seconds", wait_argument()),
                ],
                &["aspect_ratio"],
            ),
            run: auto_reframe,
        },
    ]
}

/// Why faces and people can't be found here, or `None` when they can.
fn no_vision() -> Option<String> {
    OnnxRuntime::get().err().map(|e| e.to_string())
}

/// The samples in `find`'s answer, or how the job ends without them.
fn samples_found(
    found: Result<Option<Vec<FaceSample>>, FaceTrackError>,
    cancelled: bool,
) -> Result<Vec<FaceSample>, JobEnd> {
    match found {
        Ok(Some(samples)) => Ok(samples),
        // `find` answers no samples when it was stopped, and also when no picture came.
        Ok(None) if cancelled => Err(JobEnd::Cancelled),
        Ok(None) => Err(JobEnd::Failed(
            "The face couldn't be tracked (no picture could be decoded). The clip is unchanged."
                .into(),
        )),
        Err(e) => Err(JobEnd::Failed(format!(
            "The face couldn't be tracked ({e}). The clip is unchanged."
        ))),
    }
}

fn follow_face(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?.to_string();
    let (layer, clip) = project
        .find_clip(&id)
        .ok_or_else(|| format!("There is no clip {id:?}; get_project lists them."))?;
    if !clip.takes_filters() || clip.source.is_none() {
        return Err("Only video and photo clips have a face to follow.".into());
    }
    if layer.locked {
        return Err("The clip's layer is locked: unlock it first (set_layer).".into());
    }
    let at_us = match args.opt_i64("at_us") {
        Some(t) => t,
        None => call.host.view()?.playhead_us,
    };
    // Within the clip, as the playhead over it in the window.
    let at_us = at_us.clamp(clip.start_us, clip.start_us + (clip.duration_us - 1).max(0));
    if args.bool_or("off", false) {
        // As the switch: only a mask that follows stops, so other mask keyframes stay.
        if !clip.mask.as_ref().is_some_and(|m| m.follow_face) {
            return Ok(ToolResult::json(&json!({
                "done": true,
                "clip_id": id,
                "following": false,
                "note": "The clip's mask wasn't following a face; nothing changed.",
            })));
        }
        let edited = call.apply(FollowFace::new(id.clone(), None, at_us))?;
        let mut answer = edited.summary();
        answer["clip_id"] = id.into();
        answer["following"] = false.into();
        return Ok(ToolResult::json(&answer));
    }
    let effect = match (
        args.opt_str("effect"),
        clip.mask.as_ref().and_then(|m| m.effect.as_deref()),
    ) {
        (Some(effect), _) if !Filters::is_filter(effect) => {
            return Err(
                format!("Unknown effect {effect:?}; list_catalog filters lists them.").into(),
            );
        }
        (Some(effect), Some(limited)) if effect != limited => {
            return Err(format!(
                "The clip's mask limits {limited} already: update_clip changes it \
                 (mask.effect), or leave effect out."
            )
            .into());
        }
        (Some(effect), _) => effect.to_string(),
        (None, _) => clip.mask_effect(),
    };
    let (clip, asset) = super::look::clip_with_media(&project, &id)?;
    if let Some(why) = no_vision() {
        return Err(format!("Follow face can't find faces on this machine: {why}.").into());
    }
    // The face under the mask there, as the window picks it.
    let at = at_us - clip.start_us;
    let near = clip
        .mask_at(at)
        .filter(|m| m.shape != MaskShape::None)
        .map(|m| FaceBox::new(m.x, m.y, m.width, m.height));
    let query = FaceQuery {
        at_us: at,
        near,
        ..FaceQuery::new(asset.clone(), clip.clone())
    };
    let host = call.host.clone();
    let project_id = project.id.clone();
    let title = format!("Follow face in {}", asset.display_name);
    let job = call.jobs.start("follow_face", title, move |job| {
        const NOTE: &str = "finding the face, frame by frame";
        job.progress(Some(0.0), NOTE);
        let found = host.engine().faces().find(
            &query,
            &mut |p| job.progress(Some(f64::from(p)), NOTE),
            &|| job.cancelled(),
        );
        let samples = match samples_found(found, job.cancelled()) {
            Ok(samples) => samples,
            Err(end) => return end,
        };
        let Some(path) = FaceTracking::track(&samples) else {
            return JobEnd::Failed("No face was found in this clip. It is unchanged.".into());
        };
        if job.cancelled() {
            return JobEnd::Cancelled;
        }
        // The clip may have changed meanwhile: the path lands only while it fits it (#221).
        let command = Arc::new(FollowFaceIfItFits::new(clip, path, at).adding(effect.clone()));
        let edit = Box::new(Arc::clone(&command));
        match super::captions::apply_to(host.as_ref(), &project_id, edit) {
            Ok(()) if command.changed() => JobEnd::Failed(
                "The clip changed while its face was tracked, so the path found no longer fits \
                 it. It is unchanged; run follow_face again."
                    .into(),
            ),
            Ok(()) => JobEnd::Done(json!({
                "clip_id": id,
                "following": true,
                "effect": effect,
            })),
            Err(why) => JobEnd::Failed(why),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

/// What a copy is called after its format: "Shorts" for 9:16, as the Reframe screen names it
/// (in English here, as the tools speak).
fn copy_name(ratio: AspectRatio) -> &'static str {
    match ratio {
        AspectRatio::Portrait9x16 => "Shorts",
        AspectRatio::Square1x1 => "Square",
        AspectRatio::Portrait4x5 => "Portrait",
        _ => "Wide",
    }
}

fn auto_reframe(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let ratio = describe::parse_ratio(args.str("aspect_ratio")?).ok_or("Unknown aspect_ratio.")?;
    let offered = Reframe::ratios(&project);
    if !offered.contains(&ratio) {
        let names: Vec<String> = offered.iter().map(|r| r.label()).collect();
        return Err(format!(
            "The project is {} already; a reframed copy takes another ratio: {}.",
            ratio.label(),
            names.join(", ")
        )
        .into());
    }
    let follow_name = args.opt_str("follow").unwrap_or("subject").to_string();
    let follow = match follow_name.as_str() {
        "face" => Follow::Face,
        "fixed" => Follow::Fixed,
        _ => Follow::Subject,
    };
    let motion = args
        .opt_i64("motion")
        .unwrap_or(i64::from(Reframe::DEFAULT_MOTION));
    if !(0..=100).contains(&motion) {
        return Err("motion is 0 to 100.".into());
    }
    let keep_inside = args.bool_or("keep_titles_inside", true);
    let open = args.bool_or("open", true);
    let name = args
        .opt_str("name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} · {}", project.name, copy_name(ratio)));
    if follow != Follow::Fixed
        && let Some(why) = no_vision()
    {
        return Err(format!(
            "subject and face find people with on-device AI, which can't run on this machine \
             ({why}); fixed works without it."
        )
        .into());
    }
    let cropped = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| Reframe::follows(c, project.format.background))
        .count();
    let host = call.host.clone();
    let title = format!("Auto-reframe of {} to {}", project.name, ratio.label());
    let job = call.jobs.start("auto_reframe", title, move |job| {
        const NOTE: &str = "tracking every shot";
        job.progress(Some(0.0), NOTE);
        let tracked = host.engine().reframer().track(
            &project,
            follow,
            &|p| job.progress(Some(f64::from(p)), NOTE),
            &|| job.cancelled(),
        );
        let samples = match tracked {
            Ok(Some(samples)) => samples,
            Ok(None) => return JobEnd::Cancelled,
            Err(e) => {
                return JobEnd::Failed(format!(
                    "The shots couldn't be tracked ({e}). The project is as it was."
                ));
            }
        };
        if job.cancelled() {
            return JobEnd::Cancelled;
        }
        let boxes = keep_inside.then(|| title_boxes(&project, ratio));
        let copy = Project {
            id: new_id(),
            name,
            created_at_millis: super::session::now_millis(),
            ..Reframe::apply(
                &project,
                ratio,
                follow,
                &samples,
                motion as i32,
                boxes.as_ref(),
            )
        };
        if let Err(e) = host.engine().library.save(&copy) {
            return JobEnd::Failed(format!(
                "The copy couldn't be saved ({e}). The project is as it was."
            ));
        }
        host.library_changed();
        // Opened as Create opens it, unless another project was opened meanwhile or the window
        // shows another screen (an export, say), which the copy would take the user away from.
        let still_open = matches!(host.project(), Ok(Some(p)) if p.id == project.id);
        let editing = matches!(host.screen().as_deref(), Ok("editor" | "none"));
        let tried = open && still_open && editing;
        let refused = if tried {
            host.open(copy.clone()).err()
        } else {
            None
        };
        let opened = tried && refused.is_none();
        let mut result = json!({
            "project_id": copy.id,
            "name": copy.name,
            "follow": follow_name,
            "cropped_clips": cropped,
            "opened": opened,
            "project": describe::project_brief(&copy),
        });
        if let Some(HostError::NotSaved(e)) = &refused {
            // The original can't be saved, so it stays open with its edits (#230).
            result["note"] = format!(
                "The open project couldn't be saved ({e}), so it stays open with its edits and \
                 the copy is saved but not opened: free up disk space, then open_project opens \
                 it."
            )
            .into();
        } else if open && !opened {
            result["note"] = "Another project or screen was opened while the copy was made, \
                so it is saved but not opened: open_project opens it."
                .into();
        }
        JobEnd::Done(result)
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #476: `find` answers no samples both when it was stopped and when no picture of the video
    /// could be decoded. Only a cancelled job ends as cancelled.
    #[test]
    fn no_samples_fail_the_job_unless_it_was_cancelled() {
        let Err(JobEnd::Failed(why)) = samples_found(Ok(None), false) else {
            panic!("a job nobody cancelled must fail");
        };
        assert_eq!(
            why,
            "The face couldn't be tracked (no picture could be decoded). The clip is unchanged."
        );
        assert!(matches!(
            samples_found(Ok(None), true),
            Err(JobEnd::Cancelled)
        ));
        let samples = vec![FaceSample::new(0, None)];
        assert!(matches!(
            samples_found(Ok(Some(samples.clone())), false),
            Ok(found) if found == samples
        ));
        let broken = FaceTrackError::Picture("no picture".into());
        assert!(matches!(
            samples_found(Err(broken), false),
            Err(JobEnd::Failed(why))
                if why.starts_with("The face couldn't be tracked (") && why.contains("no picture")
        ));
    }
}
