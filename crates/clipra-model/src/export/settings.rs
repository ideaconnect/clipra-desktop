//! Export options (Export board, docs/product/spec.md section 16). The output keeps the
//! project's ratio; `resolution` is its short side.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::clip::ClipType;
use crate::format::{Format, FrameRate, Resolution, Size};
use crate::kotlin::round_to_int;
use crate::project::Project;
use crate::srt::Srt;

/// Video codecs Clipra exports: `factor` scales the H.264 bitrate for the same quality.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum VideoCodec {
    #[default]
    H264,
    #[serde(rename = "HEVC")]
    Hevc,
    #[serde(rename = "AV1")]
    Av1,
}

impl VideoCodec {
    pub const ALL: [VideoCodec; 3] = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];

    pub const fn mime_type(self) -> &'static str {
        match self {
            VideoCodec::H264 => "video/avc",
            VideoCodec::Hevc => "video/hevc",
            VideoCodec::Av1 => "video/av01",
        }
    }

    pub const fn factor(self) -> f64 {
        match self {
            VideoCodec::H264 => 1.0,
            VideoCodec::Hevc => 0.6,
            VideoCodec::Av1 => 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ExportQuality {
    Smaller,
    #[default]
    Recommended,
    High,
}

impl ExportQuality {
    pub const fn factor(self) -> f64 {
        match self {
            ExportQuality::Smaller => 0.6,
            ExportQuality::Recommended => 1.0,
            ExportQuality::High => 1.6,
        }
    }
}

/// What happens to caption clips: drawn into the video, saved as a `.srt` file, or left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CaptionMode {
    #[default]
    BurnIn,
    Srt,
    Off,
}

/// The files Export can save next to the video (#59, "Also save"), named like it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ExportExtra {
    /// The captions as SubRip.
    Captions,
    /// The sound alone, as it is in the video.
    Audio,
    /// The frame at the playhead.
    Cover,
    /// The timeline as OpenTimelineIO JSON, for other editors.
    Project,
}

impl ExportExtra {
    pub const fn extension(self) -> &'static str {
        match self {
            ExportExtra::Captions => "srt",
            ExportExtra::Audio => "m4a",
            ExportExtra::Cover => "jpg",
            ExportExtra::Project => "otio",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            ExportExtra::Captions => "application/x-subrip",
            ExportExtra::Audio => "audio/mp4",
            ExportExtra::Cover => "image/jpeg",
            ExportExtra::Project => "application/octet-stream",
        }
    }
}

/// The sound files a project that is only sound exports to (#326).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SoundFormat {
    /// 16-bit stereo PCM.
    #[default]
    Wav,
    /// Not written yet (#348): [`ExportSettings::with_writable_sound`] gives [`SoundFormat::Wav`]
    /// for it. It is declared already because a project file with a name this version doesn't
    /// know can't be read at all, and the files travel between phones and the desktop.
    Mp3,
}

impl SoundFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            SoundFormat::Wav => "wav",
            SoundFormat::Mp3 => "mp3",
        }
    }
}

/// How a project is exported. One that is only sound ([`Project::is_sound_only`]) exports by
/// `sound_format` and `sound_rate`, and leaves the picture's options as they are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    pub resolution: Resolution,
    #[serde(rename = "frameRate")]
    pub frame_rate: FrameRate,
    pub codec: VideoCodec,
    pub quality: ExportQuality,
    /// Custom quality: the video bitrate in Mbps, used in place of `quality`'s. The mobile app
    /// keeps it and exports with it too (ideaconnect/clipra#333).
    #[serde(rename = "customMbps", skip_serializing_if = "Option::is_none")]
    pub custom_mbps: Option<f64>,
    pub captions: CaptionMode,
    /// What else to save next to the video (#59).
    pub extras: BTreeSet<ExportExtra>,
    /// The cover's moment on the timeline: where the playhead was when Export opened.
    #[serde(rename = "coverUs")]
    pub cover_us: i64,
    /// The file a project that is only sound is exported to (#326).
    #[serde(rename = "soundFormat")]
    pub sound_format: SoundFormat,
    /// That file's sample rate in hertz, one of [`Self::SOUND_RATES`]. Stored as a number, so
    /// that a rate a later version offers doesn't make the project unreadable here.
    #[serde(rename = "soundRate")]
    pub sound_rate: i32,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            resolution: Resolution::default(),
            frame_rate: FrameRate::default(),
            codec: VideoCodec::default(),
            quality: ExportQuality::default(),
            custom_mbps: None,
            captions: CaptionMode::default(),
            extras: BTreeSet::new(),
            cover_us: 0,
            sound_format: SoundFormat::default(),
            sound_rate: Self::DEFAULT_SOUND_RATE,
        }
    }
}

