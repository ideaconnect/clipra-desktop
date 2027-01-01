//! Turns a project into what the layer compositor draws: [`ProjectRender::timeline`], with the
//! project's media found through a [`MediaResolver`].
//!
//! Ported from the mobile `ProjectRender.kt`. The resolver describes pictures ([`Picture`])
//! instead of drawing bitmaps, so a caption's or an animated text's pictures are asked for while
//! the timeline is built, and drawn by the renderer only when they are on screen.

use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use clipra_model::animations::{Animations, TextMotion};
use clipra_model::cube_lut::{CubeLut, Luts};
use clipra_model::kotlin::coerce_in;
use clipra_model::{
    Background, CaptionSpec, CaptionStyle, Cells, Clip, ClipType, Ducking, MediaAsset, Project,
    TextSpec, VoiceCleanup,
};

use super::media::{CameraMotion, CutoutMasks};
use super::timeline::{
    Picture, RenderClip, RenderCutout, RenderDuck, RenderLayer, RenderSource, RenderTimeline,
    RenderTransition,
};

/// Where the engine reads a project's media: proxies for preview, originals for export. Returns
/// `None` for media that is missing (moved or deleted); its clips are then left out.
pub trait MediaResolver {
    /// A file path for a video or sound asset.
    fn source(&self, asset: &MediaAsset) -> Option<PathBuf>;

    /// The picture of a photo asset (a [`Picture::Photo`]).
    fn image(&self, asset: &MediaAsset) -> Option<Picture>;

    /// A text clip drawn at `width` × `height` (#31); a `card` fills it with its colour.
    fn text(&self, spec: &Arc<TextSpec>, card: bool, width: i32, height: i32) -> Option<Picture>;

    /// The sound of `asset` after AI voice cleanup (#39), once it is ready; `None` until then.
    fn voice(
        &self,
        _asset: &MediaAsset,
        _cleanup: Option<VoiceCleanup>,
        _noise: Option<f32>,
    ) -> Option<PathBuf> {
        None
    }

    /// The sound of `asset`, or of its cleaned `voice`, from `from_us` to `to_us` played back to
    /// front (#22), once it is made; `None` until then.
    fn reversed_sound(
        &self,
        _asset: &MediaAsset,
        _voice: Option<&Path>,
        _from_us: i64,
        _to_us: i64,
    ) -> Option<PathBuf> {
        None
    }

    /// The picture of `asset` from `from_us` to `to_us` laid out back to front (#229), once it is
    /// made; `None` until then, and for the export, which reads the original.
    fn reversed_video(&self, _asset: &MediaAsset, _from_us: i64, _to_us: i64) -> Option<PathBuf> {
        None
    }

    /// `asset`'s sound decoded to 16-bit PCM (#268, on mobile below Android 12), once it is
    /// made, for the preview and the export alike; `None` until then and where it isn't needed.
    fn decoded_sound(&self, _asset: &MediaAsset) -> Option<PathBuf> {
        None
    }

    /// A caption (#45) at `width` × `height` with word `current` spoken (-1: none).
    fn caption(
        &self,
        _caption: &Arc<CaptionSpec>,
        _current: i32,
        _width: i32,
        _height: i32,
    ) -> Option<Picture> {
        None
    }

    /// Where `asset` speaks (#40), in microseconds of the media, once that is known.
    fn speech(&self, _asset: &MediaAsset) -> Option<Vec<RangeInclusive<i64>>> {
        None
    }

    /// The person masks of `asset` (#50), once they are made.
    fn cutout(&self, _asset: &MediaAsset) -> Option<Arc<dyn CutoutMasks>> {
        None
    }

    /// The camera motion in `asset` (#54), once it is analysed.
    fn camera_motion(&self, _asset: &MediaAsset) -> Option<Arc<CameraMotion>> {
        None
    }

    /// The LUT with `id` (#28): a built-in one, or an imported `.cube` file; `None` if gone.
    fn lut(&self, id: &str) -> Option<Arc<CubeLut>> {
        built_in_lut(id)
    }

    /// Text `spec` with its letters in `motion` (#33); still text when it can't animate.
    fn animated_text(
        &self,
        spec: &Arc<TextSpec>,
        card: bool,
        width: i32,
        height: i32,
        _motion: &TextMotion,
    ) -> Option<Picture> {
        self.text(spec, card, width, height)
    }
}

