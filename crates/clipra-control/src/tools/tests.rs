//! The tools headless, on a library of their own: what an agent sees and what the project
//! becomes. The frame and export tests need a GPU and skip without one.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clipra_engine::settings::Settings;
use clipra_model::export::{
    CaptionMode, ExportDefaults, ExportExtra, ExportQuality, ExportSettings, VideoCodec,
};
use clipra_model::{AddLayer, EditCommand, EditRejected, Project};
use clipra_platform::AppDirs;
use serde_json::{Value, json};

use super::*;
use crate::headless::HeadlessHost;
use crate::host::Host;
use crate::jobs::Jobs;

mod captions;
mod look;
mod session;
mod timeline;

struct Agent {
    host: Arc<dyn Host>,
    jobs: Arc<Jobs>,
    root: PathBuf,
}

impl Agent {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("clipra-control-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let dirs = AppDirs::under(&root);
        dirs.create().unwrap();
        Self {
            host: Arc::new(HeadlessHost::new(dirs)),
            jobs: Arc::new(Jobs::new("h")),
            root,
        }
    }

    fn call(&self, tool: &str, arguments: Value) -> ToolResult {
        call(
            &self.host,
            &self.jobs,
            tool,
            Some(&arguments),
            &|_, _| {},
            &AtomicBool::new(false),
        )
    }

    /// The JSON a call answered, which must not be an error.
    fn ok(&self, tool: &str, arguments: Value) -> Value {
        let before = self.host.project().unwrap();
        let result = self.call(tool, arguments);
        assert!(!result.is_error, "{tool}: {}", result.first_text());
        self.undo_and_redo(tool, before);
        serde_json::from_str(result.first_text()).unwrap_or(Value::Null)
    }

    /// When `tool` changed the open project, one undo gives `before` back and a redo the
    /// project after the call.
    fn undo_and_redo(&self, tool: &str, before: Option<Arc<Project>>) {
        if matches!(tool, "undo" | "redo") {
            return;
        }
        let (Some(before), Some(after)) = (before, self.host.project().unwrap()) else {
            return;
        };
        if before.id != after.id || before == after {
            return;
        }
        self.host.undo().unwrap();
        assert_eq!(
            self.project(),
            before,
            "{tool}: one undo does not give the project before the call back"
        );
        self.host.redo().unwrap();
        assert_eq!(
            self.project(),
            after,
            "{tool}: redo does not give the project after the call back"
        );
    }

    /// The text of a call that must fail.
    fn refused(&self, tool: &str, arguments: Value) -> String {
        let before = self.host.project().unwrap();
        let result = self.call(tool, arguments);
        assert!(
            result.is_error,
            "{tool} went through: {}",
            result.first_text()
        );
        assert_eq!(
            self.host.project().unwrap(),
            before,
            "{tool}: the refused call changed the project"
        );
        result.first_text().to_string()
    }

    fn project(&self) -> Arc<Project> {
        self.host.project().unwrap().unwrap()
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.host.close().ok();
        std::fs::remove_dir_all(&self.root).ok();
    }
}

/// A golden test's media, as an absolute path (not canonicalized: Windows would make it a
/// verbatim path).
fn golden(name: &str) -> String {
    test_file("golden", name)
}

/// As [`golden`], from any folder of `tests/`.
fn test_file(folder: &str, name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join(folder)
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// Opens a project with `frame-numbers.mp4` on L1 from 0 to 3 000 000, and returns its clip and
/// media ids.
fn opened_clip(agent: &Agent) -> (String, String) {
    let created = agent.ok(
        "create_project",
        json!({"name": "Clip", "files": [golden("frame-numbers.mp4")]}),
    );
    let imported = &created["imported"][0];
    (
        imported["clip_id"].as_str().unwrap().to_string(),
        imported["media_id"].as_str().unwrap().to_string(),
    )
}

/// The JSON a job tool answered. While the job runs, the first content item is the note
/// `with_note` puts first, so the JSON is the last item instead of the first `Agent::ok` reads.
fn job_json(result: &ToolResult) -> Value {
    result
        .content
        .last()
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str)
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or(Value::Null)
}

#[test]
fn every_tool_is_described_with_a_valid_schema() {
    let mut names = std::collections::HashSet::new();
    for tool in catalog() {
        assert!(names.insert(tool.name), "{} twice", tool.name);
        assert!(
            tool.name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{}",
            tool.name
        );
        assert!(
            tool.description.len() > 20,
            "{} needs a description",
            tool.name
        );
        assert!(
            !tool.description.contains('\u{2014}'),
            "{}: no em dashes",
            tool.name
        );
        assert_eq!(tool.schema["type"], "object");
        let properties = tool.schema["properties"].as_object().unwrap();
        for required in tool.schema["required"].as_array().unwrap() {
            assert!(
                properties.contains_key(required.as_str().unwrap()),
                "{} requires {required} it doesn't take",
                tool.name
            );
        }
        for (name, property) in properties {
            assert!(
                property.get("type").is_some() && property.get("description").is_some(),
                "{}.{name} needs a type and a description",
                tool.name
            );
        }
    }
    assert_eq!(list()["tools"].as_array().unwrap().len(), catalog().len());
}

