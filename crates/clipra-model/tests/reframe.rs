//! The mobile `ReframeTest`: Auto-reframe (#53), the crop path, the formats offered, and titles
//! kept inside.

use std::collections::HashMap;
use std::sync::Arc;

use clipra_model::geometry::ClipGeometry;
use clipra_model::reframe::{Follow, Reframe, TitleBox};
use clipra_model::*;

const SEC: i64 = 1_000_000;
const HD: Size = Size::new(1920, 1080);
const TALL: Size = Size::new(1080, 1920);
const MIDDLE: Point = Point::new(0.5, 0.5);

fn video() -> MediaAsset {
    MediaAsset {
        duration_us: 10 * SEC,
        width: 1920,
        height: 1080,
        has_audio: true,
        ..MediaAsset::new("tram", "content://tram", MediaKind::Video)
    }
}

fn samples(points: &[Option<Point>]) -> Vec<(i64, Option<Point>)> {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| (i as i64 * Reframe::SAMPLE_US, *p))
        .collect()
}

fn media_clip(id: &str, r#type: ClipType, start: i64, duration: i64, source: MediaRef) -> Clip {
    let mut clip = Clip::new(id, r#type, start, duration);
    clip.source = Some(source);
    clip
}

fn with_transform(clip: &Clip, transform: Transform) -> Clip {
    Clip {
        transform: Keyframed::new(transform),
        ..clip.clone()
    }
}

fn near(expected: f32, actual: f32, delta: f32) -> bool {
    (expected - actual).abs() <= delta
}

fn project_in(ratio: AspectRatio) -> Project {
    let mut project = Project::new("p", "p");
    project.format.ratio = ratio;
    project
}

#[test]
fn the_boards_formats_are_offered_but_never_the_projects_own() {
    assert_eq!(
        vec![
            AspectRatio::Portrait9x16,
            AspectRatio::Square1x1,
            AspectRatio::Portrait4x5
        ],
        Reframe::ratios(&project_in(AspectRatio::Landscape16x9))
    );
    assert_eq!(
        vec![
            AspectRatio::Square1x1,
            AspectRatio::Portrait4x5,
            AspectRatio::Landscape16x9
        ],
        Reframe::ratios(&project_in(AspectRatio::Portrait9x16))
    );
}

#[test]
fn only_clips_covering_the_frame_get_a_crop_path() {
    let clip = media_clip("v", ClipType::Video, 0, SEC, MediaRef::new("tram", 0, SEC));
    assert!(Reframe::follows(&clip, Background::Black));
    assert!(Reframe::follows(
        &Clip {
            r#type: ClipType::Photo,
            ..clip.clone()
        },
        Background::Black
    ));
    // Picture in picture, turned, fitted, in a mosaic cell, keyframed: they keep their place.
    let transform = Transform::default();
    assert!(!Reframe::follows(
        &with_transform(
            &clip,
            Transform {
                scale: 0.5,
                ..transform
            }
        ),
        Background::Black
    ));
    assert!(!Reframe::follows(
        &with_transform(
            &clip,
            Transform {
                rotation: 5.0,
                ..transform
            }
        ),
        Background::Black
    ));
    assert!(!Reframe::follows(
        &with_transform(
            &clip,
            Transform {
                fit: Fit::Fit,
                ..transform
            }
        ),
        Background::Black
    ));
    assert!(!Reframe::follows(
        &Clip {
            cell: Some(1),
            ..clip.clone()
        },
        Background::Black
    ));
    assert!(!Reframe::follows(
        &Clip {
            transform: Keyframed::with_keyframes(
                Transform::default(),
                vec![Keyframe::new(
                    0,
                    Transform {
                        x: 0.1,
                        ..transform
                    }
                )],
            ),
            ..clip.clone()
        },
        Background::Black
    ));
    assert!(!Reframe::follows(
        &Clip {
            r#type: ClipType::Text,
            source: None,
            ..clip.clone()
        },
        Background::Black
    ));
}

#[test]
fn gaps_take_the_nearest_sighting_and_nothing_seen_is_no_path() {
    let left = Some(Point::new(0.2, 0.5));
    let right = Some(Point::new(0.8, 0.5));
    // Quick, so the smoothing hardly reaches past a sample or two.
    let path = Reframe::path(
        &samples(&[None, left, None, None, None, None, right, None]),
        100,
        None,
    )
    .unwrap();
    assert_eq!(8, path.len());
    // The jump between them tilts the line a little at the ends.
    assert!(near(0.2, path[0].1.x, 0.025));
    assert!(near(0.8, path[7].1.x, 0.025));
    assert_eq!(700_000, path[7].0);
    assert_eq!(None, Reframe::path(&samples(&[None, None]), 50, None));
}

fn jump() -> Vec<Option<Point>> {
    (0..40)
        .map(|i| {
            Some(if i < 20 {
                Point::new(0.3, 0.5)
            } else {
                Point::new(0.7, 0.5)
            })
        })
        .collect()
}

#[test]
fn smooth_camera_motion_moves_later() {
    // The subject jumps from left to right after two seconds.
    let points = jump();
    let quick = Reframe::path(&samples(&points), 100, None).unwrap();
    let smooth = Reframe::path(&samples(&points), 0, None).unwrap();
    // Half a second before the jump the quick crop is still on the left, the smooth one
    // already on its way.
    assert!(near(0.3, quick[15].1.x, 0.01));
    assert!(smooth[15].1.x > 0.4);
    assert!(Reframe::sigma_us(0) > Reframe::sigma_us(Reframe::DEFAULT_MOTION));
    assert!(Reframe::sigma_us(Reframe::DEFAULT_MOTION) > Reframe::sigma_us(100));
}

#[test]
fn a_steady_move_is_followed_right_to_the_ends() {
    // Left to right over three seconds: even the smoothest camera is on it at the cut.
    let walk: Vec<(i64, Option<Point>)> = (0..=30)
        .map(|i| {
            (
                i * Reframe::SAMPLE_US,
                Some(Point::new(0.2 + i as f32 * 0.02, 0.5)),
            )
        })
        .collect();
    let path = Reframe::path(&walk, 0, None).unwrap();
    assert!(near(0.2, path[0].1.x, 0.005));
    assert!(near(0.8, path[path.len() - 1].1.x, 0.005));
    assert!(near(0.5, path[15].1.x, 0.005));
}

#[test]
fn the_leash_keeps_a_jumping_subject_in_frame() {
    let points = jump();
    let leash = Point::new(0.08, 0.5);
    let path = Reframe::path(&samples(&points), 0, Some(leash)).unwrap();
    for (i, (_, p)) in path.iter().enumerate() {
        assert!(
            (p.x - points[i].unwrap().x).abs() <= 0.08 + 1e-4,
            "at {i}: {}",
            p.x
        );
    }
    // The window of a 16:9 picture in a 9:16 frame is 0.32 of it: 80 % of half is 0.13.
    assert!(near(
        0.1266,
        Reframe::leash(&Transform::default(), TALL, HD).x,
        0.001
    ));
    assert!(near(
        0.4,
        Reframe::leash(&Transform::default(), TALL, HD).y,
        0.001
    ));
    // A crop trims the picture where it is and does not change its size: the leash is the
    // same with or without one.
    let cropped = Transform {
        crop_left: 0.1,
        crop_right: 0.1,
        ..Transform::default()
    };
    assert!(near(0.1266, Reframe::leash(&cropped, TALL, HD).x, 0.001));
    // The same with all four sides cropped, across and down.
    let cropped_all_sides = Transform {
        crop_left: 0.1,
        crop_right: 0.1,
        crop_top: 0.1,
        crop_bottom: 0.1,
        ..Transform::default()
    };
    assert!(near(
        0.1266,
        Reframe::leash(&cropped_all_sides, TALL, HD).x,
        0.001
    ));
    assert!(near(
        0.4,
        Reframe::leash(&cropped_all_sides, TALL, HD).y,
        0.001
    ));
}

/// 41 samples: `from` for the first half, `to` for the second, at y 0.5. Unlike [`jump`], the
/// endpoints are parameters, for leash tests that must not sit on a crop's own edge.
fn jump_between(from: f32, to: f32) -> Vec<(i64, Option<Point>)> {
    samples(
        &(0..=40)
            .map(|i| Some(Point::new(if i < 20 { from } else { to }, 0.5)))
            .collect::<Vec<_>>(),
    )
}

/// A single clip on `background` with `transform`, reframed to 9:16 (Subject, motion 0,
/// `samples`), then where the subject shows across the copy's width, fraction by fraction,
/// for every sample that has a point.
fn subject_x_across_the_copy(
    background: Background,
    transform: Transform,
    samples: &[(i64, Option<Point>)],
) -> Vec<f32> {
    let clip = with_transform(
        &media_clip(
            "a",
            ClipType::Video,
            0,
            4 * SEC,
            MediaRef::new("tram", 0, 4 * SEC),
        ),
        transform,
    );
    let mut project = Project::new("p", "p");
    project.format.ratio = AspectRatio::Landscape16x9;
    project.format.background = background;
    project.media = vec![video()];
    project.layers = vec![Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new("L1")
    }];
    let samples_map = HashMap::from([("a".to_string(), samples.to_vec())]);
    let copy = Reframe::apply(
        &project,
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples_map,
        0,
        None,
    );
    let (_, result) = copy.find_clip("a").unwrap();
    samples
        .iter()
        .filter_map(|(time, point)| {
            let point = (*point)?;
            let transform = result.transform_at(*time);
            let at = ClipGeometry::to_frame(&transform, TALL, HD, point.x, point.y);
            Some(at.x / TALL.width as f32)
        })
        .collect()
}

