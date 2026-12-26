//! One item on a layer, and everything that changes how it looks or sounds.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::captions::CaptionSpec;
use crate::kotlin::round_to_int_f32;
use crate::project::Easing;

fn one_f32() -> f32 {
    1.0
}
fn one_f64() -> f64 {
    1.0
}

/// One item on a layer. `start_us` and `duration_us` place it on the project timeline;
/// `source` says which part of a media asset it plays. Everything that changes how a clip looks
/// or sounds lives here, per clip: speed, transform, opacity, blend mode, effects, mask, colour,
/// audio.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: String,
    pub r#type: ClipType,
    #[serde(rename = "startUs")]
    pub start_us: i64,
    #[serde(rename = "durationUs")]
    pub duration_us: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<MediaRef>,
    #[serde(default)]
    pub speed: Speed,
    #[serde(default = "Keyframed::<Transform>::default_value")]
    pub transform: Keyframed<Transform>,
    #[serde(default = "Keyframed::<f32>::one")]
    pub opacity: Keyframed<f32>,
    #[serde(default)]
    pub blend: BlendMode,
    #[serde(default)]
    pub effects: Vec<Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
    /// The mask's keyframes (#21), in clip time; `mask` is its value without them.
    #[serde(default, rename = "maskKeyframes")]
    pub mask_keyframes: Vec<Keyframe<Mask>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorGrade>,
    #[serde(default)]
    pub audio: AudioSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextSpec>,
    /// A caption clip's words and look (#45).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<CaptionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<Animation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stabilize: Option<Stabilization>,
    /// For a still made by Freeze frame: the part of the media the left part of the cut plays,
    /// up to the held frame. The still is steadied over that part, so it keeps the steadied look
    /// of the frame it holds (#143, mobile #318). Copies of a still keep it (the halves of a
    /// split, a duplicate, Extract audio's sound clip, a pasted copy); every other clip has
    /// `None`.
    #[serde(
        default,
        rename = "frozenFrom",
        skip_serializing_if = "Option::is_none"
    )]
    pub frozen_from: Option<MediaRef>,
    /// Person cutout (#50): the background behind the people in the picture goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutout: Option<Cutout>,
    /// The mosaic cell the clip is drawn in (#17), numbered as `Cells` numbers them; `None` for
    /// the whole frame. It is ignored in a Single layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<i32>,
}

impl Clip {
    /// A clip with the mobile defaults for everything but its id, type and place.
    pub fn new(id: impl Into<String>, r#type: ClipType, start_us: i64, duration_us: i64) -> Self {
        Self {
            id: id.into(),
            r#type,
            start_us,
            duration_us,
            source: None,
            speed: Speed::default(),
            transform: Keyframed::new(Transform::default()),
            opacity: Keyframed::new(1.0),
            blend: BlendMode::Normal,
            effects: Vec::new(),
            mask: None,
            mask_keyframes: Vec::new(),
            color: None,
            audio: AudioSettings::default(),
            text: None,
            caption: None,
            animation: None,
            stabilize: None,
            frozen_from: None,
            cutout: None,
            cell: None,
        }
    }

    pub fn end_us(&self) -> i64 {
        self.start_us + self.duration_us
    }

