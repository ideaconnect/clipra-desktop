//! The mobile `RelinkMediaTest`: missing media pointed at a file picked to stand for it (#216).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use clipra_model::speed_curve::SpeedCurve;
use clipra_model::*;

const SEC: i64 = 1_000_000;

fn ids(values: &[&str]) -> impl Fn() -> String + Send + Sync + 'static {
    let queue = Mutex::new(
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<VecDeque<_>>(),
    );
    move || queue.lock().unwrap().pop_front().expect("an id")
}

fn tram() -> MediaAsset {
    MediaAsset {
        display_name: "74.mp4".into(),
        duration_us: 10 * SEC,
        size_bytes: 48_300_000,
        taken_at_millis: 1_762_351_200_000,
        ..MediaAsset::new(
            "tram",
            "content://media/picker/0/com.android.providers.media.photopicker/media/74",
            MediaKind::Video,
        )
    }
}

fn stamp() -> MediaAsset {
    MediaAsset {
        display_name: "stamp.png".into(),
        ..MediaAsset::new("stamp", "content://media/75", MediaKind::Photo)
    }
}

fn habitat() -> MediaAsset {
    MediaAsset {
        display_name: "habitat.mp3".into(),
        ..MediaAsset::new(
            "habitat",
            "content://media.documents/audio%3A75",
            MediaKind::Audio,
        )
    }
}

fn hero() -> Speed {
    Speed {
        ramp: Some("hero".into()),
        ..Speed::default()
    }
}

fn clip(id: &str, r#type: ClipType, start: i64, duration: i64, source: MediaRef) -> Clip {
    Clip {
        source: Some(source),
        ..Clip::new(id, r#type, start, duration)
    }
}

// L1: tram split at 6.5 s, the second part with the Hero ramp and a filter. L2: the same tram
// again, reversed at half speed, and a photo. L3 (locked): music.
fn project() -> Project {
    Project {
        media: vec![
            tram(),
            stamp(),
            MediaAsset {
                duration_us: 30 * SEC,
                ..habitat()
            },
        ],
        layers: vec![
            Layer {
                clips: vec![
                    Arc::new(clip(
                        "tram-a",
                        ClipType::Video,
                        0,
                        6_500_000,
                        MediaRef::new("tram", 0, 6_500_000),
                    )),
                    Arc::new(Clip {
                        speed: hero(),
                        effects: vec![Effect::new("vivid", 0.8)],
                        ..clip(
                            "tram-b",
                            ClipType::Video,
                            6_500_000,
                            SpeedCurve::timeline_duration(&hero(), 3_500_000),
                            MediaRef::new("tram", 6_500_000, 10 * SEC),
                        )
                    }),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![
                    Arc::new(Clip {
                        speed: Speed {
                            rate: 0.5,
                            reverse: true,
                            ..Speed::default()
                        },
                        ..clip(
                            "tram-slow",
                            ClipType::Video,
                            0,
                            4 * SEC,
                            MediaRef::new("tram", SEC, 3 * SEC),
                        )
                    }),
                    Arc::new(clip(
                        "stamp",
                        ClipType::Photo,
                        5 * SEC,
                        3 * SEC,
                        MediaRef::new("stamp", 0, 0),
                    )),
                ],
                ..Layer::new("L2")
            },
            Layer {
                locked: true,
                clips: vec![Arc::new(clip(
                    "music",
                    ClipType::Audio,
                    0,
                    20 * SEC,
                    MediaRef::new("habitat", 5 * SEC, 25 * SEC),
                ))],
                ..Layer::new("L3")
            },
        ],
        ..Project::new("p", "Lisbon weekend")
    }
}

fn of<'a>(project: &'a Project, id: &str) -> &'a Clip {
    project.find_clip(id).unwrap().1
}

fn source(project: &Project, id: &str) -> MediaRef {
    of(project, id).source.clone().unwrap()
}

