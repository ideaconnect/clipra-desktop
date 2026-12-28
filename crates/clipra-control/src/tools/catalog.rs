//! Reading: the open project, one clip in full, the transcript as Edit by text sees it, and the
//! catalogs of what the editor offers (filters, transitions, animations, text styles, ...).

use clipra_ml::CaptionTranslator;
use clipra_model::animations::Animations;
use clipra_model::cube_lut::Luts;
use clipra_model::export::{CaptionMode, ExportExtra, ExportQuality, ExportSettings, VideoCodec};
use clipra_model::{
    BlendMode, CaptionPosition, CaptionStyle, CutChoices, Easing, Filters, LoudnessTargets,
    MaskShape, SpeedCurve, TextCuts, TextEffects, TextFonts, TextTemplates, Transitions,
    VoiceEngine,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{Args, Call, Effect, Outcome, Tool, ToolResult, boolean, one_of, schema, string};
use crate::describe::{self, BACKGROUNDS, FRAME_RATES, LAYOUTS, RATIOS, RESOLUTIONS};

const KINDS: [&str; 16] = [
    "filters",
    "transitions",
    "clip_animations",
    "text_animations",
    "text_templates",
    "text_effects",
    "fonts",
    "blend_modes",
    "luts",
    "mask_shapes",
    "speed",
    "captions",
    "audio",
    "easing",
    "formats",
    "export",
];

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "get_project",
            title: "Get project",
            description: "The open project: its format, its layers bottom up (L1 first, higher \
                layers cover lower ones) with their clips in time order, the media, transitions, \
                linked clips, captions and transcripts. Clips show what is set on them besides \
                the defaults; get_clip shows one in full. Times are microseconds on the timeline.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![], &[]),
            run: get_project,
        },
        Tool {
            name: "get_clip",
            title: "Get clip",
            description: "One clip in full, in the project file's format: transform (with \
                keyframes), opacity, blend, effects, mask, color grade, audio, text, caption, \
                animation, speed, stabilize, cutout. update_clip takes the same field names.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![("clip_id", string("The clip"))], &["clip_id"]),
            run: get_clip,
        },
        Tool {
            name: "get_transcript",
            title: "Get transcript",
            description: "What was said in the transcribed clips (made by auto_captions), as \
                Edit by text shows it: words, fillers and pauses in time order, each with an id \
                and its time on the timeline. edit_by_text cuts them by id. A clip with locked \
                true is on a locked layer, or its detached sound or video is, and edit_by_text \
                can't cut its words.",
            effect: Effect::Reads,
            network: false,
            schema: schema(
                vec![(
                    "include_pauses",
                    boolean("Include the pauses between words (default true)"),
                )],
                &[],
            ),
            run: get_transcript,
        },
        Tool {
            name: "list_catalog",
            title: "List catalog",
            description: "The ids the editor takes for one kind of thing: filters (also the \
                effect types), transitions, clip_animations, text_animations, text_templates, \
                text_effects, fonts, blend_modes, luts, mask_shapes, speed (ramps), captions \
                (styles, positions, languages), audio (voice engines, loudness targets), easing, \
                formats, export.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![("kind", one_of(&KINDS, "What to list"))], &["kind"]),
            run: list_catalog,
        },
    ]
}

fn get_project(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let view = call.host.view()?;
    let mut value = describe::project(&project);
    value["playhead_us"] = view.playhead_us.into();
    value["selection"] = view.selection.into();
    Ok(ToolResult::json(&value))
}

fn get_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?;
    let (layer, clip) = project
        .find_clip(id)
        .ok_or_else(|| format!("There is no clip {id:?}; get_project lists them."))?;
    let mut value = describe::to_json(clip);
    value["layerId"] = layer.id.clone().into();
    value["endUs"] = clip.end_us().into();
    Ok(ToolResult::json(&value))
}

fn get_transcript(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let pauses = args.bool_or("include_pauses", true);
    let sources = TextCuts::transcribed(&project);
    if sources.is_empty() {
        return Err("Nothing is transcribed yet: auto_captions transcribes the clips.".into());
    }
    let defaults = CutChoices::default();
    let clips: Vec<Value> = sources
        .iter()
        .map(|source| {
            let tokens: Vec<Value> = source
                .tokens
                .iter()
                .filter(|t| pauses || t.kind != clipra_model::text_cuts::TokenKind::Pause)
                .map(|t| {
                    let kind = match t.kind {
                        clipra_model::text_cuts::TokenKind::Word => "word",
                        clipra_model::text_cuts::TokenKind::Filler => "filler",
                        clipra_model::text_cuts::TokenKind::Pause => "pause",
                    };
                    json!({
                        "id": t.id,
                        "kind": kind,
                        "text": t.text,
                        "start_us": t.start_us,
                        "end_us": t.end_us,
                    })
                })
                .collect();
            let text: Vec<&str> = source
                .tokens
                .iter()
                .filter(|t| t.kind != clipra_model::text_cuts::TokenKind::Pause)
                .map(|t| t.text.as_str())
                .collect();
            json!({
                "clip_id": source.clip.id,
                "locked": source.locked,
                "start_us": source.clip.start_us,
                "end_us": source.clip.end_us(),
                "text": text.join(" "),
                "tokens": tokens,
            })
        })
        .collect();
    // The counts are of what edit_by_text would cut: not of the locked clips.
    let summary = TextCuts::summary(&TextCuts::sources(&project), &defaults);
    Ok(ToolResult::json(&json!({
        "clips": clips,
        "fillers": summary.fillers,
        "long_pauses": summary.long_pauses,
        "pause_threshold_us": defaults.threshold_us,
    })))
}

