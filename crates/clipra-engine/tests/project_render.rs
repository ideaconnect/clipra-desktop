//! The render timeline of a project: its format and layers, which clips render and what they
//! carry. Ported from the mobile `ProjectRenderTest`.
//!
//! `aClipMovedToAHigherLayerIsDrawnAboveTheLowerOnes` moves the clip by hand, as `MoveClip` does
//! it, until the edit commands are ported.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use clipra_engine::render::{MediaResolver, Picture, ProjectRender, RenderSource, RenderTimeline};
use clipra_model::animations::TextMotion;
use clipra_model::cube_lut::Luts;
use clipra_model::shared;
use clipra_model::{
    Animation, BlendMode, CaptionSpec, CaptionStyle, CellRect, ChromaKey, Clip, ClipType,
    ColorGrade, Cutout, Easing, Format, FrameRate, Keyframe, Keyframed, Layer, Layout, MediaAsset,
    MediaKind, MediaRef, Project, Resolution, Speed, Stabilization, TextSpec, Transform,
    Transition, Word,
};

/// Proxies for every media but the one that's gone; no pictures. It can also have reversed
/// copies of pictures (asks for them are kept) and sounds decoded to PCM.
#[derive(Default)]
struct Resolver {
    reversed_videos: bool,
    decoded_sounds: bool,
    asked: RefCell<Vec<(String, i64, i64)>>,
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
    // 0.6 s in at 25 fps, the still text, 0.6 s out.
    let ids: Vec<String> = (0..15)
        .map(|i| format!("title#in{i}"))
        .chain(["title".to_string()])
        .chain((0..15).map(|i| format!("title#out{i}")))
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
