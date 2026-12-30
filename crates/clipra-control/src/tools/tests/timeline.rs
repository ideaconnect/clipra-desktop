//! The timeline and layer tools no other test calls: add_layer, move_layer, delete_layer,
//! set_layout, set_cell, move_clip, move_clips, trim_clip, duplicate_clip, freeze_frame,
//! set_speed, link_clips, unlink_clip, cut_ranges, get_transcript, edit_by_text.

use super::*;

#[test]
fn layers_are_added_moved_and_deleted() {
    let agent = Agent::new("layers");
    assert!(
        agent
            .refused("add_layer", json!({}))
            .contains("No project is open")
    );

    let (_clip, _media) = opened_clip(&agent);
    let l1 = agent.project().layers[0].id.clone();

    let added = agent.ok("add_layer", json!({}));
    let new_layer = added["layer_id"].as_str().unwrap().to_string();
    assert_eq!(agent.project().layers.len(), 2);
    assert_eq!(agent.project().layers[1].id, new_layer);
    assert!(agent.project().layers[1].clips.is_empty());

    // L1 still holds the clip, so deleting it is refused while it is not empty.
    assert!(
        agent
            .refused("delete_layer", json!({"layer_id": l1}))
            .contains("outside")
    );
    assert!(
        agent
            .refused("delete_layer", json!({"layer_id": "nope"}))
            .contains("there is no layer with that id")
    );

    agent.ok("move_layer", json!({"layer_id": new_layer, "to_index": 0}));
    assert_eq!(
        agent
            .project()
            .layers
            .iter()
            .map(|l| l.id.clone())
            .collect::<Vec<_>>(),
        vec![new_layer.clone(), l1.clone()]
    );
    assert!(
        agent
            .refused("move_layer", json!({"layer_id": new_layer, "to_index": 5}))
            .contains("outside what the clip or project allows")
    );
    assert!(
        agent
            .refused(
                "move_layer",
                json!({"layer_id": new_layer, "to_index": 4_294_967_296i64})
            )
            .contains("to_index is too large")
    );

    agent.ok("delete_layer", json!({"layer_id": new_layer}));
    assert_eq!(agent.project().layers.len(), 1);
    assert_eq!(agent.project().layers[0].id, l1);

    // Now L1 is the only layer, so deleting it is refused for being the last one.
    assert!(
        agent
            .refused("delete_layer", json!({"layer_id": l1}))
            .contains("outside")
    );
}

#[test]
fn set_layout_and_set_cell_place_a_clip_in_the_mosaic() {
    let agent = Agent::new("mosaic");
    let (clip, _media) = opened_clip(&agent);

    assert!(
        agent
            .refused("set_layout", json!({"layout": "split9"}))
            .contains("layout is one of: single, split2, split3, grid2x2, grid3x3.")
    );
    agent.ok("set_layout", json!({"layout": "split2"}));
    assert_eq!(agent.project().format.layout, clipra_model::Layout::Split2);

    agent.ok("set_cell", json!({"clip_id": clip, "cell": 1}));
    assert_eq!(agent.project().find_clip(&clip).unwrap().1.cell, Some(1));
    assert!(
        agent
            .refused("set_cell", json!({"clip_id": clip, "cell": 2}))
            .contains("outside")
    );
    assert!(
        agent
            .refused(
                "set_cell",
                json!({"clip_id": clip, "cell": 4_294_967_296i64})
            )
            .contains("cell is too large")
    );
    agent.ok("set_cell", json!({"clip_id": clip}));
    assert_eq!(agent.project().find_clip(&clip).unwrap().1.cell, None);
}

#[test]
fn move_clip_moves_a_clip_in_time_and_to_a_new_layer() {
    let agent = Agent::new("move-clip");
    let (clip, _media) = opened_clip(&agent);

    let moved = agent.ok(
        "move_clip",
        json!({"clip_id": clip, "start_us": 10_000_000}),
    );
    assert_eq!(moved["project_duration_us"], 13_000_000);

    let on_new_layer = agent.ok(
        "move_clip",
        json!({"clip_id": clip, "start_us": 10_000_000, "new_layer": true}),
    );
    assert!(!on_new_layer["added_layers"].as_array().unwrap().is_empty());

    assert!(
        agent
            .refused(
                "move_clip",
                json!({"clip_id": clip, "start_us": 0, "layer_id": "nope", "new_layer": true})
            )
            .contains("Give layer_id or new_layer, not both.")
    );
}

