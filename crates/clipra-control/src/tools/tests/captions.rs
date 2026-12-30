//! The caption tools no other test calls: import_captions, save_captions, set_caption_look,
//! replace_in_captions, edit_caption_word, split_caption, merge_captions, show_caption_language,
//! translate_captions, auto_captions.

use clipra_model::{CaptionOptions, CaptionsIfTheyFit, Transcript, Word};

use super::*;
use crate::jobs::JobEnd;
use crate::tools::captions::add_captions;

/// Imports two cues (0 to 1 s "Hello there world", 1 to 2 s "Second line here") from an .srt
/// file into the open project, and returns the two caption clips' ids, in time order.
fn import_main_captions(agent: &Agent) -> (String, String) {
    if agent.host.project().unwrap().is_none() {
        agent.ok("create_project", json!({}));
    }
    let path = agent.root.join("main.srt");
    std::fs::write(
        &path,
        "1\n00:00:00,000 --> 00:00:01,000\nHello there world\n\n\
         2\n00:00:01,000 --> 00:00:02,000\nSecond line here\n",
    )
    .unwrap();
    agent.ok("import_captions", json!({"path": path.to_string_lossy()}));
    let project = agent.project();
    let originals = project.original_captions();
    (originals[0].id.clone(), originals[1].id.clone())
}

#[test]
fn import_captions_reads_an_srt_file_and_save_captions_writes_one() {
    let agent = Agent::new("import-save-captions");
    agent.ok("create_project", json!({}));

    assert!(
        agent
            .refused("save_captions", json!({}))
            .contains("There are no captions to save.")
    );
    assert!(
        agent
            .refused(
                "import_captions",
                json!({"path": agent.root.join("missing.srt").to_string_lossy()})
            )
            .contains("can't be read")
    );
    let not_srt = agent.root.join("not.srt");
    std::fs::write(&not_srt, "not a caption file").unwrap();
    assert!(
        agent
            .refused(
                "import_captions",
                json!({"path": not_srt.to_string_lossy()})
            )
            .contains("has no captions an .srt file would have.")
    );

    let main_text = "1\n00:00:00,000 --> 00:00:01,000\nHello there world\n\n2\n\
                      00:00:01,000 --> 00:00:02,000\nSecond line here\n";
    let main_path = agent.root.join("main.srt");
    std::fs::write(&main_path, main_text).unwrap();
    let imported = agent.ok(
        "import_captions",
        json!({"path": main_path.to_string_lossy()}),
    );
    assert_eq!(imported["captions"], 2);
    assert_eq!(imported["added_clips"].as_array().unwrap().len(), 2);
    assert_eq!(imported["added_layers"].as_array().unwrap().len(), 1);

    {
        let project = agent.project();
        let originals = project.original_captions();
        assert_eq!(originals.len(), 2);
        let words = |clip: &clipra_model::Clip| -> Vec<(String, i64, i64)> {
            clip.caption
                .as_ref()
                .unwrap()
                .words
                .iter()
                .map(|w| (w.text.clone(), w.start_us, w.end_us))
                .collect()
        };
        assert_eq!(
            words(originals[0]),
            vec![
                ("Hello".into(), 0, 333_333),
                ("there".into(), 333_333, 666_666),
                ("world".into(), 666_666, 1_000_000),
            ]
        );
        assert_eq!(
            words(originals[1]),
            vec![
                ("Second".into(), 0, 428_571),
                ("line".into(), 428_571, 714_285),
                ("here".into(), 714_285, 1_000_000),
            ]
        );
    }

    assert!(
        agent
            .refused("save_captions", json!({"path": "a.srt"}))
            .contains("path must be absolute.")
    );
    let saved_path = agent.root.join("saved.srt");
    let saved = agent.ok(
        "save_captions",
        json!({"path": saved_path.to_string_lossy()}),
    );
    assert_eq!(saved["captions"], 2);
    assert_eq!(saved["language"], Value::Null);
    let saved_text = std::fs::read_to_string(&saved_path).unwrap();
    assert_eq!(saved_text, format!("{main_text}\n"));

    let no_path = agent.ok("save_captions", json!({}));
    let exported_path = PathBuf::from(no_path["saved"].as_str().unwrap());
    assert_eq!(
        exported_path.parent().unwrap(),
        agent.host.engine().dirs.exports()
    );
    assert!(exported_path.exists());

    let second_srt = agent.root.join("second.srt");
    std::fs::write(&second_srt, "1\n00:00:02,500 --> 00:00:03,000\nLater\n").unwrap();
    let replaced = agent.ok(
        "import_captions",
        json!({"path": second_srt.to_string_lossy()}),
    );
    assert_eq!(replaced["removed_clips"].as_array().unwrap().len(), 2);
    assert_eq!(agent.project().original_captions().len(), 1);

    // A 10 ms cue is dropped (shorter than MIN_CLIP_US): captions answers the clips actually
    // made, not the raw cues read.
    let short_and_long = agent.root.join("short.srt");
    std::fs::write(
        &short_and_long,
        "1\n00:00:05,000 --> 00:00:05,010\nShort\n\n2\n00:00:06,000 --> 00:00:07,000\nLong enough\n",
    )
    .unwrap();
    let dropped = agent.ok(
        "import_captions",
        json!({"path": short_and_long.to_string_lossy()}),
    );
    assert_eq!(dropped["captions"], 1);
    assert_eq!(dropped["added_clips"].as_array().unwrap().len(), 1);
}

