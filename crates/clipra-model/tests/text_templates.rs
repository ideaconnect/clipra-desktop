//! The mobile `TextTemplateTest`: text templates (#34), the board's six, saved looks kept and
//! read back, and `ApplyTextTemplate`.

use std::sync::Arc;

use clipra_model::text_templates::{TextTemplate, TextTemplates};
use clipra_model::{
    ApplyTextTemplate, Background, Clip, ClipType, EditCommand, Keyframe, Keyframed, Layer,
    MediaRef, Project, TextColors, TextSpec, Transform,
};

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

fn project() -> Project {
    Project {
        layers: vec![
            Layer {
                clips: vec![Arc::new(video())],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(overlay()), Arc::new(card())],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("p", "p")
    }
}

fn template(id: &str) -> TextTemplate {
    let matching: Vec<&TextTemplate> = TextTemplates::built_in()
        .iter()
        .filter(|t| t.id == id)
        .collect();
    assert_eq!(1, matching.len());
    matching[0].clone()
}

fn applied(project: &Project, clip_id: &str, template: TextTemplate) -> Clip {
    ApplyTextTemplate::new(clip_id, template)
        .apply(project)
        .unwrap()
        .find_clip(clip_id)
        .unwrap()
        .1
        .clone()
}

#[test]
fn a_template_gives_its_look_and_keeps_the_words() {
    let lower_third = template("lower_third");
    let clip = applied(&project(), "words", lower_third.clone());
    assert_eq!(
        Some(TextSpec {
            text: "Day two".into(),
            ..lower_third.spec
        }),
        clip.text
    );
    // Words over a video go where the template puts them, keeping their other placing.
    assert_eq!(
        Transform {
            x: 0.1,
            y: 0.3,
            ..Transform::default()
        },
        clip.transform.value
    );
    assert_eq!(ClipType::Text, clip.r#type);
}

#[test]
fn a_card_keeps_a_card_and_words_over_a_video_get_none() {
    let project = project();
    // Title has no card colour: the card keeps its red and stays a card.
    let title = applied(&project, "card", template("title"));
    let text = title.text.as_ref().unwrap();
    assert_eq!(Some(TextColors::RED), text.background);
    assert_eq!("Lisbon", text.text);
    assert_eq!(ClipType::TextCard, title.r#type);
    // Text card's black goes on a card, but never behind words over a video.
    let black = applied(&project, "card", template("card"));
    assert_eq!(
        Some(TextColors::BLACK),
        black.text.as_ref().unwrap().background
    );
    let words = applied(&project, "words", template("card"));
    assert_eq!(None, words.text.as_ref().unwrap().background);
    assert_eq!(ClipType::Text, words.r#type);
}

#[test]
fn a_moving_clip_keeps_its_place() {
    let moving = Clip {
        transform: Keyframed::with_keyframes(
            Transform::default(),
            vec![
                Keyframe::new(0, Transform::default()),
                Keyframe::new(
                    SEC,
                    Transform {
                        y: -0.2,
                        ..Transform::default()
                    },
                ),
            ],
        ),
        ..overlay()
    };
    let with_moving = project().replace_clip(&moving);
    let clip = applied(&with_moving, "words", template("subtitle"));
    assert_eq!(moving.transform, clip.transform);
    assert_eq!(
        Some("shadow"),
        clip.text.as_ref().unwrap().effect.as_deref()
    );
}

#[test]
fn only_text_takes_a_template_and_not_on_a_locked_layer() {
    let project = project();
    assert!(
        ApplyTextTemplate::new("v", template("title"))
            .apply(&project)
            .is_err()
    );
    let mut locked = project.clone();
    locked.layers[1].locked = true;
    assert!(
        ApplyTextTemplate::new("words", template("title"))
            .apply(&locked)
            .is_err()
    );
}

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
    assert_eq!(placed.text, Some(saved.spec.clone()));
    assert_eq!(Some(0.25), saved.y);
    // A card has no place to keep; it fills the frame.
    assert_eq!(None, TextTemplates::of(&card(), "b").unwrap().y);
    assert_eq!(None, TextTemplates::of(&video(), "c"));

    // Applied to another clip, it gives that clip the same look in the same place.
    let applied = applied(&project(), "words", saved);
    assert_eq!(
        Some(TextSpec {
            text: "Day two".into(),
            ..placed.text.unwrap()
        }),
        applied.text
    );
    assert_eq!(0.25, applied.transform.value.y);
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

/// #93: the project's background is the default colour of text cards, as the spec says; mobile
/// does the same since ideaconnect/clipra#335.
#[test]
fn the_text_card_takes_the_projects_background_with_words_that_stand_out() {
    let cases = [
        (Background::Black, TextColors::BLACK, TextColors::WHITE),
        (Background::White, TextColors::WHITE, TextColors::BLACK),
        (Background::Yellow, TextColors::YELLOW, TextColors::BLACK),
        // Blur has no colour of its own: its cards are black, as before.
        (Background::Blur, TextColors::BLACK, TextColors::WHITE),
    ];
    for (background, card, words) in cases {
        assert_eq!(card, background.color(), "{background:?}");
        assert_eq!(words, background.words_color(), "{background:?}");
        let templates = TextTemplates::built_in_on(background);
        let on = templates.iter().find(|t| t.id == "card").unwrap();
        assert_eq!(Some(card), on.spec.background, "{background:?}");
        assert_eq!(words, on.spec.color, "{background:?}");
        // Everything else is the Text card's own.
        assert_eq!(
            TextSpec {
                color: template("card").spec.color,
                background: template("card").spec.background,
                ..on.spec.clone()
            },
            template("card").spec
        );
        // The other built-ins are as they are.
        for (on, own) in templates.iter().zip(TextTemplates::built_in()) {
            if own.id != "card" {
                assert_eq!(own, on);
            }
        }
    }
    // In a Black project the Text card is the built-in one.
    assert_eq!(template("card"), template("card").on(Background::Black));
}

#[test]
fn a_text_card_made_in_a_white_project_is_white() {
    let white = template("card").on(Background::White);
    let card = white.new_clip("new", "Day two", 0);
    assert_eq!(ClipType::TextCard, card.r#type);
    let text = card.text.as_ref().unwrap();
    assert_eq!(Some(TextColors::WHITE), text.background);
    assert_eq!(TextColors::BLACK, text.color);
    // Given to a card, the Text card brings the project's colour too.
    let applied = applied(&project(), "card", white);
    assert_eq!(
        Some(TextColors::WHITE),
        applied.text.as_ref().unwrap().background
    );
}

#[test]
fn saved_templates_keep_their_own_card_colour() {
    let saved = TextTemplates::of(&card(), "a").unwrap();
    for background in [Background::White, Background::Yellow, Background::Blur] {
        assert_eq!(saved, saved.on(background));
    }
}
