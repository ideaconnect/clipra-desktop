//! The render timeline of a project: its format and layers, which clips render and what they
//! carry. Ported from the mobile `ProjectRenderTest`.
//!
//! `aClipMovedToAHigherLayerIsDrawnAboveTheLowerOnes` moves the clip by hand, as `MoveClip` does
//! it, until the edit commands are ported.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clipra_engine::frame_builder::{
    FramePlan, PlannedClip, PlannedDraw, PlannedTransition, video_time_us,
};
use clipra_engine::render::{
    CameraMotion, LiveColor, LiveEdits, MediaResolver, Picture, ProjectRender, RenderClip,
    RenderSource, RenderTimeline,
};
use clipra_model::animations::{Animations, TextMotion};
use clipra_model::cube_lut::Luts;
use clipra_model::shared;
use clipra_model::stabilizing::{CameraStep, Stabilizing};
use clipra_model::{
    Animation, Background, BlendMode, CaptionSpec, CaptionStyle, CellRect, ChromaKey, Clip,
    ClipType, ColorGrade, Cutout, Easing, EditCommand, Effect, Format, FrameRate, FreezeFrame,
    Keyframe, Keyframed, Layer, Layout, Mask, MaskShape, MediaAsset, MediaKind, MediaRef, Project,
    Resolution, Speed, SpeedCurve, Stabilization, TextSpec, Transform, Transition, Word,
};

/// Proxies for every media but the one that's gone; no pictures. It can also have reversed
/// copies of pictures (asks for them are kept), sounds decoded to PCM and the camera's motion.
#[derive(Default)]
struct Resolver {
    reversed_videos: bool,
    decoded_sounds: bool,
    asked: RefCell<Vec<(String, i64, i64)>>,
    camera: Option<Arc<CameraMotion>>,
}

impl MediaResolver for Resolver {
    fn source(&self, asset: &MediaAsset) -> Option<PathBuf> {
        if asset.id == "gone" {
            None
        } else {
            Some(PathBuf::from("proxies").join(format!("{}.mp4", asset.id)))
        }
    }

    fn image(&self, _asset: &MediaAsset) -> Option<Picture> {
        None
    }

    fn text(&self, _spec: &Arc<TextSpec>, _card: bool, _w: i32, _h: i32) -> Option<Picture> {
        None
    }

    fn reversed_video(&self, asset: &MediaAsset, from_us: i64, to_us: i64) -> Option<PathBuf> {
        if !self.reversed_videos {
            return None;
        }
        self.asked
            .borrow_mut()
            .push((asset.id.clone(), from_us, to_us));
        Some(PathBuf::from("reversed").join(format!("{}-{from_us}-{to_us}.mp4", asset.id)))
    }

    fn decoded_sound(&self, asset: &MediaAsset) -> Option<PathBuf> {
        self.decoded_sounds
            .then(|| PathBuf::from("sounds").join(format!("{}.wav", asset.id)))
    }

    fn camera_motion(&self, _asset: &MediaAsset) -> Option<Arc<CameraMotion>> {
        self.camera.clone()
    }
}

fn resolver() -> Resolver {
    Resolver::default()
}

fn video_clip(id: &str, start: i64) -> Clip {
    video_clip_of(id, start, "v")
}

fn video_clip_of(id: &str, start: i64, media_id: &str) -> Clip {
    Clip {
        source: Some(MediaRef::new(media_id, 500_000, 2_500_000)),
        ..Clip::new(id, ClipType::Video, start, 2_000_000)
    }
}

fn layer(id: &str, clips: Vec<Clip>) -> Layer {
    Layer {
        clips: shared(clips),
        ..Layer::new(id)
    }
}

fn project() -> Project {
    let video = MediaAsset {
        duration_us: 10_000_000,
        ..MediaAsset::new("v", "content://media/1", MediaKind::Video)
    };
    let music = MediaAsset {
        duration_us: 60_000_000,
        ..MediaAsset::new("m", "content://media/2", MediaKind::Audio)
    };
    let missing = MediaAsset::new("gone", "content://media/3", MediaKind::Video);
    Project {
        format: Format {
            resolution: Resolution::Hd,
            frame_rate: FrameRate::Fps25,
            ..Format::default()
        },
        media: vec![video, music, missing],
        layers: vec![
            layer(
                "L1",
                vec![video_clip("a", 0), video_clip_of("lost", 3_000_000, "gone")],
            ),
            Layer {
                hidden: true,
                ..layer(
                    "L2",
                    vec![Clip {
                        blend: BlendMode::Screen,
                        ..video_clip("b", 1_000_000)
                    }],
                )
            },
            Layer {
                muted: true,
                ..layer(
                    "L3",
                    vec![
                        Clip {
                            source: Some(MediaRef::new("m", 0, 8_000_000)),
                            ..Clip::new("music", ClipType::Audio, 0, 8_000_000)
                        },
                        Clip {
                            text: Some(TextSpec::new("Hi")),
                            ..Clip::new("title", ClipType::Text, 0, 1_000_000)
                        },
                    ],
                )
            },
        ],
        ..Project::new("p", "Render")
    }
}

fn timeline() -> RenderTimeline {
    ProjectRender::timeline(&project(), &resolver())
}

/// `project` with `clip_id` moved to start at `start_us` on the existing layer `layer_id`, as
/// the mobile `MoveClip` does.
fn moved(project: &Project, clip_id: &str, start_us: i64, layer_id: &str) -> Project {
    let mut moved = project.clone();
    let mut clip = None;
    for layer in &mut moved.layers {
        if let Some(i) = layer.clips.iter().position(|c| c.id == clip_id) {
            clip = Some(Clip::clone(&layer.clips.remove(i)));
        }
    }
    let clip = Clip {
        start_us,
        ..clip.expect("the clip is in the project")
    };
    let target = moved
        .layers
        .iter_mut()
        .find(|l| l.id == layer_id)
        .expect("the layer is in the project");
    target.clips.push(Arc::new(clip));
    target.clips.sort_by_key(|c| c.start_us);
    moved
}

#[test]
fn format_and_order() {
    let timeline = timeline();
    assert_eq!(720, timeline.width);
    assert_eq!(1280, timeline.height);
    assert_eq!(25, timeline.frame_rate);
    assert_eq!(8_000_000, timeline.duration_us);
    assert_eq!(3, timeline.layers.len());
}