    pub fn contains(&self, time_us: i64) -> bool {
        time_us >= self.start_us && time_us < self.end_us()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipType {
    Video,
    Photo,
    TextCard,
    Text,
    Caption,
    Audio,
    Adjustment,
}

/// The part of `media_id` a clip plays, in the asset's own time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRef {
    #[serde(rename = "mediaId")]
    pub media_id: String,
    #[serde(default, rename = "inPointUs")]
    pub in_point_us: i64,
    #[serde(rename = "outPointUs")]
    pub out_point_us: i64,
}

impl MediaRef {
    pub fn new(media_id: impl Into<String>, in_point_us: i64, out_point_us: i64) -> Self {
        Self {
            media_id: media_id.into(),
            in_point_us,
            out_point_us,
        }
    }
}

fn default_ramp_steps() -> i32 {
    32
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    #[serde(default = "one_f64")]
    pub rate: f64,
    #[serde(default)]
    pub reverse: bool,
    /// A ramp preset (`SpeedCurve::ramps`) or `SpeedCurve::CUSTOM`; `None` for a constant speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramp: Option<String>,
    /// A Custom ramp's speeds, start to end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<Vec<f32>>,
    /// The part of the ramp the clip plays, in fractions of it (#22). It can start below 0 and end
    /// above 1, where the ramp goes on at its first and last speed (#282).
    #[serde(default, rename = "rampFrom")]
    pub ramp_from: f32,
    #[serde(default = "one_f32", rename = "rampTo")]
    pub ramp_to: f32,
    /// How many even steps the whole ramp plays in (`SpeedCurve::steps_for`).
    #[serde(default = "default_ramp_steps", rename = "rampSteps")]
    pub ramp_steps: i32,
}

impl Default for Speed {
    fn default() -> Self {
        Self {
            rate: 1.0,
            reverse: false,
            ramp: None,
            custom: None,
            ramp_from: 0.0,
            ramp_to: 1.0,
            ramp_steps: 32,
        }
    }
}

/// Where a clip sits: `x` and `y` move its centre in fractions of the frame (0 = centred),
/// `scale` 1 fills or fits per `fit`, `rotation` in degrees, crop in fractions of the source.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default = "one_f32")]
    pub scale: f32,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default, rename = "cropLeft")]
    pub crop_left: f32,
    #[serde(default, rename = "cropTop")]
    pub crop_top: f32,
    #[serde(default, rename = "cropRight")]
    pub crop_right: f32,
    #[serde(default, rename = "cropBottom")]
    pub crop_bottom: f32,
    #[serde(default, rename = "flipHorizontal")]
    pub flip_horizontal: bool,
    #[serde(default, rename = "flipVertical")]
    pub flip_vertical: bool,
    #[serde(default)]
    pub fit: Fit,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            rotation: 0.0,
            crop_left: 0.0,
            crop_top: 0.0,
            crop_right: 0.0,
            crop_bottom: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
            fit: Fit::Fill,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Fit {
    #[default]
    Fill,
    Fit,
}

/// A value that may change over the clip: `keyframes` are at times relative to the clip start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframed<T> {
    pub value: T,
    #[serde(default = "Vec::new")]
    pub keyframes: Vec<Keyframe<T>>,
}

impl<T> Keyframed<T> {
    pub fn new(value: T) -> Self {
        Self {
            value,
            keyframes: Vec::new(),
        }
    }

    pub fn with_keyframes(value: T, keyframes: Vec<Keyframe<T>>) -> Self {
        Self { value, keyframes }
    }
}

impl Keyframed<Transform> {
    fn default_value() -> Self {
        Self::new(Transform::default())
    }
}