/// The built-in LUT with `id` (#28), shared by every clip that uses it; each is made once, when
/// first asked for (`Luts::built_in`).
pub fn built_in_lut(id: &str) -> Option<Arc<CubeLut>> {
    static SHARED: [OnceLock<Arc<CubeLut>>; Luts::BUILT_IN_NAMES.len()] =
        [const { OnceLock::new() }; Luts::BUILT_IN_NAMES.len()];
    let name = id.strip_prefix(Luts::BUILT_IN)?;
    let index = Luts::BUILT_IN_NAMES.iter().position(|n| *n == name)?;
    let lut = Luts::built_in(id)?;
    Some(SHARED[index].get_or_init(|| Arc::new(lut.clone())).clone())
}

/// A clip that speaks (#40): its speech on the timeline, and how far it ducks the others, if
/// it is set to.
struct Voice<'a> {
    clip_id: &'a str,
    media_id: &'a str,
    speech: Vec<RangeInclusive<i64>>,
    depth_db: Option<f32>,
}

/// Turns a project into what the layer compositor draws (docs/architecture.md, section 6).
pub struct ProjectRender;

impl ProjectRender {
    /// Text renders up to twice the frame's size when scaled up.
    const MAX_TEXT_FACTOR: f32 = 2.0;

    /// The render timeline of `project` at its output size and frame rate (for export).
    pub fn timeline(project: &Project, media: &dyn MediaResolver) -> RenderTimeline {
        let size = project.format.output_size();
        Self::timeline_with(
            project,
            media,
            size.width,
            size.height,
            project.format.frame_rate.fps(),
        )
    }

