//! The look and sound tools no other test calls: add_effect, remove_effect, add_adjustment,
//! apply_text_template, cutout, stabilize, job_wait.

use super::*;

#[test]
fn add_effect_and_remove_effect_change_the_clips_stack() {
    let agent = Agent::new("add-remove-effect");
    let (clip, _media) = opened_clip(&agent);

    agent.ok("add_effect", json!({"clip_id": clip, "effect": "noir"}));
    assert!(
        agent
            .project()
            .find_clip(&clip)
            .unwrap()
            .1
            .effects
            .iter()
            .any(|e| e.r#type == "noir")
    );
    assert!(
        agent
            .refused("add_effect", json!({"clip_id": clip, "effect": "noir"}))
            .contains("outside")
    );
    assert!(
        agent
            .refused("add_effect", json!({"clip_id": clip, "effect": "sparkle"}))
            .contains("Unknown effect")
    );

    agent.ok("remove_effect", json!({"clip_id": clip, "effect": "noir"}));
    assert!(
        agent
            .project()
            .find_clip(&clip)
            .unwrap()
            .1
            .effects
            .is_empty()
    );
    assert!(
        agent
            .refused("remove_effect", json!({"clip_id": clip, "effect": "noir"}))
            .contains("The clip has no \"noir\" effect.")
    );
}

#[test]
fn add_adjustment_adds_a_clip_on_a_new_layer() {
    let agent = Agent::new("add-adjustment");
    let (_clip, _media) = opened_clip(&agent);

    let added = agent.ok("add_adjustment", json!({"start_us": 0}));
    let clip_id = added["clip_id"].as_str().unwrap().to_string();
    assert_eq!(added["added_layers"].as_array().unwrap().len(), 1);
    let project = agent.project();
    let (layer, clip) = project.find_clip(&clip_id).unwrap();
    assert_eq!(layer.id, project.layers.last().unwrap().id, "not on top");
    assert_eq!(clip.duration_us, 5_000_000);
    assert_eq!(clip.r#type, clipra_model::ClipType::Adjustment);
    assert_eq!(agent.host.view().unwrap().selection, vec![clip_id.clone()]);

    assert!(
        agent
            .refused("add_adjustment", json!({"duration_us": 1000}))
            .contains("duration_us is too short.")
    );
}

#[test]
fn set_transition_finds_no_cut_next_to_an_adjustment_clip() {
    let agent = Agent::new("transition-adjustment");
    let (clip, _media) = opened_clip(&agent);

    // Right where the clip ends, on its own layer (the top one, free there).
    let added = agent.ok("add_adjustment", json!({"start_us": 3_000_000}));
    let fx = added["clip_id"].as_str().unwrap().to_string();
    let project = agent.project();
    assert_eq!(
        project.find_clip(&fx).unwrap().0.id,
        project.find_clip(&clip).unwrap().0.id,
        "on the clip's layer"
    );

    let refusal = agent.refused(
        "set_transition",
        json!({"clip_id": clip, "transition": "dissolve"}),
    );
    assert!(
        refusal.contains("adjustment clips take no transition"),
        "{refusal}"
    );
    assert!(refusal.contains("no cut"), "{refusal}");
}

#[test]
fn apply_text_template_gives_a_text_clip_a_templates_look() {
    let agent = Agent::new("apply-text-template");
    let created = agent.ok(
        "create_project",
        json!({"files": [golden("frame-numbers.mp4")]}),
    );
    let video = created["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let text = agent.ok(
        "add_text",
        json!({"text": "Hi", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();

    agent.ok(
        "apply_text_template",
        json!({"clip_id": text, "template": "lower_third"}),
    );
    let project = agent.project();
    let spec = project.find_clip(&text).unwrap().1.text.clone().unwrap();
    assert_eq!(spec.text, "Hi");
    assert_eq!(spec.weight, 700);
    assert_eq!(spec.size, 0.045);
    assert_eq!(spec.align, clipra_model::TextAlign::Start);
    assert_eq!(spec.effect, Some("box".to_string()));

    assert!(
        agent
            .refused(
                "apply_text_template",
                json!({"clip_id": video, "template": "lower_third"})
            )
            .contains("outside")
    );
    assert!(
        agent
            .refused(
                "apply_text_template",
                json!({"clip_id": text, "template": "nope"})
            )
            .contains("Unknown template")
    );
}

#[test]
fn cutout_keys_out_a_colour_or_takes_it_off() {
    let agent = Agent::new("cutout");
    let (clip, _media) = opened_clip(&agent);
    let text = agent.ok(
        "add_text",
        json!({"text": "Hi", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();

    agent.ok(
        "cutout",
        json!({"clip_id": clip, "mode": "chroma_key", "similarity": 0.3}),
    );
    let project = agent.project();
    let cutout = project.find_clip(&clip).unwrap().1.cutout.clone().unwrap();
    assert_eq!(cutout.behind, clipra_model::Behind::LayerBelow);
    assert_eq!(cutout.key.unwrap().similarity, 0.3);

    agent.ok("cutout", json!({"clip_id": clip, "mode": "off"}));
    assert!(agent.project().find_clip(&clip).unwrap().1.cutout.is_none());

    assert!(
        agent
            .refused("cutout", json!({"clip_id": text, "mode": "chroma_key"}))
            .contains("The clip has no media of its own.")
    );
    assert!(
        agent
            .refused("cutout", json!({"clip_id": text, "mode": "person"}))
            .contains("The clip has no media of its own.")
    );
    assert!(
        agent
            .refused(
                "cutout",
                json!({"clip_id": clip, "mode": "chroma_key", "similarity": 2})
            )
            .contains("similarity is from 0 to 1.")
    );
}

#[test]
fn stabilize_runs_as_a_job_and_job_wait_waits_for_it() {
    let agent = Agent::new("stabilize");
    let (clip, _media) = opened_clip(&agent);
    let text = agent.ok(
        "add_text",
        json!({"text": "Hi", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();

    let before = agent.project();
    let started = agent.call(
        "stabilize",
        json!({"clip_id": clip, "strength": 40, "wait_seconds": 0}),
    );
    assert!(!started.is_error, "{}", started.first_text());
    let running = job_json(&started);
    assert_eq!(running["state"], "running");
    let job_id = running["job_id"].as_str().unwrap().to_string();

    let done = agent.ok("job_wait", json!({"job_id": job_id, "wait_seconds": 30}));
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["result"]["strength"], 40);
    assert_eq!(
        agent.project().find_clip(&clip).unwrap().1.stabilize,
        Some(clipra_model::Stabilization { strength: 40 })
    );

    agent.ok("undo", json!({}));
    assert_eq!(agent.project(), before);
    agent.ok("redo", json!({}));

    agent.ok("stabilize", json!({"clip_id": clip, "off": true}));
    assert!(
        agent
            .project()
            .find_clip(&clip)
            .unwrap()
            .1
            .stabilize
            .is_none()
    );

    assert!(
        agent
            .refused("stabilize", json!({"clip_id": text}))
            .contains("The clip has no media of its own.")
    );
    assert!(
        agent
            .refused("stabilize", json!({"clip_id": clip, "strength": 101}))
            .contains("strength is 0 to 100.")
    );

    assert!(
        agent
            .refused("job_wait", json!({"job_id": "nope"}))
            .contains("There is no job \"nope\"; jobs lists them.")
    );
}