impl Keyframed<f32> {
    fn one() -> Self {
        Self::new(1.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe<T> {
    #[serde(rename = "timeUs")]
    pub time_us: i64,
    pub value: T,
    #[serde(default)]
    pub easing: Easing,
}

impl<T> Keyframe<T> {
    pub fn new(time_us: i64, value: T) -> Self {
        Self {
            time_us,
            value,
            easing: Easing::EaseInOut,
        }
    }

    pub fn with_easing(time_us: i64, value: T, easing: Easing) -> Self {
        Self {
            time_us,
            value,
            easing,
        }
    }
}

/// The 16 blend modes of spec section 4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    SoftLight,
    HardLight,
    Darken,
    Lighten,
    Dodge,
    Burn,
    Add,
    Difference,
    Exclusion,
    Hue,
    Color,
    Luminosity,
}

impl BlendMode {
    pub const ALL: [BlendMode; 16] = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::SoftLight,
        BlendMode::HardLight,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::Dodge,
        BlendMode::Burn,
        BlendMode::Add,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Hue,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];
}

fn default_effect_strength() -> f32 {
    0.8
}

/// A filter or stylized effect by id ("vivid", "mosaic"), with its strength and parameters. A
/// clip's effects apply in order (#29); a disabled one stays in the stack but draws nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub r#type: String,
    #[serde(default = "default_effect_strength")]
    pub strength: f32,
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Effect {
    pub fn new(r#type: impl Into<String>, strength: f32) -> Self {
        Self {
            r#type: r#type.into(),
            strength,
            params: BTreeMap::new(),
            enabled: true,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Limits one of the clip's effects to a region of its picture (#27): inside a rectangle or an
/// oval, or outside it when inverted. It lives in the picture's own space, so it moves with the
/// clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    #[serde(default)]
    pub shape: MaskShape,
    #[serde(default)]
    pub invert: bool,
    /// How far the edge fades out, in fractions of the picture's shorter side.
    #[serde(default)]
    pub feather: f32,
    /// Rounding of a rectangle's corners, in fractions of the picture's shorter side.
    #[serde(default, rename = "cornerRadius")]
    pub corner_radius: f32,
    #[serde(default, rename = "followFace")]
    pub follow_face: bool,
    /// The centre, in fractions of the clip's picture from its top-left corner.
    #[serde(default = "Mask::default_x")]
    pub x: f32,
    #[serde(default = "Mask::default_y")]
    pub y: f32,
    /// The size, in fractions of the picture's width and height.
    #[serde(default = "Mask::default_width")]
    pub width: f32,
    #[serde(default = "Mask::default_height")]
    pub height: f32,
    /// Turned clockwise, in degrees.
    #[serde(default)]
    pub rotation: f32,
    /// The effect type the mask limits; `None` limits the clip's filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

impl Mask {
    fn default_x() -> f32 {
        0.5
    }
    fn default_y() -> f32 {
        0.4
    }
    fn default_width() -> f32 {
        0.4
    }
    fn default_height() -> f32 {
        0.3
    }
}

impl Default for Mask {
    fn default() -> Self {
        Self {
            shape: MaskShape::None,
            invert: false,
            feather: 0.0,
            corner_radius: 0.0,
            follow_face: false,
            x: 0.5,
            y: 0.4,
            width: 0.4,
            height: 0.3,
            rotation: 0.0,
            effect: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MaskShape {
    #[default]
    None,
    Rectangle,
    Oval,
}

/// A clip's colour grade (#28), applied before its filters (`color_math` says how). Every
/// adjustment runs from -100 to +100, 0 leaving the picture alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorGrade {
    #[serde(default)]
    pub exposure: f32,
    #[serde(default)]
    pub contrast: f32,
    #[serde(default)]
    pub saturation: f32,
    #[serde(default)]
    pub temperature: f32,
    #[serde(default)]
    pub tint: f32,
    #[serde(default)]
    pub vignette: f32,
    /// Shifts for colours in each hue range (HSL).
    #[serde(default)]
    pub hsl: BTreeMap<HueRange, HslShift>,
    /// A built-in LUT or an imported `.cube` file, by id; `None` for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<String>,
    /// How much of the LUT shows, 0 to 1.
    #[serde(default = "one_f32", rename = "lutStrength")]
    pub lut_strength: f32,
}

impl Default for ColorGrade {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            tint: 0.0,
            vignette: 0.0,
            hsl: BTreeMap::new(),
            lut: None,
            lut_strength: 1.0,
        }
    }
}

impl ColorGrade {
    /// Whether the grade changes nothing.
    pub fn is_neutral(&self) -> bool {
        self.exposure == 0.0
            && self.contrast == 0.0
            && self.saturation == 0.0
            && self.temperature == 0.0
            && self.tint == 0.0
            && self.vignette == 0.0
            && self.hsl.values().all(HslShift::is_neutral)
            && (self.lut.is_none() || self.lut_strength == 0.0)
    }
}

/// The eight hue ranges of the HSL tab, by the hue at their centre in degrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HueRange {
    Reds,
    Oranges,
    Yellows,
    Greens,
    Aquas,
    Blues,
    Purples,
    Magentas,
}

impl HueRange {
    pub const ALL: [HueRange; 8] = [
        HueRange::Reds,
        HueRange::Oranges,
        HueRange::Yellows,
        HueRange::Greens,
        HueRange::Aquas,
        HueRange::Blues,
        HueRange::Purples,
        HueRange::Magentas,
    ];

    pub const fn degrees(self) -> f32 {
        match self {
            HueRange::Reds => 0.0,
            HueRange::Oranges => 30.0,
            HueRange::Yellows => 60.0,
            HueRange::Greens => 120.0,
            HueRange::Aquas => 180.0,
            HueRange::Blues => 225.0,
            HueRange::Purples => 270.0,
            HueRange::Magentas => 315.0,
        }
    }
}

/// How colours of one hue range change, each from -100 to +100.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct HslShift {
    #[serde(default)]
    pub hue: f32,
    #[serde(default)]
    pub saturation: f32,
    #[serde(default)]
    pub luminance: f32,
}

impl HslShift {
    pub fn is_neutral(&self) -> bool {
        self.hue == 0.0 && self.saturation == 0.0 && self.luminance == 0.0
    }
}

/// Per-clip sound: volume 0 to 2 (200%), fades, the loudness target in LUFS and AI voice
/// cleanup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSettings {
    #[serde(default = "one_f32")]
    pub volume: f32,
    #[serde(default, rename = "fadeInUs")]
    pub fade_in_us: i64,
    #[serde(default, rename = "fadeOutUs")]
    pub fade_out_us: i64,
    /// Normalize to this many LUFS (#37), or `None` to leave the level alone.
    #[serde(
        default,
        rename = "loudnessTarget",
        skip_serializing_if = "Option::is_none"
    )]
    pub loudness_target: Option<i32>,
    /// The clip's own integrated loudness (LUFS), as measured.
    #[serde(
        default,
        rename = "measuredLufs",
        skip_serializing_if = "Option::is_none"
    )]
    pub measured_lufs: Option<f32>,
    /// The clip's true peak (dBTP), as measured.
    #[serde(
        default,
        rename = "truePeakDb",
        skip_serializing_if = "Option::is_none"
    )]
    pub true_peak_db: Option<f32>,
    /// Noise reduction (#38), the spectral gate's strength 0 to 1, or `None` for none.
    #[serde(
        default,
        rename = "noiseReduction",
        skip_serializing_if = "Option::is_none"
    )]
    pub noise_reduction: Option<f32>,
    /// AI voice cleanup (#39), or `None` to keep the sound as recorded.
    #[serde(
        default,
        rename = "voiceCleanup",
        skip_serializing_if = "Option::is_none"
    )]
    pub voice_cleanup: Option<VoiceCleanup>,
    /// Ducking (#40): while this clip speaks, every other clip drops by this many dB (3 to 24).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ducking: Option<f32>,
    /// Auto-duck under speech: this clip drops by this many dB (3 to 24) while any other clip
    /// speaks.
    #[serde(
        default,
        rename = "duckUnderSpeech",
        skip_serializing_if = "Option::is_none"
    )]
    pub duck_under_speech: Option<f32>,
    /// Beat markers (#40) on this clip, which cuts snap to.
    #[serde(default)]
    pub beats: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            volume: 1.0,
            fade_in_us: 0,
            fade_out_us: 0,
            loudness_target: None,
            measured_lufs: None,
            true_peak_db: None,
            noise_reduction: None,
            voice_cleanup: None,
            ducking: None,
            duck_under_speech: None,
            beats: false,
        }
    }
}