    /// The render timeline of `project` at `width` × `height` (the output size for export, a
    /// smaller size for preview) and `frame_rate` (above 0). Layers keep their order, L1 at the
    /// bottom; hidden layers draw nothing and muted layers add no sound.
    pub fn timeline_with(
        project: &Project,
        media: &dyn MediaResolver,
        width: i32,
        height: i32,
        frame_rate: i32,
    ) -> RenderTimeline {
        let voices = Self::voices_of(project, media);
        let layers = project
            .layers
            .iter()
            .map(|layer| {
                let clips: Vec<RenderClip> = layer
                    .clips
                    .iter()
                    .flat_map(|clip| {
                        let mut rendered = if clip.r#type == ClipType::Caption {
                            Self::caption_clips(clip, media, width, height)
                        } else if animates_text(clip) {
                            Self::animated_text_clips(
                                project, clip, media, width, height, frame_rate,
                            )
                        } else {
                            Self::render_clip(project, clip, media, width, height)
                                .into_iter()
                                .collect()
                        };
                        // A clip in a mosaic cell is laid out in it and cut to it (#17).
                        let cell = Cells::rect(&project.format, clip.cell);
                        // Its grade's LUT (#28), read once.
                        let lut = clip
                            .color
                            .as_ref()
                            .and_then(|color| color.lut.as_deref())
                            .and_then(|id| media.lut(id));
                        // The voices it ducks under (#40), and the speech it ducks under itself.
                        let ducks = Self::ducks_for(clip, &voices);
                        if cell.is_some() || lut.is_some() || !ducks.is_empty() {
                            for piece in &mut rendered {
                                piece.cell = cell;
                                piece.lut = lut.clone();
                                piece.ducks = ducks.clone();
                            }
                        }
                        rendered
                    })
                    .collect();
                let rendered: HashSet<&str> = clips.iter().map(|c| c.clip_id.as_str()).collect();
                let transitions = Self::transitions(project, &layer.id, &rendered);
                RenderLayer {
                    hidden: layer.hidden,
                    muted: layer.muted,
                    transitions,
                    clips,
                }
            })
            .collect();
        RenderTimeline {
            width,
            height,
            frame_rate,
            // At least one frame, so an empty project still renders its background.
            duration_us: project.duration_us().max(1_000_000 / frame_rate as i64),
            background: project.format.background.color(),
            blurred_fill: project.format.background == Background::Blur,
            layers,
        }
    }

    /// Every clip that is heard ([`Project::heard_clips`]) and whose speech is known, mapped
    /// onto the timeline. Only clips set to duck the others need it, unless a clip ducks under
    /// all speech.
    fn voices_of<'a>(project: &'a Project, media: &dyn MediaResolver) -> Vec<Voice<'a>> {
        let clips: Vec<&Clip> = project.heard_clips().collect();
        let under_all = clips.iter().any(|c| c.audio.duck_under_speech.is_some());
        clips
            .into_iter()
            .filter_map(|clip| {
                let depth = clip.audio.ducking;
                if depth.is_none() && !under_all {
                    return None;
                }
                let media_ref = clip.source.as_ref()?;
                let asset = project.asset(&media_ref.media_id)?;
                let speech = media.speech(asset)?;
                let on_timeline = speech
                    .iter()
                    .filter_map(|range| {
                        let a = clip.timeline_at(*range.start())?;
                        let b = clip.timeline_at(*range.end())?;
                        let from = a.min(b).max(clip.start_us);
                        let to = a.max(b).min(clip.end_us());
                        (to > from).then_some(from..=to)
                    })
                    .collect();
                Some(Voice {
                    clip_id: &clip.id,
                    media_id: &media_ref.media_id,
                    speech: on_timeline,
                    depth_db: depth,
                })
            })
            .collect()
    }

    /// The voices `clip` ducks under: every other one, not of its own media, by its depth; and
    /// when `clip` ducks under all speech, every voice by the deeper of the two. Speech counts
    /// when its lead or release reaches into the clip, so that a cut in the clip does not change
    /// how far it is down; its times can then be below 0 or past the clip's end.
    fn ducks_for(clip: &Clip, voices: &[Voice<'_>]) -> Vec<RenderDuck> {
        if clip.r#type != ClipType::Audio && clip.r#type != ClipType::Video {
            return Vec::new();
        }
        let under = clip.audio.duck_under_speech;
        let own_media = clip.source.as_ref().map(|s| s.media_id.as_str());
        voices
            .iter()
            .filter(|voice| voice.clip_id != clip.id && Some(voice.media_id) != own_media)
            .filter_map(|voice| {
                let depth = match (voice.depth_db, under) {
                    (Some(a), Some(b)) => a.max(b),
                    (Some(depth), None) | (None, Some(depth)) => depth,
                    (None, None) => return None,
                };
                let local: Vec<RangeInclusive<i64>> = voice
                    .speech
                    .iter()
                    .filter(|r| {
                        *r.end() + Ducking::RELEASE_US > clip.start_us
                            && *r.start() - Ducking::LEAD_US < clip.end_us()
                    })
                    .map(|r| (r.start() - clip.start_us)..=(r.end() - clip.start_us))
                    .collect();
                (!local.is_empty()).then_some(RenderDuck {
                    speech: local,
                    depth_db: depth,
                })
            })
            .collect()
    }

    /// The layer's transitions whose cut is still there, between clips that render, each no
    /// longer than its clips allow beside the one on their other cut (one saved by an older
    /// version may be, #218, #318).
    fn transitions(
        project: &Project,
        layer_id: &str,
        rendered: &HashSet<&str>,
    ) -> Vec<RenderTransition> {
        let cuts = project.cuts();
        project
            .transitions
            .iter()
            .filter(|t| t.layer_id == layer_id)
            .filter_map(|transition| {
                let cut = cuts
                    .iter()
                    .find(|c| c.layer_id == layer_id && c.time_us() == transition.cut_time_us)?;
                if !rendered.contains(cut.from.id.as_str())
                    || !rendered.contains(cut.to.id.as_str())
                {
                    return None;
                }
                let duration_us = transition
                    .duration_us
                    .min(project.max_transition_us(cut, &cuts));
                Some(RenderTransition {
                    easing: transition.easing,
                    ..RenderTransition::new(
                        cut.from.id.clone(),
                        cut.to.id.clone(),
                        cut.time_us() - duration_us / 2,
                        duration_us,
                        transition.r#type.clone(),
                    )
                })
            })
            .collect()
    }

    /// A caption (#45) as one render clip per spoken word, each drawn when it first shows, so the
    /// highlight follows the speech; without a highlight, one for the whole caption.
    fn caption_clips(
        clip: &Clip,
        media: &dyn MediaResolver,
        width: i32,
        height: i32,
    ) -> Vec<RenderClip> {
        let Some(caption) = &clip.caption else {
            return Vec::new();
        };
        let caption = Arc::new(caption.clone());
        let drawn = |current: i32| {
            RenderSource::Drawn(
                media
                    .caption(&caption, current, width, height)
                    .unwrap_or(Picture::Blank),
            )
        };
        let highlights = caption.highlight && caption.style != CaptionStyle::Minimal;
        if !highlights || caption.words.is_empty() {
            return vec![Self::render_clip_of(clip, drawn(-1), None, None)];
        }
        let starts: Vec<i64> = caption
            .words
            .iter()
            .map(|word| word.start_us.max(0).min(clip.duration_us))
            .collect();
        let mut states = Vec::new();
        if starts[0] > 0 {
            states.push((-1, 0, starts[0]));
        }
        for (i, &start) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(clip.duration_us);
            if end > start {
                states.push((i as i32, start, end));
            }
        }
        states
            .into_iter()
            .map(|(current, from, to)| RenderClip {
                id: format!("{}#{current}", clip.id),
                start_us: clip.start_us + from,
                duration_us: to - from,
                ..Self::render_clip_of(clip, drawn(current), None, None)
            })
            .collect()
    }

    /// A text clip with an animation in or out (#33): a piece per frame while its letters move,
    /// each drawn by the text renderer at that moment (only when on screen), the still text
    /// between, and a last piece of no length. Pieces keep the clip's time base, so its
    /// keyframes and transform carry on.
    fn animated_text_clips(
        project: &Project,
        clip: &Clip,
        media: &dyn MediaResolver,
        width: i32,
        height: i32,
        frame_rate: i32,
    ) -> Vec<RenderClip> {
        let Some(still) = Self::render_clip(project, clip, media, width, height) else {
            return Vec::new();
        };
        let (Some(spec), Some(animation)) = (&clip.text, &clip.animation) else {
            return vec![still];
        };
        let spec = Arc::new(spec.clone());
        let card = clip.r#type == ClipType::TextCard;
        // As large as the still text is drawn (larger when scaled up).
        let factor = match &still.source {
            RenderSource::Image(picture) => picture
                .width()
                .map_or(1.0, |drawn| drawn as f32 / width as f32),
            _ => 1.0,
        };
        let frame_rate = frame_rate as i64;

        // One piece per frame of the timeline's grid, at that frame's moment.
        let frame_at = |k: i64| k * 1_000_000 / frame_rate;
        let pieces = |from: i64, to: i64, tag: &str| -> Vec<RenderClip> {
            let mut starts = vec![clip.start_us + from];
            let mut k = (clip.start_us + from) * frame_rate / 1_000_000 + 1;
            while frame_at(k) < clip.start_us + to {
                starts.push(frame_at(k));
                k += 1;
            }
            starts
                .iter()
                .enumerate()
                .map(|(i, &start)| {
                    let end = starts.get(i + 1).copied().unwrap_or(clip.start_us + to);
                    let motion = Animations::text_motion(
                        Some(animation),
                        start - clip.start_us,
                        clip.duration_us,
                    );
                    let source = match motion {
                        None => still.source.clone(),
                        Some(motion) => RenderSource::Drawn(
                            media
                                .animated_text(
                                    &spec,
                                    card,
                                    (width as f32 * factor) as i32,
                                    (height as f32 * factor) as i32,
                                    &motion,
                                )
                                .unwrap_or(Picture::Blank),
                        ),
                    };
                    RenderClip {
                        id: format!("{}#{tag}{i}", clip.id),
                        start_us: start,
                        duration_us: end - start,
                        source,
                        ..still.clone()
                    }
                })
                .collect()
        };
        let enter_end = if animation.enter.is_some() {
            Animations::enter_length_us(animation, clip.duration_us)
        } else {
            0
        };
        let exit_start = if animation.exit.is_some() {
            clip.duration_us - Animations::exit_length_us(animation, clip.duration_us)
        } else {
            clip.duration_us
        };
        let mut out = Vec::new();
        if enter_end > 0 {
            out.extend(pieces(0, enter_end, "in"));
        }
        if exit_start > enter_end {
            out.push(RenderClip {
                start_us: clip.start_us + enter_end,
                duration_us: exit_start - enter_end,
                ..still.clone()
            });
        }
        if exit_start < clip.duration_us {
            out.extend(pieces(exit_start.max(enter_end), clip.duration_us, "out"));
        }
        // Of no length, so never on screen: what a transition shows once the clip has ended,
        // the end of its Out or its whole text.
        out.extend(pieces(clip.duration_us, clip.duration_us, "end"));
        out
    }

    fn render_clip(
        project: &Project,
        clip: &Clip,
        media: &dyn MediaResolver,
        width: i32,
        height: i32,
    ) -> Option<RenderClip> {
        if is_text(clip) {
            let spec = clip.text.as_ref()?;
            // Drawn at the frame's size, larger when scaled up (at its largest keyframe), so it
            // stays sharp.
            let largest = clip
                .transform
                .keyframes
                .iter()
                .map(|k| k.value.scale)
                .fold(clip.transform.value.scale, f32::max);
            let factor = coerce_in(largest, 1.0, Self::MAX_TEXT_FACTOR);
            let picture = media.text(
                &Arc::new(spec.clone()),
                clip.r#type == ClipType::TextCard,
                (width as f32 * factor) as i32,
                (height as f32 * factor) as i32,
            )?;
            return Some(Self::render_clip_of(
                clip,
                RenderSource::Image(picture),
                None,
                None,
            ));
        }
        // An adjustment clip (#23) grades and filters the layers below it.
        if clip.r#type == ClipType::Adjustment {
            return Some(Self::render_clip_of(
                clip,
                RenderSource::Adjustment,
                None,
                None,
            ));
        }
        let media_ref = clip.source.as_ref()?;
        let asset = project.asset(&media_ref.media_id)?;
        let source = match clip.r#type {
            ClipType::Video => media.source(asset).map(|path| {
                let length = if asset.duration_us > 0 {
                    asset.duration_us
                } else {
                    i64::MAX
                };
                RenderSource::Video {
                    path,
                    in_point_us: media_ref.in_point_us,
                    duration_us: length,
                    has_audio: asset.has_audio,
                }
            }),

            ClipType::Audio => media
                .source(asset)
                .map(|path| RenderSource::audio(path, media_ref.in_point_us)),

            ClipType::Photo => media.image(asset).map(RenderSource::Image),

            // Captions are drawn by caption_clips; text and adjustments above.
            _ => None,
        }?;
        // Cleaned up (#39) and noise reduced (#38), once that is ready.
        let audio = &clip.audio;
        let voice = if audio.voice_cleanup.is_some() || audio.noise_reduction.is_some() {
            media.voice(asset, audio.voice_cleanup, audio.noise_reduction)
        } else {
            None
        };
        // A reversed clip (#22) plays its sound back to front once that is made, and in the
        // preview its picture from a copy laid out back to front once that is (#229).
        let reversed = if clip.speed.reverse {
            media.reversed_sound(
                asset,
                voice.as_deref(),
                media_ref.in_point_us,
                media_ref.out_point_us,
            )
        } else {
            None
        };
        let reversed_video = if clip.speed.reverse && clip.r#type == ClipType::Video {
            media.reversed_video(asset, media_ref.in_point_us, media_ref.out_point_us)
        } else {
            None
        };
        // Where the media's sound is decoded to PCM ahead (#268, on mobile below Android 12) it
        // plays from that decode once it is made, in the preview and the export, so both mix the
        // same samples.
        let sound = if clip.speed.reverse || clip.r#type == ClipType::Photo {
            None
        } else {
            media.decoded_sound(asset)
        };
        // A chroma key (#51) at once; people cut out (#50) once the masks are made, the whole
        // picture until then.
        let cutout = clip.cutout.as_ref().and_then(|settings| {
            if settings.key.is_some() {
                Some(RenderCutout {
                    settings: settings.clone(),
                    masks: None,
                })
            } else {
                media.cutout(asset).map(|masks| RenderCutout {
                    settings: settings.clone(),
                    masks: Some(masks),
                })
            }
        });
        // Steadied (#54) once the media is analysed: over the part the clip plays, and beside it
        // for its transitions (#445).
        let stabilized = clip
            .stabilize
            .and_then(|_| media.camera_motion(asset)?.shown(clip))
            .map(Arc::new);
        Some(RenderClip {
            stabilized,
            reversed_sound_path: reversed,
            reversed_video_path: reversed_video,
            decoded_sound_path: sound,
            ..Self::render_clip_of(clip, source, voice, cutout)
        })
    }

    fn render_clip_of(
        clip: &Clip,
        source: RenderSource,
        voice: Option<PathBuf>,
        cutout: Option<RenderCutout>,
    ) -> RenderClip {
        RenderClip {
            transform: clip.transform.value,
            blend: clip.blend,
            opacity: clip.opacity.value,
            transform_keyframes: clip.transform.keyframes.clone(),
            opacity_keyframes: clip.opacity.keyframes.clone(),
            mask_keyframes: clip.mask_keyframes.clone(),
            speed: clip.speed.clone(),
            color: clip.color.clone(),
            // Text animates in its renderer, not as a whole (#33).
            animation: clip.animation.clone().filter(|_| !is_text(clip)),
            source_span_us: clip
                .source
                .as_ref()
                .map_or(0, |s| s.out_point_us - s.in_point_us),
            effects: clip.effects.clone(),
            mask: clip.mask.clone(),
            audio: clip.audio.clone(),
            voice_path: voice,
            cutout,
            ..RenderClip::new(clip.id.clone(), clip.start_us, clip.duration_us, source)
        }
    }
}

fn is_text(clip: &Clip) -> bool {
    clip.r#type == ClipType::Text || clip.r#type == ClipType::TextCard
}

/// A text clip with an animation in or out (#33), drawn a frame at a time.
fn animates_text(clip: &Clip) -> bool {
    is_text(clip)
        && clip
            .animation
            .as_ref()
            .is_some_and(|a| a.enter.is_some() || a.exit.is_some())
}
