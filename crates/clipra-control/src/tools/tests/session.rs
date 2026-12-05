//! The app and project tools no other test calls: duplicate_project, select_clips, playback,
//! open_window, download_model, status.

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