#[test]
fn the_subject_stays_in_the_window_on_a_cropped_fill_clip() {
    let track = subject_x_across_the_copy(
        Background::Black,
        Transform {
            crop_left: 0.1,
            crop_right: 0.1,
            ..Transform::default()
        },
        &jump_between(0.2, 0.8),
    );
    let min = track.iter().copied().fold(f32::INFINITY, f32::min);
    let max = track.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        track.iter().all(|x| (0.09..=0.91).contains(x)),
        "min {min} max {max}"
    );
}

#[test]
fn the_subject_stays_in_the_window_on_a_cropped_and_flipped_blur_clip() {
    let track = subject_x_across_the_copy(
        Background::Blur,
        Transform {
            fit: Fit::Fit,
            crop_left: 0.1,
            crop_right: 0.1,
            flip_horizontal: true,
            ..Transform::default()
        },
        &jump_between(0.2, 0.8),
    );
    let min = track.iter().copied().fold(f32::INFINITY, f32::min);
    let max = track.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        track.iter().all(|x| (0.09..=0.91).contains(x)),
        "min {min} max {max}"
    );
}

#[test]
fn the_subject_stays_in_the_window_on_a_scaled_fill_clip() {
    let track = subject_x_across_the_copy(
        Background::Black,
        Transform {
            scale: 1.5,
            ..Transform::default()
        },
        &jump_between(0.1, 0.9),
    );
    let min = track.iter().copied().fold(f32::INFINITY, f32::min);
    let max = track.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        track.iter().all(|x| (0.09..=0.91).contains(x)),
        "min {min} max {max}"
    );
}

