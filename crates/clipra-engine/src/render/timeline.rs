//! The render timeline: what the layer compositor draws and the mixer plays, layer by layer.
//!
//! Ported from the mobile `RenderTimeline.kt`. Android's `Bitmap` becomes a [`Picture`], a
//! description of what to draw that the renderer turns into pixels when it needs them, and the
//! media's paths are [`PathBuf`]s.

use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::Arc;

use clipra_model::animations::{Animations, Motion, TextMotion};
use clipra_model::cube_lut::CubeLut;
use clipra_model::keyframes::Keyframes;
use clipra_model::kotlin::{coerce_in, round_to_long};
use clipra_model::speed_curve::SpeedCurve;
use clipra_model::stabilizing::Stabilized;
use clipra_model::{
    Animation, AudioSettings, BlendMode, CaptionSpec, CellRect, ColorGrade, Cutout, Easing, Effect,
    Keyframe, Keyframed, Mask, Speed, TextSpec, Transform,
};

use super::media::CutoutMasks;

/// What the layer compositor draws: the output format and the layers, L1 (bottom) first. Each
/// layer holds clips on the project timeline; times are microseconds. A time without a clip on a
/// layer is a gap, and the layers below show through it.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderTimeline {
    pub width: i32,
    pub height: i32,
    pub frame_rate: i32,
    pub duration_us: i64,
    /// ARGB, as the model holds colours.
    pub background: i64,
    /// The Blur background (#93): behind the layers, the frame and each mosaic cell are filled
    /// with their lowest video or photo, scaled to cover them and blurred; `background` shows
    /// where there is none.
    pub blurred_fill: bool,
    pub layers: Vec<RenderLayer>,
}

/// A hidden layer draws nothing; a muted layer adds nothing to the sound. `transitions` join
/// neighbouring clips of the project across their cuts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderLayer {
    pub clips: Vec<RenderClip>,
    pub hidden: bool,
    pub muted: bool,
    pub transitions: Vec<RenderTransition>,
}

impl RenderLayer {
    /// A shown, sounding layer of `clips` without transitions.
    pub fn new(clips: Vec<RenderClip>) -> Self {
        Self {
            clips,
            ..Self::default()
        }
    }

    /// What the layer draws at `time_us`, in order: the clips on screen, or, while a transition
    /// plays, the transition in place of every piece of its two clips. Each side is its clip's
    /// piece for that time: the first before the clip starts, the last once it has ended. The
    /// frame plan and the video lookups both go by it.
    pub fn drawn_at(&self, time_us: i64) -> Vec<LayerDraw<'_>> {
        let side = |clip_id: &str| {
            let mut pieces = self.clips.iter().filter(|c| c.clip_id == clip_id);
            let first = pieces.clone().next();
            pieces.rfind(|c| c.start_us <= time_us).or(first)
        };
        let joined = self
            .transitions
            .iter()
            .find(|t| t.is_active_at(time_us))
            .and_then(|t| Some((t, side(&t.from_clip_id)?, side(&t.to_clip_id)?)));
        let mut placed = false;
        let mut draws = Vec::new();
        for clip in &self.clips {
            match joined {
                Some((transition, from, to))
                    if clip.clip_id == from.clip_id || clip.clip_id == to.clip_id =>
                {
                    if !placed {
                        draws.push(LayerDraw::Joined {
                            transition,
                            from,
                            to,
                        });
                        placed = true;
                    }
                }
                _ if clip.is_active_at(time_us) => draws.push(LayerDraw::Alone(clip)),
                _ => {}
            }
        }
        draws
    }
}

/// One thing a layer draws at a time ([`RenderLayer::drawn_at`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayerDraw<'a> {
    Alone(&'a RenderClip),
    /// `transition` joining its two sides, `from` going out and `to` coming in.
    Joined {
        transition: &'a RenderTransition,
        from: &'a RenderClip,
        to: &'a RenderClip,
    },
}