impl AudioSettings {
    /// Normalization (#37): the gain in dB that takes the clip to its target, or 0.
    pub fn normalize_db(&self) -> f32 {
        match (self.loudness_target, self.measured_lufs) {
            (Some(target), Some(measured)) => target as f32 - measured,
            _ => 0.0,
        }
    }
}

/// Which network cleans up a voice (#39): DeepFilterNet 3 (downloaded) or RNNoise (built in).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum VoiceEngine {
    #[default]
    DeepFilterNet,
    #[serde(rename = "RNNoise")]
    RnNoise,
}

fn default_cleanup_strength() -> f32 {
    VoiceCleanup::DEFAULT_STRENGTH
}

/// AI voice cleanup (#39): the `engine` and the `strength`, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceCleanup {
    #[serde(default)]
    pub engine: VoiceEngine,
    #[serde(default = "default_cleanup_strength")]
    pub strength: f32,
}

impl Default for VoiceCleanup {
    fn default() -> Self {
        Self {
            engine: VoiceEngine::DeepFilterNet,
            strength: Self::DEFAULT_STRENGTH,
        }
    }
}

impl VoiceCleanup {
    pub const DEFAULT_STRENGTH: f32 = 0.7;

    /// The strength in whole percent, as the slider shows it and the cache keys it.
    pub fn percent(&self) -> i32 {
        round_to_int_f32(self.strength * 100.0)
    }

    /// How much of the recorded sound is mixed back in: none at full strength, and an
    /// attenuation limit of 40 dB times the strength below it (70% keeps noise 28 dB down).
    pub fn noisy_share(&self) -> f32 {
        let percent = self.percent();
        if percent >= 100 {
            0.0
        } else {
            10f64.powf(-2.0 * percent as f64 / 100.0) as f32
        }
    }
}

/// The loudness targets of spec section 11, in LUFS.
pub struct LoudnessTargets;

impl LoudnessTargets {
    pub const SOCIAL: i32 = -14;
    pub const PODCAST: i32 = -16;
    pub const BROADCAST: i32 = -23;
    /// The ceiling for true peaks, in dBTP.
    pub const PEAK_CEILING_DB: f32 = -1.0;
}