#[test]
fn a_followed_blur_clip_keeps_its_crop_and_flip_in_the_copy() {
    let cropped_and_flipped = Transform {
        fit: Fit::Fit,
        crop_left: 0.1,
        crop_right: 0.1,
        flip_horizontal: true,
        ..Transform::default()
    };
    let project_with = |background: Background, transform: Transform| {
        let clip = with_transform(
            &media_clip(
                "a",
                ClipType::Video,
                0,
                4 * SEC,
                MediaRef::new("tram", 0, 4 * SEC),
            ),
            transform,
        );
        let mut project = Project::new("p", "p");
        project.format.ratio = AspectRatio::Landscape16x9;
        project.format.background = background;
        project.media = vec![video()];
        project.layers = vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }];
        project
    };
    let moving: Vec<(i64, Option<Point>)> = (0..=40)
        .map(|i| {
            (
                i * Reframe::SAMPLE_US,
                Some(Point::new(0.3 + i as f32 * 0.01, 0.5)),
            )
        })
        .collect();
    let samples = HashMap::from([("a".to_string(), moving)]);
    let on_blur = Reframe::apply(
        &project_with(Background::Blur, cropped_and_flipped),
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        Reframe::DEFAULT_MOTION,
        None,
    );
    let on_black = Reframe::apply(
        &project_with(
            Background::Black,
            Transform {
                fit: Fit::Fill,
                ..cropped_and_flipped
            },
        ),
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        Reframe::DEFAULT_MOTION,
        None,
    );
    let (_, a) = on_blur.find_clip("a").unwrap();
    assert_eq!(2, a.transform.keyframes.len());
    assert!(near(0.1, a.transform.value.crop_left, 0.0001));
    assert!(near(0.1, a.transform.value.crop_right, 0.0001));
    assert!(a.transform.value.flip_horizontal);
    assert!(a.transform.keyframes.iter().all(|k| {
        k.value.crop_left == 0.1 && k.value.crop_right == 0.1 && k.value.flip_horizontal
    }));
    assert_eq!(on_black.find_clip("a").unwrap().1.transform, a.transform);
}