/// A transition from the project's clip `from_clip_id` to `to_clip_id` over `start_us` to `start_us` +
/// `duration_us`: the outgoing clip plays on past its end and the incoming one starts early.
/// `region` (fractions of the frame, from the top-left) keeps it to part of the frame; `None` is
/// the whole frame.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderTransition {
    pub from_clip_id: String,
    pub to_clip_id: String,
    pub start_us: i64,
    pub duration_us: i64,
    pub r#type: String,
    pub easing: Easing,
    pub region: Option<Region>,
}

/// A part of the frame a transition keeps to, in fractions of the frame from its top-left
/// (Kotlin's `RenderTransition.Region`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl RenderTransition {
    /// A transition over the whole frame, eased in and out (the mobile defaults).
    pub fn new(
        from_clip_id: impl Into<String>,
        to_clip_id: impl Into<String>,
        start_us: i64,
        duration_us: i64,
        r#type: impl Into<String>,
    ) -> Self {
        Self {
            from_clip_id: from_clip_id.into(),
            to_clip_id: to_clip_id.into(),
            start_us,
            duration_us,
            r#type: r#type.into(),
            easing: Easing::EaseInOut,
            region: None,
        }
    }

    pub fn is_active_at(&self, time_us: i64) -> bool {
        time_us >= self.start_us && time_us < self.start_us + self.duration_us
    }
}

/// One clip of a layer. `transform` places it in the frame (see `ClipGeometry`); `fade_in_us`
/// dissolves the clip in over the clip it overlaps on the same layer (a transition across a cut).
#[derive(Clone, Debug, PartialEq)]
pub struct RenderClip {
    pub id: String,
    /// The project's clip this is, or is a piece of: its own id, but for a caption's words and
    /// an animating text's frames, which have ids of their own. Transitions and gestures name
    /// clips by it.
    pub clip_id: String,
    pub start_us: i64,
    pub duration_us: i64,
    pub source: RenderSource,
    pub transform: Transform,
    pub blend: BlendMode,
    pub opacity: f32,
    pub fade_in_us: i64,
    /// How the clip's media plays (#22): its speed or ramp, forwards or reversed, over
    /// `source_span_us` of media from the source's in point (by default what its length plays at
    /// a constant speed). Rate 0 holds the first frame (freeze).
    pub speed: Speed,
    pub source_span_us: i64,
    /// Filters, in order (#25); effects the compositor doesn't draw yet are skipped.
    pub effects: Vec<Effect>,
    /// Limits one of the effects to a region of the picture (#27).
    pub mask: Option<Mask>,
    /// The clip's volume and fades (#36).
    pub audio: AudioSettings,
    /// The cleaned voice (#39) to play instead of the source's own sound: mono, 48 kHz and
    /// lined up with the source from its start.
    pub voice_path: Option<PathBuf>,
    /// A reversed clip's sound (#22), back to front: the `source_span_us` it plays, from the
    /// source's or the cleaned voice's, starting at the clip's last moment.
    pub reversed_sound_path: Option<PathBuf>,
    /// The source's sound decoded to 16-bit PCM WAV (#268, on mobile below Android 12), lined
    /// up with the source from its start, as the export decodes it. The preview and the export
    /// play it in place of the compressed sound; a cleaned voice still comes first.
    pub decoded_sound_path: Option<PathBuf>,
    /// A reversed clip's picture (#229) laid out back to front: the `source_span_us` it plays,
    /// at preview size, its first frame the source's at the out point. The preview plays it
    /// forwards; until it is made, and in the export, the source is read back to front.
    pub reversed_video_path: Option<PathBuf>,
    /// The mosaic cell (#17) the clip is laid out in and cut to; `None` for the whole frame.
    pub cell: Option<CellRect>,
    /// The colour grade (#28), before the filters, and its LUT read from its file.
    pub color: Option<ColorGrade>,
    pub lut: Option<Arc<CubeLut>>,
    /// The clip's animation in, out and loop (#33), over `clip_duration_us` from
    /// `keyframe_origin_us`: the whole clip's, which pieces of it keep. Text animates in its
    /// renderer instead.
    pub animation: Option<Animation>,
    pub clip_duration_us: i64,
    /// Voices this clip ducks under (#40).
    pub ducks: Vec<RenderDuck>,
    /// Keyframes (#21) of the transform, the opacity and the mask, in clip time.
    pub transform_keyframes: Vec<Keyframe<Transform>>,
    pub opacity_keyframes: Vec<Keyframe<f32>>,
    pub mask_keyframes: Vec<Keyframe<Mask>>,
    /// Where clip time starts: the clip's start, kept by the pieces a caption is drawn in.
    pub keyframe_origin_us: i64,
    /// The cutout (#50, #51): a chroma key, or the person cutout once its masks are made.
    pub cutout: Option<RenderCutout>,
    /// Stabilization (#54): each frame's correction by media time, and the clip's zoom.
    pub stabilized: Option<Arc<Stabilized>>,
}

