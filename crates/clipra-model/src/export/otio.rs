//! The project as an OpenTimelineIO timeline (#59), so another editor can carry on with it. Each
//! layer becomes a video track with its pictures and, when it plays sound, an audio track; L1 is
//! at the bottom of the stack, as in Clipra. Clips sit at their places with gaps between them, in
//! frames at the project's rate. Media clips point at their original files; text, captions and
//! adjustment clips have no file, so they keep what they are in their metadata. Transitions sit
//! between the clips they join; speed is a LinearTimeWarp.

use std::sync::Arc;

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

use crate::clip::{Clip, ClipType};
use crate::project::{Layer, MediaKind, Project};

pub struct Otio;

/// Transitions other editors know as a dissolve.
const DISSOLVES: [&str; 1] = ["dissolve"];

impl Otio {
    pub fn write(project: &Project) -> String {
        // As the render plays them: a project saved by an older version may have longer ones.
        let project = &project.clone().with_transitions_fitted();
        let rate = project.format.frame_rate.fps() as f64;
        let writer = Writer { project, rate };
        let tracks: Vec<Json> = project
            .layers
            .iter()
            .flat_map(|layer| [writer.video_track(layer), writer.audio_track(layer)])
            .flatten()
            .collect();
        let size = project.format.output_size();
        let mut timeline = Object::schema("Timeline.1");
        timeline.put("name", project.name.as_str());
        timeline.put("global_start_time", writer.time(0));
        timeline.put(
            "metadata",
            clipra(|o| {
                o.put("width", size.width);
                o.put("height", size.height);
                o.put("ratio", project.format.ratio.label());
            }),
        );
        let mut stack = Object::schema("Stack.1");
        stack.item("tracks", true, Vec::new());
        stack.put("metadata", Object::new());
        stack.put("source_range", Json::Null);
        stack.put("children", Json::Array(tracks));
        timeline.put("tracks", stack);
        pretty(&Json::Object(timeline))
    }
}

struct Writer<'a> {
    project: &'a Project,
    rate: f64,
}