#[test]
fn a_fill_clip_keeps_its_scale_and_crop_in_the_copy() {
    let clip = with_transform(
        &media_clip(
            "a",
            ClipType::Video,
            0,
            4 * SEC,
            MediaRef::new("tram", 0, 4 * SEC),
        ),
        Transform {
            fit: Fit::Fill,
            scale: 1.5,
            crop_top: 0.05,
            crop_bottom: 0.02,
            flip_vertical: true,
            ..Transform::default()
        },
    );
    let mut project = Project::new("p", "p");
    project.format.ratio = AspectRatio::Landscape16x9;
    project.format.background = Background::Black;
    project.media = vec![video()];
    project.layers = vec![Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new("L1")
    }];
    let moving: Vec<(i64, Option<Point>)> = (0..=40)
        .map(|i| {
            (
                i * Reframe::SAMPLE_US,
                Some(Point::new(0.3 + i as f32 * 0.01, 0.5)),
            )
        })
        .collect();
    let samples = HashMap::from([("a".to_string(), moving)]);
    let copy = Reframe::apply(
        &project,
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        Reframe::DEFAULT_MOTION,
        None,
    );
    let (_, a) = copy.find_clip("a").unwrap();
    assert_eq!(2, a.transform.keyframes.len());
    assert!(near(1.5, a.transform.value.scale, 0.0001));
    assert!(near(0.05, a.transform.value.crop_top, 0.0001));
    assert!(near(0.02, a.transform.value.crop_bottom, 0.0001));
    assert!(a.transform.value.flip_vertical);
    assert!(a.transform.keyframes.iter().all(|k| {
        k.value.scale == 1.5
            && k.value.crop_top == 0.05
            && k.value.crop_bottom == 0.02
            && k.value.flip_vertical
    }));
}

#[test]
fn the_leash_holds_a_jumping_subject_on_blur_the_same_as_on_black() {
    let jumping = jump_between(0.1, 0.9);
    let project_with = |background: Background| {
        let clip = video().clip_on("a", 0, background);
        let mut project = Project::new("p", "p");
        project.format.ratio = AspectRatio::Landscape16x9;
        project.format.background = background;
        project.media = vec![video()];
        project.layers = vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }];
        project
    };
    let samples = HashMap::from([("a".to_string(), jumping.clone())]);
    let on_blur = Reframe::apply(
        &project_with(Background::Blur),
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        0,
        None,
    );
    let on_black = Reframe::apply(
        &project_with(Background::Black),
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        0,
        None,
    );
    assert_eq!(
        on_black.find_clip("a").unwrap().1.transform,
        on_blur.find_clip("a").unwrap().1.transform
    );
    // Without this, a change of numbers could leave the leash never holding the path, and
    // the comparison above would pass for the wrong reason.
    let leash = Reframe::leash(
        &Transform {
            fit: Fit::Fill,
            ..Transform::default()
        },
        TALL,
        HD,
    );
    assert_ne!(
        Reframe::path(&jumping, 0, None),
        Reframe::path(&jumping, 0, Some(leash))
    );
}

