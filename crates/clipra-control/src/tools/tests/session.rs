//! The app and project tools no other test calls: duplicate_project, select_clips, playback,
//! open_window, download_model, status; a project open in another Clipra, and one that can't be
//! saved.

use super::*;

#[test]
fn duplicate_project_copies_it_and_keeps_the_original_open() {
    let agent = Agent::new("duplicate-project");
    assert!(
        agent
            .refused("duplicate_project", json!({}))
            .contains("No project is open: give project_id.")
    );
    assert!(
        agent
            .refused("duplicate_project", json!({"project_id": "nope"}))
            .contains("No project \"nope\" in the library")
    );

    agent.ok("create_project", json!({"name": "Session"}));
    let open_id = agent.project().id.clone();

    let duplicated = agent.ok("duplicate_project", json!({}));
    assert_eq!(duplicated["duplicated"], true);
    assert_eq!(duplicated["project"]["name"], "Session copy");
    assert_eq!(agent.project().id, open_id);
    assert_eq!(agent.project().name, "Session");

    let projects = agent.ok("list_projects", json!({}));
    assert_eq!(projects["projects"].as_array().unwrap().len(), 2);
}

/// One project has one writer (#162): a second Clipra, here another headless server on the
/// same library, can't open, rename or delete the project the first has open.
#[test]
fn a_project_open_in_another_clipra_is_refused() {
    let first = Agent::new("open-elsewhere");
    first.ok("create_project", json!({"name": "Shared"}));
    let id = first.project().id.clone();
    let second = Agent {
        host: Arc::new(HeadlessHost::new(AppDirs::under(&first.root))),
        jobs: Arc::new(Jobs::new("s")),
        root: first.root.clone(),
    };
    let elsewhere = "That project is open in another Clipra";
    for (tool, arguments) in [
        ("open_project", json!({"project_id": id})),
        ("rename_project", json!({"project_id": id, "name": "Mine"})),
        ("delete_project", json!({"project_id": id})),
    ] {
        let refused = second.refused(tool, arguments);
        assert!(refused.contains(elsewhere), "{tool}: {refused}");
    }
    assert_eq!(first.project().name, "Shared");

    // A refusal leaves the project open in the second as it was, and it can open that one
    // again.
    second.ok("create_project", json!({"name": "Other"}));
    let other = second.project().id.clone();
    second.refused("open_project", json!({"project_id": id}));
    second.ok("open_project", json!({"project_id": other}));
    assert_eq!(second.project().id, other);

    // Closed in the first, it opens in the second, with the first's edits.
    first.ok("rename_project", json!({"name": "Shared, edited"}));
    first.ok("close_project", json!({}));
    second.ok("open_project", json!({"project_id": id}));
    assert_eq!(second.project().name, "Shared, edited");
    drop(second);
}

/// A project that can't be saved stays open with its edits (#230): closing it, opening another
/// project or the same one again, and creating one are refused with the save's error, until
/// saves work again.
#[test]
fn a_project_that_cant_be_saved_stays_open() {
    let agent = Agent::new("not-saved");
    agent.ok("create_project", json!({"name": "Other"}));
    let other = agent.project().id.clone();
    agent.ok("create_project", json!({"name": "Unsaved"}));
    let id = agent.project().id.clone();
    // Every save fails from now on: `project.json` is a folder, which no save can replace.
    let file = AppDirs::under(&agent.root).project_file(&id);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    // The edit comes after the folder: a flush with nothing pending answers `Ok`.
    agent.ok("rename_project", json!({"name": "Unsaved, renamed"}));

    for (tool, arguments) in [
        ("close_project", json!({})),
        ("open_project", json!({"project_id": other})),
        ("open_project", json!({"project_id": id})),
        ("create_project", json!({"name": "New"})),
    ] {
        let refused = agent.refused(tool, arguments);
        assert!(
            refused.contains("couldn't be saved")
                && refused.contains("project file:")
                && refused.contains("stays open with its edits"),
            "{tool}: {refused}"
        );
        if tool == "create_project" {
            assert!(
                refused.contains("is made and saved: open_project opens it once the open one"),
                "{tool}: {refused}"
            );
        }
    }
    assert_eq!(agent.project().name, "Unsaved, renamed");

    // Saves work again: it closes, and the library holds the edit.
    std::fs::remove_dir(&file).unwrap();
    agent.ok("close_project", json!({}));
    assert!(agent.host.project().unwrap().is_none());
    let library = clipra_engine::library::Library::new(AppDirs::under(&agent.root));
    assert_eq!(library.load(&id).unwrap().name, "Unsaved, renamed");
}

#[test]
fn select_clips_selects_and_clears() {
    let agent = Agent::new("select-clips");
    let (clip, _media) = opened_clip(&agent);
    let text = agent.ok(
        "add_text",
        json!({"text": "Hi", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();

    let selected = agent.ok(
        "select_clips",
        json!({"clip_ids": [clip.clone(), text.clone()]}),
    );
    assert_eq!(selected["selection"], json!([clip.clone(), text.clone()]));
    assert_eq!(
        agent.host.view().unwrap().selection,
        vec![clip.clone(), text.clone()]
    );

    let cleared = agent.ok("select_clips", json!({"clip_ids": []}));
    assert_eq!(cleared["selection"], json!([]));

    assert!(
        agent
            .refused("select_clips", json!({"clip_ids": ["nope"]}))
            .contains("There is no clip \"nope\".")
    );
}

#[test]
fn playback_seeks_and_clamps_to_the_project() {
    let agent = Agent::new("playback");
    let (_clip, _media) = opened_clip(&agent);

    let sought = agent.ok("playback", json!({"action": "seek", "time_us": 1_000_000}));
    assert_eq!(sought["playhead_us"], 1_000_000);

    let clamped = agent.ok("playback", json!({"action": "seek", "time_us": 99_000_000}));
    assert_eq!(clamped["playhead_us"], 3_000_000);

    assert!(
        agent
            .refused("playback", json!({"action": "play"}))
            .contains("There is no window to play in")
    );
    assert!(
        agent
            .refused("playback", json!({"action": "seek"}))
            .contains("time_us is required.")
    );
}

#[test]
fn open_window_is_headless_only() {
    let agent = Agent::new("open-window");
    assert!(
        agent
            .refused("open_window", json!({}))
            .contains("The window can only be opened through clipra --mcp.")
    );
}

#[test]
fn download_model_answers_for_a_model_already_on_the_machine() {
    let agent = Agent::new("download-model");
    let answer = agent.call("download_model", json!({"model_id": "rnnoise"}));
    assert!(!answer.is_error, "{}", answer.first_text());
    assert_eq!(answer.first_text(), "rnnoise is on this machine already.");

    assert!(
        agent
            .refused("download_model", json!({"model_id": "nope"}))
            .contains("There is no model \"nope\"; list_models lists them.")
    );
}

#[test]
fn status_says_where_calls_run_and_what_is_open() {
    let agent = Agent::new("status");
    let none_open = agent.ok("status", json!({}));
    assert_eq!(none_open["mode"], "headless");
    assert_eq!(none_open["project"], Value::Null);
    assert_eq!(
        none_open["ai"]["transcription_built_in"],
        clipra_ml::Whisper::is_available()
    );

    agent.ok("create_project", json!({"name": "Session"}));
    let with_project = agent.ok("status", json!({}));
    assert_eq!(with_project["project"]["name"], "Session");

    assert!(
        agent
            .refused("status", json!({"nope": 1}))
            .contains("Unknown argument")
    );
}