impl Writer<'_> {
    fn time(&self, us: i64) -> Object {
        let mut time = Object::schema("RationalTime.1");
        time.put("rate", self.rate);
        time.put("value", us as f64 * self.rate / 1_000_000.0);
        time
    }

    fn range(&self, start_us: i64, duration_us: i64) -> Object {
        let mut range = Object::schema("TimeRange.1");
        range.put("start_time", self.time(start_us));
        range.put("duration", self.time(duration_us));
        range
    }

    /// The layer's pictures; `None` when it has only sound.
    fn video_track(&self, layer: &Layer) -> Option<Json> {
        let clips: Vec<&Clip> = layer
            .clips
            .iter()
            .filter(|c| c.r#type != ClipType::Audio)
            .map(Arc::as_ref)
            .collect();
        if clips.is_empty() {
            return None;
        }
        Some(self.track(layer, "Video", clips, !layer.hidden, true))
    }

    /// The layer's sound: its audio clips and the sound of its videos; `None` when silent.
    fn audio_track(&self, layer: &Layer) -> Option<Json> {
        let clips: Vec<&Clip> = layer
            .clips
            .iter()
            .filter(|clip| {
                let asset = clip
                    .source
                    .as_ref()
                    .and_then(|s| self.project.asset(&s.media_id));
                (clip.r#type == ClipType::Audio && asset.is_some())
                    || (clip.r#type == ClipType::Video && asset.is_some_and(|a| a.has_audio))
            })
            .map(Arc::as_ref)
            .collect();
        if clips.is_empty() {
            return None;
        }
        Some(self.track(layer, "Audio", clips, !layer.muted, false))
    }

    fn track(
        &self,
        layer: &Layer,
        kind: &str,
        mut clips: Vec<&Clip>,
        enabled: bool,
        transitions: bool,
    ) -> Json {
        clips.sort_by_key(|c| c.start_us);
        let mut children = Vec::new();
        let mut at_us = 0i64;
        let mut previous: Option<&Clip> = None;
        for clip in clips {
            if clip.start_us > at_us {
                children.push(Json::Object(self.gap(clip.start_us - at_us)));
            } else if transitions
                && previous.is_some()
                && clip.start_us == at_us
                && let Some(transition) = self.transition_at(layer, at_us)
            {
                children.push(Json::Object(transition));
            }
            children.push(Json::Object(self.clip(clip, kind == "Audio")));
            at_us = at_us.max(clip.end_us());
            previous = Some(clip);
        }
        // Named as Clipra shows it: L1 at the bottom.
        let index = self
            .project
            .layers
            .iter()
            .position(|l| l == layer)
            .map_or(0, |i| i + 1);
        let mut track = Object::schema("Track.1");
        track.item(&format!("L{index}"), enabled, Vec::new());
        track.put("source_range", Json::Null);
        track.put("kind", kind);
        track.put(
            "metadata",
            clipra(|o| {
                o.put("layer", layer.id.as_str());
                o.put("locked", layer.locked);
            }),
        );
        track.put("children", Json::Array(children));
        Json::Object(track)
    }

    fn gap(&self, duration_us: i64) -> Object {
        let mut gap = Object::schema("Gap.1");
        gap.item("", true, Vec::new());
        gap.put("metadata", Object::new());
        gap.put("source_range", self.range(0, duration_us));
        gap
    }

    fn transition_at(&self, layer: &Layer, cut_us: i64) -> Option<Object> {
        let transition = self
            .project
            .transitions
            .iter()
            .find(|t| t.layer_id == layer.id && t.cut_time_us == cut_us)?;
        let half = transition.duration_us / 2;
        let mut object = Object::schema("Transition.1");
        object.put("name", transition.r#type.as_str());
        object.put(
            "transition_type",
            if DISSOLVES.contains(&transition.r#type.as_str()) {
                "SMPTE_Dissolve"
            } else {
                "Custom_Transition"
            },
        );
        object.put("in_offset", self.time(half));
        object.put("out_offset", self.time(transition.duration_us - half));
        object.put(
            "metadata",
            clipra(|o| o.put("type", transition.r#type.as_str())),
        );
        Some(object)
    }

    fn clip(&self, clip: &Clip, sound: bool) -> Object {
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| self.project.asset(&s.media_id));
        let name = if clip.r#type == ClipType::Adjustment {
            "Adjustment".to_string()
        } else if let Some(text) = &clip.text {
            text.text.clone()
        } else if let Some(caption) = &clip.caption {
            caption.text()
        } else if let Some(asset) = asset {
            if asset.display_name.is_empty() {
                substring_after_last(&asset.uri, '/').to_string()
            } else {
                asset.display_name.clone()
            }
        } else {
            type_name(clip.r#type).to_string()
        };
        let reference = match asset {
            Some(asset) => {
                let mut reference = Object::schema("ExternalReference.1");
                reference.put("name", asset.display_name.as_str());
                reference.put("metadata", Object::new());
                reference.put("target_url", url(&asset.uri));
                reference.put(
                    "available_range",
                    if asset.kind != MediaKind::Photo && asset.duration_us > 0 {
                        Json::Object(self.range(0, asset.duration_us))
                    } else {
                        Json::Null
                    },
                );
                reference
            }
            None => {
                let mut reference = Object::schema("MissingReference.1");
                reference.put("name", name.as_str());
                reference.put("metadata", Object::new());
                reference.put("available_range", Json::Null);
                reference
            }
        };
        let speed = &clip.speed;
        let warp = if speed.rate != 1.0 || speed.reverse {
            let mut warp = Object::schema("LinearTimeWarp.1");
            warp.put("name", "");
            warp.put("metadata", Object::new());
            warp.put("effect_name", "LinearTimeWarp");
            warp.put(
                "time_scalar",
                if speed.reverse {
                    -speed.rate
                } else {
                    speed.rate
                },
            );
            vec![Json::Object(warp)]
        } else {
            Vec::new()
        };
        let mut object = Object::schema("Clip.1");
        object.item(&name, !sound || clip.audio.volume > 0.0, warp);
        object.put(
            "source_range",
            self.range(
                clip.source.as_ref().map_or(0, |s| s.in_point_us),
                clip.duration_us,
            ),
        );
        object.put("media_reference", reference);
        object.put(
            "metadata",
            clipra(|o| {
                o.put("id", clip.id.as_str());
                o.put("type", type_name(clip.r#type));
                if let Some(text) = &clip.text {
                    o.put("text", text.text.as_str());
                }
                if let Some(caption) = &clip.caption {
                    o.put("text", caption.text());
                }
                if let Some(ramp) = &speed.ramp {
                    o.put("speed_ramp", ramp.as_str());
                }
            }),
        );
        object
    }
}

/// The clip type's name, as Kotlin's `enum.name` gives it.
fn type_name(r#type: ClipType) -> &'static str {
    match r#type {
        ClipType::Video => "Video",
        ClipType::Photo => "Photo",
        ClipType::TextCard => "TextCard",
        ClipType::Text => "Text",
        ClipType::Caption => "Caption",
        ClipType::Audio => "Audio",
        ClipType::Adjustment => "Adjustment",
    }
}

/// Kotlin's `substringAfterLast(delimiter)`: the whole text when it has no `delimiter`.
fn substring_after_last(text: &str, delimiter: char) -> &str {
    text.rsplit_once(delimiter).map_or(text, |(_, after)| after)
}

/// A content URI as it is; a path in the app's storage as a file URL.
fn url(uri: &str) -> String {
    if uri.contains("://") {
        return uri.to_string();
    }
    let parts: Vec<String> = uri.split('/').map(url_encode).collect();
    format!("file://{}", parts.join("/"))
}

/// Java's `URLEncoder.encode(part, "UTF-8")` with `+` for a space replaced by `%20`.
fn url_encode(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    for byte in part.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `{"clipra": {...}}`, the metadata Clipra keeps on an item.
fn clipra(values: impl FnOnce(&mut Object)) -> Object {
    let mut inner = Object::new();
    values(&mut inner);
    let mut metadata = Object::new();
    metadata.put("clipra", inner);
    metadata
}

/// Pretty JSON with four-space indents, as kotlinx.serialization's `prettyPrint` writes it.
fn pretty(value: &Json) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    value
        .serialize(&mut serializer)
        .expect("a timeline always serializes");
    String::from_utf8(out).expect("JSON is UTF-8")
}

/// A JSON value whose objects keep their keys in the order they were put, as kotlinx's
/// `buildJsonObject` does (serde_json's own map sorts them).
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Object),
}

struct Object(Vec<(String, Json)>);

impl Object {
    fn new() -> Self {
        Object(Vec::new())
    }

    /// An object of the OTIO schema `name`.
    fn schema(name: &str) -> Self {
        let mut object = Object::new();
        object.put("OTIO_SCHEMA", name);
        object
    }

    /// Sets `key`; a key put again keeps its place and takes the new value.
    fn put(&mut self, key: &str, value: impl Into<Json>) {
        let value = value.into();
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    /// What every item in a timeline has: its name, whether it plays, effects and markers.
    fn item(&mut self, name: &str, enabled: bool, effects: Vec<Json>) {
        self.put("name", name);
        self.put("enabled", enabled);
        self.put("effects", Json::Array(effects));
        self.put("markers", Json::Array(Vec::new()));
    }
}

impl From<bool> for Json {
    fn from(value: bool) -> Self {
        Json::Bool(value)
    }
}

impl From<i32> for Json {
    fn from(value: i32) -> Self {
        Json::Int(value as i64)
    }
}

impl From<f64> for Json {
    fn from(value: f64) -> Self {
        Json::Number(value)
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Self {
        Json::String(value.to_string())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Self {
        Json::String(value)
    }
}

impl From<Object> for Json {
    fn from(value: Object) -> Self {
        Json::Object(value)
    }
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Null => serializer.serialize_unit(),
            Json::Bool(b) => serializer.serialize_bool(*b),
            Json::Int(n) => serializer.serialize_i64(*n),
            Json::Number(n) => serializer.serialize_f64(*n),
            Json::String(s) => serializer.serialize_str(s),
            Json::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Json::Object(object) => object.serialize(serializer),
        }
    }
}

impl Serialize for Object {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}