#[test]
fn the_window_stays_on_the_drawn_part_of_a_cropped_clip() {
    let cropped = Transform {
        crop_left: 0.1,
        crop_right: 0.1,
        ..Transform::default()
    };
    let centred = Reframe::centre_on(&cropped, TALL, HD, Point::new(1.0, 0.5), MIDDLE);
    let corners = ClipGeometry::corners(&centred, TALL, HD);
    let right = corners.iter().map(|p| p.x).fold(f32::MIN, f32::max);
    assert!(near(1080.0, right, 1.0));
    // The same down, with a portrait clip in a landscape frame.
    let cropped = Transform {
        crop_top: 0.1,
        crop_bottom: 0.1,
        ..Transform::default()
    };
    let centred = Reframe::centre_on(&cropped, HD, TALL, Point::new(0.5, 1.0), MIDDLE);
    let corners = ClipGeometry::corners(&centred, HD, TALL);
    let bottom = corners.iter().map(|p| p.y).fold(f32::MIN, f32::max);
    assert!(near(1080.0, bottom, 1.0), "{bottom}");
}

#[test]
fn the_crop_keeps_the_subject_in_the_middle_as_far_as_the_picture_reaches() {
    // A 16:9 shot in a 9:16 frame is 3413 px wide: it can move 1.08 frames either way.
    let centred = Reframe::centre_on(
        &Transform::default(),
        TALL,
        HD,
        Point::new(0.75, 0.5),
        MIDDLE,
    );
    let at = ClipGeometry::to_frame(&centred, TALL, HD, 0.75, 0.5);
    assert!(near(540.0, at.x, 1.0));
    assert!(near(0.0, centred.y, 0.0001));
    // At the picture's edge the crop stops where the picture ends.
    let edge = Reframe::centre_on(
        &Transform::default(),
        TALL,
        HD,
        Point::new(1.0, 0.5),
        MIDDLE,
    );
    let corners = ClipGeometry::corners(&edge, TALL, HD);
    let right = corners.iter().map(|p| p.x).fold(f32::MIN, f32::max);
    assert!(near(1080.0, right, 1.0));
    // A face sits a little above the middle when the picture is taller than the frame.
    let portrait = Size::new(1080, 1920);
    let face = Reframe::centre_on(
        &Transform::default(),
        Size::new(1080, 1080),
        portrait,
        Point::new(0.5, 0.5),
        Reframe::aim(Follow::Face),
    );
    assert!(near(
        0.42 * 1080.0,
        ClipGeometry::to_frame(&face, Size::new(1080, 1080), portrait, 0.5, 0.5).y,
        1.0
    ));
}

#[test]
fn the_path_becomes_few_keyframes() {
    let clip = media_clip(
        "v",
        ClipType::Video,
        0,
        4 * SEC,
        MediaRef::new("tram", 0, 4 * SEC),
    );
    // A steady pan from left to right: a start and an end are enough.
    let pan: Vec<(i64, Point)> = (0..=40)
        .map(|i| {
            (
                i * Reframe::SAMPLE_US,
                Point::new(0.3 + i as f32 * 0.01, 0.5),
            )
        })
        .collect();
    let path = Reframe::crop_path(&clip, TALL, HD, &pan, MIDDLE);
    assert_eq!(
        vec![0, 4 * SEC],
        path.keyframes.iter().map(|k| k.time_us).collect::<Vec<_>>()
    );
    assert_eq!(path.value, path.keyframes[0].value);
    assert_eq!(Easing::Linear, path.keyframes[0].easing);
    // There and back: the turn gets a keyframe too.
    let back: Vec<(i64, Point)> = (0..=40)
        .map(|i| {
            let f = if i <= 20 {
                i as f32 / 20.0
            } else {
                (40 - i) as f32 / 20.0
            };
            (i * Reframe::SAMPLE_US, Point::new(0.3 + 0.4 * f, 0.5))
        })
        .collect();
    let turn = Reframe::crop_path(&clip, TALL, HD, &back, MIDDLE);
    assert!(turn.keyframes.iter().any(|k| k.time_us == 2 * SEC));
    // Standing still: no keyframes.
    let still: Vec<(i64, Point)> = (0..=40)
        .map(|i| (i * Reframe::SAMPLE_US, Point::new(0.6, 0.5)))
        .collect();
    assert!(
        Reframe::crop_path(&clip, TALL, HD, &still, MIDDLE)
            .keyframes
            .is_empty()
    );
}

