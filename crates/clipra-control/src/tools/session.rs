//! The app and its projects: status, the library (list, create, open, close, rename, copy,
//! delete), undo and redo, the playhead and the selection.

use std::time::SystemTime;

use clipra_engine::library::{LibraryError, new_id};
use clipra_ml::{CaptionTranslator, ModelCatalog};
use clipra_model::{EditCommand, EditRejected, Project};
use serde_json::{Value, json};

use super::{
    Args, Call, Effect, Outcome, Tool, ToolResult, integer, one_of, schema, string, strings, time,
};
use crate::describe::{self, BACKGROUNDS, LAYOUTS, RATIOS, RESOLUTIONS};
use crate::host::{HostError, Mode};

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "status",
            title: "Status",
            description: "Where the tools act (the open Clipra window, or headless without one), \
                the screen shown, the open project, the playhead, the selection, whether undo and \
                redo are possible, the AI models on this machine and the running jobs. Call it \
                first.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![], &[]),
            run: status,
        },
        Tool {
            name: "list_projects",
            title: "List projects",
            description: "The projects in the library, most recently edited first, with their \
                ids, formats and lengths.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![], &[]),
            run: list_projects,
        },
        Tool {
            name: "create_project",
            title: "Create project",
            description: "Makes a new project in the library and opens it. The format is fixed \
                for the project's life (auto_reframe makes a copy in another ratio). With files, \
                they are imported and placed as Import media places them.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "name",
                        string("The project's name (default \"Untitled project\")"),
                    ),
                    (
                        "aspect_ratio",
                        one_of(&RATIOS, "The frame's ratio (default 9:16)"),
                    ),
                    (
                        "resolution",
                        one_of(&RESOLUTIONS, "The short side (default 1080p)"),
                    ),
                    ("frame_rate", integer("24, 25, 30 (default), 50 or 60")),
                    (
                        "layout",
                        one_of(&LAYOUTS, "A mosaic of cells, or single (default)"),
                    ),
                    (
                        "background",
                        one_of(
                            &BACKGROUNDS,
                            "What shows where no clip covers the frame (blur: the lowest video \
                            or photo, blurred), and new text cards' colour (default black)",
                        ),
                    ),
                    (
                        "files",
                        strings("Media files to import into it (absolute paths)"),
                    ),
                ],
                &[],
            ),
            run: create_project,
        },
        Tool {
            name: "open_project",
            title: "Open project",
            description: "Opens a project of the library in the editor (the one open before is \
                saved and closed; when it can't be saved, it stays open and nothing opens).",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![("project_id", string("From list_projects"))],
                &["project_id"],
            ),
            run: open_project,
        },
        Tool {
            name: "close_project",
            title: "Close project",
            description: "Saves and closes the open project; the window goes back to Home. When \
                it can't be saved (a full disk), it stays open with its edits and the call fails.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![], &[]),
            run: close_project,
        },
        Tool {
            name: "rename_project",
            title: "Rename project",
            description: "Renames a project; the open one when project_id is left out (that is \
                an undoable edit).",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("project_id", string("The project (default: the open one)")),
                    ("name", string("The new name")),
                ],
                &["name"],
            ),
            run: rename_project,
        },
        Tool {
            name: "duplicate_project",
            title: "Duplicate project",
            description: "Copies a project of the library under a new id; the original is \
                unchanged and stays open if it was.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("project_id", string("The project (default: the open one)")),
                    ("name", string("The copy's name (default: \"<name> copy\")")),
                ],
                &[],
            ),
            run: duplicate_project,
        },
        Tool {
            name: "delete_project",
            title: "Delete project",
            description: "Deletes a project from the library for good (its media files stay). \
                The open project can't be deleted: close it first.",
            effect: Effect::Destroys,
            network: false,
            schema: schema(
                vec![("project_id", string("From list_projects"))],
                &["project_id"],
            ),
            run: delete_project,
        },
        Tool {
            name: "undo",
            title: "Undo",
            description: "Undoes the last edit of the open project (also the user's own).",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![], &[]),
            run: undo,
        },
        Tool {
            name: "redo",
            title: "Redo",
            description: "Redoes the last undone edit.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![], &[]),
            run: redo,
        },
        Tool {
            name: "playback",
            title: "Playback",
            description: "Moves the playhead, or plays and pauses the preview in the window. \
                Tools that take a time default to the playhead.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("action", one_of(&["seek", "play", "pause"], "What to do")),
                    ("time_us", time("Where to put the playhead, for seek")),
                ],
                &["action"],
            ),
            run: playback,
        },
        Tool {
            name: "select_clips",
            title: "Select clips",
            description: "Selects clips in the editor, so the user sees what is being worked on \
                (the inspector shows the first). An empty list clears the selection.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![("clip_ids", strings("The clips to select"))],
                &["clip_ids"],
            ),
            run: select_clips,
        },
        Tool {
            name: "open_window",
            title: "Open window",
            description: "Opens the Clipra window with the open project, so the user can watch \
                and the tools act on it from then on. Without a window the tools work headless.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![], &[]),
            run: open_window,
        },
    ]
}