#[test]
fn arguments_are_checked_before_anything_runs() {
    let agent = Agent::new("arguments");
    assert!(agent.refused("nope", json!({})).contains("no tool called"));
    let unknown = agent.refused("create_project", json!({"nmae": "Typo"}));
    assert!(unknown.contains("Unknown argument \"nmae\"") && unknown.contains("name"));
    assert!(
        agent
            .refused("open_project", json!({}))
            .contains("project_id is required")
    );
    assert!(
        agent
            .refused("create_project", json!({"name": 3}))
            .contains("must be a string")
    );
    assert!(
        agent
            .refused("create_project", json!({"aspect_ratio": "5:3"}))
            .contains("one of")
    );
    assert!(
        agent
            .refused("get_project", json!({}))
            .contains("No project is open")
    );
}

#[test]
fn an_agent_edits_a_project_and_it_is_saved() {
    let agent = Agent::new("edits");
    let created = agent.ok(
        "create_project",
        json!({"name": "Lisbon weekend", "aspect_ratio": "16:9", "frame_rate": 25}),
    );
    let id = created["project_id"].as_str().unwrap().to_string();
    assert_eq!(created["project"]["format"]["frame_rate"], 25);

    // Text over the video goes above L1.
    let added = agent.ok(
        "add_text",
        json!({"text": "Day one", "start_us": 0, "duration_us": 4_000_000}),
    );
    let text = added["clip_id"].as_str().unwrap().to_string();
    let project = agent.project();
    assert_eq!(project.layers.len(), 2);
    assert_eq!(project.layers[1].clips[0].id, text);
    assert_eq!(agent.host.view().unwrap().selection, vec![text.clone()]);

    // A background colour makes it a card (SetText's rule), in one undo step with the fade.
    let updated = agent.ok(
        "update_clip",
        json!({"clip_id": text, "changes": {
            "text": {"background": 0xFF000000_i64, "size": 0.1},
            "animation": {"enter": "fade_up"},
        }}),
    );
    assert_eq!(updated["clip"]["type"], "text_card");
    assert_eq!(updated["clip"]["animation"]["enter"], "fade_up");
    let refused = agent.refused(
        "update_clip",
        json!({"clip_id": text, "changes": {"animation": {"enter": "zoom_in"}}}),
    );
    assert!(refused.contains("text_animations"), "{refused}");
    assert!(
        agent
            .refused(
                "update_clip",
                json!({"clip_id": text, "changes": {"startUs": 5}})
            )
            .contains("move_clip")
    );

    let split = agent.ok("split_clip", json!({"at_us": 1_500_000}));
    assert_eq!(split["added_clips"].as_array().unwrap().len(), 1);
    assert_eq!(agent.project().layers[1].clips.len(), 2);
    agent.ok("undo", json!({}));
    assert_eq!(agent.project().layers[1].clips.len(), 1);
    agent.ok("redo", json!({}));
    assert_eq!(agent.project().layers[1].clips.len(), 2);

    // A locked layer refuses edits, and says so.
    let layer = agent.project().layers[1].id.clone();
    agent.ok("set_layer", json!({"layer_id": layer, "locked": true}));
    let refused = agent.refused("delete_clips", json!({"clip_ids": [text]}));
    assert!(
        refused.contains("locked") && refused.contains("unchanged"),
        "{refused}"
    );
    agent.ok(
        "set_layer",
        json!({"layer_id": layer, "locked": false, "hidden": true}),
    );
    assert!(agent.project().layers[1].hidden && !agent.project().layers[1].locked);

    let seen = agent.ok("get_project", json!({}));
    assert_eq!(seen["layers"][1]["clips"][0]["text"], "Day one");
    let clip = agent.ok("get_clip", json!({"clip_id": text}));
    assert_eq!(clip["text"]["text"], "Day one");

    agent.ok("rename_project", json!({"name": "Lisbon, day one"}));
    agent.ok("close_project", json!({}));
    let projects = agent.ok("list_projects", json!({}));
    assert_eq!(projects["projects"][0]["name"], "Lisbon, day one");
    let reopened = agent.ok("open_project", json!({"project_id": id}));
    assert_eq!(reopened["layers"][1]["clips"].as_array().unwrap().len(), 2);
    assert!(
        agent
            .refused("delete_project", json!({"project_id": id}))
            .contains("close it")
    );
}