#[test]
fn import_captions_decodes_the_file_under_the_interface_language() {
    use clipra_engine::settings::Language;

    let agent = Agent::new("import-captions-legacy-encoding");
    agent.ok("create_project", json!({}));

    let settings_file = agent.host.engine().dirs.settings_file();
    Settings {
        language: Language::Polish,
        ..Settings::default()
    }
    .save(&settings_file)
    .unwrap();
    let polish_path = agent.root.join("polish.srt");
    std::fs::write(
        &polish_path,
        b"1\r\n00:00:01,000 --> 00:00:02,000\r\nZa\xBF\xF3\xB3\xE6 g\xEA\x9Cl\xB9 ja\x9F\xF1\r\n\r\n\
          2\r\n00:00:03,000 --> 00:00:04,000\r\n\xA3\xF3d\x9F, \x9Croda\r\n\r\n"
            .as_slice(),
    )
    .unwrap();
    agent.ok(
        "import_captions",
        json!({"path": polish_path.to_string_lossy()}),
    );
    let polish_texts: Vec<String> = agent
        .project()
        .original_captions()
        .iter()
        .map(|c| c.caption.as_ref().unwrap().text())
        .collect();
    assert_eq!(polish_texts, vec!["Zażółć gęślą jaźń", "Łódź, środa"]);

    Settings {
        language: Language::English,
        ..Settings::default()
    }
    .save(&settings_file)
    .unwrap();
    let english_path = agent.root.join("english.srt");
    std::fs::write(
        &english_path,
        b"1\r\n00:00:01,000 --> 00:00:02,000\r\nCaf\xE9, na\xEFve\r\n\r\n\
          2\r\n00:00:03,000 --> 00:00:04,000\r\nd\xE9j\xE0 vu\r\n\r\n"
            .as_slice(),
    )
    .unwrap();
    agent.ok(
        "import_captions",
        json!({"path": english_path.to_string_lossy()}),
    );
    let english_texts: Vec<String> = agent
        .project()
        .original_captions()
        .iter()
        .map(|c| c.caption.as_ref().unwrap().text())
        .collect();
    assert_eq!(english_texts, vec!["Café, naïve", "déjà vu"]);
}

#[test]
fn set_caption_look_restyles_every_caption() {
    let agent = Agent::new("set-caption-look");
    agent.ok("create_project", json!({}));
    assert!(
        agent
            .refused("set_caption_look", json!({"scale": 1.0}))
            .contains("There are no captions to restyle.")
    );

    import_main_captions(&agent);
    assert!(
        agent
            .refused("set_caption_look", json!({}))
            .contains("Give style, position, scale, highlight or max_two_lines.")
    );
    assert!(
        agent
            .refused("set_caption_look", json!({"scale": 3}))
            .contains("scale is from 0.5 to 2.")
    );

    agent.ok("set_caption_look", json!({"style": "Boxed", "scale": 1.5}));
    let project = agent.project();
    assert!(project.original_captions().iter().all(|c| {
        let spec = c.caption.as_ref().unwrap();
        spec.style == clipra_model::CaptionStyle::Boxed && spec.scale == 1.5
    }));
}

#[test]
fn replace_in_captions_finds_and_replaces_a_word() {
    let agent = Agent::new("replace-in-captions");
    let (_first, second) = import_main_captions(&agent);

    assert!(
        agent
            .refused(
                "replace_in_captions",
                json!({"find": "", "replacement": "x"})
            )
            .contains("find is empty.")
    );
    agent.ok(
        "replace_in_captions",
        json!({"find": "Second", "replacement": "2nd"}),
    );
    let project = agent.project();
    let changed = &project
        .find_clip(&second)
        .unwrap()
        .1
        .caption
        .as_ref()
        .unwrap()
        .words[0];
    assert_eq!(changed.text, "2nd");
}