impl RenderClip {
    /// A clip of `source` with the mobile defaults for everything else: in place, normal blend,
    /// opaque, at its own speed over what its length plays, with no effects, keyframes or
    /// processed sound.
    pub fn new(
        id: impl Into<String>,
        start_us: i64,
        duration_us: i64,
        source: RenderSource,
    ) -> Self {
        let speed = Speed::default();
        let source_span_us = round_to_long(duration_us as f64 * speed.rate);
        let id = id.into();
        Self {
            clip_id: id.clone(),
            id,
            start_us,
            duration_us,
            source,
            transform: Transform::default(),
            blend: BlendMode::Normal,
            opacity: 1.0,
            fade_in_us: 0,
            speed,
            source_span_us,
            effects: Vec::new(),
            mask: None,
            audio: AudioSettings::default(),
            voice_path: None,
            reversed_sound_path: None,
            decoded_sound_path: None,
            reversed_video_path: None,
            cell: None,
            color: None,
            lut: None,
            animation: None,
            clip_duration_us: duration_us,
            ducks: Vec::new(),
            transform_keyframes: Vec::new(),
            opacity_keyframes: Vec::new(),
            mask_keyframes: Vec::new(),
            keyframe_origin_us: start_us,
            cutout: None,
            stabilized: None,
        }
    }

    pub fn end_us(&self) -> i64 {
        self.start_us + self.duration_us
    }

    /// The transform and opacity of its animation (#33) at `time_us`, over `base`.
    pub fn motion_at(&self, time_us: i64, base: Transform) -> Motion {
        Animations::motion(
            self.animation.as_ref(),
            base,
            time_us - self.keyframe_origin_us,
            self.clip_duration_us,
        )
    }

    /// The transform at `time_us` (timeline time), its keyframes applied.
    pub fn transform_at(&self, time_us: i64) -> Transform {
        Keyframed::with_keyframes(self.transform, self.transform_keyframes.clone())
            .at(time_us - self.keyframe_origin_us, Keyframes::transform)
    }

    /// The opacity at `time_us` from its keyframes, before any dissolve in.
    pub fn keyed_opacity_at(&self, time_us: i64) -> f32 {
        Keyframed::with_keyframes(self.opacity, self.opacity_keyframes.clone())
            .at(time_us - self.keyframe_origin_us, Keyframes::opacity)
    }

    /// The mask at `time_us`, its keyframes applied.
    pub fn mask_at(&self, time_us: i64) -> Option<Mask> {
        self.mask.as_ref().map(|mask| {
            Keyframed::with_keyframes(mask.clone(), self.mask_keyframes.clone())
                .at(time_us - self.keyframe_origin_us, Keyframes::mask)
        })
    }

    pub fn is_active_at(&self, time_us: i64) -> bool {
        time_us >= self.start_us && time_us < self.end_us()
    }

    /// The media offset from the source's in point that plays at `time_us` (timeline time).
    pub fn source_offset_at(&self, time_us: i64) -> i64 {
        SpeedCurve::source_offset(&self.speed, self.source_span_us, time_us - self.start_us)
    }

    /// How much media the clip has played by `time_us`, whichever way it plays.
    pub fn played_offset_at(&self, time_us: i64) -> i64 {
        SpeedCurve::forward_offset(&self.speed, self.source_span_us, time_us - self.start_us)
    }