#[test]
fn hidden_and_muted_layers_are_marked() {
    let timeline = timeline();
    assert_eq!(
        vec![false, true, false],
        timeline.layers.iter().map(|l| l.hidden).collect::<Vec<_>>()
    );
    assert_eq!(
        vec![false, false, true],
        timeline.layers.iter().map(|l| l.muted).collect::<Vec<_>>()
    );
}

#[test]
fn clips_carry_their_source_timing_and_blend() {
    let timeline = timeline();
    let [a] = timeline.layers[0].clips.as_slice() else {
        panic!("one clip on L1");
    };
    assert_eq!("a", a.id);
    assert_eq!(
        RenderSource::Video {
            path: PathBuf::from("proxies").join("v.mp4"),
            in_point_us: 500_000,
            duration_us: 10_000_000,
            has_audio: false,
        },
        a.source
    );
    let [b] = timeline.layers[1].clips.as_slice() else {
        panic!("one clip on L2");
    };
    assert_eq!(BlendMode::Screen, b.blend);
    let [music] = timeline.layers[2].clips.as_slice() else {
        panic!("one clip on L3");
    };
    assert_eq!(
        RenderSource::audio(PathBuf::from("proxies").join("m.mp4"), 0),
        music.source
    );
}

#[test]
fn missing_media_and_clips_without_pictures_yet_are_left_out() {
    let timeline = timeline();
    assert!(timeline.layers[0].clips.iter().all(|c| c.id != "lost"));
    assert!(timeline.layers[2].clips.iter().all(|c| c.id != "title"));
}

#[test]
fn a_clip_moved_to_a_higher_layer_is_drawn_above_the_lower_ones() {
    let moved = moved(&project(), "a", 9_000_000, "L3");
    let layers = ProjectRender::timeline(&moved, &resolver()).layers;
    assert!(layers[0].clips.iter().all(|c| c.id != "a"));
    assert!(layers[2].clips.iter().any(|c| c.id == "a"));
}