#[test]
fn titles_are_moved_just_inside_the_frame() {
    let title = TitleBox::new(0.3, 0.45, 0.7, 0.55);
    // A title on the right of a 16:9 frame is half out of a 9:16 one.
    let moved = Reframe::inside(
        &Transform {
            x: 0.35,
            ..Transform::default()
        },
        &title,
    );
    assert!(near(0.95, 0.5 + (0.7 - 0.5) + moved.x, 0.0001));
    assert!(near(0.0, moved.y, 0.0001));
    // Already inside: it stays.
    let inside = Transform {
        y: 0.2,
        ..Transform::default()
    };
    assert_eq!(inside, Reframe::inside(&inside, &title));
    // Too wide to fit: centred.
    let wide = Reframe::inside(
        &Transform {
            x: 0.2,
            ..Transform::default()
        },
        &TitleBox::new(0.0, 0.4, 1.0, 0.6),
    );
    assert!(near(0.0, wide.x, 0.0001));
}

#[test]
fn a_copy_in_the_new_format_follows_centres_and_keeps_titles_in() {
    let follow = media_clip(
        "a",
        ClipType::Video,
        0,
        4 * SEC,
        MediaRef::new("tram", 0, 4 * SEC),
    );
    let other = with_transform(
        &media_clip(
            "b",
            ClipType::Video,
            4 * SEC,
            2 * SEC,
            MediaRef::new("tram", 4 * SEC, 6 * SEC),
        ),
        Transform {
            x: 0.2,
            ..Transform::default()
        },
    );
    let pip = with_transform(
        &media_clip(
            "pip",
            ClipType::Video,
            0,
            2 * SEC,
            MediaRef::new("tram", 0, 2 * SEC),
        ),
        Transform {
            scale: 0.4,
            x: 0.25,
            ..Transform::default()
        },
    );
    let mut title = Clip::new("title", ClipType::Text, 0, 2 * SEC);
    title.text = Some(TextSpec::new("DAY ONE"));
    title.transform = Keyframed::new(Transform {
        x: 0.35,
        ..Transform::default()
    });
    let mut project = Project::new("p", "Lisbon weekend");
    project.format.ratio = AspectRatio::Landscape16x9;
    project.media = vec![video()];
    project.layers = vec![
        Layer {
            clips: vec![Arc::new(follow), Arc::new(other)],
            ..Layer::new("L1")
        },
        Layer {
            clips: vec![Arc::new(pip.clone())],
            ..Layer::new("L2")
        },
        Layer {
            clips: vec![Arc::new(title.clone())],
            ..Layer::new("L3")
        },
    ];
    let moving: Vec<(i64, Option<Point>)> = (0..=40)
        .map(|i| {
            (
                i * Reframe::SAMPLE_US,
                Some(Point::new(0.3 + i as f32 * 0.01, 0.5)),
            )
        })
        .collect();
    let samples = HashMap::from([("a".to_string(), moving)]);
    let boxes = HashMap::from([("title".to_string(), TitleBox::new(0.3, 0.45, 0.7, 0.55))]);
    let copy = Reframe::apply(
        &project,
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        Reframe::DEFAULT_MOTION,
        Some(&boxes),
    );
    assert_eq!(AspectRatio::Portrait9x16, copy.format.ratio);
    assert_eq!(project.format.resolution, copy.format.resolution);
    let (_, a) = copy.find_clip("a").unwrap();
    assert_eq!(2, a.transform.keyframes.len());
    // b had nothing to follow: the middle of its picture, in the middle.
    let (_, b) = copy.find_clip("b").unwrap();
    assert_eq!(Transform::default(), b.transform.value);
    // The picture in picture keeps its place; the title comes inside.
    assert_eq!(pip.transform, copy.find_clip("pip").unwrap().1.transform);
    let moved_title = copy.find_clip("title").unwrap().1.transform.value;
    assert!((moved_title.x - 0.25).abs() < 0.0001);
    // Without boxes, titles stay where they were.
    let loose = Reframe::apply(
        &project,
        AspectRatio::Portrait9x16,
        Follow::Fixed,
        &HashMap::new(),
        Reframe::DEFAULT_MOTION,
        None,
    );
    assert_eq!(
        title.transform,
        loose.find_clip("title").unwrap().1.transform
    );
}

