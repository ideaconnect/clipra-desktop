//! The tools headless, on a library of their own: what an agent sees and what the project
//! becomes. The frame and export tests need a GPU and skip without one.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clipra_model::{AddLayer, EditCommand, EditRejected, Project};
use clipra_platform::AppDirs;
use serde_json::{Value, json};

use super::*;
use crate::headless::HeadlessHost;
use crate::host::Host;
use crate::jobs::Jobs;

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
        let result = self.call(tool, arguments);
        assert!(!result.is_error, "{tool}: {}", result.first_text());
        serde_json::from_str(result.first_text()).unwrap_or(Value::Null)
    }

    /// The text of a call that must fail.
    fn refused(&self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments);
        assert!(
            result.is_error,
            "{tool} went through: {}",
            result.first_text()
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("golden")
        .join(name)
        .to_string_lossy()
        .into_owned()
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