fn status(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let host = call.host;
    let engine = host.engine();
    let project = host.project()?;
    let mut value = json!({
        "mode": host.mode().name(),
        "app_version": env!("CARGO_PKG_VERSION"),
        "screen": host.screen()?,
        "project": project.as_ref().map(|p| describe::project_brief(p)),
    });
    let map = value.as_object_mut().expect("an object");
    if project.is_some() {
        let view = host.view()?;
        map.insert("playhead_us".into(), view.playhead_us.into());
        map.insert("playing".into(), view.playing.into());
        map.insert("selection".into(), view.selection.into());
        map.insert("can_undo".into(), view.can_undo.into());
        map.insert("can_redo".into(), view.can_redo.into());
    }
    let gpu = match engine.gpu_opened() {
        Some(Ok(name)) => name,
        Some(Err(why)) => why,
        None => "opens when a frame or an export needs it".into(),
    };
    map.insert("gpu".into(), gpu.into());
    let store = engine.models();
    let catalog = ModelCatalog::get();
    let installed = |models: &[&clipra_ml::AiModel]| -> Vec<String> {
        models
            .iter()
            .filter(|m| store.is_installed(m))
            .map(|m| m.id.clone())
            .collect()
    };
    map.insert(
        "ai".into(),
        json!({
            "whisper_models": installed(&catalog.whisper()),
            "translation_models": installed(&catalog.translations()),
            "transcription_built_in": clipra_ml::whisper::Whisper::is_available(),
            "translation_built_in": clipra_ml::Marian::is_available(),
            // Cutout (person), Follow face and Auto-reframe (subject, face) need it.
            "vision_available": clipra_ml::OnnxRuntime::is_available(),
            "translation_languages": CaptionTranslator::languages(),
        }),
    );
    let running: Vec<Value> = call
        .jobs
        .list()
        .iter()
        .filter(|j| j.state().is_running())
        .map(|j| j.describe())
        .collect();
    if !running.is_empty() {
        map.insert("jobs".into(), running.into());
    }
    map.insert(
        "library".into(),
        engine.dirs.projects().to_string_lossy().into(),
    );
    map.insert(
        "export_folder".into(),
        engine.dirs.exports().to_string_lossy().into(),
    );
    Ok(ToolResult::json(&value))
}

fn list_projects(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let open = call.host.project()?.map(|p| p.id.clone());
    let projects: Vec<Value> = call
        .host
        .engine()
        .library
        .list()
        .iter()
        .map(|entry| {
            let mut brief = describe::project_brief(&entry.project);
            let edited = entry
                .edited
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            brief["edited_unix_seconds"] = edited.into();
            if open.as_deref() == Some(entry.project.id.as_str()) {
                brief["open"] = true.into();
            }
            brief
        })
        .collect();
    Ok(ToolResult::json(&json!({ "projects": projects })))
}

pub(super) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn create_project(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let mut project = Project::new(
        new_id(),
        args.opt_str("name")
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("Untitled project"),
    );
    if let Some(name) = args.opt_str("aspect_ratio") {
        project.format.ratio = describe::parse_ratio(name).ok_or("Unknown aspect_ratio.")?;
    }
    if let Some(name) = args.opt_str("resolution") {
        project.format.resolution =
            describe::parse_resolution(name).ok_or("Unknown resolution.")?;
    }
    if let Some(fps) = args.opt_i64("frame_rate") {
        project.format.frame_rate =
            describe::parse_frame_rate(fps).ok_or("frame_rate is one of 24, 25, 30, 50 and 60.")?;
    }
    if let Some(name) = args.opt_str("layout") {
        project.format.layout = describe::parse_layout(name).ok_or("Unknown layout.")?;
    }
    if let Some(name) = args.opt_str("background") {
        project.format.background =
            describe::parse_background(name).ok_or("Unknown background.")?;
    }
    project.created_at_millis = now_millis();
    let files = args.opt_strs("files")?.unwrap_or_default();
    // Unreadable files fail the call before anything is made.
    let assets = super::timeline::inspect_files(&files)?;
    call.host
        .engine()
        .library
        .save(&project)
        .map_err(|e| format!("The project could not be saved: {e}"))?;
    let id = project.id.clone();
    call.host.open(project).map_err(|e| match e {
        // The new project is in the library; only the open one keeps it from opening (#230).
        HostError::NotSaved(_) => format!(
            "{e} The new project {id:?} is made and saved: open_project opens it once the open \
             one is saved."
        )
        .into(),
        e => super::ToolError::from(e),
    })?;
    let mut answer = json!({ "created": true, "project_id": id });
    if !assets.is_empty() {
        let placed = super::timeline::place_assets(call, assets, true)?;
        answer["imported"] = placed;
    }
    let project = call.project()?;
    answer["project"] = describe::project_brief(&project);
    Ok(ToolResult::json(&answer))
}