fn default_font() -> String {
    "Geist".to_string()
}
fn default_weight() -> i32 {
    700
}
fn default_text_size() -> f32 {
    0.06
}
fn default_text_color() -> i64 {
    0xFFF4F3EF
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextSpec {
    pub text: String,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_weight")]
    pub weight: i32,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_text_color")]
    pub color: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<i64>,
    #[serde(default)]
    pub align: TextAlign,
    /// A text effect (#32) from `TextEffects::ALL`; `None` for None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

impl TextSpec {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            font: default_font(),
            weight: 700,
            size: 0.06,
            color: default_text_color(),
            background: None,
            align: TextAlign::Center,
            effect: None,
        }
    }
}

/// The text effects of spec section 10 (#32), in the order the Text board shows them.
pub struct TextEffects;

impl TextEffects {
    pub const ALL: [&'static str; 11] = [
        "outline", "shadow", "glow", "neon", "box", "gradient", "extrude", "glitch", "hollow",
        "retro", "marker",
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TextAlign {
    Start,
    #[default]
    Center,
    End,
}

/// A clip's animations in, out and in a loop (#33), by id from `animations`; `None` for none.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Animation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<String>,
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub r#loop: Option<String>,
    /// How long In lasts, `None` for the default (`Animations::enter_length_us`). The mobile app
    /// keeps and plays it too (ideaconnect/clipra#332).
    #[serde(default, rename = "enterUs", skip_serializing_if = "Option::is_none")]
    pub enter_us: Option<i64>,
    /// How long Out lasts, `None` for the default (`Animations::exit_length_us`).
    #[serde(default, rename = "exitUs", skip_serializing_if = "Option::is_none")]
    pub exit_us: Option<i64>,
}

impl Animation {
    /// No animation in, out or in a loop (lengths alone animate nothing).
    pub fn is_empty(&self) -> bool {
        self.enter.is_none() && self.exit.is_none() && self.r#loop.is_none()
    }
}

/// What shows behind a cut-out subject (#50, Cutout board).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Behind {
    /// The layers under the clip, as through a hole.
    #[default]
    LayerBelow,
    /// A blurred copy of the clip itself.
    Blur,
    /// Nothing: see-through, like Layer below when nothing is under the clip.
    Clear,
    /// A solid `Cutout::color`.
    Color,
}

fn default_edge_refine() -> f32 {
    Cutout::DEFAULT_EDGE_REFINE
}
fn default_hair_detail() -> f32 {
    Cutout::DEFAULT_HAIR_DETAIL
}
fn default_cutout_color() -> i64 {
    TextColors::GREEN
}

/// Cutout (#50, #51): the background goes and `behind` shows there instead. Without a `key`,
/// on-device AI finds the people in every frame (person cutout). With a `key`, a colour is
/// keyed out instead (chroma key). See `cutout_math`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cutout {
    #[serde(default)]
    pub behind: Behind,
    #[serde(default = "default_edge_refine", rename = "edgeRefine")]
    pub edge_refine: f32,
    #[serde(default = "default_hair_detail", rename = "hairDetail")]
    pub hair_detail: f32,
    /// ARGB, for `Behind::Color`.
    #[serde(default = "default_cutout_color")]
    pub color: i64,
    /// Chroma key (#51); `None` for the person cutout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ChromaKey>,
}

impl Default for Cutout {
    fn default() -> Self {
        Self {
            behind: Behind::LayerBelow,
            edge_refine: Self::DEFAULT_EDGE_REFINE,
            hair_detail: Self::DEFAULT_HAIR_DETAIL,
            color: TextColors::GREEN,
            key: None,
        }
    }
}

impl Cutout {
    /// The Cutout board's defaults (40 and 70).
    pub const DEFAULT_EDGE_REFINE: f32 = 0.4;
    pub const DEFAULT_HAIR_DETAIL: f32 = 0.7;
}

fn default_key_color() -> i64 {
    ChromaKey::DEFAULT_COLOR
}
fn default_similarity() -> f32 {
    ChromaKey::DEFAULT_SIMILARITY
}
fn default_smoothness() -> f32 {
    ChromaKey::DEFAULT_SMOOTHNESS
}
fn default_spill() -> f32 {
    ChromaKey::DEFAULT_SPILL
}

/// Chroma key (#51): `color` (ARGB) goes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChromaKey {
    #[serde(default = "default_key_color")]
    pub color: i64,
    #[serde(default = "default_similarity")]
    pub similarity: f32,
    #[serde(default = "default_smoothness")]
    pub smoothness: f32,
    #[serde(default = "default_spill")]
    pub spill: f32,
}

