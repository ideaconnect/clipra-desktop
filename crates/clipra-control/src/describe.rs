//! Projects, clips and media as the tools show them: compact JSON with the ids an agent needs for
//! the next call, times in microseconds, and the project format's names for what it can change.
//! Also the names the tools take for a project's format ("16:9", "1080p").

use clipra_model::{
    AspectRatio, Background, BlendMode, Clip, ClipType, Format, FrameRate, Layout, MediaAsset,
    MediaKind, Project, Resolution, Transform,
};
use clipra_platform::uri_path;
use serde::Serialize;
use serde_json::{Map, Value, json};

/// `value` as JSON with its `f32`s written as they read (0.8, not 0.800000011920929): through
/// text, as the project file writes them.
pub fn to_json<T: Serialize + ?Sized>(value: &T) -> Value {
    serde_json::to_string(value)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

pub fn clip_type(t: ClipType) -> &'static str {
    match t {
        ClipType::Video => "video",
        ClipType::Photo => "photo",
        ClipType::TextCard => "text_card",
        ClipType::Text => "text",
        ClipType::Caption => "caption",
        ClipType::Audio => "audio",
        ClipType::Adjustment => "adjustment",
    }
}

pub fn media_kind(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Photo => "photo",
        MediaKind::Audio => "audio",
    }
}

// The names of a format's parts.

pub const RATIOS: [&str; 6] = ["9:16", "16:9", "1:1", "4:5", "4:3", "21:9"];
pub const RESOLUTIONS: [&str; 4] = ["720p", "1080p", "1440p", "2160p"];
pub const LAYOUTS: [&str; 5] = ["single", "split2", "split3", "grid2x2", "grid3x3"];
pub const BACKGROUNDS: [&str; 4] = ["black", "white", "yellow", "blur"];
pub const FRAME_RATES: [i64; 5] = [24, 25, 30, 50, 60];

pub fn ratio_name(ratio: AspectRatio) -> String {
    ratio.label()
}

pub fn parse_ratio(name: &str) -> Option<AspectRatio> {
    AspectRatio::ALL.into_iter().find(|r| r.label() == name)
}

pub fn resolution_name(resolution: Resolution) -> String {
    format!("{}p", resolution.short_side())
}

pub fn parse_resolution(name: &str) -> Option<Resolution> {
    let name = name.to_ascii_lowercase();
    Resolution::ALL
        .into_iter()
        .find(|r| name == resolution_name(*r) || name == r.label().to_ascii_lowercase())
}

pub fn parse_frame_rate(fps: i64) -> Option<FrameRate> {
    FrameRate::ALL
        .into_iter()
        .find(|f| i64::from(f.fps()) == fps)
}

pub fn layout_name(layout: Layout) -> &'static str {
    match layout {
        Layout::Single => "single",
        Layout::Split2 => "split2",
        Layout::Split3 => "split3",
        Layout::Grid2x2 => "grid2x2",
        Layout::Grid3x3 => "grid3x3",
    }
}

pub fn parse_layout(name: &str) -> Option<Layout> {
    Layout::ALL.into_iter().find(|l| layout_name(*l) == name)
}

pub fn background_name(background: Background) -> &'static str {
    match background {
        Background::Black => "black",
        Background::White => "white",
        Background::Yellow => "yellow",
        Background::Blur => "blur",
    }
}

pub fn parse_background(name: &str) -> Option<Background> {
    [
        Background::Black,
        Background::White,
        Background::Yellow,
        Background::Blur,
    ]
    .into_iter()
    .find(|b| background_name(*b) == name)
}

pub fn format(format: &Format) -> Value {
    let size = format.output_size();
    json!({
        "aspect_ratio": ratio_name(format.ratio),
        "resolution": resolution_name(format.resolution),
        "frame_rate": format.frame_rate.fps(),
        "layout": layout_name(format.layout),
        "background": background_name(format.background),
        "output": {"width": size.width, "height": size.height},
    })
}

/// Whether the media's file is gone (its clips show as missing).
pub fn is_missing(asset: &MediaAsset) -> bool {
    uri_path(&asset.uri).is_none_or(|p| !p.exists())
}

