//! A Clipra project: a versioned JSON document (ADR 0003). All times are microseconds on the
//! project timeline. The document never holds paths to app caches: clips refer to `media` by
//! id, and proxies and thumbnails are looked up by that id.
//!
//! `layers` go from the bottom up: `layers[0]` is L1, and higher layers cover lower ones.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::clip::{Clip, ClipType, Fit, MediaRef};
use crate::export::ExportSettings;
use crate::format::{Background, Format, Size};
use crate::json::SCHEMA_VERSION;

fn default_layers() -> Vec<Layer> {
    vec![Layer::new("L1")]
}

fn default_version() -> i32 {
    SCHEMA_VERSION
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub format: Format,
    #[serde(default = "default_layers")]
    pub layers: Vec<Layer>,
    #[serde(default)]
    pub media: Vec<MediaAsset>,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    /// Shared between the projects of the undo history: a command that changes a group puts a
    /// new one in its place ([`Arc::make_mut`]).
    #[serde(default)]
    pub links: Vec<Arc<LinkGroup>>,
    /// Shared between the projects of the undo history, as [`Self::links`].
    #[serde(default)]
    pub transcripts: Vec<Arc<Transcript>>,
    /// How Auto captions turns transcripts into captions (#44, #45).
    #[serde(default, rename = "captionOptions")]
    pub caption_options: CaptionOptions,
    /// The options of the last export, offered again next time.
    #[serde(
        default,
        rename = "exportSettings",
        skip_serializing_if = "Option::is_none"
    )]
    pub export_settings: Option<ExportSettings>,
    #[serde(default, rename = "createdAtMillis")]
    pub created_at_millis: i64,
    #[serde(default = "default_version")]
    pub version: i32,
}

impl Project {
    /// A new, empty project with the defaults of the mobile `Project(id, name)`.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            format: Format::default(),
            layers: default_layers(),
            media: Vec::new(),
            transitions: Vec::new(),
            links: Vec::new(),
            transcripts: Vec::new(),
            caption_options: CaptionOptions::default(),
            export_settings: None,
            created_at_millis: 0,
            version: SCHEMA_VERSION,
        }
    }

    /// Where the last clip ends.
    pub fn duration_us(&self) -> i64 {
        self.layers
            .iter()
            .map(|layer| layer.clips.iter().map(|c| c.end_us()).max().unwrap_or(0))
            .max()
            .unwrap_or(0)
    }

    /// Whether any clip plays sound: an audio clip, or a video with a sound track.
    pub fn has_sound(&self) -> bool {
        self.layers.iter().any(|layer| {
            layer.clips.iter().any(|clip| {
                let asset = clip.source.as_ref().and_then(|s| self.asset(&s.media_id));
                (clip.r#type == ClipType::Audio && asset.is_some())
                    || (clip.r#type == ClipType::Video && asset.is_some_and(|a| a.has_audio))
            })
        })
    }

    /// Whether the project is heard and never seen (#326, mobile `isSoundOnly`), so that Export
    /// makes a sound file of it: nothing is drawn, and some clip plays sound as the export mixes
    /// it. Worked out from the layers each time, never stored.
    pub fn is_sound_only(&self) -> bool {
        let drawn = |layer: &Layer| !layer.hidden && layer.clips.iter().any(|c| is_drawn(c));
        !self.layers.iter().any(drawn) && self.heard_clips().next().is_some()
    }

    /// The clips that add to the mix: on a layer that isn't muted, with a sound, not turned all
    /// the way down or held.
    pub fn heard_clips(&self) -> impl Iterator<Item = &Clip> {
        self.layers
            .iter()
            .filter(|layer| !layer.muted)
            .flat_map(|layer| layer.clips.iter().map(Arc::as_ref))
            .filter(|clip| self.is_heard(clip))
    }

    /// Whether Detach audio has a sound to take from `clip` (#349): a video that plays sound. One
    /// whose sound was detached already is at volume 0.
    pub fn can_detach_audio(&self, clip: &Clip) -> bool {
        clip.r#type == ClipType::Video && self.is_heard(clip)
    }

    /// Whether `clip` adds to the mix of a layer that isn't muted.
    fn is_heard(&self, clip: &Clip) -> bool {
        let Some(asset) = clip.source.as_ref().and_then(|s| self.asset(&s.media_id)) else {
            return false;
        };
        let sounds =
            clip.r#type == ClipType::Audio || (clip.r#type == ClipType::Video && asset.has_audio);
        sounds && clip.audio.volume > 0.0 && (clip.speed.rate > 0.0 || clip.speed.ramp.is_some())
    }

    /// The index of the layer with `layer_id`, or -1 (as Kotlin's `indexOfFirst`).
    pub fn layer_index_of(&self, layer_id: &str) -> i32 {
        self.layers
            .iter()
            .position(|l| l.id == layer_id)
            .map_or(-1, |i| i as i32)
    }

    pub fn asset(&self, id: &str) -> Option<&MediaAsset> {
        self.media.iter().find(|m| m.id == id)
    }

    /// The project with `picked`, just imported, among its media. Media it has already (the
    /// same content, so the same id) keeps its id and what describes it, and takes the picked
    /// file's link and name (#214): that file was opened a moment ago, so its link works, while
    /// the project's own may be gone. Every clip of it then plays again, as it was edited.
    ///
    /// One exception, the desktop's only (mobile's `withAsset` has none): a video or sound of
    /// length 0 takes the import's description when that has a length, as one of a file that says
    /// none was once imported without one (#448), or calls it a photo, as some photos were once
    /// read as videos (#398).
    pub fn with_asset(&self, picked: MediaAsset) -> Project {
        let Some(known) = self.asset(&picked.id) else {
            let mut p = self.clone();
            p.media.push(picked);
            return p;
        };
        let was_empty = known.kind != MediaKind::Photo && known.duration_us == 0;
        let read_anew = picked.duration_us > 0 || picked.kind == MediaKind::Photo;
        let described = if was_empty && read_anew {
            picked.clone()
        } else {
            known.clone()
        };
        let linked = MediaAsset {
            uri: picked.uri.clone(),
            display_name: if picked.display_name.is_empty() {
                known.display_name.clone()
            } else {
                picked.display_name.clone()
            },
            // The same content has the same size; a project from before #216 learns it now.
            size_bytes: if known.size_bytes > 0 {
                known.size_bytes
            } else {
                picked.size_bytes
            },
            taken_at_millis: if known.taken_at_millis > 0 {
                known.taken_at_millis
            } else {
                picked.taken_at_millis
            },
            ..described
        };
        if &linked == known {
            return self.clone();
        }
        let mut p = self.clone();
        for m in &mut p.media {
            if m.id == linked.id {
                *m = linked.clone();
            }
        }
        p
    }

    /// The layer and clip with `clip_id`.
    pub fn find_clip(&self, clip_id: &str) -> Option<(&Layer, &Clip)> {
        self.layers.iter().find_map(|layer| {
            layer
                .clips
                .iter()
                .find(|c| c.id == clip_id)
                .map(|c| (layer, &**c))
        })
    }
}

/// Whether `clip` puts something on the picture. An adjustment alone changes nothing that is
/// there. A caption counts whatever the export does with captions, so a captioned recording stays
/// a video.
fn is_drawn(clip: &Clip) -> bool {
    match clip.r#type {
        ClipType::Video
        | ClipType::Photo
        | ClipType::TextCard
        | ClipType::Text
        | ClipType::Caption => true,
        ClipType::Audio | ClipType::Adjustment => false,
    }
}

