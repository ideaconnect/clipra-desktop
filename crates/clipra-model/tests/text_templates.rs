//! Text templates (#34): the board's six, and saved looks kept and read back. Ported from the
//! mobile `TextTemplateTest`: `savedTemplatesSurviveAsJson` and `theBuiltInsAreTheBoardsSix`
//! whole, and the `TextTemplates.of` part of `aSavedTemplateKeepsTheClipsLookAndPlace`; the
//! tests of `ApplyTextTemplate` come with the edit commands.

use clipra_model::text_templates::{TextTemplate, TextTemplates};
use clipra_model::{Clip, ClipType, Keyframed, MediaRef, TextColors, TextSpec, Transform};

const SEC: i64 = 1_000_000;

fn video() -> Clip {
    let mut clip = Clip::new("v", ClipType::Video, 0, 10 * SEC);
    clip.source = Some(MediaRef::new("v", 0, 10 * SEC));
    clip
}

fn overlay() -> Clip {
    let mut clip = Clip::new("words", ClipType::Text, 0, 3 * SEC);
    clip.text = Some(TextSpec::new("Day two"));
    clip.transform = Keyframed::new(Transform {
        x: 0.1,
        ..Transform::default()
    });
    clip
}

fn card() -> Clip {
    let mut clip = Clip::new("card", ClipType::TextCard, 3 * SEC, 3 * SEC);
    clip.text = Some(TextSpec {
        background: Some(TextColors::RED),
        ..TextSpec::new("Lisbon")
    });
    clip
}

/// The `TextTemplates.of` part of `aSavedTemplateKeepsTheClipsLookAndPlace`.
#[test]
fn a_saved_template_keeps_the_clips_look_and_place() {
    let mut placed = overlay();
    placed.text = Some(TextSpec {
        weight: 500,
        effect: Some("glow".to_string()),
        ..TextSpec::new("Sunset")
    });
    placed.transform = Keyframed::new(Transform {
        y: 0.25,
        ..Transform::default()
    });
    let saved = TextTemplates::of(&placed, "a").unwrap();
    assert_eq!("saved:a", saved.id);
    assert_eq!(placed.text, Some(saved.spec));
    assert_eq!(Some(0.25), saved.y);
    // A card has no place to keep; it fills the frame.
    assert_eq!(None, TextTemplates::of(&card(), "b").unwrap().y);
    assert_eq!(None, TextTemplates::of(&video(), "c"));
}

#[test]
fn saved_templates_survive_as_json() {
    let saved = vec![
        TextTemplates::of(&overlay(), "a").unwrap(),
        TextTemplate::new(
            "saved:b",
            TextSpec {
                background: Some(TextColors::BLACK),
                ..TextSpec::new("Lisbon")
            },
            None,
        ),
    ];
    assert_eq!(
        saved,
        TextTemplates::decode(Some(&TextTemplates::encode(&saved)))
    );
    assert!(TextTemplates::decode(None).is_empty());
    assert!(TextTemplates::decode(Some("not json")).is_empty());
}

/// Not in the mobile tests: the mobile app writes saved templates without the fields at their
/// defaults (`encodeDefaults` is off there), and they read here as they were saved.
#[test]
fn templates_saved_on_mobile_read() {
    let mobile = r#"[{"id":"saved:a","spec":{"text":"Day two"}},{"id":"saved:b","spec":{"text":"Sunset","weight":500,"effect":"glow"},"y":0.25}]"#;
    let read = TextTemplates::decode(Some(mobile));
    assert_eq!(
        vec![
            TextTemplate::new("saved:a", TextSpec::new("Day two"), None),
            TextTemplate::new(
                "saved:b",
                TextSpec {
                    weight: 500,
                    effect: Some("glow".to_string()),
                    ..TextSpec::new("Sunset")
                },
                Some(0.25),
            ),
        ],
        read
    );
}

#[test]
fn the_built_ins_are_the_boards_six() {
    assert_eq!(
        vec![
            "card",
            "title",
            "lower_third",
            "subtitle",
            "callout",
            "end_credits"
        ],
        TextTemplates::built_in()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
    );
    // Only Text card has a card colour, so it is the only one that makes words a card.
    assert_eq!(
        vec!["card"],
        TextTemplates::built_in()
            .iter()
            .filter(|t| t.spec.background.is_some())
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
    );
}