/// #261: a selection moved together, as a drag of one selected clip moves it in the editor.
#[test]
fn move_clips_moves_several_clips_together() {
    let agent = Agent::new("move-clips");
    let (first, _media) = opened_clip(&agent);
    let second = agent.ok("duplicate_clip", json!({"clip_id": first}))["added_clips"][0]
        .as_str()
        .unwrap()
        .to_string();
    let start = |id: &str| {
        let project = agent.project();
        let (layer, clip) = project.find_clip(id).unwrap();
        (project.layer_index_of(&layer.id), clip.start_us)
    };
    let (_, second_start) = start(&second);
    assert!(second_start > 0, "the copy goes right after the clip");

    // Both 1 s on, side by side, and up onto a new layer.
    agent.ok(
        "move_clips",
        json!({"clip_ids": [first, second], "offset_us": 1_000_000}),
    );
    assert_eq!(start(&first), (0, 1_000_000));
    assert_eq!(start(&second), (0, second_start + 1_000_000));
    let up = agent.ok(
        "move_clips",
        json!({"clip_ids": [first, second], "offset_us": 0, "layers": 1}),
    );
    assert!(!up["added_layers"].as_array().unwrap().is_empty());
    assert_eq!(start(&first).0, 1);
    assert_eq!(start(&second).0, 1);

    assert!(
        agent
            .refused(
                "move_clips",
                json!({"clip_ids": [first], "offset_us": -5_000_000})
            )
            .contains("unchanged")
    );
    assert!(
        agent
            .refused("move_clips", json!({"clip_ids": [], "offset_us": 0}))
            .contains("clip_ids is empty")
    );
}

#[test]
fn trim_clip_moves_an_edge_within_the_media() {
    let agent = Agent::new("trim-clip");
    let (clip, _media) = opened_clip(&agent);

    let trimmed = agent.ok(
        "trim_clip",
        json!({"clip_id": clip, "edge": "start", "to_us": 500_000}),
    );
    assert_eq!(trimmed["project_duration_us"], 3_000_000);
    let project = agent.project();
    let (_, clip_after) = project.find_clip(&clip).unwrap();
    assert_eq!(clip_after.start_us, 500_000);
    assert_eq!(clip_after.duration_us, 2_500_000);
    let source = clip_after.source.as_ref().unwrap();
    assert_eq!(source.in_point_us, 500_000);
    assert_eq!(source.out_point_us, 3_000_000);

    assert!(
        agent
            .refused(
                "trim_clip",
                json!({"clip_id": clip, "edge": "end", "to_us": 9_000_000})
            )
            .contains("outside")
    );
    // The schema's enum refuses an unknown edge before trim_clip's own fallback ever runs.
    assert!(
        agent
            .refused(
                "trim_clip",
                json!({"clip_id": clip, "edge": "middle", "to_us": 1_000_000})
            )
            .contains("edge is one of: start, end.")
    );
}