fn open_project(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let id = args.str("project_id")?;
    // The open project opens again as the editor has it: until `open` saves it, the library
    // holds an older save, or one it can't read while saves fail (#230).
    let project = match call.host.project()?.filter(|p| p.id == id) {
        Some(open) => Project::clone(&open),
        None => call.host.engine().library.load(id).map_err(|e| {
            format!("No project {id:?} in the library ({e}); list_projects lists them.")
        })?,
    };
    call.host.open(project)?;
    let project = call.project()?;
    Ok(ToolResult::json(&describe::project(&project)))
}

fn close_project(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let closed = call.host.project()?;
    call.host.close()?;
    Ok(ToolResult::json(&json!({
        "closed": closed.map(|p| p.id.clone()),
    })))
}

/// Renames the open project, as an edit.
struct Rename(String);

impl EditCommand for Rename {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        Ok(Project {
            name: self.0.clone(),
            ..project.clone()
        })
    }
}

fn rename_project(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let name = args.str("name")?.trim().to_string();
    if name.is_empty() {
        return Err("The name can't be empty.".into());
    }
    let open = call.host.project()?;
    let id = match (args.opt_str("project_id"), &open) {
        (Some(id), _) => id.to_string(),
        (None, Some(p)) => p.id.clone(),
        (None, None) => return Err("No project is open: give project_id.".into()),
    };
    if open.as_ref().is_some_and(|p| p.id == id) {
        call.apply(Rename(name.clone()))?;
    } else {
        call.host
            .engine()
            .library
            .rename(&id, &name)
            .map_err(|e| refusal(e, &format!("Project {id:?} could not be renamed")))?;
        call.host.library_changed();
    }
    Ok(ToolResult::json(
        &json!({ "renamed": true, "project_id": id, "name": name }),
    ))
}

fn duplicate_project(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let open = call.host.project()?;
    let id = match (args.opt_str("project_id"), &open) {
        (Some(id), _) => id.to_string(),
        (None, Some(p)) => p.id.clone(),
        (None, None) => return Err("No project is open: give project_id.".into()),
    };
    let library = &call.host.engine().library;
    // The open project's latest edits are in the copy too.
    if let Some(p) = open.as_ref().filter(|p| p.id == id) {
        library
            .save(p)
            .map_err(|e| format!("The project could not be saved: {e}"))?;
    }
    let original = library
        .load(&id)
        .map_err(|e| format!("No project {id:?} in the library ({e})."))?;
    let name = args
        .opt_str("name")
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} copy", original.name));
    let copy = library
        .duplicate(&id, &name, now_millis())
        .map_err(|e| format!("The project could not be copied: {e}"))?;
    call.host.library_changed();
    Ok(ToolResult::json(&json!({
        "duplicated": true,
        "project": describe::project_brief(&copy),
    })))
}

fn delete_project(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let id = args.str("project_id")?;
    if call.host.project()?.is_some_and(|p| p.id == id) {
        return Err("That project is open: close it first (close_project).".into());
    }
    let library = &call.host.engine().library;
    let name = library
        .load(id)
        .map_err(|e| format!("No project {id:?} in the library ({e})."))?
        .name;
    library
        .delete(id)
        .map_err(|e| refusal(e, "The project could not be deleted"))?;
    call.host.library_changed();
    Ok(ToolResult::json(
        &json!({ "deleted": true, "project_id": id, "name": name }),
    ))
}

/// Why the library refused a change: `failed`, and the error; a project open in another Clipra
/// says what to do instead.
fn refusal(e: LibraryError, failed: &str) -> String {
    match e {
        LibraryError::OpenElsewhere(_) => HostError::OpenElsewhere.to_string(),
        e => format!("{failed}: {e}"),
    }
}

fn undo(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    call.project()?;
    Ok(match call.host.undo()? {
        Some(project) => ToolResult::json(&json!({
            "undone": true,
            "project_duration_us": project.duration_us(),
        })),
        None => ToolResult::text("There is nothing to undo."),
    })
}

fn redo(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    call.project()?;
    Ok(match call.host.redo()? {
        Some(project) => ToolResult::json(&json!({
            "redone": true,
            "project_duration_us": project.duration_us(),
        })),
        None => ToolResult::text("There is nothing to redo."),
    })
}

fn playback(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.project()?;
    match args.str("action")? {
        "seek" => call.host.seek(args.i64("time_us")?)?,
        "play" => call.host.play(true)?,
        "pause" => call.host.play(false)?,
        _ => return Err("action is seek, play or pause.".into()),
    }
    let view = call.host.view()?;
    Ok(ToolResult::json(&json!({
        "playhead_us": view.playhead_us,
        "playing": view.playing,
    })))
}

fn select_clips(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let ids = args.strs("clip_ids")?;
    if let Some(unknown) = ids.iter().find(|id| project.find_clip(id).is_none()) {
        return Err(format!("There is no clip {unknown:?}.").into());
    }
    call.host.select(ids)?;
    Ok(ToolResult::json(
        &json!({ "selection": call.host.view()?.selection }),
    ))
}

fn open_window(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    match call.host.mode() {
        Mode::Window => Ok(ToolResult::text(
            "The Clipra window is open; the tools act on it.",
        )),
        // `clipra --mcp` opens the window itself (router.rs); a host on its own can't.
        Mode::Headless => Err("The window can only be opened through clipra --mcp.".into()),
    }
}