#[test]
fn catalogs_name_what_the_tools_take() {
    let agent = Agent::new("catalogs");
    let filters = agent.ok("list_catalog", json!({"kind": "filters"}));
    assert!(
        filters["looks"]
            .as_array()
            .unwrap()
            .contains(&json!("vivid"))
    );
    let templates = agent.ok("list_catalog", json!({"kind": "text_templates"}));
    assert!(
        templates["templates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "lower_third")
    );
    let blends = agent.ok("list_catalog", json!({"kind": "blend_modes"}));
    assert!(blends.as_array().unwrap().contains(&json!("Screen")));
    let export = agent.ok("list_catalog", json!({"kind": "export"}));
    assert_eq!(export["sound_rates"], json!([44_100, 48_000]));
    let models = agent.ok("list_models", json!({}));
    assert!(
        models["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["model_id"] == "whisper-base")
    );
}

#[test]
fn imported_media_goes_on_the_timeline_and_can_be_looked_at() {
    let agent = Agent::new("media");
    let created = agent.ok(
        "create_project",
        json!({"name": "Frames", "files": [golden("frame-numbers.mp4")]}),
    );
    let imported = &created["imported"][0];
    let media = imported["media_id"].as_str().unwrap().to_string();
    let first = imported["clip_id"].as_str().unwrap().to_string();
    assert_eq!(imported["duration_us"], 3_000_000);
    assert!(
        agent
            .refused("import_media", json!({"paths": ["relative.mp4"]}))
            .contains("absolute")
    );
    // A photo cut short while it was copied is refused with its name, and the whole one before
    // it isn't imported either (#420).
    let cut = agent.root.join("cut.heic");
    let whole = std::fs::read(test_file("media", "photo-grid.heic")).unwrap();
    std::fs::write(&cut, &whole[..whole.len() * 60 / 100]).unwrap();
    let refused = agent.refused(
        "import_media",
        json!({"paths": [test_file("media", "photo.png"), cut]}),
    );
    assert!(
        refused.ends_with(
            "cut.heic\" can't be imported: no picture can be decoded, the file is damaged"
        ),
        "{refused}"
    );

    // A second clip of its middle second, right after the first.
    let added = agent.ok(
        "add_clip",
        json!({"media_id": media, "start_us": 3_000_000, "in_us": 1_000_000, "out_us": 2_000_000}),
    );
    let second = added["clip_id"].as_str().unwrap().to_string();
    let project = agent.project();
    assert_eq!(project.layers.len(), 1);
    assert_eq!(project.duration_us(), 4_000_000);

    agent.ok(
        "set_transition",
        json!({"clip_id": first, "transition": "dissolve", "duration_us": 400_000}),
    );
    assert_eq!(agent.project().transitions.len(), 1);
    assert!(
        agent
            .refused(
                "set_transition",
                json!({"clip_id": second, "transition": "dissolve"})
            )
            .contains("no cut")
    );
    agent.ok("set_filter", json!({"clip_id": second, "filter": "noir"}));
    // Numbers read as the project file writes them.
    let clip = agent.ok("get_clip", json!({"clip_id": second}));
    assert_eq!(clip["effects"][0]["strength"], json!(0.8));
    assert!(
        agent
            .refused(
                "set_filter",
                json!({"clip_id": second, "filter": "sparkle"})
            )
            .contains("Unknown filter")
    );
    let speed = agent.ok("set_speed", json!({"clip_id": second, "rate": 2.0}));
    assert_eq!(speed["clip"]["duration_us"], 500_000);

    let frame = agent.call(
        "render_frame",
        json!({"times_us": [0, 3_100_000], "size": 160}),
    );
    if frame.is_error && frame.first_text().contains("No usable GPU") {
        eprintln!("skipped the frames: {}", frame.first_text());
        return;
    }
    assert!(!frame.is_error, "{}", frame.first_text());
    let images: Vec<&Value> = frame
        .content
        .iter()
        .filter(|c| c["type"] == "image")
        .collect();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0]["mimeType"], "image/png");
    // The PNG signature, base64.
    assert!(
        images[0]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
}

/// Replace (#6): a file is imported and played in the clip in one undo step, or media of the
/// project is; text clips and locked layers are refused.
#[test]
fn a_clip_plays_other_media_in_one_undo_step() {
    let agent = Agent::new("replace");
    let created = agent.ok(
        "create_project",
        json!({"name": "Replace", "files": [golden("frame-numbers.mp4")]}),
    );
    let clip = created["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let video = created["imported"][0]["media_id"]
        .as_str()
        .unwrap()
        .to_string();
    let before = agent.project();

    // A photo from a file: it keeps the clip's place and length.
    let replaced = agent.ok(
        "replace_media",
        json!({"clip_id": clip, "path": golden("filters/vivid.png")}),
    );
    assert_eq!(replaced["clip"]["type"], "photo");
    assert_eq!(replaced["clip"]["start_us"], 0);
    assert_eq!(replaced["clip"]["duration_us"], 3_000_000);
    let photo = replaced["clip"]["media_id"].as_str().unwrap().to_string();
    assert_ne!(photo, video);
    assert_eq!(agent.project().media.len(), 2);
    // One undo takes back the import with the swap.
    agent.ok("undo", json!({}));
    assert_eq!(agent.project(), before);
    agent.ok("redo", json!({}));
    assert_eq!(agent.project().media.len(), 2);

    // Back to the video by its media id: nothing is imported.
    let back = agent.ok("replace_media", json!({"clip_id": clip, "media_id": video}));
    assert_eq!(back["clip"]["type"], "video");
    assert_eq!(back["clip"]["media_id"], video.as_str());
    assert_eq!(agent.project().media.len(), 2);

    let both = agent.refused(
        "replace_media",
        json!({"clip_id": clip, "media_id": photo, "path": golden("quadrants.mp4")}),
    );
    assert!(both.contains("not both"), "{both}");
    let neither = agent.refused("replace_media", json!({"clip_id": clip}));
    assert!(
        neither.contains("path") && neither.contains("media_id"),
        "{neither}"
    );
    let unknown = agent.refused(
        "replace_media",
        json!({"clip_id": clip, "media_id": "nope"}),
    );
    assert!(unknown.contains("no media"), "{unknown}");
    let relative = agent.refused("replace_media", json!({"clip_id": clip, "path": "a.mp4"}));
    assert!(relative.contains("absolute"), "{relative}");

    let text = agent.ok(
        "add_text",
        json!({"text": "Day one", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let not_media = agent.refused("replace_media", json!({"clip_id": text, "media_id": photo}));
    assert!(not_media.contains("text clip"), "{not_media}");

    let layer = agent.project().layers[0].id.clone();
    agent.ok("set_layer", json!({"layer_id": layer, "locked": true}));
    let locked = agent.refused("replace_media", json!({"clip_id": clip, "media_id": photo}));
    assert!(
        locked.contains("locked") && locked.contains("unchanged"),
        "{locked}"
    );
}

/// A command that panics on what it is given, as the mobile `require` throws.
struct Panics;

impl EditCommand for Panics {
    fn apply(&self, _: &Project) -> Result<Project, EditRejected> {
        panic!("Failed requirement.")
    }
}

#[test]
fn a_panicking_command_is_refused_and_the_project_kept() {
    let agent = Agent::new("panics");
    agent.ok("create_project", json!({}));
    let before = agent.project();
    let call = Call {
        host: &agent.host,
        jobs: &agent.jobs,
        progress: &|_, _| {},
        stop: &AtomicBool::new(false),
    };
    assert!(call.apply(Panics).is_err());
    assert_eq!(agent.project(), before);
    // And the session goes on.
    assert!(call.apply(AddLayer::new("L2")).is_ok());
}

/// #97: Follow face's checks, which need no AI. A text clip has no face, a locked layer and an
/// unknown effect are refused, off on a mask that doesn't follow changes nothing, and
/// `update_clip` leaves `mask.followFace` to `follow_face` (the flag alone kept the mask still).
#[test]
fn follow_face_is_checked_and_update_clip_leaves_it_to_its_tool() {
    let agent = Agent::new("follow-face-checks");
    let created = agent.ok(
        "create_project",
        json!({"name": "Faces", "aspect_ratio": "16:9", "files": [golden("frame-numbers.mp4")]}),
    );
    let clip = created["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let text = agent.ok(
        "add_text",
        json!({"text": "Hello", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let no_face = agent.refused("follow_face", json!({"clip_id": text}));
    assert!(no_face.contains("video and photo"), "{no_face}");
    let unknown = agent.refused("follow_face", json!({"clip_id": clip, "effect": "sparkle"}));
    assert!(unknown.contains("Unknown effect"), "{unknown}");

    // Off on a clip whose mask doesn't follow: nothing to stop, and no undo step.
    let before = agent.project();
    let off = agent.ok("follow_face", json!({"clip_id": clip, "off": true}));
    assert_eq!(off["following"], false);
    assert_eq!(agent.project(), before);

    // The flag is follow_face's; the rest of the mask is update_clip's.
    let flag = agent.refused(
        "update_clip",
        json!({"clip_id": clip, "changes": {"mask": {"shape": "Oval", "followFace": true}}}),
    );
    assert!(flag.contains("follow_face"), "{flag}");
    assert_eq!(agent.project(), before);
    agent.ok(
        "update_clip",
        json!({"clip_id": clip, "changes": {"mask": {"shape": "Oval", "effect": "blur"}}}),
    );
    let mask = agent.project().find_clip(&clip).unwrap().1.mask.clone();
    assert!(mask.is_some_and(|m| !m.follow_face && m.effect.as_deref() == Some("blur")));
    // A mask that limits Blur doesn't take another effect from follow_face.
    let other = agent.refused("follow_face", json!({"clip_id": clip, "effect": "mosaic"}));
    assert!(other.contains("limits blur"), "{other}");

    let layer = agent.project().layers[0].id.clone();
    agent.ok("set_layer", json!({"layer_id": layer, "locked": true}));
    let locked = agent.refused("follow_face", json!({"clip_id": clip}));
    assert!(locked.contains("locked"), "{locked}");
}

/// #476: on a video from which no picture can be decoded, `follow_face` fails and says why, and
/// a job that is cancelled still ends as cancelled. Skips without ONNX Runtime.
#[test]
fn follow_face_fails_without_a_picture_and_still_ends_cancelled() {
    if let Err(e) = clipra_ml::OnnxRuntime::get() {
        eprintln!("skipped: {e}");
        return;
    }
    let agent = Agent::new("follow-face-no-picture");
    let open = |name: &str| {
        let created = agent.ok(
            "create_project",
            json!({"name": name, "files": [test_file("media", name)]}),
        );
        created["imported"][0]["clip_id"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let clip = open("frame-numbers-refresh-none.mp4");
    let why = agent.refused("follow_face", json!({"clip_id": clip}));
    assert!(
        why.ends_with(
            "failed: The face couldn't be tracked (no picture could be decoded). \
             The clip is unchanged."
        ),
        "{why}"
    );

    let clip = open("frame-numbers-long.mp4");
    let started = agent.call("follow_face", json!({"clip_id": clip, "wait_seconds": 0}));
    assert!(!started.is_error, "{}", started.first_text());
    let job_id = job_json(&started)["job_id"].clone();
    let ended = agent.ok("job_cancel", json!({"job_id": job_id}));
    assert_eq!(ended["state"], "cancelled", "{ended}");
}

/// #97: Auto-reframe with Fixed, which needs no AI: a 9:16 copy named after its format is saved
/// and opened, its video cropped in the middle, and the project stays as it was. The project's
/// own ratio is refused, and with `open` false the project stays open.
#[test]
fn auto_reframe_makes_a_copy_in_another_ratio() {
    let agent = Agent::new("auto-reframe");
    let created = agent.ok(
        "create_project",
        json!({"name": "Lisbon weekend", "aspect_ratio": "16:9", "files": [golden("frame-numbers.mp4")]}),
    );
    let original = created["project_id"].as_str().unwrap().to_string();
    let same = agent.refused("auto_reframe", json!({"aspect_ratio": "16:9"}));
    assert!(
        same.contains("16:9 already") && same.contains("9:16"),
        "{same}"
    );
    assert!(
        agent
            .refused(
                "auto_reframe",
                json!({"aspect_ratio": "9:16", "motion": 101})
            )
            .contains("motion")
    );

    let made = agent.ok(
        "auto_reframe",
        json!({"aspect_ratio": "9:16", "follow": "fixed"}),
    );
    assert_eq!(made["kind"], "auto_reframe");
    assert_eq!(made["state"], "done", "{made}");
    let result = &made["result"];
    assert_eq!(result["name"], "Lisbon weekend · Shorts");
    assert_eq!(result["cropped_clips"], 1);
    assert_eq!(result["opened"], true);
    let copy = agent.project();
    assert_eq!(copy.id, result["project_id"].as_str().unwrap());
    assert_ne!(copy.id, original);
    assert_eq!(copy.format.ratio.label(), "9:16");
    assert_eq!(copy.layers[0].clips.len(), 1);
    let library = &agent.host.engine().library;
    let kept = library.load(&original).unwrap();
    assert_eq!(kept.format.ratio.label(), "16:9");
    assert_eq!(kept.name, "Lisbon weekend");

    // From the copy, a square one that is saved but not opened.
    let square = agent.ok(
        "auto_reframe",
        json!({"aspect_ratio": "1:1", "follow": "fixed", "open": false, "name": "Square cut"}),
    );
    assert_eq!(square["result"]["opened"], false);
    assert_eq!(agent.project().id, copy.id);
    let id = square["result"]["project_id"].as_str().unwrap();
    let saved = library.load(id).unwrap();
    assert_eq!(
        (saved.name.as_str(), saved.format.ratio.label().as_str()),
        ("Square cut", "1:1")
    );

    // #230: while the open project can't be saved it stays open, and the copy is saved but not
    // opened, with a note that says why.
    let file = AppDirs::under(&agent.root).project_file(&copy.id);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    agent.ok("rename_project", json!({"name": "Shorts, renamed"}));
    let unsaved = agent.ok(
        "auto_reframe",
        json!({"aspect_ratio": "1:1", "follow": "fixed", "name": "Square again"}),
    );
    assert_eq!(unsaved["result"]["opened"], false, "{unsaved}");
    let note = unsaved["result"]["note"].as_str().unwrap_or_default();
    assert!(
        note.contains("couldn't be saved") && note.contains("project file:"),
        "{note}"
    );
    assert_eq!(agent.project().id, copy.id);
    std::fs::remove_dir(&file).unwrap();
}

/// T5: #163. On a Blur project, a video placed whole as it was added (Fit) is counted and
/// cropped like one that covers the frame: the copy's clip covers the frame (Fill).
#[test]
fn auto_reframe_crops_a_blur_projects_clips() {
    let agent = Agent::new("auto-reframe-blur");
    agent.ok(
        "create_project",
        json!({
            "name": "Lisbon weekend",
            "aspect_ratio": "16:9",
            "background": "blur",
            "files": [golden("frame-numbers.mp4")]
        }),
    );
    let made = agent.ok(
        "auto_reframe",
        json!({"aspect_ratio": "9:16", "follow": "fixed"}),
    );
    assert_eq!(made["state"], "done", "{made}");
    assert_eq!(made["result"]["cropped_clips"], 1);
    let copy = agent.project();
    assert_eq!(copy.layers[0].clips.len(), 1);
    assert_eq!(
        copy.layers[0].clips[0].transform.value,
        clipra_model::Transform::default()
    );
}

/// MediaPipe's test portrait from the dev cache, with ONNX Runtime to find its face; `None`
/// (with a message) without either.
fn portrait() -> Option<String> {
    if let Err(e) = clipra_ml::OnnxRuntime::get() {
        eprintln!("skipped: {e}");
        return None;
    }
    let found = clipra_ml::onnx::dev_caches()
        .into_iter()
        .map(|c| c.join("mediapipe").join("portrait.jpg"))
        .find(|p| p.is_file());
    if found.is_none() {
        eprintln!(
            "skipped: no portrait in the dev cache (cargo xtask models, or \
             CLIPRA_FETCH_MODELS=1 cargo test -p clipra-ml --test vision)"
        );
    }
    found.map(|p| p.to_string_lossy().into_owned())
}

/// #97: Follow face and Auto-reframe from an agent, on the portrait. The mask follows the face
/// (an oval over it, hiding it in Mosaic) in one undo step, and off stops it; a copy reframed
/// following the face is made and opened.
#[test]
fn an_agent_follows_a_face_and_reframes_on_it() {
    let Some(portrait) = portrait() else {
        return;
    };
    let agent = Agent::new("follow-face");
    let created = agent.ok(
        "create_project",
        json!({"name": "Portrait", "aspect_ratio": "16:9", "files": [portrait]}),
    );
    let clip = created["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let before = agent.project();

    let followed = agent.ok("follow_face", json!({"clip_id": clip}));
    assert_eq!(followed["state"], "done", "{followed}");
    assert_eq!(followed["result"]["effect"], "mosaic");
    let project = agent.project();
    let (_, followed_clip) = project.find_clip(&clip).unwrap();
    let mask = followed_clip.mask.clone().expect("a mask over the face");
    assert!(mask.follow_face && !followed_clip.mask_keyframes.is_empty());
    assert_eq!(mask.shape, clipra_model::MaskShape::Oval);
    // The portrait's face, as the engine's face tracking test finds it.
    assert!((mask.x - 0.487).abs() < 0.05, "{mask:?}");
    assert!(followed_clip.effects.iter().any(|e| e.r#type == "mosaic"));
    agent.ok("undo", json!({}));
    assert_eq!(agent.project(), before);
    agent.ok("redo", json!({}));

    // update_clip changes the rest of a following mask, not whether it follows.
    agent.ok(
        "update_clip",
        json!({"clip_id": clip, "changes": {"mask": {"feather": 0.1}}}),
    );
    let refused = agent.refused(
        "update_clip",
        json!({"clip_id": clip, "changes": {"mask": {"followFace": false}}}),
    );
    assert!(refused.contains("off"), "{refused}");

    let off = agent.ok("follow_face", json!({"clip_id": clip, "off": true}));
    assert_eq!(off["following"], false);
    let project = agent.project();
    let (_, still) = project.find_clip(&clip).unwrap();
    assert!(still.mask.as_ref().is_some_and(|m| !m.follow_face));
    assert!(still.mask_keyframes.is_empty());

    let reframed = agent.ok(
        "auto_reframe",
        json!({"aspect_ratio": "9:16", "follow": "face"}),
    );
    assert_eq!(reframed["state"], "done", "{reframed}");
    assert_eq!(reframed["result"]["cropped_clips"], 1);
    assert_eq!(agent.project().format.ratio.label(), "9:16");
}

/// #99: a never-exported project's export starts from the user's Export defaults, not the
/// tool's own H.264/Recommended/Burn in.
#[test]
fn export_starts_from_the_export_defaults_on_a_never_exported_project() {
    let agent = Agent::new("export-defaults");
    let settings = Settings {
        export_defaults: Some(ExportDefaults {
            codec: VideoCodec::H264,
            quality: ExportQuality::High,
            captions: CaptionMode::Off,
        }),
        ..Settings::default()
    };
    settings
        .save(&AppDirs::under(&agent.root).settings_file())
        .unwrap();
    agent.ok(
        "create_project",
        json!({"name": "Frames", "files": [golden("frame-numbers.mp4")]}),
    );

    let result = agent.call("export", json!({"quality": "Smaller", "wait_seconds": 0}));
    if result.is_error && result.first_text().contains("No usable GPU") {
        eprintln!("skipped the export: {}", result.first_text());
        assert_eq!(agent.project().export_settings, None);
        return;
    }
    assert!(!result.is_error, "{}", result.first_text());

    let project = agent.project();
    assert_eq!(
        project.export_settings,
        Some(ExportSettings {
            quality: ExportQuality::Smaller,
            captions: CaptionMode::Off,
            ..ExportSettings::for_project(&project.format)
        })
    );

    let listed = agent.ok("jobs", json!({}));
    for job in listed["jobs"].as_array().unwrap() {
        if job["state"] == "running" {
            agent.ok("job_cancel", json!({"job_id": job["job_id"]}));
        }
    }
}

/// #326, the issue's steps: a video whose sound is detached, unlinked and left alone exports as a
/// WAV, without the GPU being opened, so also where there is none.
#[test]
fn a_project_that_is_only_sound_exports_as_a_wav_without_a_gpu() {
    let agent = Agent::new("export-sound");
    let created = agent.ok(
        "create_project",
        json!({"name": "Tone", "files": [test_file("media", "tone-late.mp4")]}),
    );
    let video = created["imported"][0]["clip_id"].as_str().unwrap();
    agent.ok("detach_audio", json!({"clip_id": video}));
    agent.ok("unlink_clip", json!({"clip_id": video}));
    agent.ok("delete_clips", json!({"clip_ids": [video]}));
    let project = agent.project();
    assert!(project.is_sound_only());

    let refused = agent.refused("export", json!({"sound_rate": 96_000}));
    assert!(refused.contains("44100 or 48000"), "{refused}");

    let asked = agent.root.join("out").join("tone.mp4");
    let ended = agent.ok(
        "export",
        json!({
            "path": asked.to_string_lossy(),
            "sound_rate": 44_100,
            "extras": ["Project", "Cover"],
            "codec": "AV1",
            "resolution": "2160p",
            "wait_seconds": 60,
        }),
    );
    assert_eq!(ended["state"], "done", "{ended}");
    let made = &ended["result"];
    let wav = agent.root.join("out").join("tone.wav");
    let otio = agent.root.join("out").join("tone.otio");
    assert_eq!(made["path"], json!(wav.to_string_lossy()));
    assert_eq!(made["extras"], json!([otio.to_string_lossy()]));
    let bytes = std::fs::read(&wav).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(bytes[22..28], [2, 0, 0x44, 0xac, 0, 0], "stereo, 44.1 kHz");
    let samples = made["samples"].as_u64().unwrap();
    assert_eq!(bytes.len() as u64, 44 + samples * 4);
    let expected = project.duration_us() as f64 * 44_100.0 / 1e6;
    assert!((samples as f64 - expected).abs() <= 1.0, "{samples}");
    assert!(otio.exists() && !asked.exists());

    // What was asked of the picture had no effect, on the file or on the project.
    assert_eq!(
        agent.project().export_settings,
        Some(ExportSettings {
            sound_rate: 44_100,
            extras: [ExportExtra::Project].into(),
            ..ExportSettings::for_project(&project.format)
        })
    );
    assert_eq!(agent.host.engine().gpu_opened(), None);

    // The default name, next to the other exports; the last export's rate.
    let again = agent.ok("export", json!({"wait_seconds": 60}));
    let path = again["result"]["path"].as_str().unwrap();
    assert!(path.ends_with("tone.wav"), "{path}");
    assert_eq!(again["result"]["samples"], made["samples"]);
}

/// #87: `delete_clips` takes a video and its detached sound together, and undo brings both back.
#[test]
fn delete_clips_takes_a_video_and_its_detached_sound_together() {
    let agent = Agent::new("delete-clips-linked");
    let created = agent.ok(
        "create_project",
        json!({"name": "Bursts", "files": [test_file("media", "bursts-gap.mp4")]}),
    );
    let video = created["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    agent.ok("detach_audio", json!({"clip_id": video}));
    let sound = agent.project().linked_partners(&video)[0].clone();

    agent.ok(
        "delete_clips",
        json!({"clip_ids": [video.clone(), sound.clone()], "ripple": true}),
    );
    assert!(agent.project().layers.iter().all(|l| l.clips.is_empty()));

    agent.ok("undo", json!({}));
    let project = agent.project();
    assert!(project.find_clip(&video).is_some());
    assert!(project.find_clip(&sound).is_some());
}

/// #139: `split_clip` without `clip_id` must split a video and its detached sound together,
/// not refuse the whole call as soon as the sound is linked to it.
#[test]
fn split_clip_without_an_id_takes_a_video_and_its_detached_sound_together() {
    let agent = Agent::new("split-clip-linked");
    let created = agent.ok(
        "create_project",
        json!({"name": "Bursts", "files": [test_file("media", "bursts-gap.mp4")]}),
    );
    let video = created["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    agent.ok("detach_audio", json!({"clip_id": video.clone()}));
    let sound = agent.project().linked_partners(&video)[0].clone();

    let split = agent.ok("split_clip", json!({"at_us": 1_500_000}));
    let added: Vec<String> = split["added_clips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    assert_eq!(2, added.len());

    let project = agent.project();
    assert_eq!(1_500_000, project.find_clip(&video).unwrap().1.end_us());
    assert_eq!(1_500_000, project.find_clip(&sound).unwrap().1.end_us());
    let video_right = added
        .iter()
        .find(|id| project.find_clip(id).unwrap().1.r#type == clipra_model::ClipType::Video)
        .unwrap();
    let sound_right = added
        .iter()
        .find(|id| project.find_clip(id).unwrap().1.r#type == clipra_model::ClipType::Audio)
        .unwrap();
    assert_eq!(
        vec![sound_right.clone()],
        project.linked_partners(video_right)
    );
}

/// #139: `split_clip` without `clip_id` skips a clip too close to its edge instead of refusing
/// everything, and refuses only when none is left.
#[test]
fn split_clip_without_an_id_skips_a_clip_too_close_to_its_edge() {
    let agent = Agent::new("split-clip-edges");
    let (video, _) = opened_clip(&agent);
    let added = agent.ok(
        "add_text",
        json!({"text": "Day one", "start_us": 0, "duration_us": 1_510_000}),
    );
    let text = added["clip_id"].as_str().unwrap().to_string();

    let split = agent.ok("split_clip", json!({"at_us": 1_500_000}));
    assert_eq!(1, split["added_clips"].as_array().unwrap().len());
    assert_eq!(
        1_510_000,
        agent.project().find_clip(&text).unwrap().1.duration_us
    );
    assert_eq!(
        1_500_000,
        agent.project().find_clip(&video).unwrap().1.end_us()
    );

    let refused = agent.refused("split_clip", json!({"at_us": 1_505_000}));
    assert!(
        refused.contains("1505000") && refused.contains("33334"),
        "{refused}"
    );
}

/// docs/agents/control.md says the tests run every tool, so each one is called by a test.
#[test]
fn every_tool_is_called_by_a_test() {
    let sources = [
        include_str!("tests.rs"),
        include_str!("tests/timeline.rs"),
        include_str!("tests/look.rs"),
        include_str!("tests/captions.rs"),
        include_str!("tests/session.rs"),
    ];
    // Whitespace out, so a call rustfmt breaks over lines counts.
    let code: String = sources
        .concat()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let missing: Vec<&str> = catalog()
        .iter()
        .map(|t| t.name)
        .filter(|name| {
            ![".ok(", ".refused(", ".call("]
                .iter()
                .any(|call| code.contains(&format!("{call}\"{name}\"")))
        })
        .collect();
    assert!(missing.is_empty(), "no test calls {missing:?}");
}