/// `items`, each shared on its own: the shape of [`Layer::clips`], [`Project::transcripts`] and
/// [`Project::links`].
pub fn shared<T>(items: impl IntoIterator<Item = T>) -> Vec<Arc<T>> {
    items.into_iter().map(Arc::new).collect()
}

/// A generic layer: any content can go on it, and every layer plays sound. Layers only have
/// hide, mute and lock; everything else belongs to clips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub locked: bool,
    /// Shared between the projects of the undo history, so that a step keeps only the clips its
    /// command changed: a command puts a new clip in place of the one it changes
    /// ([`Arc::make_mut`]) and leaves the others as they are.
    #[serde(default)]
    pub clips: Vec<Arc<Clip>>,
}

impl Layer {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            hidden: false,
            muted: false,
            locked: false,
            clips: Vec::new(),
        }
    }
}

/// An imported photo, video or sound, identified by a hash of its content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: String,
    pub uri: String,
    pub kind: MediaKind,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, rename = "durationUs")]
    pub duration_us: i64,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub rotation: i32,
    #[serde(default, rename = "hasAudio")]
    pub has_audio: bool,
    /// A voiceover recorded in Clipra (#41), kept in the app's own storage.
    #[serde(default)]
    pub recorded: bool,
    /// The file's size in bytes, kept at import so that a missing file can be described
    /// (#216); 0 when unknown.
    #[serde(default, rename = "sizeBytes")]
    pub size_bytes: i64,
    /// When the photo or video was taken (milliseconds since the epoch); 0 when unknown.
    #[serde(default, rename = "takenAtMillis")]
    pub taken_at_millis: i64,
}

impl MediaAsset {
    pub fn new(id: impl Into<String>, uri: impl Into<String>, kind: MediaKind) -> Self {
        Self {
            id: id.into(),
            uri: uri.into(),
            kind,
            display_name: String::new(),
            duration_us: 0,
            width: 0,
            height: 0,
            rotation: 0,
            has_audio: false,
            recorded: false,
            size_bytes: 0,
            taken_at_millis: 0,
        }
    }

    /// The picture's size as shown, after the video's rotation; zero when unknown.
    /// How long a photo lasts on the timeline when it is placed (mobile `PHOTO_DURATION_US`).
    pub const PHOTO_DURATION_US: i64 = 3_000_000;