pub fn media(asset: &MediaAsset) -> Value {
    let mut value = json!({
        "media_id": asset.id,
        "kind": media_kind(asset.kind),
        "name": asset.display_name,
        "has_audio": asset.has_audio,
    });
    let map = value.as_object_mut().expect("an object");
    if let Some(path) = uri_path(&asset.uri) {
        map.insert("path".into(), path.to_string_lossy().into());
    }
    if asset.kind != MediaKind::Photo {
        map.insert("duration_us".into(), asset.duration_us.into());
    }
    if asset.kind != MediaKind::Audio {
        let size = asset.display_size();
        map.insert("width".into(), size.width.into());
        map.insert("height".into(), size.height.into());
    }
    if asset.recorded {
        map.insert("voiceover".into(), true.into());
    }
    if is_missing(asset) {
        map.insert("missing".into(), true.into());
    }
    value
}

/// A project in a few lines: what `status` and the project lists show.
pub fn project_brief(project: &Project) -> Value {
    json!({
        "project_id": project.id,
        "name": project.name,
        "format": format(&project.format),
        "duration_us": project.duration_us(),
        "layer_count": project.layers.len(),
        "clip_count": project.layers.iter().map(|l| l.clips.len()).sum::<usize>(),
        "media_count": project.media.len(),
    })
}

/// The whole project: layers bottom up (L1 first) with their clips, the media, transitions,
/// links and captions.
pub fn project(project: &Project) -> Value {
    let mut value = project_brief(project);
    let map = value.as_object_mut().expect("an object");
    map.remove("layer_count");
    map.remove("media_count");
    let layers: Vec<Value> = project
        .layers
        .iter()
        .enumerate()
        .map(|(i, layer)| {
            json!({
                "layer_id": layer.id,
                "name": format!("L{}", i + 1),
                "hidden": layer.hidden,
                "muted": layer.muted,
                "locked": layer.locked,
                "clips": layer.clips.iter().map(|c| clip(project, c)).collect::<Vec<_>>(),
            })
        })
        .collect();
    map.insert("layers".into(), layers.into());
    map.insert(
        "media".into(),
        project.media.iter().map(media).collect::<Vec<_>>().into(),
    );
    if !project.transitions.is_empty() {
        let transitions: Vec<Value> = project
            .transitions
            .iter()
            .map(|t| {
                json!({
                    "transition_id": t.id,
                    "type": t.r#type,
                    "layer_id": t.layer_id,
                    "cut_time_us": t.cut_time_us,
                    "duration_us": t.duration_us,
                })
            })
            .collect();
        map.insert("transitions".into(), transitions.into());
    }
    if !project.links.is_empty() {
        let links: Vec<&Vec<String>> = project.links.iter().map(|g| &g.clip_ids).collect();
        map.insert("linked_clips".into(), json!(links));
    }
    let originals = project.original_captions();
    if !originals.is_empty() {
        map.insert(
            "captions".into(),
            json!({
                "count": originals.len(),
                "spoken_language": project.spoken_caption_language(),
                "translations": project.translated_caption_languages(),
                "shown_language": project.shown_caption_language(),
            }),
        );
    }
    if !project.transcripts.is_empty() {
        let transcripts: Vec<Value> = project
            .transcripts
            .iter()
            .map(|t| json!({"clip_id": t.clip_id, "language": t.language, "words": t.words.len()}))
            .collect();
        map.insert("transcripts".into(), transcripts.into());
    }
    value
}