#[test]
fn edit_caption_word_retypes_a_word() {
    let agent = Agent::new("edit-caption-word");
    let (clip, _media) = opened_clip(&agent);
    let (first, _second) = import_main_captions(&agent);

    agent.ok(
        "edit_caption_word",
        json!({"clip_id": first, "index": 0, "text": "Hi"}),
    );
    let project = agent.project();
    let word = &project
        .find_clip(&first)
        .unwrap()
        .1
        .caption
        .as_ref()
        .unwrap()
        .words[0];
    assert_eq!(word.text, "Hi");
    drop(project);

    assert!(
        agent
            .refused(
                "edit_caption_word",
                json!({"clip_id": first, "index": 9, "text": "x"})
            )
            .contains("outside")
    );
    assert!(
        agent
            .refused(
                "edit_caption_word",
                json!({"clip_id": clip, "index": 0, "text": "x"})
            )
            .contains("outside")
    );
}

#[test]
fn split_caption_splits_where_a_word_starts() {
    let agent = Agent::new("split-caption");
    let (first, _second) = import_main_captions(&agent);

    assert!(
        agent
            .refused("split_caption", json!({"clip_id": first, "index": 0}))
            .contains("outside")
    );

    let split = agent.ok("split_caption", json!({"clip_id": first, "index": 1}));
    let added = split["added_clips"].as_array().unwrap();
    assert_eq!(added.len(), 1);
    let right_id = added[0].as_str().unwrap().to_string();

    let project = agent.project();
    let left = project.find_clip(&first).unwrap().1;
    assert_eq!(left.duration_us, 333_333);
    let left_words: Vec<&str> = left
        .caption
        .as_ref()
        .unwrap()
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect();
    assert_eq!(left_words, vec!["Hello"]);

    let right = project.find_clip(&right_id).unwrap().1;
    assert_eq!(right.start_us, 333_333);
    assert_eq!(right.duration_us, 666_667);
    assert_eq!(right.caption.as_ref().unwrap().words[0].start_us, 0);
}

#[test]
fn merge_captions_joins_with_the_next_caption() {
    let agent = Agent::new("merge-captions");
    let (first, second) = import_main_captions(&agent);

    assert!(
        agent
            .refused("merge_captions", json!({"clip_id": second}))
            .contains("outside")
    );

    let merged = agent.ok("merge_captions", json!({"clip_id": first}));
    assert_eq!(merged["removed_clips"], json!([second]));
    let project = agent.project();
    let clip = project.find_clip(&first).unwrap().1;
    assert_eq!(clip.start_us, 0);
    assert_eq!(clip.end_us(), 2_000_000);
    assert_eq!(clip.caption.as_ref().unwrap().words.len(), 6);
}

#[test]
fn translate_captions_and_show_caption_language() {
    let agent = Agent::new("translate-and-show-language");
    agent.ok("create_project", json!({}));

    let before = agent.project();
    assert!(
        agent
            .refused("translate_captions", json!({"language": "pl"}))
            .contains("There are no captions to translate: auto_captions makes them.")
    );
    assert_eq!(agent.project(), before);

    let (first, second) = import_main_captions(&agent);
    let before = agent.project();
    if !clipra_ml::Marian::is_available() {
        assert!(
            agent
                .refused(
                    "translate_captions",
                    json!({"language": "pl", "from": "en"})
                )
                .contains("has no Marian")
        );
        assert_eq!(agent.project(), before);
    } else {
        assert!(
            agent
                .refused("translate_captions", json!({"language": "pl"}))
                .contains("doesn't say which language")
        );
        assert_eq!(agent.project(), before);
        let missing = agent.refused(
            "translate_captions",
            json!({"language": "pl", "from": "en"}),
        );
        assert!(
            missing.contains("needs models that are not on this machine"),
            "{missing}"
        );
        assert_eq!(agent.project(), before);
    }

    // The translation itself, applied as auto_captions' result is, so the rest needs no Marian.
    let texts: std::collections::HashMap<String, String> = [
        (first.clone(), "Witaj tam swiecie".to_string()),
        (second.clone(), "Druga linia tutaj".to_string()),
    ]
    .into_iter()
    .collect();
    agent
        .host
        .apply(Box::new(clipra_model::TranslateCaptions::new("pl", texts)))
        .unwrap();
    assert_eq!(
        agent.project().shown_caption_language(),
        Some("pl".to_string())
    );
    let original_layer = agent
        .project()
        .layers
        .iter()
        .find(|l| l.clips.iter().any(|c| c.id == first))
        .unwrap()
        .id
        .clone();
    assert!(
        agent
            .project()
            .layers
            .iter()
            .find(|l| l.id == original_layer)
            .unwrap()
            .hidden
    );

    assert!(
        agent
            .refused("show_caption_language", json!({"language": "de"}))
            .contains("There are no captions in \"de\"")
    );

    agent.ok("show_caption_language", json!({"language": ""}));
    assert_eq!(
        agent.project().shown_caption_language(),
        Some(String::new())
    );
    assert!(
        !agent
            .project()
            .layers
            .iter()
            .find(|l| l.id == original_layer)
            .unwrap()
            .hidden
    );

    agent.ok("show_caption_language", json!({"language": "pl"}));
    assert_eq!(
        agent.project().shown_caption_language(),
        Some("pl".to_string())
    );
}