fn names<T: Serialize>(values: &[T]) -> Value {
    json!(values)
}

fn list_catalog(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let value = match args.str("kind")? {
        "filters" => json!({
            "looks": Filters::LOOKS,
            "stylized": Filters::STYLIZED,
            "default_strength": describe::to_json(&Filters::DEFAULT_STRENGTH),
            "note": "Each is also an effect type for add_effect; a clip's effect stack holds \
                each type once. mosaic takes the param \"size\" (a fraction of the shorter side).",
        }),
        "transitions" => json!({
            "basic": Transitions::BASIC,
            "motion": Transitions::MOTION,
            "stylized": Transitions::STYLIZED,
            "duration_us": {
                "default": Transitions::DEFAULT_DURATION_US,
                "min": Transitions::MIN_DURATION_US,
                "max": Transitions::MAX_DURATION_US,
            },
        }),
        "clip_animations" => json!({
            "enter": Animations::CLIP_IN,
            "exit": Animations::CLIP_OUT,
            "loop": Animations::CLIP_LOOP,
            "default_length_us": Animations::LENGTH_US,
        }),
        "text_animations" => json!({
            "enter": Animations::TEXT_IN,
            "exit": Animations::TEXT_OUT,
        }),
        "text_templates" => {
            // In the open project the Text card has the project's colour (#93).
            let templates = match call.host.project().ok().flatten() {
                Some(project) => TextTemplates::built_in_on(project.format.background),
                None => TextTemplates::built_in().to_vec(),
            };
            let templates: Vec<Value> = templates
                .iter()
                .map(|t| json!({"id": t.id, "spec": describe::to_json(&t.spec), "y": describe::to_json(&t.y)}))
                .collect();
            json!({ "templates": templates })
        }
        "text_effects" => json!({ "effects": TextEffects::ALL }),
        "fonts" => json!({
            "fonts": TextFonts::ALL,
            "note": "Variable fonts: weight 100 to 900; size is a fraction of the frame's \
                shorter side; colors are ARGB integers (0xFFFFFFFF is opaque white).",
        }),
        "blend_modes" => names(&[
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
        ]),
        "luts" => {
            let built_in: Vec<String> = Luts::BUILT_IN_NAMES
                .iter()
                .map(|n| format!("{}{n}", Luts::BUILT_IN))
                .collect();
            let imported: Vec<String> = std::fs::read_dir(call.host.engine().dirs.luts())
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.strip_suffix(".cube")
                        .map(|id| format!("{}{id}", Luts::IMPORTED))
                })
                .collect();
            json!({
                "built_in": built_in,
                "imported": imported,
                "note": "A LUT goes in a clip's color grade: update_clip with \
                    {\"color\": {\"lut\": \"builtin:teal_orange\", \"lutStrength\": 1.0}}.",
            })
        }
        "mask_shapes" => names(&[MaskShape::None, MaskShape::Rectangle, MaskShape::Oval]),
        "speed" => {
            let ramps: Vec<Value> = SpeedCurve::RAMPS
                .iter()
                .map(|(name, speeds)| json!({"ramp": name, "speeds": describe::to_json(speeds)}))
                .collect();
            json!({
                "constant_presets": SpeedCurve::CONSTANTS,
                "min": describe::to_json(&SpeedCurve::MIN_SPEED),
                "max": describe::to_json(&SpeedCurve::MAX_SPEED),
                "ramps": ramps,
                "custom": SpeedCurve::CUSTOM,
            })
        }
        "captions" => json!({
            "styles": [
                CaptionStyle::Clean,
                CaptionStyle::BoldPop,
                CaptionStyle::Boxed,
                CaptionStyle::Karaoke,
                CaptionStyle::Minimal,
            ],
            "positions": [CaptionPosition::Top, CaptionPosition::Middle, CaptionPosition::Bottom],
            "spoken_languages": "ISO 639-1 codes, or \"auto\"",
            "translation_languages": CaptionTranslator::languages(),
        }),
        "audio" => json!({
            "voice_engines": [VoiceEngine::DeepFilterNet, VoiceEngine::RnNoise],
            "loudness_targets_lufs": {
                "social": LoudnessTargets::SOCIAL,
                "podcast": LoudnessTargets::PODCAST,
                "broadcast": LoudnessTargets::BROADCAST,
            },
            "note": "Set through update_clip's audio: volume (1 is as recorded), fadeInUs, \
                fadeOutUs, loudnessTarget, noiseReduction (0..1), voiceCleanup {engine, \
                strength}, ducking, duckUnderSpeech, beats.",
        }),
        "easing" => names(&[Easing::Linear, Easing::EaseInOut, Easing::EaseOut]),
        "formats" => json!({
            "aspect_ratios": RATIOS,
            "resolutions": RESOLUTIONS,
            "frame_rates": FRAME_RATES,
            "layouts": LAYOUTS,
            "backgrounds": BACKGROUNDS,
        }),
        "export" => json!({
            "codecs": [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1],
            "qualities": [ExportQuality::Smaller, ExportQuality::Recommended, ExportQuality::High],
            "captions": [CaptionMode::BurnIn, CaptionMode::Srt, CaptionMode::Off],
            "extras": [ExportExtra::Captions, ExportExtra::Audio, ExportExtra::Cover, ExportExtra::Project],
            "resolutions": RESOLUTIONS,
            "frame_rates": FRAME_RATES,
            "sound_rates": ExportSettings::SOUND_RATES,
        }),
        other => return Err(format!("Unknown kind {other:?}.").into()),
    };
    Ok(ToolResult::json(&value))
}