/// A clip in one line of JSON: what it is, where, and what is set on it besides the defaults.
pub fn clip(project: &Project, clip: &Clip) -> Value {
    let mut map = Map::new();
    map.insert("clip_id".into(), clip.id.clone().into());
    map.insert("type".into(), clip_type(clip.r#type).into());
    map.insert("start_us".into(), clip.start_us.into());
    map.insert("duration_us".into(), clip.duration_us.into());
    map.insert("end_us".into(), clip.end_us().into());
    if let Some(source) = &clip.source {
        map.insert("media_id".into(), source.media_id.clone().into());
        if let Some(asset) = project.asset(&source.media_id) {
            map.insert("media_name".into(), asset.display_name.clone().into());
        }
        map.insert("in_us".into(), source.in_point_us.into());
        map.insert("out_us".into(), source.out_point_us.into());
    }
    if let Some(text) = &clip.text {
        map.insert("text".into(), text.text.clone().into());
    }
    if let Some(caption) = &clip.caption {
        map.insert("caption".into(), caption.text().into());
        if !caption.language.is_empty() {
            map.insert("language".into(), caption.language.clone().into());
        }
    }
    if clip.speed.rate != 1.0 {
        map.insert("speed".into(), clip.speed.rate.into());
    }
    if clip.speed.reverse {
        map.insert("reverse".into(), true.into());
    }
    if let Some(ramp) = &clip.speed.ramp {
        map.insert("speed_ramp".into(), ramp.clone().into());
    }
    let audio = &clip.audio;
    if audio.volume != 1.0 {
        map.insert("volume".into(), to_json(&audio.volume));
    }
    if audio.fade_in_us > 0 {
        map.insert("fade_in_us".into(), audio.fade_in_us.into());
    }
    if audio.fade_out_us > 0 {
        map.insert("fade_out_us".into(), audio.fade_out_us.into());
    }
    if let Some(cleanup) = &audio.voice_cleanup {
        map.insert("voice_cleanup".into(), to_json(cleanup));
    }
    if let Some(noise) = audio.noise_reduction {
        map.insert("noise_reduction".into(), to_json(&noise));
    }
    if let Some(target) = audio.loudness_target {
        map.insert("loudness_target".into(), target.into());
    }
    if !clip.effects.is_empty() {
        let effects: Vec<Value> = clip
            .effects
            .iter()
            .map(|e| {
                let mut effect = json!({"type": e.r#type, "strength": to_json(&e.strength)});
                if !e.enabled {
                    effect["enabled"] = false.into();
                }
                if !e.params.is_empty() {
                    effect["params"] = to_json(&e.params);
                }
                effect
            })
            .collect();
        map.insert("effects".into(), effects.into());
    }
    if clip.color.is_some() {
        map.insert("color_graded".into(), true.into());
    }
    if clip.transform.value != Transform::default() {
        map.insert("transform".into(), to_json(&clip.transform.value));
    }
    let keyframes = clip.keyframe_times().len();
    if keyframes > 0 {
        map.insert("keyframes".into(), keyframes.into());
    }
    if clip.opacity.value != 1.0 {
        map.insert("opacity".into(), to_json(&clip.opacity.value));
    }
    if clip.blend != BlendMode::Normal {
        map.insert("blend".into(), json!(clip.blend));
    }
    if let Some(animation) = clip.animation.as_ref().filter(|a| !a.is_empty()) {
        map.insert("animation".into(), json!(animation));
    }
    if let Some(mask) = &clip.mask {
        map.insert("mask".into(), json!(mask.shape));
    }
    if clip.cutout.is_some() {
        map.insert("cutout".into(), true.into());
    }
    if let Some(stabilize) = &clip.stabilize {
        map.insert("stabilize".into(), stabilize.strength.into());
    }
    if let Some(cell) = clip.cell {
        map.insert("cell".into(), cell.into());
    }
    let partners = project.linked_partners(&clip.id);
    if !partners.is_empty() {
        map.insert("linked_with".into(), partners.into());
    }
    if let Some(cut) = project.cut_after(&clip.id)
        && let Some(t) = project.transition_on(&cut)
    {
        map.insert(
            "transition_out".into(),
            json!({"type": t.r#type, "duration_us": t.duration_us}),
        );
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_names_go_both_ways() {
        for name in RATIOS {
            assert_eq!(ratio_name(parse_ratio(name).unwrap()), name);
        }
        for name in RESOLUTIONS {
            assert_eq!(resolution_name(parse_resolution(name).unwrap()), name);
        }
        assert_eq!(parse_resolution("4K"), Some(Resolution::Uhd));
        assert_eq!(parse_resolution("fhd"), Some(Resolution::Fhd));
        for name in LAYOUTS {
            assert_eq!(layout_name(parse_layout(name).unwrap()), name);
        }
        for name in BACKGROUNDS {
            assert_eq!(background_name(parse_background(name).unwrap()), name);
        }
        for fps in FRAME_RATES {
            assert_eq!(i64::from(parse_frame_rate(fps).unwrap().fps()), fps);
        }
        assert_eq!(parse_frame_rate(29), None);
    }
}