    /// A new clip `id` of all of the media at `start_us` on the timeline (a photo for
    /// [`Self::PHOTO_DURATION_US`]), as the editor places an imported file (mobile `clipOf`).
    pub fn clip_at(&self, id: impl Into<String>, start_us: i64) -> Clip {
        let (r#type, duration, out_point) = match self.kind {
            MediaKind::Video => (ClipType::Video, self.duration_us, self.duration_us),
            MediaKind::Photo => (ClipType::Photo, Self::PHOTO_DURATION_US, 0),
            MediaKind::Audio => (ClipType::Audio, self.duration_us, self.duration_us),
        };
        let mut clip = Clip::new(id, r#type, start_us, duration);
        clip.source = Some(MediaRef::new(self.id.clone(), 0, out_point));
        clip
    }

    /// [`Self::clip_at`] in a project on `background` (#93): on Blur a video or photo shows
    /// whole (Fit), so the blurred fill shows around it; on a colour it covers the frame
    /// (Fill), as on mobile.
    pub fn clip_on(&self, id: impl Into<String>, start_us: i64, background: Background) -> Clip {
        let mut clip = self.clip_at(id, start_us);
        if background == Background::Blur && self.kind != MediaKind::Audio {
            clip.transform.value.fit = Fit::Fit;
        }
        clip
    }

    pub fn display_size(&self) -> Size {
        if self.rotation % 180 != 0 {
            Size::new(self.height, self.width)
        } else {
            Size::new(self.width, self.height)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Video,
    Photo,
    Audio,
}

/// Clips sharing a link group move and get cut together, such as a caption and its source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkGroup {
    pub id: String,
    #[serde(rename = "clipIds")]
    pub clip_ids: Vec<String>,
}

fn default_transition_duration() -> i64 {
    600_000
}

/// A transition on the cut at `cut_time_us` of a layer, centred on it (see `transitions`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    pub id: String,
    #[serde(rename = "layerId")]
    pub layer_id: String,
    #[serde(rename = "cutTimeUs")]
    pub cut_time_us: i64,
    pub r#type: String,
    #[serde(default = "default_transition_duration", rename = "durationUs")]
    pub duration_us: i64,
    #[serde(default)]
    pub easing: Easing,
}

impl Transition {
    pub fn new(
        id: impl Into<String>,
        layer_id: impl Into<String>,
        cut_time_us: i64,
        r#type: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            layer_id: layer_id.into(),
            cut_time_us,
            r#type: r#type.into(),
            duration_us: default_transition_duration(),
            easing: Easing::EaseInOut,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Easing {
    Linear,
    #[default]
    EaseInOut,
    EaseOut,
}

/// The words Whisper heard in a clip, for captions and edit by text (#44). Word times are in the
/// clip's media time (the time of `MediaRef`), so moving or trimming the clip keeps them right.
/// `language` is the ISO 639-1 code spoken (or "en" when translated to English).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    #[serde(rename = "clipId")]
    pub clip_id: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub words: Vec<Word>,
    /// The Whisper model that heard it, by model id.
    #[serde(default)]
    pub model: String,
    /// Whether Whisper detected `language` rather than being told it.
    #[serde(default)]
    pub detected: bool,
}

impl Transcript {
    pub fn new(clip_id: impl Into<String>, language: impl Into<String>, words: Vec<Word>) -> Self {
        Self {
            clip_id: clip_id.into(),
            language: language.into(),
            words,
            model: String::new(),
            detected: false,
        }
    }
}

fn default_true() -> bool {
    true
}

/// The Auto captions options (#44): highlight each word as it is spoken, leave filler words
/// out, and put the captions on a new layer at the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionOptions {
    #[serde(default = "default_true", rename = "highlightWords")]
    pub highlight_words: bool,
    #[serde(default, rename = "removeFillers")]
    pub remove_fillers: bool,
    #[serde(default = "default_true", rename = "newLayer")]
    pub new_layer: bool,
}

impl Default for CaptionOptions {
    fn default() -> Self {
        Self {
            highlight_words: true,
            remove_fillers: false,
            new_layer: true,
        }
    }
}

fn default_confidence() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    #[serde(rename = "startUs")]
    pub start_us: i64,
    #[serde(rename = "endUs")]
    pub end_us: i64,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub kind: WordKind,
}

impl Word {
    pub fn new(text: impl Into<String>, start_us: i64, end_us: i64) -> Self {
        Self {
            text: text.into(),
            start_us,
            end_us,
            confidence: 1.0,
            kind: WordKind::Word,
        }
    }

    pub fn with(
        text: impl Into<String>,
        start_us: i64,
        end_us: i64,
        confidence: f32,
        kind: WordKind,
    ) -> Self {
        Self {
            text: text.into(),
            start_us,
            end_us,
            confidence,
            kind,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WordKind {
    #[default]
    Word,
    Filler,
    Pause,
}