#[test]
fn transitions_sit_on_their_cuts() {
    let with_cut = Project {
        layers: vec![layer(
            "L1",
            vec![video_clip("a", 0), video_clip("b", 2_000_000)],
        )],
        transitions: vec![
            Transition {
                duration_us: 600_000,
                easing: Easing::Linear,
                ..Transition::new("t", "L1", 2_000_000, "spin")
            },
            // The cut moved away: left out.
            Transition::new("old", "L1", 5_000_000, "dissolve"),
        ],
        ..project()
    };
    let timeline = ProjectRender::timeline(&with_cut, &resolver());
    let [transition] = timeline.layers[0].transitions.as_slice() else {
        panic!("one transition on L1");
    };
    assert_eq!("a", transition.from_clip_id);
    assert_eq!("b", transition.to_clip_id);
    assert_eq!(1_700_000, transition.start_us);
    assert_eq!(600_000, transition.duration_us);
    assert_eq!("spin", transition.r#type);
    assert_eq!(Easing::Linear, transition.easing);
}

#[test]
fn a_transition_next_to_an_adjustment_clip_is_not_played() {
    // Saved by a version that let a transition onto the cut a | fx (#160).
    let adjustment = Clip::new("fx", ClipType::Adjustment, 2_000_000, 2_000_000);
    let with_cut = Project {
        layers: vec![layer("L1", vec![video_clip("a", 0), adjustment])],
        transitions: vec![Transition::new("t", "L1", 2_000_000, "dissolve")],
        ..project()
    };
    let timeline = ProjectRender::timeline(&with_cut, &resolver());
    let layer = &timeline.layers[0];
    assert!(layer.transitions.is_empty());
    // The adjustment still renders, so its look still draws.
    assert_eq!(
        vec!["a", "fx"],
        layer
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(RenderSource::Adjustment, layer.clips[1].source);
}

#[test]
fn a_transition_longer_than_its_clips_plays_only_what_fits() {
    // b is 0.3 s long, so at most 0.6 s fits; one saved by an older version may be longer.
    let with_cut = Project {
        layers: vec![layer(
            "L1",
            vec![
                video_clip("a", 0),
                Clip {
                    duration_us: 300_000,
                    ..video_clip("b", 2_000_000)
                },
            ],
        )],
        transitions: vec![Transition {
            duration_us: 2_000_000,
            ..Transition::new("t", "L1", 2_000_000, "glitch")
        }],
        ..project()
    };
    let timeline = ProjectRender::timeline(&with_cut, &resolver());
    let [transition] = timeline.layers[0].transitions.as_slice() else {
        panic!("one transition on L1");
    };
    assert_eq!(600_000, transition.duration_us);
    assert_eq!(1_700_000, transition.start_us);
}

#[test]
fn two_transitions_around_a_short_clip_play_one_after_the_other() {
    // a (3 s) | b | c (3 s), saved by a version that fitted each to its own cut alone (#318,
    // mobile #516).
    fn played(b: i64, first: i64, second: i64) -> Vec<(i64, i64)> {
        let lasting = |id: &str, start: i64, duration_us: i64| Clip {
            duration_us,
            ..video_clip(id, start)
        };
        let transition = |id: &str, cut_us: i64, duration_us: i64| Transition {
            duration_us,
            ..Transition::new(id, "L1", cut_us, "dissolve")
        };
        let saved = Project {
            layers: vec![layer(
                "L1",
                vec![
                    lasting("a", 0, 3_000_000),
                    lasting("b", 3_000_000, b),
                    lasting("c", 3_000_000 + b, 3_000_000),
                ],
            )],
            transitions: vec![
                transition("t1", 3_000_000, first),
                transition("t2", 3_000_000 + b, second),
            ],
            ..project()
        };
        ProjectRender::timeline(&saved, &resolver()).layers[0]
            .transitions
            .iter()
            .map(|t| (t.start_us, t.start_us + t.duration_us))
            .collect()
    }
    assert_eq!(
        vec![(2_800_000, 3_200_000), (3_200_000, 3_600_000)],
        played(400_000, 600_000, 600_000)
    );
    // These two fit together, so they play as saved.
    assert_eq!(
        vec![(2_900_000, 3_100_000), (3_200_000, 4_800_000)],
        played(1_000_000, 200_000, 1_600_000)
    );
}

#[test]
fn a_caption_becomes_one_render_clip_per_spoken_word() {
    let words = vec![
        Word::new("We", 200_000, 400_000),
        Word::new("made", 400_000, 700_000),
        Word::new("it", 900_000, 1_000_000),
    ];
    let caption = Clip {
        caption: Some(CaptionSpec::new(words.clone())),
        ..Clip::new("cap", ClipType::Caption, 5_000_000, 1_200_000)
    };
    let project = Project {
        layers: vec![layer("L1", vec![caption.clone()])],
        ..Project::new("p", "p")
    };
    let clips = ProjectRender::timeline(&project, &resolver()).layers[0]
        .clips
        .clone();
    // Before the first word, then from each word to the next.
    assert_eq!(
        vec!["cap#-1", "cap#0", "cap#1", "cap#2"],
        clips.iter().map(|c| c.id.as_str()).collect::<Vec<_>>()
    );
    assert_eq!(
        vec![5_000_000, 5_200_000, 5_400_000, 5_900_000],
        clips.iter().map(|c| c.start_us).collect::<Vec<_>>()
    );
    assert_eq!(6_200_000, clips.last().unwrap().end_us());
    assert!(
        clips
            .iter()
            .all(|c| matches!(c.source, RenderSource::Drawn(_)))
    );

    let still = Project {
        layers: vec![layer(
            "L1",
            vec![Clip {
                caption: Some(CaptionSpec {
                    style: CaptionStyle::Minimal,
                    ..CaptionSpec::new(words)
                }),
                ..caption
            }],
        )],
        ..project
    };
    assert_eq!(
        1,
        ProjectRender::timeline(&still, &resolver()).layers[0]
            .clips
            .len()
    );
}

#[test]
fn clips_in_mosaic_cells_carry_their_cells() {
    let project = project();
    let mosaic = Project {
        format: Format {
            layout: Layout::Grid2x2,
            ..project.format
        },
        layers: vec![
            layer(
                "L1",
                vec![Clip {
                    cell: Some(3),
                    ..video_clip("a", 0)
                }],
            ),
            layer("L2", vec![video_clip("b", 0)]),
        ],
        ..project.clone()
    };
    let timeline = ProjectRender::timeline(&mosaic, &resolver());
    let clips: Vec<_> = timeline.layers.iter().flat_map(|l| &l.clips).collect();
    assert_eq!(
        Some(CellRect {
            left: 0.5,
            top: 0.5,
            width: 0.5,
            height: 0.5,
        }),
        clips.iter().find(|c| c.id == "a").unwrap().cell
    );
    // No cell: the whole frame.
    assert_eq!(None, clips.iter().find(|c| c.id == "b").unwrap().cell);
    // A Single layout ignores the cell.
    let single = ProjectRender::timeline(
        &Project {
            format: project.format,
            ..mosaic.clone()
        },
        &resolver(),
    );
    let [a] = single.layers[0].clips.as_slice() else {
        panic!("one clip on L1");
    };
    assert_eq!(None, a.cell);
}

#[test]
fn a_reversed_video_plays_its_copy_laid_out_back_to_front_once_there_is_one() {
    let copies = Resolver {
        reversed_videos: true,
        ..Resolver::default()
    };
    let reversed = Project {
        layers: vec![layer(
            "L1",
            vec![
                Clip {
                    speed: Speed {
                        reverse: true,
                        ..Speed::default()
                    },
                    ..video_clip("back", 0)
                },
                video_clip("forth", 2_000_000),
            ],
        )],
        ..project()
    };
    let timeline = ProjectRender::timeline(&reversed, &copies);
    let clips = &timeline.layers[0].clips;
    let back = clips.iter().find(|c| c.id == "back").unwrap();
    assert_eq!(
        Some(PathBuf::from("reversed").join("v-500000-2500000.mp4")),
        back.reversed_video_path
    );
    assert_eq!(
        None,
        clips
            .iter()
            .find(|c| c.id == "forth")
            .unwrap()
            .reversed_video_path
    );
    // Only the reversed clip asks, for the stretch it plays.
    assert_eq!(
        vec![("v".to_string(), 500_000, 2_500_000)],
        *copies.asked.borrow()
    );
    // Until the copy is made the media is read back to front.
    let waiting = ProjectRender::timeline(&reversed, &resolver());
    assert_eq!(
        None,
        waiting.layers[0]
            .clips
            .iter()
            .find(|c| c.id == "back")
            .unwrap()
            .reversed_video_path
    );
}

#[test]
fn clips_play_their_medias_sound_decoded_to_pcm_once_it_is_made() {
    let decoded = Resolver {
        decoded_sounds: true,
        ..Resolver::default()
    };
    let project = project();
    let sounds = Project {
        layers: vec![
            layer(
                "L1",
                vec![
                    video_clip("forth", 0),
                    Clip {
                        speed: Speed {
                            reverse: true,
                            ..Speed::default()
                        },
                        ..video_clip("back", 2_000_000)
                    },
                ],
            ),
            project.layers.last().unwrap().clone(),
        ],
        ..project.clone()
    };
    let timeline = ProjectRender::timeline(&sounds, &decoded);
    let clips: Vec<_> = timeline.layers.iter().flat_map(|l| &l.clips).collect();
    let sound_of = |id: &str| {
        clips
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .decoded_sound_path
            .clone()
    };
    assert_eq!(
        Some(PathBuf::from("sounds").join("v.wav")),
        sound_of("forth")
    );
    assert_eq!(
        Some(PathBuf::from("sounds").join("m.wav")),
        sound_of("music")
    );
    // A reversed clip plays its own sound, made back to front (#22).
    assert_eq!(None, sound_of("back"));
    // Until it is made (and where it isn't needed), the media's own sound plays.
    let waiting = ProjectRender::timeline(&sounds, &resolver());
    assert!(
        waiting
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .all(|c| c.decoded_sound_path.is_none())
    );
}

// New on desktop: the mobile tests draw no text and read no LUTs or masks.

/// Describes pictures as the desktop's resolver does, for the renderer to draw later.
struct Describing;

impl MediaResolver for Describing {
    fn source(&self, asset: &MediaAsset) -> Option<PathBuf> {
        resolver().source(asset)
    }

    fn image(&self, asset: &MediaAsset) -> Option<Picture> {
        Some(Picture::Photo {
            media_id: asset.id.clone(),
            path: PathBuf::from("photos").join(&asset.id),
        })
    }

    fn text(&self, spec: &Arc<TextSpec>, card: bool, width: i32, height: i32) -> Option<Picture> {
        Some(Picture::Text {
            spec: spec.clone(),
            card,
            width,
            height,
            motion: None,
        })
    }

    fn animated_text(
        &self,
        spec: &Arc<TextSpec>,
        card: bool,
        width: i32,
        height: i32,
        motion: &TextMotion,
    ) -> Option<Picture> {
        Some(Picture::Text {
            spec: spec.clone(),
            card,
            width,
            height,
            motion: Some(motion.clone()),
        })
    }
}

fn text_clip(id: &str, r#type: ClipType, start: i64, duration: i64) -> Clip {
    Clip {
        text: Some(TextSpec::new("Hi")),
        ..Clip::new(id, r#type, start, duration)
    }
}

/// The size `source` is drawn at, and whether it is a card and its letters move.
fn text_drawn(source: &RenderSource) -> (i32, i32, bool, bool) {
    match source.picture() {
        Some(Picture::Text {
            width,
            height,
            card,
            motion,
            ..
        }) => (*width, *height, *card, motion.is_some()),
        other => panic!("not text: {other:?}"),
    }
}

#[test]
fn text_is_drawn_as_large_as_it_is_scaled_up_to_at_most_twice_the_frame() {
    let scaled = Clip {
        transform: Keyframed::with_keyframes(
            Transform {
                scale: 1.5,
                ..Transform::default()
            },
            vec![Keyframe::new(
                500_000,
                Transform {
                    scale: 3.0,
                    ..Transform::default()
                },
            )],
        ),
        ..text_clip("big", ClipType::Text, 0, 2_000_000)
    };
    let small = Clip {
        transform: Keyframed::new(Transform {
            scale: 0.5,
            ..Transform::default()
        }),
        ..text_clip("card", ClipType::TextCard, 0, 2_000_000)
    };
    let project = Project {
        layers: vec![layer("L1", vec![scaled]), layer("L2", vec![small])],
        ..project()
    };
    let timeline = ProjectRender::timeline(&project, &Describing);
    let big = &timeline.layers[0].clips[0];
    assert!(matches!(big.source, RenderSource::Image(_)));
    assert_eq!((1440, 2560, false, false), text_drawn(&big.source));
    assert_eq!(
        (720, 1280, true, false),
        text_drawn(&timeline.layers[1].clips[0].source)
    );
}

#[test]
fn animated_text_is_drawn_a_frame_at_a_time_while_its_letters_move() {
    let title = Clip {
        animation: Some(Animation {
            enter: Some("pop".to_string()),
            exit: Some("fade".to_string()),
            r#loop: None,
            ..Animation::default()
        }),
        ..text_clip("title", ClipType::Text, 1_000_000, 3_000_000)
    };
    let project = Project {
        layers: vec![layer("L1", vec![title])],
        ..project()
    };
    let timeline = ProjectRender::timeline(&project, &Describing);
    let clips = &timeline.layers[0].clips;
    // 0.6 s in at 25 fps, the still text, 0.6 s out, and the end.
    let ids: Vec<String> = (0..15)
        .map(|i| format!("title#in{i}"))
        .chain(["title".to_string()])
        .chain((0..15).map(|i| format!("title#out{i}")))
        .chain(["title#end0".to_string()])
        .collect();
    assert_eq!(ids, clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>());
    assert_eq!(1_000_000, clips[0].start_us);
    assert_eq!(1_040_000, clips[1].start_us);
    assert_eq!(40_000, clips[1].duration_us);
    let still = &clips[15];
    assert_eq!((1_600_000, 1_800_000), (still.start_us, still.duration_us));
    assert!(matches!(still.source, RenderSource::Image(_)));
    assert_eq!(4_000_000, clips.last().unwrap().end_us());
    for piece in clips.iter().filter(|c| c.id != "title") {
        assert!(matches!(piece.source, RenderSource::Drawn(_)));
        assert_eq!((720, 1280, false, true), text_drawn(&piece.source));
    }
    // Every piece keeps the whole clip's time base; text animates in its renderer.
    assert!(clips.iter().all(|c| c.keyframe_origin_us == 1_000_000
        && c.clip_duration_us == 3_000_000
        && c.animation.is_none()));
}

#[test]
fn cutouts_luts_and_photos_come_from_the_resolver() {
    let photo = MediaAsset::new("ph", "content://media/4", MediaKind::Photo);
    let graded = |id: &str, start: i64| Clip {
        color: Some(ColorGrade {
            lut: Some(Luts::built_in_id("teal_orange")),
            ..ColorGrade::default()
        }),
        ..video_clip(id, start)
    };
    let keyed = Clip {
        cutout: Some(Cutout {
            key: Some(ChromaKey::default()),
            ..Cutout::default()
        }),
        ..video_clip("keyed", 4_000_000)
    };
    let person = Clip {
        cutout: Some(Cutout::default()),
        stabilize: Some(Stabilization::default()),
        ..video_clip("person", 6_000_000)
    };
    let still = Clip {
        source: Some(MediaRef::new("ph", 0, 0)),
        ..Clip::new("still", ClipType::Photo, 8_000_000, 1_000_000)
    };
    let mut project = project();
    project.media.push(photo);
    project.layers = vec![layer(
        "L1",
        vec![graded("a", 0), graded("b", 2_000_000), keyed, person, still],
    )];
    let timeline = ProjectRender::timeline(&project, &Describing);
    let clip = |id: &str| {
        timeline.layers[0]
            .clips
            .iter()
            .find(|c| c.id == id)
            .unwrap()
    };
    // One LUT, read once and shared.
    let (a, b) = (
        clip("a").lut.clone().unwrap(),
        clip("b").lut.clone().unwrap(),
    );
    assert!(Arc::ptr_eq(&a, &b));
    // A chroma key needs no masks; the person cutout waits for its own, and stabilization for
    // the camera's motion.
    let key = clip("keyed").cutout.as_ref().unwrap();
    assert!(key.settings.key.is_some() && key.masks.is_none());
    assert_eq!(None, clip("person").cutout);
    assert_eq!(None, clip("person").stabilized);
    assert_eq!(
        RenderSource::Image(Picture::Photo {
            media_id: "ph".to_string(),
            path: PathBuf::from("photos").join("ph"),
        }),
        clip("still").source
    );
}

#[test]
fn a_render_timeline_can_be_shared_with_the_player_and_the_export() {
    fn shared<T: Send + Sync>() {}
    shared::<RenderTimeline>();
}

// Transitions beside an animating text (#319). The text renders as a piece per frame, and a
// transition joins two clips of the project, not one piece of each. Ported from the mobile
// `ProjectRenderTextTransitionTest`; the moment a side draws its text at is read from the frame
// plan, not from the piece's id.

/// The preview size the plans are made for.
const SIZE: [u32; 2] = [720, 1280];

fn typed_and_faded() -> Animation {
    Animation {
        enter: Some("typewriter".to_string()),
        exit: Some("fade".to_string()),
        ..Animation::default()
    }
}

/// An In over the whole of a 3 s card.
fn typed_throughout() -> Animation {
    Animation {
        enter: Some("typewriter".to_string()),
        enter_us: Some(3_000_000),
        ..Animation::default()
    }
}

fn animated(id: &str, r#type: ClipType, start: i64, duration: i64, animation: Animation) -> Clip {
    Clip {
        animation: Some(animation),
        ..text_clip(id, r#type, start, duration)
    }
}

fn photo_clip(id: &str, start: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("p", 0, 0)),
        ..Clip::new(id, ClipType::Photo, start, 3_000_000)
    }
}

/// `clips` on one layer at 25 fps, with a linear 0.8 s dissolve on each cut.
fn dissolving(clips: Vec<Clip>) -> Project {
    let transitions = clips
        .windows(2)
        .map(|pair| Transition {
            duration_us: 800_000,
            easing: Easing::Linear,
            ..Transition::new(
                format!("after-{}", pair[0].id),
                "L1",
                pair[0].end_us(),
                "dissolve",
            )
        })
        .collect();
    Project {
        media: vec![MediaAsset::new("p", "content://media/1", MediaKind::Photo)],
        layers: vec![layer("L1", clips)],
        transitions,
        ..project()
    }
}

/// A photo, `card` and a photo.
fn around(card: Clip) -> Project {
    let end = card.end_us();
    dissolving(vec![photo_clip("a", 0), card, photo_clip("c", end)])
}

/// The times of the timeline's frames.
fn frames(timeline: &RenderTimeline) -> impl Iterator<Item = i64> {
    (0..timeline.duration_us).step_by(1_000_000 / timeline.frame_rate as usize)
}

/// The time `transition` plays over.
fn window(transition: &Transition) -> Range<i64> {
    let from = transition.cut_time_us - transition.duration_us / 2;
    from..from + transition.duration_us
}

/// The times of the frames `transition` plays over: 20 of them at 25 fps.
fn frames_of(timeline: &RenderTimeline, transition: &Transition) -> Vec<i64> {
    let window = window(transition);
    let frames: Vec<i64> = frames(timeline).filter(|t| window.contains(t)).collect();
    assert_eq!(20, frames.len());
    frames
}

/// The transition that is all the first layer draws in `plan`.
fn transition_alone<'a, 't>(plan: &'a FramePlan<'t>) -> &'a PlannedTransition<'t> {
    match plan.layers[0].as_slice() {
        [PlannedDraw::Transition(transition)] => transition,
        draws => panic!(
            "at {}: {} draws, not a transition alone",
            plan.time_us,
            draws.len()
        ),
    }
}

/// Whether `piece` is the clip `id`, or a piece of it.
fn is_piece_of(piece: &str, id: &str) -> bool {
    piece == id || piece.starts_with(&format!("{id}#"))
}

/// The moment of its animation `side` draws its text at; `None` for the whole, still text.
fn motion_drawn(side: &PlannedClip<'_>) -> Option<TextMotion> {
    match &side.clip.source {
        RenderSource::Drawn(Picture::Text {
            motion: Some(motion),
            ..
        }) => Some(motion.clone()),
        RenderSource::Image(Picture::Text { motion: None, .. }) => None,
        other => panic!("not text: {other:?}"),
    }
}

/// Checks every frame of every transition of `project`: the transition alone, and each text side
/// at the moment of its clip's animation, the time held to the clip.
fn assert_sides_follow_their_clips(project: &Project) {
    let timeline = ProjectRender::timeline(project, &Describing);
    let clips = &project.layers[0].clips;
    for transition in &project.transitions {
        let cut = transition.cut_time_us;
        let from = clips.iter().find(|c| c.end_us() == cut).unwrap();
        let to = clips.iter().find(|c| c.start_us == cut).unwrap();
        for time_us in frames_of(&timeline, transition) {
            let plan = FramePlan::at(&timeline, time_us, SIZE, None);
            let joined = transition_alone(&plan);
            for (clip, side) in [(from, &joined.from_draw), (to, &joined.to_draw)] {
                let side = side.as_ref().expect("both sides draw");
                assert!(
                    is_piece_of(&side.clip.id, &clip.id),
                    "{} at {time_us}",
                    side.clip.id
                );
                if clip.text.is_none() {
                    continue;
                }
                let held = (time_us - clip.start_us).clamp(0, clip.duration_us);
                assert_eq!(
                    Animations::text_motion(clip.animation.as_ref(), held, clip.duration_us),
                    motion_drawn(side),
                    "{} at {time_us}",
                    clip.id
                );
            }
        }
    }
}

// T1
#[test]
fn a_transition_draws_an_animating_card_at_the_time_held_to_its_clip() {
    let project = around(animated(
        "card",
        ClipType::TextCard,
        3_000_000,
        3_000_000,
        typed_and_faded(),
    ));
    assert_sides_follow_their_clips(&project);

    let timeline = ProjectRender::timeline(&project, &Describing);
    let before = FramePlan::at(&timeline, 2_600_000, SIZE, None);
    let incoming = transition_alone(&before).to_draw.as_ref().unwrap();
    assert_eq!(
        Some(TextMotion::new("typewriter".to_string(), 0.0, false)),
        motion_drawn(incoming)
    );
    let after = FramePlan::at(&timeline, 6_360_000, SIZE, None);
    let outgoing = transition_alone(&after).from_draw.as_ref().unwrap();
    assert_eq!(
        Some(TextMotion::new("fade".to_string(), 1.0, true)),
        motion_drawn(outgoing)
    );
}

// T1b
#[test]
fn outside_its_transitions_a_frame_draws_the_one_clip_on_screen() {
    let project = around(animated(
        "card",
        ClipType::TextCard,
        3_000_000,
        3_000_000,
        typed_and_faded(),
    ));
    let timeline = ProjectRender::timeline(&project, &Describing);
    let outside: Vec<i64> = frames(&timeline)
        .filter(|t| project.transitions.iter().all(|x| !window(x).contains(t)))
        .collect();
    // 9 s at 25 fps, less 20 frames for each transition.
    assert_eq!(185, outside.len());
    for time_us in outside {
        let [on_screen] = timeline.layers[0]
            .clips
            .iter()
            .filter(|c| c.is_active_at(time_us))
            .collect::<Vec<&RenderClip>>()[..]
        else {
            panic!("one clip on screen at {time_us}");
        };
        let plan = FramePlan::at(&timeline, time_us, SIZE, None);
        match plan.layers[0].as_slice() {
            [PlannedDraw::Clip(drawn)] => assert_eq!(on_screen.id, drawn.clip.id, "at {time_us}"),
            draws => panic!("at {time_us}: {} draws, not one clip", draws.len()),
        }
    }
}

// T2a
#[test]
fn a_card_that_animates_throughout_keeps_both_transitions() {
    let project = around(animated(
        "card",
        ClipType::TextCard,
        3_000_000,
        3_000_000,
        typed_throughout(),
    ));
    let timeline = ProjectRender::timeline(&project, &Describing);
    assert_eq!(
        vec![2_600_000, 5_600_000],
        timeline.layers[0]
            .transitions
            .iter()
            .map(|t| t.start_us)
            .collect::<Vec<_>>()
    );
    // Past its end the card shows its whole text.
    for time_us in (6_000_000..6_400_000).step_by(40_000) {
        let plan = FramePlan::at(&timeline, time_us, SIZE, None);
        let outgoing = transition_alone(&plan).from_draw.as_ref().unwrap();
        assert_eq!(None, motion_drawn(outgoing), "at {time_us}");
    }
}

// T2b
#[test]
fn a_short_card_with_in_and_out_at_their_default_lengths_keeps_both_transitions() {
    // 0.6 s each way, so a 1.2 s card has no still part.
    let project = around(animated(
        "card",
        ClipType::TextCard,
        3_000_000,
        1_200_000,
        typed_and_faded(),
    ));
    let timeline = ProjectRender::timeline(&project, &Describing);
    assert_eq!(
        vec![2_600_000, 3_800_000],
        timeline.layers[0]
            .transitions
            .iter()
            .map(|t| t.start_us)
            .collect::<Vec<_>>()
    );
}

// T3
#[test]
fn two_animating_titles_that_meet_each_draw_their_own_moment() {
    let second = Animation {
        enter: Some("pop".to_string()),
        exit: Some("slide".to_string()),
        ..Animation::default()
    };
    assert_sides_follow_their_clips(&dissolving(vec![
        animated("first", ClipType::Text, 0, 3_000_000, typed_and_faded()),
        animated("second", ClipType::Text, 3_000_000, 3_000_000, second),
    ]));
}

// T4
#[test]
fn the_blur_fills_cross_fade_around_a_card_that_animates_throughout() {
    let mut project = around(animated(
        "card",
        ClipType::TextCard,
        3_000_000,
        3_000_000,
        typed_throughout(),
    ));
    project.format.background = Background::Blur;
    let timeline = ProjectRender::timeline(&project, &Describing);
    for time_us in frames(&timeline) {
        // Only the photos fill: the one on screen, or a transition's by its progress.
        let mut expected = if (2_600_000..3_400_000).contains(&time_us) {
            vec![("a", 1.0 - (time_us - 2_600_000) as f32 / 800_000.0)]
        } else if (5_600_000..6_400_000).contains(&time_us) {
            vec![("c", (time_us - 5_600_000) as f32 / 800_000.0)]
        } else if time_us < 3_000_000 {
            vec![("a", 1.0)]
        } else if time_us >= 6_000_000 {
            vec![("c", 1.0)]
        } else {
            Vec::new()
        };
        expected.retain(|&(_, opacity)| opacity > 0.0);
        let plan = FramePlan::at(&timeline, time_us, SIZE, None);
        let fills: Vec<(&str, f32)> = plan
            .fills
            .iter()
            .map(|f| (f.clip.clip.id.as_str(), f.clip.opacity))
            .collect();
        assert_eq!(expected, fills, "at {time_us}");
    }
}

// T5
#[test]
fn a_gesture_reaches_every_piece_of_its_clip() {
    let words = vec![
        Word::new("Day", 200_000, 500_000),
        Word::new("two", 500_000, 900_000),
    ];
    let caption = Clip {
        caption: Some(CaptionSpec::new(words)),
        ..Clip::new("words", ClipType::Caption, 3_000_000, 1_000_000)
    };
    let mut project = around(animated(
        "card",
        ClipType::TextCard,
        3_000_000,
        3_000_000,
        typed_and_faded(),
    ));
    project.layers.push(layer("L2", vec![caption]));
    let timeline = ProjectRender::timeline(&project, &Describing);

    let dragged = Transform {
        x: 0.25,
        y: -0.1,
        scale: 1.5,
        ..Transform::default()
    };
    let effects = vec![Effect::new("mono", 1.0)];
    let mask = Mask {
        shape: MaskShape::Oval,
        ..Mask::default()
    };
    let color = LiveColor {
        grade: ColorGrade {
            saturation: -50.0,
            ..ColorGrade::default()
        },
        lut: None,
    };
    let mut live = LiveEdits::default();
    for id in ["card", "words"] {
        live.set_transform(id, dragged);
        live.set_opacity(id, 0.25);
        live.set_effects(id, Some(effects.clone()));
        live.set_mask(id, mask.clone());
        live.set_color(id, Some(color.clone()));
        live.set_split(id, Some(0.3));
    }

    // Every piece while it is on screen: of the card 15 in, the still text and 15 out; of the
    // caption one before the first word and one for each.
    for (index, id, count) in [(0, "card", 31), (1, "words", 3)] {
        let pieces: Vec<&RenderClip> = timeline.layers[index]
            .clips
            .iter()
            .filter(|c| is_piece_of(&c.id, id) && c.duration_us > 0)
            .collect();
        assert_eq!(count, pieces.len());
        for piece in pieces {
            let plan = FramePlan::at(&timeline, piece.start_us, SIZE, Some(&live));
            let planned = plan.clips().find(|c| c.clip.id == piece.id).unwrap();
            let piece = &piece.id;
            assert_eq!(dragged, planned.transform, "{piece}");
            assert_eq!(0.25, planned.opacity, "{piece}");
            assert_eq!(effects.as_slice(), planned.effects, "{piece}");
            assert_eq!(Some(&mask), planned.mask.as_ref(), "{piece}");
            let grade = planned.grade.as_ref().expect("graded");
            assert_eq!(&color.grade, grade.grade, "{piece}");
            assert_eq!(Some(0.3), grade.split, "{piece}");
        }
    }

    // The card's last piece is of no length: only a transition draws it.
    for transition in &project.transitions {
        for time_us in frames_of(&timeline, transition) {
            let plan = FramePlan::at(&timeline, time_us, SIZE, Some(&live));
            let joined = transition_alone(&plan);
            let card = [&joined.from_draw, &joined.to_draw]
                .into_iter()
                .flatten()
                .find(|side| is_piece_of(&side.clip.id, "card"))
                .expect("a side of the card");
            assert_eq!(dragged, card.transform, "at {time_us}");
        }
    }
}

// A stabilized clip in its transitions (#445). Two clips play 6 s to 10 s of a 16 s media, so
// each shows media beyond its in and out points while the transition on their cut plays.

const SEC: i64 = 1_000_000;
/// The frames a second of the camera and of these projects.
const FPS: i64 = 30;
const PARTS: [&str; 4] = ["across", "down", "angle", "scale"];

/// The time of frame `i`, in the media and on the timeline.
fn frame_us(i: i64) -> i64 {
    i * SEC / FPS
}

/// A hand-held camera for 16 s, shaking in all four parts.
fn hand_held() -> CameraMotion {
    CameraMotion {
        aspect: 16.0 / 9.0,
        steps: (0..16 * FPS)
            .map(|i| {
                let t = i as f32;
                CameraStep::new(
                    frame_us(i),
                    0.02 * (0.9 * t).sin(),
                    0.012 * (1.3 * t + 1.0).sin(),
                    0.01 * (0.7 * t + 2.0).sin(),
                    1.0 + 0.008 * (1.1 * t + 3.0).sin(),
                )
            })
            .collect(),
    }
}

/// [`hand_held`], with the phone raised in the half second before the clips' in point and
/// lowered in the half second after their out point, by a quarter of the width each time.
fn raised() -> CameraMotion {
    let mut motion = hand_held();
    for i in 0..FPS / 2 {
        motion.steps[(6 * FPS - i) as usize].dy -= 0.25 / (FPS / 2) as f32;
        motion.steps[(10 * FPS + 1 + i) as usize].dy += 0.25 / (FPS / 2) as f32;
    }
    motion
}

fn filming(motion: &CameraMotion) -> Resolver {
    Resolver {
        camera: Some(Arc::new(motion.clone())),
        ..Resolver::default()
    }
}

/// Two stabilized clips at `speed` that meet in a transition of `transition_us`.
fn steadied_pair(speed: &Speed, transition_us: i64) -> Project {
    let duration = SpeedCurve::timeline_duration(speed, 4 * SEC);
    let clip = |id: &str, start: i64| Clip {
        source: Some(MediaRef::new("v", 6 * SEC, 10 * SEC)),
        speed: speed.clone(),
        stabilize: Some(Stabilization::default()),
        ..Clip::new(id, ClipType::Video, start, duration)
    };
    let base = project();
    Project {
        format: Format {
            frame_rate: FrameRate::Fps30,
            ..base.format
        },
        media: vec![MediaAsset {
            duration_us: 16 * SEC,
            ..MediaAsset::new("v", "content://media/1", MediaKind::Video)
        }],
        layers: vec![layer("L1", vec![clip("a", 0), clip("b", duration)])],
        transitions: vec![Transition {
            duration_us: transition_us,
            ..Transition::new("t", "L1", duration, "dissolve")
        }],
        ..base
    }
}

/// The speeds and transition lengths the two clips are tried at.
fn ways() -> Vec<(&'static str, Speed, i64)> {
    let constant = |rate: f64, reverse: bool| Speed {
        rate,
        reverse,
        ..Speed::default()
    };
    let ramp = |reverse: bool| Speed {
        reverse,
        ramp: Some(SpeedCurve::CUSTOM.to_string()),
        custom: Some(vec![0.5, 2.0, 4.0]),
        ramp_steps: SpeedCurve::steps_for(4 * SEC),
        ..Speed::default()
    };
    vec![
        ("1x, 0.6 s", constant(1.0, false), 600_000),
        ("1x, 2 s", constant(1.0, false), 2 * SEC),
        ("2x", constant(2.0, false), 600_000),
        ("4x, 2 s", constant(4.0, false), 2 * SEC),
        ("reversed", constant(1.0, true), 600_000),
        ("reversed 2x", constant(2.0, true), 600_000),
        ("ramp, 2 s", ramp(false), 2 * SEC),
        ("reversed ramp, 2 s", ramp(true), 2 * SEC),
    ]
}

/// The timeline's frames in `range`.
fn frames_in(range: Range<i64>) -> Vec<i64> {
    (0..)
        .map(frame_us)
        .skip_while(|&t| t < range.start)
        .take_while(|&t| t < range.end)
        .collect()
}

/// The camera's frame `clip` shows at `time_us`: as the decoder gives it, the last at or before
/// the media time asked for.
fn camera_frame(motion: &CameraMotion, clip: &RenderClip, time_us: i64) -> usize {
    let media_us = video_time_us(clip, FPS as i32, time_us).expect("a video");
    motion.steps.partition_point(|s| s.time_us <= media_us) - 1
}

/// Where the camera has got to at each of its frames: across, down, turned, and the logarithm of
/// its scale.
fn camera_places(motion: &CameraMotion) -> Vec<[f32; 4]> {
    motion
        .steps
        .iter()
        .scan([0.0f32; 4], |place, s| {
            for (place, step) in place.iter_mut().zip([s.dx, s.dy, s.angle, s.scale.ln()]) {
                *place += step;
            }
            Some(*place)
        })
        .collect()
}

/// Where `clip` draws the picture it shows at `time_us`: the camera's place, corrected.
fn drawn(motion: &CameraMotion, clip: &RenderClip, time_us: i64) -> [f32; 4] {
    let i = camera_frame(motion, clip, time_us);
    let stabilized = clip.stabilized.as_ref().expect("steadied");
    let correction = stabilized.at(motion.steps[i].time_us);
    let [x, y, angle, scale] = camera_places(motion)[i];
    [
        x + correction.dx,
        y + correction.dy,
        angle + correction.angle,
        scale + correction.scale.ln(),
    ]
}

/// How far `at` moves from each of `times` to the next, added up, each part on its own.
fn movement(times: &[i64], at: impl Fn(i64) -> [f32; 4]) -> [f32; 4] {
    times.windows(2).fold([0.0; 4], |mut sum, pair| {
        let (from, to) = (at(pair[0]), at(pair[1]));
        for part in 0..4 {
            sum[part] += (to[part] - from[part]).abs();
        }
        sum
    })
}

/// The two clips of `timeline` and the time their transition plays over.
fn joined(timeline: &RenderTimeline) -> ([&RenderClip; 2], Range<i64>) {
    let layer = &timeline.layers[0];
    let [a, b] = layer.clips.as_slice() else {
        panic!("two clips on L1");
    };
    let [t] = layer.transitions.as_slice() else {
        panic!("one transition on L1");
    };
    ([a, b], t.start_us..t.start_us + t.duration_us)
}

// T1
#[test]
fn a_stabilized_clip_stays_steady_in_its_transitions() {
    let motion = hand_held();
    let places = camera_places(&motion);
    let mut shaky = Vec::new();
    for (way, speed, transition_us) in ways() {
        let project = steadied_pair(&speed, transition_us);
        let timeline = ProjectRender::timeline(&project, &filming(&motion));
        let ([a, b], window) = joined(&timeline);
        for (half, clip, range) in [
            ("after the cut", a, b.start_us..window.end),
            ("before the cut", b, window.start..b.start_us),
        ] {
            let times = frames_in(range);
            let steadied = movement(&times, |t| drawn(&motion, clip, t));
            let camera = movement(&times, |t| places[camera_frame(&motion, clip, t)]);
            for part in 0..4 {
                assert!(
                    camera[part] > 0.0,
                    "{way}, {half}: {} is still",
                    PARTS[part]
                );
                let share = steadied[part] / camera[part];
                if share > 1.0 / 3.0 {
                    shaky.push(format!("{way}, {half}, {}: {share:.2}", PARTS[part]));
                }
            }
        }
    }
    assert!(shaky.is_empty(), "moves with the camera: {shaky:#?}");
}

// T2
#[test]
fn nothing_inside_a_clip_changes_by_its_transition() {
    for motion in [hand_held(), raised()] {
        for (way, speed, transition_us) in ways() {
            // At the default strength and at a weak one: each clip is steadied at its own.
            for strength in [Stabilization::default().strength, 10] {
                let mut project = steadied_pair(&speed, transition_us);
                for clip in &mut project.layers[0].clips {
                    Arc::make_mut(clip).stabilize = Some(Stabilization { strength });
                }
                let cut = Project {
                    transitions: Vec::new(),
                    ..project.clone()
                };
                for project in [&project, &cut] {
                    let timeline = ProjectRender::timeline(project, &filming(&motion));
                    for clip in &timeline.layers[0].clips {
                        // The clip steadied over its own frames alone.
                        let own = project.find_clip(&clip.id).unwrap().1;
                        let alone = motion.over(own).unwrap();
                        assert_eq!(
                            Stabilizing::stabilize(&motion.played_by(own), strength, motion.aspect),
                            alone,
                            "{way}: {} at strength {strength}",
                            clip.id
                        );
                        let stabilized = clip.stabilized.as_ref().expect("steadied");
                        assert!(alone.zoom > 1.0, "{way}: nothing to steady");
                        assert_eq!(alone.zoom, stabilized.zoom, "{way}: {}", clip.id);
                        for &media_us in &alone.times_us {
                            assert_eq!(
                                alone.at(media_us),
                                stabilized.at(media_us),
                                "{way}: {} at {media_us}, strength {strength}",
                                clip.id
                            );
                        }
                    }
                }
            }
        }
    }
}

// T3
#[test]
fn no_frame_a_clip_shows_needs_more_zoom_than_the_clip_has() {
    for motion in [hand_held(), raised()] {
        for (way, speed, transition_us) in ways() {
            let project = steadied_pair(&speed, transition_us);
            let timeline = ProjectRender::timeline(&project, &filming(&motion));
            let ([a, b], window) = joined(&timeline);
            for (clip, shown) in [(a, 0..window.end), (b, window.start..timeline.duration_us)] {
                let stabilized = clip.stabilized.as_ref().expect("steadied");
                for time_us in frames_in(shown) {
                    let i = camera_frame(&motion, clip, time_us);
                    let correction = stabilized.at(motion.steps[i].time_us);
                    let needed = Stabilizing::zoom_for(&[correction], motion.aspect);
                    assert!(
                        needed <= stabilized.zoom,
                        "{way}: {} at {time_us} needs {needed}, has {}",
                        clip.id,
                        stabilized.zoom
                    );
                }
            }
        }
    }
}

// T4
#[test]
fn nothing_jumps_from_the_frame_before_the_cut_to_the_one_at_it() {
    let motion = hand_held();
    let places = camera_places(&motion);
    let mut jumps = Vec::new();
    for (way, speed, transition_us) in ways() {
        let project = steadied_pair(&speed, transition_us);
        let timeline = ProjectRender::timeline(&project, &filming(&motion));
        let ([a, b], window) = joined(&timeline);
        let frames = frames_in(window);
        let at_cut = frames.iter().position(|&t| t >= b.start_us).unwrap();
        // The outgoing clip leaves its own frames at the cut, the incoming one comes to them.
        for clip in [a, b] {
            let jump = movement(&frames[at_cut - 1..=at_cut], |t| drawn(&motion, clip, t));
            let camera = movement(&frames, |t| places[camera_frame(&motion, clip, t)]);
            for part in 0..4 {
                let share = jump[part] / (camera[part] / (frames.len() - 1) as f32);
                if share > 1.0 / 3.0 {
                    jumps.push(format!("{way}, {}, {}: {share:.2}", clip.id, PARTS[part]));
                }
            }
        }
    }
    assert!(jumps.is_empty(), "jumps at the cut: {jumps:#?}");
}

// T5
#[test]
fn a_still_looks_as_the_part_before_it_that_starts_with_a_transition() {
    let motion = hand_held();
    let project = steadied_pair(&Speed::default(), 600_000);
    let ids = Mutex::new(VecDeque::from(["b-rest", "still"]));
    // b is frozen 2 s in, at media 8 s.
    let frozen = FreezeFrame::new("b", 6 * SEC)
        .ids(move || ids.lock().unwrap().pop_front().unwrap().to_string())
        .apply(&project)
        .unwrap();
    let timeline = ProjectRender::timeline(&frozen, &filming(&motion));
    assert_eq!(1, timeline.layers[0].transitions.len());
    let stabilized = |id: &str| {
        let clip = timeline.layers[0].clips.iter().find(|c| c.id == id);
        clip.and_then(|c| c.stabilized.clone()).expect("steadied")
    };
    let (before, still) = (stabilized("b"), stabilized("still"));
    let held = frozen.find_clip("still").unwrap().1.source.as_ref();
    let held_us = held.unwrap().in_point_us;
    assert!(still.zoom > 1.0, "nothing to steady");
    assert_eq!(still.zoom, before.zoom);
    assert_eq!(still.at(held_us), before.at(held_us));
}