impl Default for ChromaKey {
    fn default() -> Self {
        Self {
            color: Self::DEFAULT_COLOR,
            similarity: Self::DEFAULT_SIMILARITY,
            smoothness: Self::DEFAULT_SMOOTHNESS,
            spill: Self::DEFAULT_SPILL,
        }
    }
}

impl ChromaKey {
    /// The Cutout board's defaults: a studio green, 42, 18 and 60.
    pub const DEFAULT_COLOR: i64 = 0xFF3BB34A;
    pub const DEFAULT_SIMILARITY: f32 = 0.42;
    pub const DEFAULT_SMOOTHNESS: f32 = 0.18;
    pub const DEFAULT_SPILL: f32 = 0.6;
}

fn default_stabilize_strength() -> i32 {
    50
}

/// Video stabilization, strength 0 to 100 (spec section 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stabilization {
    #[serde(default = "default_stabilize_strength")]
    pub strength: i32,
}

impl Default for Stabilization {
    fn default() -> Self {
        Self { strength: 50 }
    }
}

/// The colours Text offers for cards and letters (Text board), as ARGB.
pub struct TextColors;

impl TextColors {
    pub const BLACK: i64 = 0xFF000000;
    pub const WHITE: i64 = 0xFFFFFFFF;
    pub const YELLOW: i64 = 0xFFFFD23F;
    pub const RED: i64 = 0xFFE5482E;
    pub const BLUE: i64 = 0xFF2F4FE0;
    pub const GREEN: i64 = 0xFF17795A;

    pub const PALETTE: [i64; 6] = [
        Self::BLACK,
        Self::WHITE,
        Self::YELLOW,
        Self::RED,
        Self::BLUE,
        Self::GREEN,
    ];
}

/// The font families text clips can use, all bundled (OFL).
pub struct TextFonts;

impl TextFonts {
    pub const BRICOLAGE: &'static str = "Bricolage Grotesque";
    pub const GEIST: &'static str = "Geist";
    pub const GEIST_MONO: &'static str = "Geist Mono";

    pub const ALL: [&'static str; 3] = [Self::BRICOLAGE, Self::GEIST, Self::GEIST_MONO];
}

/// Noise reduction (#38): a spectral gate for steady hum and hiss.
pub struct NoiseReduction;

impl NoiseReduction {
    /// The design's default strength, 40%.
    pub const DEFAULT_STRENGTH: f32 = 0.4;

    /// A strength in whole percent, as the slider shows it and the cache keys it.
    pub fn percent(strength: f32) -> i32 {
        round_to_int_f32(strength * 100.0)
    }
}

/// Ducking (#40): how far other clips are down while a voice speaks. They go down just before
/// the voice starts (`LEAD_US`, over `ATTACK_US`, so they are fully down 10 ms into the speech)
/// and come back over `RELEASE_US` after it stops, in an S-curve so the change is smooth.
pub struct Ducking;

impl Ducking {
    pub const DEFAULT_DB: f32 = 12.0;
    pub const MIN_DB: f32 = 3.0;
    pub const MAX_DB: f32 = 24.0;
    pub const LEAD_US: i64 = 50_000;
    pub const ATTACK_US: i64 = 60_000;
    pub const RELEASE_US: i64 = 300_000;

    /// How far down (0 to 1 of the depth) a clip is at `time_us` for speech in `speech`.
    pub fn weight(time_us: i64, speech: &[RangeInclusive<i64>]) -> f32 {
        let mut weight = 0.0f32;
        for range in speech {
            let (first, last) = (*range.start(), *range.end());
            let start = first - Self::LEAD_US;
            let w = if time_us < start {
                0.0
            } else if time_us < start + Self::ATTACK_US {
                smooth((time_us - start) as f32 / Self::ATTACK_US as f32)
            } else if time_us <= last {
                1.0
            } else if time_us < last + Self::RELEASE_US {
                smooth(1.0 - (time_us - last) as f32 / Self::RELEASE_US as f32)
            } else {
                0.0
            };
            if w > weight {
                weight = w;
            }
            if weight >= 1.0 {
                break;
            }
        }
        weight
    }

    /// The gain at `time_us` for speech in `speech`, `depth_db` down at most.
    pub fn gain(time_us: i64, speech: &[RangeInclusive<i64>], depth_db: f32) -> f32 {
        let w = Self::weight(time_us, speech);
        if w <= 0.0 {
            1.0
        } else {
            10f32.powf(-depth_db * w / 20.0)
        }
    }
}

fn smooth(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}