    /// Opacity at `time_us`, including the dissolve in, starting from `base` (the clip's
    /// `opacity`, or its keyed opacity).
    pub fn opacity_at(&self, time_us: i64, base: f32) -> f32 {
        if self.fade_in_us <= 0 {
            return base;
        }
        let progress = coerce_in(
            (time_us - self.start_us) as f32 / self.fade_in_us as f32,
            0.0,
            1.0,
        );
        base * progress
    }
}

/// What a clip shows or plays.
#[derive(Clone, Debug, PartialEq)]
pub enum RenderSource {
    /// A video file; `in_point_us` is where the clip starts in the file, and `duration_us` how
    /// long the file is (times past it hold the last frame). `has_audio` says whether the file
    /// has a sound track; silent videos add nothing to the mix.
    Video {
        path: PathBuf,
        in_point_us: i64,
        duration_us: i64,
        has_audio: bool,
    },

    /// A still picture: a photo, or a text card. The renderer keeps its pixels while the clip
    /// is in the timeline.
    Image(Picture),

    /// A picture drawn when the compositor first needs it, such as one state of a caption (#45):
    /// only what is on screen takes memory.
    Drawn(Picture),

    /// Sound only (music, voiceover): no picture.
    Audio { path: PathBuf, in_point_us: i64 },

    /// An adjustment clip (#23): no picture of its own; its grade and effects apply to the layers
    /// below it.
    Adjustment,
}

impl RenderSource {
    /// A video from `in_point_us`, of unknown length (held to the end) and with sound, as the
    /// mobile defaults have it.
    pub fn video(path: impl Into<PathBuf>, in_point_us: i64) -> Self {
        Self::Video {
            path: path.into(),
            in_point_us,
            duration_us: i64::MAX,
            has_audio: true,
        }
    }

    pub fn audio(path: impl Into<PathBuf>, in_point_us: i64) -> Self {
        Self::Audio {
            path: path.into(),
            in_point_us,
        }
    }

    /// The picture of a still or drawn source.
    pub fn picture(&self) -> Option<&Picture> {
        match self {
            Self::Image(picture) | Self::Drawn(picture) => Some(picture),
            _ => None,
        }
    }
}

/// A picture the compositor draws, described rather than held as pixels (the mobile `Bitmap`):
/// the renderer decodes the photo or lays out the text when it first needs the picture, and can
/// key its cache on the description.
#[derive(Clone, Debug, PartialEq)]
pub enum Picture {
    /// The photo `media_id`, decoded from `path`.
    Photo { media_id: String, path: PathBuf },

    /// Text `spec` drawn at `width` × `height` (#31); a `card` fills it with its colour. With a
    /// `motion` its letters are in an animation in or out (#33); without, the text is still.
    Text {
        spec: Arc<TextSpec>,
        card: bool,
        width: i32,
        height: i32,
        motion: Option<TextMotion>,
    },

    /// A caption (#45) at `width` × `height` with word `current` spoken (-1: none).
    Caption {
        caption: Arc<CaptionSpec>,
        current: i32,
        width: i32,
        height: i32,
    },

    /// Nothing: one clear pixel, for a picture the media resolver couldn't give.
    Blank,
}

impl Picture {
    /// How wide the picture is drawn, when the description says (a photo's width is known once it
    /// is decoded).
    pub fn width(&self) -> Option<i32> {
        match self {
            Self::Text { width, .. } | Self::Caption { width, .. } => Some(*width),
            Self::Blank => Some(1),
            Self::Photo { .. } => None,
        }
    }
}

/// A cutout (#50, #51): its settings and, for the person cutout, the masks of the clip's media
/// (a chroma key needs none).
#[derive(Clone, Debug)]
pub struct RenderCutout {
    pub settings: Cutout,
    pub masks: Option<Arc<dyn CutoutMasks>>,
}

/// The same settings and the very same masks (the mobile class compares by identity; the masks
/// are a cache's open file, compared by which one it is).
impl PartialEq for RenderCutout {
    fn eq(&self, other: &Self) -> bool {
        self.settings == other.settings
            && match (&self.masks, &other.masks) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
}

/// A voice a clip ducks under (#40): where it speaks, in microseconds from the clip's start on the
/// timeline, and how far the clip goes down then.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderDuck {
    pub speech: Vec<RangeInclusive<i64>>,
    pub depth_db: f32,
}