#[test]
fn auto_captions_refuses_without_whisper_or_a_model() {
    let agent = Agent::new("auto-captions");
    let (clip, _media) = opened_clip(&agent);
    let before = agent.project();

    if !clipra_ml::Whisper::is_available() {
        assert!(
            agent
                .refused("auto_captions", json!({}))
                .contains("This build of Clipra has no Whisper, so it can't transcribe.")
        );
    } else {
        // frame-numbers.mp4 has no sound stream, so main_clips finds nothing to listen to.
        assert!(
            agent
                .refused("auto_captions", json!({}))
                .contains("No clip with sound to listen to")
        );
        let missing = agent.refused("auto_captions", json!({"clip_ids": [clip]}));
        assert!(
            missing.contains("is not on this machine: download_model"),
            "{missing}"
        );
    }
    assert_eq!(agent.project(), before);
}

/// Two clips of one file, and what Auto captions heard in them: three words and two.
fn heard_in_two_clips(agent: &Agent) -> (String, String, CaptionsIfTheyFit) {
    let (first, _media) = opened_clip(agent);
    let copy = agent.ok("duplicate_clip", json!({"clip_id": first}));
    let second = copy["added_clips"][0].as_str().unwrap().to_string();
    let words = |said: &[&str]| -> Vec<Word> {
        said.iter()
            .zip(0..)
            .map(|(text, i)| Word::new(*text, i * 500_000, i * 500_000 + 400_000))
            .collect()
    };
    let transcripts = vec![
        Transcript::new(&first, "en", words(&["one", "two", "three"])),
        Transcript::new(&second, "pl", words(&["raz", "dwa"])),
    ];
    let clip_ids = vec![first.clone(), second.clone()];
    let heard = CaptionsIfTheyFit::new(
        agent.project(),
        clip_ids,
        transcripts,
        CaptionOptions::default(),
    );
    (first, second, heard)
}

#[test]
fn auto_captions_leaves_out_a_clip_that_got_other_media_while_it_ran() {
    let agent = Agent::new("auto-captions-left-out");
    let (first, second, heard) = heard_in_two_clips(&agent);
    let other = json!({"clip_id": first, "path": golden("quadrants.mp4")});
    agent.ok("replace_media", other);
    let JobEnd::Done(answer) = add_captions(agent.host.as_ref(), heard.clone()) else {
        panic!("the second clip still plays what was heard");
    };
    assert_eq!(
        answer,
        json!({
            "captions": 1,
            "words": 2,
            "clips": [second],
            "languages": ["pl"],
            "left_out": [first],
        })
    );

    let other = json!({"clip_id": second, "path": golden("quadrants.mp4")});
    agent.ok("replace_media", other);
    let before = agent.project();
    let JobEnd::Failed(why) = add_captions(agent.host.as_ref(), heard) else {
        panic!("no clip plays what was heard");
    };
    assert!(
        why.contains("every clip that was heard is gone or plays other media now"),
        "{why}"
    );
    assert_eq!(agent.project(), before);
}

#[test]
fn auto_captions_leaves_out_a_replaced_clip_whose_split_off_part_is_kept() {
    let agent = Agent::new("auto-captions-left-out-part-kept");
    let (first, second, heard) = heard_in_two_clips(&agent);
    let split = agent.ok("split_clip", json!({"clip_id": first, "at_us": 500_000}));
    let part = split["added_clips"][0].as_str().unwrap().to_string();
    let other = json!({"clip_id": first, "path": golden("quadrants.mp4")});
    agent.ok("replace_media", other);
    let JobEnd::Done(answer) = add_captions(agent.host.as_ref(), heard) else {
        panic!("the split-off part still plays what was heard");
    };
    assert_eq!(
        answer,
        json!({
            "captions": 2,
            "words": 5,
            "clips": [part, second],
            "languages": ["en", "pl"],
            "left_out": [first],
        })
    );
}

#[test]
fn auto_captions_answers_without_left_out_when_every_clip_still_fits() {
    let agent = Agent::new("auto-captions-all-kept");
    let (first, second, heard) = heard_in_two_clips(&agent);
    let JobEnd::Done(answer) = add_captions(agent.host.as_ref(), heard) else {
        panic!("nothing changed while it ran");
    };
    assert_eq!(
        answer,
        json!({
            "captions": 2,
            "words": 5,
            "clips": [first, second],
            "languages": ["en", "pl"],
        })
    );
}