fn photo() -> MediaAsset {
    MediaAsset {
        width: 1920,
        height: 1080,
        ..MediaAsset::new("sunset", "content://sunset", MediaKind::Photo)
    }
}

/// A 16:9 project on `background`, with the video and the photo both placed whole as they
/// were added ([`MediaAsset::clip_on`]).
fn project_on(background: Background) -> Project {
    let video_clip = video().clip_on("v", 0, background);
    let photo_clip = photo().clip_on("p", 4 * SEC, background);
    let mut project = Project::new("p", "Lisbon weekend");
    project.format.ratio = AspectRatio::Landscape16x9;
    project.format.background = background;
    project.media = vec![video(), photo()];
    project.layers = vec![Layer {
        clips: vec![Arc::new(video_clip), Arc::new(photo_clip)],
        ..Layer::new("L1")
    }];
    project
}

/// T1: #163. On Blur, a video and a photo added whole (Fit) are cropped and follow the subject,
/// the same as on a colour background.
#[test]
fn a_blur_projects_clips_added_whole_are_cropped_as_on_a_colour() {
    let moving: Vec<(i64, Option<Point>)> = (0..=40)
        .map(|i| {
            (
                i * Reframe::SAMPLE_US,
                Some(Point::new(0.3 + i as f32 * 0.01, 0.5)),
            )
        })
        .collect();
    let samples = HashMap::from([("v".to_string(), moving)]);
    let blur = project_on(Background::Blur);
    let black = project_on(Background::Black);

    let copy = Reframe::apply(
        &blur,
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        Reframe::DEFAULT_MOTION,
        None,
    );
    assert_eq!(Background::Blur, copy.format.background);
    let (_, v) = copy.find_clip("v").unwrap();
    assert_eq!(2, v.transform.keyframes.len());
    assert_eq!(Fit::Fill, v.transform.value.fit);
    assert!(
        v.transform
            .keyframes
            .iter()
            .all(|k| k.value.fit == Fit::Fill)
    );

    let black_copy = Reframe::apply(
        &black,
        AspectRatio::Portrait9x16,
        Follow::Subject,
        &samples,
        Reframe::DEFAULT_MOTION,
        None,
    );
    let (_, black_v) = black_copy.find_clip("v").unwrap();
    assert_eq!(black_v.transform, v.transform);

    // The photo has nothing to follow: centred, with no keyframes.
    let (_, p) = copy.find_clip("p").unwrap();
    assert_eq!(Keyframed::new(Transform::default()), p.transform);

    // Fixed, with no samples at all, also centres with no keyframes.
    let fixed = Reframe::apply(
        &blur,
        AspectRatio::Portrait9x16,
        Follow::Fixed,
        &HashMap::new(),
        Reframe::DEFAULT_MOTION,
        None,
    );
    let (_, fixed_v) = fixed.find_clip("v").unwrap();
    assert_eq!(Keyframed::new(Transform::default()), fixed_v.transform);
}