impl ExportSettings {
    pub const AUDIO_MB: f64 = 1.3;

    /// The sample rates a sound file takes, in hertz (#326).
    pub const SOUND_RATES: [i32; 2] = [44_100, 48_000];
    pub const DEFAULT_SOUND_RATE: i32 = 48_000;
    /// A 16-bit sample for each of the two channels.
    const SOUND_FRAME_BYTES: i32 = 4;

    /// The bitrates Custom quality takes, in Mbps.
    pub const CUSTOM_MBPS_MIN: f64 = 0.5;
    pub const CUSTOM_MBPS_MAX: f64 = 200.0;

    /// Starts from the project's own resolution and frame rate.
    pub fn for_project(format: &Format) -> Self {
        Self {
            resolution: format.resolution,
            frame_rate: format.frame_rate,
            ..Self::default()
        }
    }

    pub fn output_size(&self, project: &Project) -> Size {
        Format {
            resolution: self.resolution,
            ..project.format
        }
        .output_size()
    }

    /// The project as the video shows it: caption clips only when they are burned in.
    pub fn drawn(&self, project: &Project) -> Project {
        if self.captions == CaptionMode::BurnIn {
            return project.clone();
        }
        let mut p = project.clone();
        for layer in &mut p.layers {
            layer.clips.retain(|c| c.r#type != ClipType::Caption);
        }
        p
    }

    /// The files this export saves next to the video: the `extras`, and the captions also when
    /// they are a separate file. Captions only when there are some, sound only when some plays.
    /// Next to a sound file (#326) only the project: it has no frame for a cover and shows no
    /// captions.
    pub fn saved_extras(&self, project: &Project) -> BTreeSet<ExportExtra> {
        let mut saved = self.extras.clone();
        if project.is_sound_only() {
            saved.retain(|extra| *extra == ExportExtra::Project);
            return saved;
        }
        if self.captions == CaptionMode::Srt {
            saved.insert(ExportExtra::Captions);
        }
        if Srt::cues(project).is_empty() {
            saved.remove(&ExportExtra::Captions);
        }
        if !project.has_sound() {
            saved.remove(&ExportExtra::Audio);
        }
        saved
    }

    /// The video bitrate: the Custom one, or the H.264 base for the resolution at 30 fps (720p
    /// 7.5, 1080p 12, 1440p 24, 2160p 45 Mbps), ×1.5 above 30 fps, times the quality and codec
    /// factors.
    pub fn video_mbps(&self) -> f64 {
        match self.custom_mbps {
            Some(mbps) => Self::custom(mbps),
            None => self.preset_mbps(),
        }
    }

    /// A Custom bitrate within what Custom takes.
    pub fn custom(mbps: f64) -> f64 {
        if mbps.is_nan() {
            return Self::CUSTOM_MBPS_MIN;
        }
        mbps.clamp(Self::CUSTOM_MBPS_MIN, Self::CUSTOM_MBPS_MAX)
    }

    /// The bitrate of the `quality` preset (mobile `presetMbps`).
    pub fn preset_mbps(&self) -> f64 {
        let base = match self.resolution {
            Resolution::Hd => 7.5,
            Resolution::Fhd => 12.0,
            Resolution::Qhd => 24.0,
            Resolution::Uhd => 45.0,
        };
        let fps = if self.frame_rate.fps() > 30 { 1.5 } else { 1.0 };
        base * fps * self.quality.factor() * self.codec.factor()
    }

    pub fn video_bitrate(&self) -> i32 {
        round_to_int(self.video_mbps() * 1_000_000.0)
    }

    /// Bitrate × duration / 8 plus about 1.3 MB of audio, in decimal megabytes.
    pub fn estimated_megabytes(&self, duration_us: i64) -> f64 {
        self.video_mbps() * duration_us as f64 / 1_000_000.0 / 8.0 + Self::AUDIO_MB
    }

    /// These settings with a sound file this version can write (#326): WAV until there is an MP3
    /// encoder (#348), at one of [`Self::SOUND_RATES`].
    pub fn with_writable_sound(&self) -> Self {
        let rate = self.sound_rate;
        Self {
            sound_format: SoundFormat::Wav,
            sound_rate: if Self::SOUND_RATES.contains(&rate) {
                rate
            } else {
                Self::DEFAULT_SOUND_RATE
            },
            ..self.clone()
        }
    }

    /// The bitrate of the sound file (#326): two channels of 16 bits at `sound_rate`.
    pub fn sound_mbps(&self) -> f64 {
        f64::from(self.sound_rate) * f64::from(Self::SOUND_FRAME_BYTES * 8) / 1_000_000.0
    }

    /// The size of the sound file (#326): sample rate × 4 bytes × duration, in megabytes.
    pub fn estimated_sound_megabytes(&self, duration_us: i64) -> f64 {
        self.sound_mbps() * duration_us as f64 / 1_000_000.0 / 8.0
    }

    /// The extension of the file `project` is exported to: a video's, or its sound file's (#326).
    pub fn extension(&self, project: &Project) -> &'static str {
        if project.is_sound_only() {
            self.with_writable_sound().sound_format.extension()
        } else {
            "mp4"
        }
    }
}