#[test]
fn duplicate_clip_copies_a_clip_right_after_it() {
    let agent = Agent::new("duplicate-clip");
    let (clip, _media) = opened_clip(&agent);

    let first = agent.ok("duplicate_clip", json!({"clip_id": clip}));
    let added = first["added_clips"].as_array().unwrap();
    assert_eq!(added.len(), 1);
    let copy = added[0].as_str().unwrap().to_string();
    assert_eq!(agent.project().duration_us(), 6_000_000);
    assert_eq!(
        agent.project().find_clip(&copy).unwrap().1.start_us,
        3_000_000
    );
    assert_eq!(agent.project().layers.len(), 1);

    // 3 000 000 is taken now, so the second copy goes on a new layer, over the original.
    let second = agent.ok("duplicate_clip", json!({"clip_id": clip}));
    let added_layers = second["added_layers"].as_array().unwrap();
    assert_eq!(added_layers.len(), 1);
    let new_layer_id = added_layers[0].as_str().unwrap();
    let project = agent.project();
    let new_layer = project
        .layers
        .iter()
        .find(|l| l.id == new_layer_id)
        .unwrap();
    assert_eq!(new_layer.clips.len(), 1);
    assert_eq!(new_layer.clips[0].start_us, 0);

    let layer = agent.project().layers[0].id.clone();
    agent.ok("set_layer", json!({"layer_id": layer, "locked": true}));
    assert!(
        agent
            .refused("duplicate_clip", json!({"clip_id": clip}))
            .contains("locked")
    );
}

