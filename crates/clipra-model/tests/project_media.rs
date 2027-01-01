//! The mobile `ProjectMediaTest`: imported media joining a project (#214), the same content
//! again taking the new link.

use std::sync::Arc;

use clipra_model::*;

const SEC: i64 = 1_000_000;

/// The issue's overlay photo, at the link MediaStore gave it before it was deleted.
fn stamp() -> MediaAsset {
    MediaAsset {
        display_name: "stamp.png".into(),
        width: 1080,
        height: 1350,
        size_bytes: 2_400_000,
        taken_at_millis: 1_762_351_200_000,
        ..MediaAsset::new(
            "stamp",
            "content://media/picker/0/com.android.providers.media.photopicker/media/74",
            MediaKind::Photo,
        )
    }
}

fn tram() -> MediaAsset {
    MediaAsset {
        display_name: "tram.mp4".into(),
        duration_us: 10 * SEC,
        has_audio: true,
        ..MediaAsset::new(
            "tram",
            "content://media/picker/0/com.android.providers.media.photopicker/media/75",
            MediaKind::Video,
        )
    }
}

fn clip(id: &str, r#type: ClipType, source: MediaRef) -> Clip {
    let mut clip = Clip::new(id, r#type, 0, 3 * SEC);
    clip.source = Some(source);
    clip
}

fn project() -> Project {
    let mut project = Project::new("p", "Lisbon weekend");
    project.media = vec![tram(), stamp()];
    project.layers = vec![
        Layer {
            clips: vec![Arc::new(clip(
                "tram-a",
                ClipType::Video,
                MediaRef::new("tram", 0, 6 * SEC),
            ))],
            ..Layer::new("L1")
        },
        Layer {
            clips: vec![Arc::new(clip(
                "stamp-a",
                ClipType::Photo,
                MediaRef::new("stamp", 0, 0),
            ))],
            ..Layer::new("L2")
        },
    ];
    project
}

/// The same photo put back in its folder: MediaStore gives it a new link.
fn restored() -> MediaAsset {
    MediaAsset {
        uri: "content://media/picker/0/com.android.providers.media.photopicker/media/83".into(),
        ..stamp()
    }
}

#[test]
fn other_media_joins_the_project() {
    let project = project();
    let habitat = MediaAsset {
        display_name: "habitat.mp3".into(),
        ..MediaAsset::new("habitat", "content://media/76", MediaKind::Audio)
    };

    let added = project.with_asset(habitat.clone());

    assert_eq!(vec![tram(), stamp(), habitat], added.media);
    assert_eq!(project.layers, added.layers);
}

#[test]
fn the_same_content_from_another_link_takes_that_link() {
    let project = project();
    let relinked = project.with_asset(MediaAsset {
        display_name: "stamp (1).png".into(),
        ..restored()
    });

    assert_eq!(
        vec![
            tram(),
            MediaAsset {
                uri: restored().uri,
                display_name: "stamp (1).png".into(),
                ..stamp()
            },
        ],
        relinked.media
    );
    // The clips keep playing the same media, as they were.
    assert_eq!(project.layers, relinked.layers);
}

#[test]
fn the_project_keeps_what_describes_its_media() {
    // What the import says about the file may differ from what the project knows; the
    // project's own description stays, as with Find file (#216).
    let picked = MediaAsset {
        width: 0,
        height: 0,
        recorded: true,
        size_bytes: 1,
        ..restored()
    };

    let relinked = project().with_asset(picked);

    assert_eq!(
        &MediaAsset {
            uri: restored().uri,
            ..stamp()
        },
        relinked.asset("stamp").unwrap()
    );
}

/// #398: some photos were imported as videos of length 0. Importing such a file again takes what
/// the import says about it now; the desktop's own, as mobile never read a photo so.
#[test]
fn a_video_of_length_0_imported_again_as_a_photo_is_the_photo() {
    // On its side: the size was the stored one, not the one the picture is shown at.
    let known = MediaAsset {
        kind: MediaKind::Video,
        width: stamp().height,
        height: stamp().width,
        ..stamp()
    };
    let mut old = project();
    old.media = vec![tram(), known.clone()];

    let relinked = old.with_asset(restored());

    assert_eq!(vec![tram(), restored()], relinked.media);
    assert_eq!(old.layers, relinked.layers);

    // A video with a length stays one, whatever the import calls it.
    let as_photo = MediaAsset {
        kind: MediaKind::Photo,
        duration_us: 0,
        has_audio: false,
        ..tram()
    };
    assert_eq!(project(), project().with_asset(as_photo));

    // So does one of length 0 that the import calls a video again.
    let as_video = MediaAsset {
        kind: MediaKind::Video,
        ..restored()
    };
    assert_eq!(
        &MediaAsset {
            uri: restored().uri,
            ..known
        },
        old.with_asset(as_video).asset("stamp").unwrap()
    );
}

/// #448: a video or sound that didn't say how long it is was imported with length 0. Importing
/// such a file again takes what the import says about it now; the desktop's own, as a video of
/// length 0 that was a photo is.
#[test]
fn a_video_or_sound_of_length_0_imported_again_takes_its_length() {
    let sound = MediaAsset {
        duration_us: 5 * SEC,
        has_audio: true,
        ..MediaAsset::new("habitat", "content://media/76", MediaKind::Audio)
    };
    let mut old = project();
    old.media = [tram(), sound.clone()]
        .map(|m| MediaAsset {
            duration_us: 0,
            ..m
        })
        .to_vec();

    for picked in [tram(), sound] {
        let relinked = old.with_asset(picked.clone());

        assert_eq!(Some(&picked), relinked.asset(&picked.id));
        assert_eq!(old.layers, relinked.layers);
    }
}

#[test]
fn a_project_from_before_216_learns_the_size_and_date_taken() {
    let mut old = project();
    old.media = vec![MediaAsset {
        size_bytes: 0,
        taken_at_millis: 0,
        ..stamp()
    }];

    let relinked = old.with_asset(restored());

    assert_eq!(&restored(), relinked.asset("stamp").unwrap());
}

#[test]
fn a_name_the_import_could_not_read_keeps_the_known_one() {
    let relinked = project().with_asset(MediaAsset {
        display_name: String::new(),
        ..restored()
    });
    let stamp = relinked.asset("stamp").unwrap();

    assert_eq!("stamp.png", stamp.display_name);
    assert_eq!(restored().uri, stamp.uri);
}

#[test]
fn the_same_file_again_changes_nothing() {
    // `assertSame` in Kotlin; a Rust project is a value, so the same value.
    let project = project();
    assert_eq!(project, project.with_asset(stamp()));
}

/// #93: in a Blur project a new video or photo shows whole, so the blurred fill shows around it;
/// on a colour it covers the frame. Sound has no picture to place. Mobile does the same since
/// ideaconnect/clipra#344.
#[test]
fn new_pictures_show_whole_on_a_blur_background() {
    let video = MediaAsset {
        duration_us: 4 * SEC,
        ..MediaAsset::new("v", "file:///v.mp4", MediaKind::Video)
    };
    let sound = MediaAsset::new("s", "file:///s.m4a", MediaKind::Audio);
    for asset in [stamp(), video] {
        let on = |background| asset.clip_on("c", 2 * SEC, background);
        assert_eq!(Fit::Fit, on(Background::Blur).transform.value.fit);
        for background in [Background::Black, Background::White, Background::Yellow] {
            assert_eq!(asset.clip_at("c", 2 * SEC), on(background));
        }
        // Only the placing differs.
        let mut blur = on(Background::Blur);
        blur.transform.value.fit = Fit::Fill;
        assert_eq!(asset.clip_at("c", 2 * SEC), blur);
    }
    assert_eq!(
        sound.clip_at("c", 0),
        sound.clip_on("c", 0, Background::Blur)
    );
}