/// The codec, quality and captions a project's first export starts with (Settings, Export
/// defaults; mobile `SettingsRepository.exportDefaults`). The resolution and frame rate follow
/// the project's format, so they are not kept, and neither is Custom quality: a bitrate that stays
/// the same at every resolution and frame rate doesn't follow the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportDefaults {
    #[serde(deserialize_with = "known_or_default")]
    pub codec: VideoCodec,
    #[serde(deserialize_with = "known_or_default")]
    pub quality: ExportQuality,
    #[serde(deserialize_with = "known_or_default")]
    pub captions: CaptionMode,
}

impl ExportDefaults {
    /// A project's first export settings: these, at the project's resolution and frame rate
    /// (mobile `ExportViewModel`).
    pub fn for_project(self, format: &Format) -> ExportSettings {
        ExportSettings {
            codec: self.codec,
            quality: self.quality,
            captions: self.captions,
            ..ExportSettings::for_project(format)
        }
    }
}

/// A value this build knows, or the default in place of one it doesn't (a codec of a newer
/// build), as mobile's `enumOrNull` reads each key: the other settings still read.
fn known_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Known<T> {
        Yes(T),
        No(serde::de::IgnoredAny),
    }
    Ok(match Known::<T>::deserialize(deserializer)? {
        Known::Yes(value) => value,
        Known::No(_) => T::default(),
    })
}

/// "~64.3": rounded at 100 MB and above, one decimal below, as the design shows it, with the
/// decimal separator of the user's language (`decimal` is "." or ",").
pub fn format_estimate(megabytes: f64, decimal: char) -> String {
    let value = if megabytes >= 100.0 {
        round_to_int(megabytes).to_string()
    } else {
        format!("{megabytes:.1}").replace('.', &decimal.to_string())
    };
    format!("~{value}")
}