#[test]
fn freeze_frame_holds_a_frame_and_pushes_the_rest_later() {
    let agent = Agent::new("freeze-frame");
    let (clip, media) = opened_clip(&agent);
    let second = agent.ok(
        "add_clip",
        json!({"media_id": media, "start_us": 3_000_000, "in_us": 0, "out_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();

    let frozen = agent.ok("freeze_frame", json!({"clip_id": clip, "at_us": 1_000_000}));
    assert_eq!(frozen["added_clips"].as_array().unwrap().len(), 2);
    let project = agent.project();
    let mut clips = project.layers[0].clips.clone();
    clips.sort_by_key(|c| c.start_us);
    assert_eq!((clips[0].start_us, clips[0].duration_us), (0, 1_000_000));
    assert_eq!(
        (clips[1].start_us, clips[1].duration_us),
        (1_000_000, 2_000_000)
    );
    assert_eq!(clips[1].speed.rate, 0.0);
    assert_eq!(
        (clips[2].start_us, clips[2].duration_us),
        (3_000_000, 2_000_000)
    );
    assert_eq!(project.find_clip(&second).unwrap().1.start_us, 5_000_000);

    assert!(
        agent
            .refused(
                "freeze_frame",
                json!({"clip_id": clip, "at_us": 20_000_000})
            )
            .contains("outside")
    );
}

#[test]
fn detach_audio_says_why_it_is_refused() {
    let agent = Agent::new("detach-refused");
    // `frame-numbers.mp4` has no sound track, `bursts-gap.mp4` has one.
    let (silent, _) = opened_clip(&agent);
    let imported = agent.ok(
        "import_media",
        json!({"paths": [test_file("media", "bursts-gap.mp4")]}),
    );
    let video = imported["imported"][0]["clip_id"]
        .as_str()
        .unwrap()
        .to_string();
    let why = |id: &str| agent.refused("detach_audio", json!({"clip_id": id}));
    let says = |id: &str, words: &str| {
        let answer = why(id);
        assert!(answer.contains(words), "{words:?} not in {answer:?}");
    };

    says(&silent, "its video has no sound");

    let start_us = agent.project().find_clip(&video).unwrap().1.start_us;
    agent.ok(
        "freeze_frame",
        json!({"clip_id": video, "at_us": start_us + 1_000_000}),
    );
    let project = agent.project();
    let still = project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .find(|c| c.speed.rate == 0.0)
        .expect("the frozen frame")
        .id
        .clone();
    says(&still, "it holds a frame");

    agent.ok("detach_audio", json!({"clip_id": video}));
    says(&video, "it is at volume 0");
    says(&video, "update_clip's audio.volume");

    let sound = agent.project().linked_partners(&video)[0].clone();
    says(&sound, "takes a video clip");
    says(&sound, "is of type audio");

    says("nope", "there is no clip with that id");
}

#[test]
fn link_clips_and_unlink_clip() {
    let agent = Agent::new("links");
    let (clip, _media) = opened_clip(&agent);
    let text = agent.ok(
        "add_text",
        json!({"text": "Hi", "start_us": 0, "duration_us": 1_000_000}),
    )["clip_id"]
        .as_str()
        .unwrap()
        .to_string();

    agent.ok(
        "link_clips",
        json!({"clip_id": clip, "other_clip_id": text}),
    );
    let project = agent.project();
    assert_eq!(project.links.len(), 1);
    let mut linked = project.links[0].clip_ids.clone();
    linked.sort();
    let mut expected = vec![clip.clone(), text.clone()];
    expected.sort();
    assert_eq!(linked, expected);
    assert!(
        agent
            .refused(
                "link_clips",
                json!({"clip_id": clip, "other_clip_id": clip})
            )
            .contains("outside")
    );

    agent.ok("unlink_clip", json!({"clip_id": text}));
    assert!(agent.project().linked_partners(&text).is_empty());
    assert!(
        agent
            .refused("unlink_clip", json!({"clip_id": "nope"}))
            .contains("there is no clip with that id")
    );
}

#[test]
fn cut_ranges_removes_a_stretch_and_closes_the_gap() {
    let agent = Agent::new("cut-ranges");
    let (_clip, _media) = opened_clip(&agent);

    assert!(
        agent
            .refused("cut_ranges", json!({"ranges": []}))
            .contains("ranges is empty")
    );
    assert!(
        agent
            .refused(
                "cut_ranges",
                json!({"ranges": [{"start_us": 2_000_000, "end_us": 1_000_000}]})
            )
            .contains("Each range has start_us before end_us, both 0 or more.")
    );

    agent.ok(
        "cut_ranges",
        json!({"ranges": [{"start_us": 1_000_000, "end_us": 2_000_000}]}),
    );
    let project = agent.project();
    assert_eq!(project.duration_us(), 2_000_000);
    assert_eq!(project.layers[0].clips.len(), 2);
    assert_eq!(project.layers[0].clips[0].start_us, 0);
    assert_eq!(project.layers[0].clips[0].duration_us, 1_000_000);
    assert_eq!(project.layers[0].clips[1].start_us, 1_000_000);
    assert_eq!(project.layers[0].clips[1].duration_us, 1_000_000);
}

#[test]
fn get_transcript_and_edit_by_text_cut_by_token() {
    let agent = Agent::new("edit-by-text");
    let (clip, _media) = opened_clip(&agent);

    assert!(
        agent
            .refused("get_transcript", json!({}))
            .contains("Nothing is transcribed yet")
    );

    let words = vec![
        clipra_model::Word::new("Hello", 0, 400_000),
        clipra_model::Word {
            kind: clipra_model::WordKind::Filler,
            ..clipra_model::Word::new("um", 400_000, 700_000)
        },
        clipra_model::Word::new("world", 700_000, 1_000_000),
        clipra_model::Word::new("again", 2_000_000, 2_500_000),
    ];
    let transcript = clipra_model::Transcript::new(clip.clone(), "en", words);
    agent
        .host
        .apply(Box::new(clipra_model::SetTranscripts::new(
            vec![transcript],
            clipra_model::CaptionOptions::default(),
        )))
        .unwrap();

    let read = agent.ok("get_transcript", json!({}));
    let first = &read["clips"][0];
    assert_eq!(first["clip_id"], clip);
    assert_eq!(first["text"], "Hello um world again");
    assert_eq!(read["fillers"], 1);
    assert_eq!(read["long_pauses"], 1);
    assert_eq!(read["pause_threshold_us"], 500_000);
    let tokens = first["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 5);
    assert_eq!(tokens[0]["id"], format!("{clip}:w0"));
    assert_eq!(tokens[0]["kind"], "word");
    assert_eq!(tokens[1]["id"], format!("{clip}:w1"));
    assert_eq!(tokens[1]["kind"], "filler");
    assert_eq!(tokens[2]["id"], format!("{clip}:w2"));
    assert_eq!(tokens[2]["kind"], "word");
    assert_eq!(tokens[3]["id"], format!("{clip}:p3"));
    assert_eq!(tokens[3]["kind"], "pause");
    assert_eq!(tokens[3]["start_us"], 1_000_000);
    assert_eq!(tokens[3]["end_us"], 2_000_000);
    assert_eq!(tokens[4]["id"], format!("{clip}:w3"));

    let without_pauses = agent.ok("get_transcript", json!({"include_pauses": false}));
    let tokens = without_pauses["clips"][0]["tokens"].as_array().unwrap();
    assert!(tokens.iter().all(|t| t["kind"] != "pause"));

    assert!(
        agent
            .refused("edit_by_text", json!({"cut": ["nope"]}))
            .contains("There is no token")
    );
    assert!(
        agent
            .refused("edit_by_text", json!({"pause_threshold_us": 100}))
            .contains("pause_threshold_us is between 300000 and 2000000")
    );

    let fillers = agent.ok("edit_by_text", json!({"fillers": true}));
    assert_eq!(fillers["cuts"], 1);
    assert_eq!(fillers["cut_us"], 300_000);
    assert_eq!(fillers["project_duration_us"], 2_700_000);
    agent.ok("undo", json!({}));

    let cut_word = agent.ok("edit_by_text", json!({"cut": [format!("{clip}:w2")]}));
    assert_eq!(cut_word["cuts"], 1);
    assert_eq!(cut_word["cut_us"], 300_000);
    assert_eq!(cut_word["project_duration_us"], 2_700_000);
    agent.ok("undo", json!({}));

    // The only auto-cut candidate (the long pause) is kept, and nothing else is picked: the
    // project is unchanged, so the tool answers text, not JSON.
    let before = agent.project();
    let kept_pause = agent.call(
        "edit_by_text",
        json!({"pauses": true, "keep": [format!("{clip}:p3")]}),
    );
    assert!(!kept_pause.is_error, "{}", kept_pause.first_text());
    assert_eq!(
        kept_pause.first_text(),
        "Nothing to cut: the project is unchanged."
    );
    assert_eq!(agent.project(), before);
}

/// Gives each of `clips` the transcript "Hello um world", a pause of 1 s, and "again".
fn transcribe(agent: &Agent, clips: &[&str]) {
    let words = vec![
        clipra_model::Word::new("Hello", 0, 400_000),
        clipra_model::Word {
            kind: clipra_model::WordKind::Filler,
            ..clipra_model::Word::new("um", 400_000, 700_000)
        },
        clipra_model::Word::new("world", 700_000, 1_000_000),
        clipra_model::Word::new("again", 2_000_000, 2_500_000),
    ];
    let transcripts = clips
        .iter()
        .map(|clip| clipra_model::Transcript::new(*clip, "en", words.clone()))
        .collect();
    agent
        .host
        .apply(Box::new(clipra_model::SetTranscripts::new(
            transcripts,
            clipra_model::CaptionOptions::default(),
        )))
        .unwrap();
}

/// #374: `replace_media` keeps the transcript with the clip's own media and takes it away with
/// another file.
#[test]
fn replace_media_takes_the_old_medias_transcript_away() {
    let agent = Agent::new("replace-transcript");
    let (clip, media) = opened_clip(&agent);
    transcribe(&agent, &[&clip]);

    agent.ok("replace_media", json!({"clip_id": clip, "media_id": media}));
    assert_eq!(agent.project().transcripts.len(), 1);

    agent.ok(
        "replace_media",
        json!({"clip_id": clip, "path": golden("quadrants.mp4")}),
    );
    assert!(agent.project().transcripts.is_empty());
    let refused = agent.refused("edit_by_text", json!({"fillers": true}));
    assert!(refused.contains("Nothing is transcribed yet"), "{refused}");
}

/// #313: the words of a clip on a locked layer can be read, but not cut.
#[test]
fn edit_by_text_refuses_speech_on_a_locked_layer() {
    let agent = Agent::new("edit-by-text-locked");
    let (clip, _media) = opened_clip(&agent);
    transcribe(&agent, &[&clip]);
    let layer = agent.project().layers[0].id.clone();
    agent.ok("set_layer", json!({"layer_id": layer, "locked": true}));

    let read = agent.ok("get_transcript", json!({}));
    assert_eq!(read["clips"][0]["clip_id"], clip);
    assert_eq!(read["clips"][0]["locked"], true);
    assert_eq!(read["fillers"], 0);
    assert_eq!(read["long_pauses"], 0);

    for arguments in [
        json!({"fillers": true}),
        json!({"cut": [format!("{clip}:w2")]}),
    ] {
        let refusal = agent.refused("edit_by_text", arguments);
        assert_eq!(
            refusal,
            "The speech is on a locked layer: unlock it first (set_layer)."
        );
    }
}

#[test]
fn edit_by_text_cuts_only_the_clips_that_are_not_locked() {
    let agent = Agent::new("edit-by-text-partly-locked");
    let (clip, media) = opened_clip(&agent);
    // L1 is taken at 0, so the second clip goes on a new layer.
    let added = agent.ok("add_clip", json!({"media_id": media, "start_us": 0}));
    let locked = added["clip_id"].as_str().unwrap().to_string();
    transcribe(&agent, &[&clip, &locked]);
    let layer = agent.project().find_clip(&locked).unwrap().0.id.clone();
    agent.ok("set_layer", json!({"layer_id": layer, "locked": true}));

    let read = agent.ok("get_transcript", json!({}));
    let clips = read["clips"].as_array().unwrap();
    assert_eq!(clips.len(), 2);
    for listed in clips {
        assert_eq!(listed["locked"], listed["clip_id"] == locked.as_str());
    }
    assert_eq!(read["fillers"], 1);
    assert_eq!(read["long_pauses"], 1);

    let id = format!("{locked}:w0");
    let refusal = agent.refused("edit_by_text", json!({"cut": [id]}));
    assert_eq!(
        refusal,
        format!("The token {id:?} is on a locked layer: unlock it first (set_layer).")
    );
    assert!(
        agent
            .refused("edit_by_text", json!({"cut": ["nope"]}))
            .contains("There is no token")
    );
    // Both clips say "um"; only the one that is not locked loses it.
    let cut = agent.ok("edit_by_text", json!({"fillers": true}));
    assert_eq!(cut["cuts"], 1);
    agent.ok("undo", json!({}));

    let cut = agent.ok(
        "edit_by_text",
        json!({"fillers": true, "keep": [format!("{locked}:w1")]}),
    );
    assert_eq!(cut["cuts"], 1);
}

/// #313: two neighbouring words of a reversed clip are cut.
#[test]
fn edit_by_text_cuts_neighbouring_words_of_a_reversed_clip() {
    let agent = Agent::new("edit-by-text-reversed");
    let (clip, _media) = opened_clip(&agent);
    transcribe(&agent, &[&clip]);
    agent.ok("set_speed", json!({"clip_id": clip, "reverse": true}));

    let cut = agent.ok(
        "edit_by_text",
        json!({"cut": [format!("{clip}:w1"), format!("{clip}:w2")]}),
    );
    assert_eq!(cut["cuts"], 2);
    assert_eq!(cut["cut_us"], 600_000);
    assert_eq!(cut["project_duration_us"], 2_400_000);
}

/// #389: the limits `list_catalog` names are speeds that `set_speed` takes, 0.1 among them.
#[test]
fn set_speed_takes_the_limits_the_catalog_names() {
    let agent = Agent::new("set-speed-limits");
    let (clip, _media) = opened_clip(&agent);
    let catalog = agent.ok("list_catalog", json!({"kind": "speed"}));

    for limit in ["min", "max"] {
        agent.ok(
            "set_speed",
            json!({"clip_id": clip, "rate": catalog[limit]}),
        );
        let rate = agent.project().find_clip(&clip).unwrap().1.speed.rate;
        assert_eq!(Some(rate), catalog[limit].as_f64(), "{limit}");
    }
    for rate in [0.09, 4.1] {
        assert_eq!(
            agent.refused("set_speed", json!({"clip_id": clip, "rate": rate})),
            "rate is between 0.1 and 4."
        );
    }
}

#[test]
fn set_speed_retimes_linked_captions() {
    let agent = Agent::new("set-speed-captions");
    let (clip, _media) = opened_clip(&agent);

    // One word spanning the whole clip, so the single caption Auto captions makes starts at
    // the clip's own start and ends at its own end (#148).
    let words = vec![clipra_model::Word::new("Hello", 0, 3_000_000)];
    let transcript = clipra_model::Transcript::new(clip.clone(), "en", words);
    agent
        .host
        .apply(Box::new(clipra_model::SetTranscripts::new(
            vec![transcript],
            clipra_model::CaptionOptions::default(),
        )))
        .unwrap();
    agent
        .host
        .apply(Box::new(clipra_model::CreateCaptions::new([clip.clone()])))
        .unwrap();

    let captions_in = |project: &clipra_model::Project| -> Vec<(i64, i64)> {
        project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter())
            .filter(|c| c.r#type == clipra_model::ClipType::Caption)
            .map(|c| (c.start_us, c.end_us()))
            .collect()
    };
    let before = captions_in(&agent.project());
    assert!(!before.is_empty());

    agent.ok("set_speed", json!({"clip_id": clip, "rate": 2}));

    let after = captions_in(&agent.project());
    assert_eq!(before.len(), after.len());
    for ((before_start, before_end), (after_start, after_end)) in before.iter().zip(&after) {
        assert_eq!(before_start / 2, *after_start);
        assert_eq!(before_end / 2, *after_end);
    }
}

/// #149: a caption across the freeze point is cut there too, so the words after it keep their
/// place on the timeline instead of showing early.
#[test]
fn freeze_frame_cuts_a_linked_caption_too() {
    let agent = Agent::new("freeze-frame-captions");
    let (clip, _media) = opened_clip(&agent);

    let words = vec![
        clipra_model::Word::new("one", 0, 300_000),
        clipra_model::Word::new("two", 400_000, 800_000),
        clipra_model::Word::new("three", 1_100_000, 1_500_000),
        clipra_model::Word::new("four", 1_600_000, 2_000_000),
    ];
    let transcript = clipra_model::Transcript::new(clip.clone(), "en", words);
    agent
        .host
        .apply(Box::new(clipra_model::SetTranscripts::new(
            vec![transcript],
            clipra_model::CaptionOptions::default(),
        )))
        .unwrap();
    agent
        .host
        .apply(Box::new(clipra_model::CreateCaptions::new([clip.clone()])))
        .unwrap();

    let captions_in = |project: &clipra_model::Project| -> Vec<(i64, i64)> {
        let mut spans: Vec<(i64, i64)> = project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter())
            .filter(|c| c.r#type == clipra_model::ClipType::Caption)
            .map(|c| (c.start_us, c.end_us()))
            .collect();
        spans.sort();
        spans
    };
    let word_at = |project: &clipra_model::Project, text: &str| -> i64 {
        project
            .layers
            .iter()
            .flat_map(|l| l.clips.iter())
            .filter(|c| c.r#type == clipra_model::ClipType::Caption)
            .find_map(|c| {
                c.caption
                    .as_ref()
                    .unwrap()
                    .words
                    .iter()
                    .find(|w| w.text == text)
                    .map(|w| c.start_us + w.start_us)
            })
            .unwrap()
    };
    assert_eq!(vec![(0, 2_500_000)], captions_in(&agent.project()));

    let frozen = agent.ok("freeze_frame", json!({"clip_id": clip, "at_us": 1_000_000}));
    assert_eq!(3, frozen["added_clips"].as_array().unwrap().len());

    let project = agent.project();
    // Before the freeze point: unchanged. From it on: later by the freeze's 2 s.
    assert_eq!(0, word_at(&project, "one"));
    assert_eq!(400_000, word_at(&project, "two"));
    assert_eq!(3_100_000, word_at(&project, "three"));
    assert_eq!(3_600_000, word_at(&project, "four"));
    // One caption ends at 1 s and one starts at 3 s; none spans the still between them.
    assert_eq!(
        vec![(0, 1_000_000), (3_000_000, 4_500_000)],
        captions_in(&project)
    );
}