/// T2: #163. A clip added whole on Blur follows; the same clip moved, scaled, turned,
/// keyframed or in a cell does not, nor does it on a colour background. A Fill clip on Blur
/// follows as it does anywhere.
#[test]
fn on_blur_a_clip_added_whole_follows() {
    let video_clip = video().clip_on("v", 0, Background::Blur);
    let photo_clip = photo().clip_on("p", 0, Background::Blur);
    assert!(Reframe::follows(&video_clip, Background::Blur));
    assert!(Reframe::follows(&photo_clip, Background::Blur));

    let variant = |transform: Transform| with_transform(&video_clip, transform);
    let base = video_clip.transform.value;
    assert!(!Reframe::follows(
        &variant(Transform { scale: 1.5, ..base }),
        Background::Blur
    ));
    assert!(!Reframe::follows(
        &variant(Transform { scale: 0.5, ..base }),
        Background::Blur
    ));
    assert!(!Reframe::follows(
        &variant(Transform { x: 0.1, ..base }),
        Background::Blur
    ));
    assert!(!Reframe::follows(
        &variant(Transform { y: 0.1, ..base }),
        Background::Blur
    ));
    assert!(!Reframe::follows(
        &variant(Transform {
            rotation: 90.0,
            ..base
        }),
        Background::Blur
    ));
    assert!(!Reframe::follows(
        &Clip {
            transform: Keyframed::with_keyframes(base, vec![Keyframe::new(0, base)]),
            ..video_clip.clone()
        },
        Background::Blur
    ));
    assert!(!Reframe::follows(
        &Clip {
            cell: Some(1),
            ..video_clip.clone()
        },
        Background::Blur
    ));

    for colour in [Background::Black, Background::White, Background::Yellow] {
        assert!(!Reframe::follows(&video_clip, colour));
        assert!(Reframe::follows(&video().clip_on("v", 0, colour), colour));
    }

    // A Fill clip follows on Blur too.
    assert!(Reframe::follows(
        &video().clip_on("v", 0, Background::Black),
        Background::Blur
    ));
}

/// T3: #163. Through `apply`, a Fit clip on Blur that the user moved, scaled, turned or
/// keyframed, or that sits in a cell, keeps its transform exactly, the same as a Fit clip the
/// user placed on a colour background.
#[test]
fn fit_clips_the_user_placed_keep_their_place() {
    let video_clip = video().clip_on("v", 0, Background::Blur);
    let base = video_clip.transform.value;
    let variants = [
        with_transform(&video_clip, Transform { scale: 1.5, ..base }),
        with_transform(&video_clip, Transform { scale: 0.5, ..base }),
        with_transform(&video_clip, Transform { x: 0.1, ..base }),
        with_transform(&video_clip, Transform { y: 0.1, ..base }),
        with_transform(
            &video_clip,
            Transform {
                rotation: 90.0,
                ..base
            },
        ),
        Clip {
            transform: Keyframed::with_keyframes(base, vec![Keyframe::new(0, base)]),
            ..video_clip.clone()
        },
        Clip {
            cell: Some(1),
            ..video_clip.clone()
        },
    ];
    for clip in variants {
        let mut project = project_on(Background::Blur);
        project.layers[0].clips[0] = Arc::new(clip.clone());
        let copy = Reframe::apply(
            &project,
            AspectRatio::Portrait9x16,
            Follow::Fixed,
            &HashMap::new(),
            Reframe::DEFAULT_MOTION,
            None,
        );
        let (_, moved) = copy.find_clip("v").unwrap();
        assert_eq!(clip.transform, moved.transform, "{clip:?}");
    }

    // A Fit clip on a colour background was placed by hand, not by the app: it keeps its
    // place too, as it does today.
    let colour_fit_clip = with_transform(
        &media_clip(
            "v",
            ClipType::Video,
            0,
            10 * SEC,
            MediaRef::new("tram", 0, 10 * SEC),
        ),
        Transform {
            fit: Fit::Fit,
            ..Transform::default()
        },
    );
    let mut black_project = project_on(Background::Black);
    black_project.layers[0].clips[0] = Arc::new(colour_fit_clip.clone());
    let black_copy = Reframe::apply(
        &black_project,
        AspectRatio::Portrait9x16,
        Follow::Fixed,
        &HashMap::new(),
        Reframe::DEFAULT_MOTION,
        None,
    );
    let (_, moved) = black_copy.find_clip("v").unwrap();
    assert_eq!(colour_fit_clip.transform, moved.transform);
}