/// Applies through the history and checks that undo and redo give back both projects.
fn apply_and_check_inverse(command: impl EditCommand) -> Project {
    let project = project();
    let mut history = EditHistory::new(project.clone());
    let edited = history.apply(command).unwrap();
    assert!(history.can_undo());
    assert_eq!(project, *history.undo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

fn media_ids(project: &Project) -> Vec<&str> {
    project.media.iter().map(|m| m.id.as_str()).collect()
}

fn other(id: &str, uri: &str, duration_us: i64) -> MediaAsset {
    MediaAsset {
        id: id.into(),
        uri: uri.into(),
        duration_us,
        ..tram()
    }
}

#[test]
fn the_same_file_changes_only_the_link_and_every_clip_comes_back() {
    let project = project();
    // The file came back from a backup, so MediaStore gave it a new id: a new URI.
    let restored = MediaAsset {
        uri: "content://media/picker/0/media/83".into(),
        display_name: "83.mp4".into(),
        ..tram()
    };

    let edited = apply_and_check_inverse(RelinkMedia::new("tram", restored));

    let asset = edited.asset("tram").unwrap();
    assert_eq!("content://media/picker/0/media/83", asset.uri);
    // Only the link: the name, the clips (in and out points, speed, effects) stay as edited.
    assert_eq!("74.mp4", asset.display_name);
    assert_eq!(project.layers, edited.layers);
    assert_eq!(
        Project {
            media: edited.media.clone(),
            ..project.clone()
        },
        edited
    );
    assert_eq!(6_500_000, source(&edited, "tram-b").in_point_us);
    assert_eq!(Some("hero"), of(&edited, "tram-b").speed.ramp.as_deref());
}

#[test]
fn the_same_file_gives_an_older_project_its_size_and_date() {
    let mut old = project();
    for m in old.media.iter_mut().filter(|m| m.id == "tram") {
        m.size_bytes = 0;
        m.taken_at_millis = 0;
    }

    let edited = RelinkMedia::new(
        "tram",
        MediaAsset {
            uri: "content://83".into(),
            ..tram()
        },
    )
    .apply(&old)
    .unwrap();

    assert_eq!(48_300_000, edited.asset("tram").unwrap().size_bytes);
    assert_eq!(
        1_762_351_200_000,
        edited.asset("tram").unwrap().taken_at_millis
    );
}

#[test]
fn another_file_keeps_each_in_point_where_it_is_long_enough() {
    // A 12 s re-encode: every part of the 10 s original is in it.
    let other = other("tram-hd", "content://84", 12 * SEC);

    let edited = apply_and_check_inverse(RelinkMedia::new("tram", other.clone()));

    assert!(edited.asset("tram").is_none());
    assert_eq!(Some(&other), edited.asset("tram-hd"));
    // In the missing media's place in the list.
    assert_eq!(vec!["tram-hd", "stamp", "habitat"], media_ids(&edited));
    assert_eq!(
        MediaRef::new("tram-hd", 0, 6_500_000),
        source(&edited, "tram-a")
    );
    let second = of(&edited, "tram-b");
    assert_eq!(
        Some(MediaRef::new("tram-hd", 6_500_000, 10 * SEC)),
        second.source
    );
    assert_eq!(of(&project(), "tram-b").duration_us, second.duration_us);
    assert_eq!(hero(), second.speed);
    assert_eq!(vec![Effect::new("vivid", 0.8)], second.effects);
    assert_eq!(
        Speed {
            rate: 0.5,
            reverse: true,
            ..Speed::default()
        },
        of(&edited, "tram-slow").speed
    );
    assert_eq!(
        MediaRef::new("tram-hd", SEC, 3 * SEC),
        source(&edited, "tram-slow")
    );
}

#[test]
fn another_file_takes_a_freeze_frames_part_along() {
    // tram-a frozen at 2 s: the still holds media 2 s and is steadied over 0-2 s (#143).
    let frozen = FreezeFrame::new("tram-a", 2 * SEC)
        .ids(ids(&["tram-a-2", "still"]))
        .apply(&project())
        .unwrap();
    assert_eq!(
        Some(MediaRef::new("tram", 0, 2 * SEC)),
        of(&frozen, "still").frozen_from
    );
    let other = other("tram-hd", "content://84", 12 * SEC);

    let edited = RelinkMedia::new("tram", other).apply(&frozen).unwrap();

    let still = of(&edited, "still");
    assert_eq!(
        Some(MediaRef::new("tram-hd", 2 * SEC, 2 * SEC)),
        still.source
    );
    assert_eq!(
        Some(MediaRef::new("tram-hd", 0, 2 * SEC)),
        still.frozen_from
    );
}

#[test]
fn a_shorter_file_fits_a_freeze_frames_part_as_the_left_part() {
    // tram-a as 4 s playing media 1-5 s, frozen at 3 s: the left part plays 1-4 s and the
    // still holds 4 s, or reversed 2-5 s and 2 s. Each file below is too short for the left
    // part's out point, so that part moves back or covers the whole file, and the still is
    // steadied over what the left part plays then (#143).
    let cases = [
        // Long enough for the left part, not for the held frame.
        (
            false,
            3_500_000,
            MediaRef::new("tram-cut", 500_000, 3_500_000),
        ),
        // Shorter than the left part.
        (false, 2_500_000, MediaRef::new("tram-cut", 0, 2_500_000)),
        (
            true,
            4_500_000,
            MediaRef::new("tram-cut", 1_500_000, 4_500_000),
        ),
        (true, 2_500_000, MediaRef::new("tram-cut", 0, 2_500_000)),
    ];
    for (reverse, length, part) in cases {
        let walk = Clip {
            duration_us: 4 * SEC,
            source: Some(MediaRef::new("tram", SEC, 5 * SEC)),
            speed: Speed {
                reverse,
                ..Speed::default()
            },
            ..of(&project(), "tram-a").clone()
        };
        let frozen = FreezeFrame::new("tram-a", 3 * SEC)
            .ids(ids(&["tram-a-2", "still"]))
            .apply(&project().replace_clip(&walk))
            .unwrap();
        let other = other("tram-cut", "content://85", length);

        let edited = RelinkMedia::new("tram", other).apply(&frozen).unwrap();

        let case = format!("reverse {reverse}, file {length} us");
        assert_eq!(Some(&part), of(&edited, "tram-a").source.as_ref(), "{case}");
        assert_eq!(
            Some(&part),
            of(&edited, "still").frozen_from.as_ref(),
            "{case}"
        );
        assert_eq!(
            of(&frozen, "still").duration_us,
            of(&edited, "still").duration_us,
            "{case}"
        );
    }
}

#[test]
fn a_part_past_the_end_of_a_shorter_file_moves_back_just_enough() {
    let project = project();
    let other = other("tram-cut", "content://85", 8 * SEC);

    let edited = RelinkMedia::new("tram", other.clone())
        .apply(&project)
        .unwrap();

    // 0-6.5 s and 1-3 s are in it; 6.5-10 s now plays its last 3.5 s, at the same speed.
    assert_eq!(
        MediaRef::new("tram-cut", 0, 6_500_000),
        source(&edited, "tram-a")
    );
    assert_eq!(
        MediaRef::new("tram-cut", SEC, 3 * SEC),
        source(&edited, "tram-slow")
    );
    let second = of(&edited, "tram-b");
    assert_eq!(
        Some(MediaRef::new("tram-cut", 4_500_000, 8 * SEC)),
        second.source
    );
    assert_eq!(of(&project, "tram-b").duration_us, second.duration_us);
    assert_eq!(6_500_000, second.start_us);
    assert_eq!(hero(), second.speed);
    assert_eq!((1, 3), RelinkMedia::refitted(&project, "tram", &other));
}

#[test]
fn a_file_shorter_than_a_clips_part_plays_whole_in_a_shorter_clip() {
    let project = project();
    let other = other("tram-short", "content://86", 2 * SEC);

    let edited = RelinkMedia::new("tram", other.clone())
        .apply(&project)
        .unwrap();

    // 6.5 s at normal speed can't come from 2 s of media: the clip plays all of it.
    let first = of(&edited, "tram-a");
    assert_eq!(Some(MediaRef::new("tram-short", 0, 2 * SEC)), first.source);
    assert_eq!(2 * SEC, first.duration_us);
    assert_eq!(0, first.start_us);
    // The 2 s part of the half speed clip fits.
    assert_eq!(
        MediaRef::new("tram-short", 0, 2 * SEC),
        source(&edited, "tram-slow")
    );
    assert_eq!(4 * SEC, of(&edited, "tram-slow").duration_us);
    // The ramp plays the whole file, shorter than before.
    let second = of(&edited, "tram-b");
    assert_eq!(Some(MediaRef::new("tram-short", 0, 2 * SEC)), second.source);
    assert_eq!(
        SpeedCurve::timeline_duration(&hero(), 2 * SEC),
        second.duration_us
    );
    assert_eq!((3, 3), RelinkMedia::refitted(&project, "tram", &other));
}

#[test]
fn a_missing_sound_on_a_locked_layer_is_relinked_too() {
    let project = project();
    // Relinking edits the media, not a clip, so a locked layer's clips come back as well.
    let restored = MediaAsset {
        uri: "content://externalstorage/primary%3AMusic%2Fhabitat.mp3".into(),
        ..habitat()
    };

    let edited = RelinkMedia::new("habitat", restored.clone())
        .apply(&project)
        .unwrap();

    assert_eq!(restored.uri, edited.asset("habitat").unwrap().uri);
    assert_eq!(of(&project, "music"), of(&edited, "music"));
}

#[test]
fn a_photo_has_no_part_to_fit() {
    let other = MediaAsset {
        id: "stamp-2".into(),
        uri: "content://87".into(),
        ..stamp()
    };

    let edited = RelinkMedia::new("stamp", other).apply(&project()).unwrap();

    assert_eq!(MediaRef::new("stamp-2", 0, 0), source(&edited, "stamp"));
    assert_eq!(3 * SEC, of(&edited, "stamp").duration_us);
}

#[test]
fn a_file_already_in_the_project_is_shared() {
    let mut with_copy = project();
    with_copy.media.push(MediaAsset {
        id: "copy".into(),
        uri: "c://9".into(),
        ..tram()
    });

    let copy = with_copy.asset("copy").unwrap().clone();
    let edited = RelinkMedia::new("tram", copy).apply(&with_copy).unwrap();

    assert_eq!(vec!["stamp", "habitat", "copy"], media_ids(&edited));
    assert_eq!("copy", source(&edited, "tram-a").media_id);
}

#[test]
fn another_kind_or_unknown_media_is_refused() {
    let project = project();
    let photo = MediaAsset {
        id: "photo".into(),
        uri: "content://88".into(),
        ..stamp()
    };
    let wrong_kind = RelinkMedia::new("tram", photo).apply(&project).unwrap_err();
    assert_eq!(Reason::WrongKind, wrong_kind.reason);
    let unknown = RelinkMedia::new("gone", tram())
        .apply(&project)
        .unwrap_err();
    assert_eq!(Reason::ClipNotFound, unknown.reason);
}
