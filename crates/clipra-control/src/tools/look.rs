//! How clips look and sound: one tool for every setting of the inspector (`update_clip`), and
//! the filters, effect stack, transitions, adjustment clips and text.
//!
//! `update_clip` takes a JSON merge patch (RFC 7396) over the clip's fields as the project file
//! names them (`get_clip` shows them). Each field changes through the command the inspector's
//! own control applies (`SetTransform`, `SetAudio`, `SetText`, ...), so their rules hold: text
//! with a background colour becomes a card, a transform at a time sets the keyframe there.

use clipra_model::animations::Animations;
use clipra_model::cube_lut::Luts;
use clipra_model::{
    AddAdjustment, AddEffect, AddText, AllOf, Animation, ApplyFilterToAll, ApplyTextTemplate,
    ApplyTransitionToAll, AudioSettings, BlendMode, Clip, ClipType, ColorGrade, Easing,
    EditCommand, EditRejected, Effect as ClipEffect, Filters, Keyframed, Mask, PasteEffects,
    Project, Reason, RemoveEffect, SetAnimation, SetAudio, SetBlend, SetColor, SetCutout,
    SetFilter, SetMask, SetStabilize, SetText, SetTransform, SetTransition, Stabilization,
    TextEffects, TextFonts, TextSpec, TextTemplate, TextTemplates, Transform, Transitions,
    random_id,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{
    Args, Call, Effect, Outcome, Tool, ToolError, ToolResult, boolean, integer, number, object,
    one_of, schema, string, time, wait_argument, wait_seconds,
};
use crate::describe;
use crate::jobs::JobEnd;

/// The fields `update_clip` changes, in the order it applies them. Stabilize, Cutout and
/// Follow face need an analysis first and have tools of their own.
const FIELDS: [&str; 9] = [
    "transform",
    "opacity",
    "blend",
    "effects",
    "mask",
    "color",
    "audio",
    "text",
    "animation",
];

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "update_clip",
            title: "Update clip",
            description: "Changes how a clip looks and sounds: a JSON merge patch over its \
                fields as get_clip shows them (camelCase, as in the project file). Fields: \
                transform {x, y (from the frame's middle, in frames), scale, rotation (degrees), \
                cropLeft/Top/Right/Bottom, flipHorizontal, flipVertical, fit (Fill, Fit)}, \
                opacity (0..1), blend (list_catalog blend_modes), effects (the whole stack, \
                [{type, strength, enabled, params}]), mask, color {exposure, contrast, \
                saturation, temperature, tint, vignette, hsl, lut, lutStrength}, audio {volume, \
                fadeInUs, fadeOutUs, loudnessTarget, noiseReduction, voiceCleanup, ducking, \
                duckUnderSpeech, beats}, text {text, font, weight, size, color, background, \
                align, effect}, animation {enter, exit, loop, enterUs, exitUs}. null removes \
                mask, color or animation (stabilize, cutout and follow_face, which makes the \
                mask follow a face, have tools of their own). \
                With at_us, transform and opacity set the keyframe at that time; give \
                {\"value\": ..., \"keyframes\": [{timeUs, value, easing}]} to set the keyframes \
                themselves (times from the clip's start). One undo step.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    (
                        "changes",
                        object("The merge patch: field names and their new values"),
                    ),
                    (
                        "at_us",
                        time("For transform and opacity: the keyframe at this timeline time"),
                    ),
                ],
                &["clip_id", "changes"],
            ),
            run: update_clip,
        },
        Tool {
            name: "set_filter",
            title: "Set filter",
            description: "Puts a filter on a picture clip (the first of its effect stack, as \
                the Filters board does), or takes it off with \"none\". With all, on every \
                picture clip of the project.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip (not with all)")),
                    (
                        "filter",
                        string("A filter id (list_catalog filters), or \"none\""),
                    ),
                    ("strength", number("0 to 1 (default 0.8)")),
                    ("all", boolean("Every picture clip of the project")),
                ],
                &["filter"],
            ),
            run: set_filter,
        },
        Tool {
            name: "add_effect",
            title: "Add effect",
            description: "Adds an effect on top of a picture clip's effect stack (each type \
                once), so it applies last. The types are the filters' ids.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    ("effect", string("An effect type (list_catalog filters)")),
                ],
                &["clip_id", "effect"],
            ),
            run: add_effect,
        },
        Tool {
            name: "remove_effect",
            title: "Remove effect",
            description: "Takes an effect off a clip's stack.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip")),
                    ("effect", string("The effect type to take off")),
                ],
                &["clip_id", "effect"],
            ),
            run: remove_effect,
        },
        Tool {
            name: "set_transition",
            title: "Set transition",
            description: "Puts a transition on the cut after a clip (where it meets the next \
                clip on its layer; sound, captions and adjustment clips take none), or takes it \
                off with \"none\". With all, on every cut. Half of a transition plays in each \
                clip, so it can come out shorter than duration_us, and setting one can shorten \
                the one at a clip's other end. get_project has the lengths.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The clip before the cut (not with all)")),
                    (
                        "transition",
                        string("A transition id (list_catalog transitions), or \"none\""),
                    ),
                    ("duration_us", integer("100000 to 2000000 (default 600000)")),
                    (
                        "easing",
                        one_of(&["Linear", "EaseInOut", "EaseOut"], "Default EaseInOut"),
                    ),
                    ("all", boolean("Every cut of the project")),
                ],
                &["transition"],
            ),
            run: set_transition,
        },
        Tool {
            name: "add_adjustment",
            title: "Add adjustment clip",
            description: "Adds an adjustment clip on a new layer on top: its filters, effects \
                and color grade apply to everything under it for its time.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("start_us", time("Where it starts (default: the playhead)")),
                    (
                        "duration_us",
                        integer("How long it lasts (default 5000000)"),
                    ),
                ],
                &[],
            ),
            run: add_adjustment,
        },
        Tool {
            name: "add_text",
            title: "Add text",
            description: "Adds text over the video (on the first free layer above the \
                pictures), or a full-frame text card when it has a background colour. Starts \
                from a template's look (list_catalog text_templates, default title); style \
                overrides its fields (font, weight, size, color, background, align, effect).",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("text", string("The words")),
                    ("start_us", time("Where it starts (default: the playhead)")),
                    (
                        "duration_us",
                        integer("How long it shows (default 3000000)"),
                    ),
                    ("template", string("A template id (default title)")),
                    ("style", object("TextSpec fields over the template's")),
                    ("x", number("Horizontal place, from the frame's middle")),
                    ("y", number("Vertical place, from the frame's middle")),
                ],
                &["text"],
            ),
            run: add_text,
        },
        Tool {
            name: "stabilize",
            title: "Stabilize",
            description: "Steadies a shaky video clip: its camera motion is analysed once per \
                media (on the GPU, a while for long media), then the clip is smoothed and \
                cropped by strength. off takes it away. Runs as a job.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("A video clip")),
                    ("strength", integer("0 to 100 (default 50)")),
                    ("off", boolean("Take stabilization off")),
                    ("wait_seconds", wait_argument()),
                ],
                &["clip_id"],
            ),
            run: stabilize,
        },
        Tool {
            name: "cutout",
            title: "Cutout",
            description: "Takes a picture clip's background away. person: on-device AI finds \
                the people in every frame (made once per media, as a job). chroma_key: a colour \
                is keyed out (a green screen). off: back to the whole picture. behind says what \
                shows instead: LayerBelow, Blur, Clear or Color.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("A video or photo clip")),
                    (
                        "mode",
                        one_of(&["person", "chroma_key", "off"], "What to take away"),
                    ),
                    (
                        "behind",
                        one_of(
                            &["LayerBelow", "Blur", "Clear", "Color"],
                            "Default LayerBelow",
                        ),
                    ),
                    ("color", integer("ARGB, for behind Color")),
                    ("edge_refine", number("person: 0 to 1 (default 0.4)")),
                    ("hair_detail", number("person: 0 to 1 (default 0.7)")),
                    (
                        "key_color",
                        integer("chroma_key: the ARGB colour to key out (default green)"),
                    ),
                    ("similarity", number("chroma_key: 0 to 1")),
                    ("smoothness", number("chroma_key: 0 to 1")),
                    ("spill", number("chroma_key: 0 to 1")),
                    ("wait_seconds", wait_argument()),
                ],
                &["clip_id", "mode"],
            ),
            run: cutout,
        },
        Tool {
            name: "apply_text_template",
            title: "Apply text template",
            description: "Gives a text clip a template's look, keeping its words.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("A text clip")),
                    (
                        "template",
                        string("A template id (list_catalog text_templates)"),
                    ),
                ],
                &["clip_id", "template"],
            ),
            run: apply_text_template,
        },
    ]
}

/// RFC 7396: `patch` merged into `target`.
fn merge(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    let map = target.as_object_mut().expect("an object");
    for (key, value) in patch {
        if value.is_null() {
            map.remove(key);
        } else {
            merge(map.entry(key.clone()).or_insert(Value::Null), value);
        }
    }
}

/// `current` with `patch` merged in, read back as a `T`.
fn patched<T: Serialize + DeserializeOwned>(
    field: &str,
    current: &T,
    patch: &Value,
) -> Result<T, ToolError> {
    let mut value = serde_json::to_value(current).map_err(|e| e.to_string())?;
    merge(&mut value, patch);
    serde_json::from_value(value).map_err(|e| {
        format!("{field}: {e}. get_clip shows the field names and values it takes.").into()
    })
}

/// The patch for an optional field: `None` to remove it, else the merged value (from the
/// default when the clip has none).
fn patched_option<T: Serialize + DeserializeOwned + Default + Clone>(
    field: &str,
    current: Option<&T>,
    patch: &Value,
) -> Result<Option<T>, ToolError> {
    if patch.is_null() {
        return Ok(None);
    }
    patched(field, &current.cloned().unwrap_or_default(), patch).map(Some)
}

/// Whether a patch of a keyframed value speaks of the keyframes themselves.
fn keyframed_patch(patch: &Value) -> bool {
    patch
        .as_object()
        .is_some_and(|m| m.contains_key("keyframes") || m.contains_key("value"))
}

/// Sets a clip's transform or opacity with their keyframes, checked to lie within the clip.
struct SetKeyframed {
    clip_id: String,
    transform: Option<Keyframed<Transform>>,
    opacity: Option<Keyframed<f32>>,
}

impl EditCommand for SetKeyframed {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let (layer, clip) = project.clip_with_layer(&self.clip_id)?;
        layer.require_unlocked()?;
        let within = |times: Vec<i64>| times.iter().all(|t| (0..=clip.duration_us).contains(t));
        let mut updated = clip.clone();
        if let Some(mut transform) = self.transform.clone() {
            if !within(transform.keyframes.iter().map(|k| k.time_us).collect()) {
                return Err(EditRejected::with_message(
                    Reason::OutOfRange,
                    "keyframe times are from the clip's start, within the clip",
                ));
            }
            transform.keyframes.sort_by_key(|k| k.time_us);
            updated.transform = transform;
        }
        if let Some(mut opacity) = self.opacity.clone() {
            if !within(opacity.keyframes.iter().map(|k| k.time_us).collect()) {
                return Err(EditRejected::with_message(
                    Reason::OutOfRange,
                    "keyframe times are from the clip's start, within the clip",
                ));
            }
            opacity.keyframes.sort_by_key(|k| k.time_us);
            updated.opacity = opacity;
        }
        Ok(project.clone().replace_clip(&updated))
    }
}

fn check_effects(effects: &[ClipEffect]) -> Result<(), ToolError> {
    match effects.iter().find(|e| !Filters::is_filter(&e.r#type)) {
        Some(e) => Err(format!(
            "Unknown effect {:?}; list_catalog filters lists the types.",
            e.r#type
        )
        .into()),
        None => Ok(()),
    }
}

fn check_animation(clip: &Clip, animation: &Animation) -> Result<(), ToolError> {
    let text = matches!(clip.r#type, ClipType::Text | ClipType::TextCard);
    let (enter, exit, looping): (&[&str], &[&str], &[&str]) = if text {
        (&Animations::TEXT_IN, &Animations::TEXT_OUT, &[])
    } else {
        (
            &Animations::CLIP_IN,
            &Animations::CLIP_OUT,
            &Animations::CLIP_LOOP,
        )
    };
    let kind = if text { "text" } else { "clip" };
    for (name, value, allowed) in [
        ("enter", &animation.enter, enter),
        ("exit", &animation.exit, exit),
        ("loop", &animation.r#loop, looping),
    ] {
        if let Some(id) = value
            && !allowed.contains(&id.as_str())
        {
            return Err(format!(
                "animation.{name} {id:?} is not one for this clip; list_catalog \
                 {kind}_animations lists them."
            )
            .into());
        }
    }
    Ok(())
}

fn check_text(spec: &TextSpec) -> Result<(), ToolError> {
    if !TextFonts::ALL.contains(&spec.font.as_str()) {
        return Err(format!(
            "Unknown font {:?}; the fonts are {:?}.",
            spec.font,
            TextFonts::ALL
        )
        .into());
    }
    if let Some(effect) = &spec.effect
        && !TextEffects::ALL.contains(&effect.as_str())
    {
        return Err(format!("Unknown text effect {effect:?}; list_catalog text_effects.").into());
    }
    if !(100..=900).contains(&spec.weight) {
        return Err("text.weight is 100 to 900.".into());
    }
    if !(spec.size > 0.0 && spec.size <= 1.0) {
        return Err(
            "text.size is a fraction of the frame's shorter side, above 0, at most 1.".into(),
        );
    }
    Ok(())
}

fn check_color(grade: &ColorGrade) -> Result<(), ToolError> {
    if let Some(lut) = &grade.lut {
        let built_in = lut
            .strip_prefix(Luts::BUILT_IN)
            .is_some_and(|n| Luts::BUILT_IN_NAMES.contains(&n));
        if !built_in && !lut.starts_with(Luts::IMPORTED) {
            return Err(format!("Unknown LUT {lut:?}; list_catalog luts lists them.").into());
        }
    }
    Ok(())
}

fn update_clip(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?;
    let (_, clip) = project
        .find_clip(id)
        .ok_or_else(|| format!("There is no clip {id:?}; get_project lists them."))?;
    let changes = args.object("changes").ok_or("changes is an object.")?;
    if let Some(unknown) = changes.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "update_clip doesn't change {unknown:?}. It changes: {}. Timing, speed, \
             placement, stabilization, cutout and Follow face have tools of their own \
             (move_clip, trim_clip, set_speed, set_cell, stabilize, cutout, follow_face).",
            FIELDS.join(", ")
        )
        .into());
    }
    if changes.is_empty() {
        return Err("changes is empty.".into());
    }
    let at = args.opt_i64("at_us");
    let mut commands: Vec<Box<dyn EditCommand>> = Vec::new();
    let mut keyframed = SetKeyframed {
        clip_id: id.to_string(),
        transform: None,
        opacity: None,
    };
    for field in FIELDS {
        let Some(patch) = changes.get(field) else {
            continue;
        };
        match field {
            "transform" if keyframed_patch(patch) => {
                keyframed.transform = Some(patched(field, &clip.transform, patch)?);
            }
            "transform" => {
                let value: Transform = patched(field, &clip.transform.value, patch)?;
                let command = SetTransform::new(id, value);
                commands.push(Box::new(match at {
                    Some(t) => command.at(t),
                    None => command,
                }));
            }
            "opacity" if keyframed_patch(patch) => {
                keyframed.opacity = Some(patched(field, &clip.opacity, patch)?);
            }
            "opacity" => {
                let opacity = patch
                    .as_f64()
                    .filter(|o| (0.0..=1.0).contains(o))
                    .ok_or("opacity is a number from 0 to 1.")?;
                let command = SetBlend::new(id, clip.blend, opacity as f32);
                commands.push(Box::new(match at {
                    Some(t) => command.at(t),
                    None => command,
                }));
            }
            "blend" => {
                let blend: BlendMode = serde_json::from_value(patch.clone())
                    .map_err(|_| "Unknown blend; list_catalog blend_modes lists them.")?;
                let opacity = changes
                    .get("opacity")
                    .and_then(Value::as_f64)
                    .map_or(clip.opacity.value, |o| o as f32);
                commands.push(Box::new(SetBlend::new(id, blend, opacity)));
            }
            "effects" => {
                let effects: Vec<ClipEffect> =
                    serde_json::from_value(patch.clone()).map_err(|e| format!("effects: {e}"))?;
                check_effects(&effects)?;
                commands.push(Box::new(PasteEffects::new(id, effects)));
            }
            "mask" => {
                let mask: Option<Mask> = patched_option(field, clip.mask.as_ref(), patch)?;
                // The flag alone would leave the mask still: following is follow_face's (#97).
                let follows = |m: Option<&Mask>| m.is_some_and(|m| m.follow_face);
                if mask.is_some() && follows(mask.as_ref()) != follows(clip.mask.as_ref()) {
                    return Err(
                        "mask.followFace is follow_face's: it finds the face along the \
                         clip and makes the mask follow it, and with off stops following."
                            .into(),
                    );
                }
                if let Some(effect) = mask.as_ref().and_then(|m| m.effect.as_ref())
                    && !Filters::is_filter(effect)
                {
                    return Err(format!("mask.effect {effect:?} is not an effect type.").into());
                }
                commands.push(Box::new(SetMask::new(id, mask)));
            }
            "color" => {
                let grade: Option<ColorGrade> = patched_option(field, clip.color.as_ref(), patch)?;
                if let Some(grade) = &grade {
                    check_color(grade)?;
                }
                commands.push(Box::new(SetColor::new(id, grade)));
            }
            "audio" => {
                let audio: AudioSettings = patched(field, &clip.audio, patch)?;
                if audio.volume < 0.0 {
                    return Err("audio.volume can't be below 0.".into());
                }
                commands.push(Box::new(SetAudio::new(id, audio)));
            }
            "text" => {
                let current = clip
                    .text
                    .as_ref()
                    .ok_or("Only text clips have text; add_text makes one.")?;
                let spec: TextSpec = patched(field, current, patch)?;
                check_text(&spec)?;
                commands.push(Box::new(SetText::new(id, spec)));
            }
            "animation" => {
                let animation: Option<Animation> =
                    patched_option(field, clip.animation.as_ref(), patch)?;
                if let Some(animation) = &animation {
                    check_animation(clip, animation)?;
                }
                commands.push(Box::new(SetAnimation::new(
                    id,
                    animation.filter(|a| !a.is_empty()),
                )));
            }
            _ => {}
        }
    }
    if keyframed.transform.is_some() || keyframed.opacity.is_some() {
        commands.insert(0, Box::new(keyframed));
    }
    let edited = call.apply(AllOf::new(commands))?;
    let mut answer = edited.summary();
    if let Some((_, clip)) = edited.after.find_clip(id) {
        answer["clip"] = describe::clip(&edited.after, clip);
    }
    Ok(ToolResult::json(&answer))
}

fn filter_of(args: &Args<'_>, name: &str) -> Result<Option<String>, ToolError> {
    match args.str(name)? {
        "none" => Ok(None),
        id if Filters::is_filter(id) => Ok(Some(id.to_string())),
        id => Err(format!("Unknown filter {id:?}; list_catalog filters lists them.").into()),
    }
}

fn set_filter(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let filter = filter_of(args, "filter")?;
    let strength = args
        .opt_f64("strength")
        .unwrap_or(f64::from(Filters::DEFAULT_STRENGTH));
    if !(0.0..=1.0).contains(&strength) {
        return Err("strength is from 0 to 1.".into());
    }
    let strength = strength as f32;
    if args.bool_or("all", false) {
        if args.has("clip_id") {
            return Err("Give clip_id or all, not both.".into());
        }
        return call.edit(ApplyFilterToAll::new(filter.as_deref(), strength));
    }
    let id = args
        .str("clip_id")
        .map_err(|_| ToolError::from("clip_id is required (or all)."))?;
    call.edit(SetFilter::new(id, filter.as_deref(), strength))
}

fn add_effect(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let effect = args.str("effect")?;
    if !Filters::is_filter(effect) {
        return Err(format!("Unknown effect {effect:?}; list_catalog filters lists them.").into());
    }
    call.edit(AddEffect::new(args.str("clip_id")?, effect))
}

fn remove_effect(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?;
    let effect = args.str("effect")?;
    let (_, clip) = project
        .find_clip(id)
        .ok_or_else(|| format!("There is no clip {id:?}."))?;
    let index = clip
        .effects
        .iter()
        .position(|e| e.r#type == effect)
        .ok_or_else(|| format!("The clip has no {effect:?} effect."))?;
    call.edit(RemoveEffect::new(id, index as i32))
}

fn set_transition(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let transition = match args.str("transition")? {
        "none" => None,
        id if Transitions::is_transition(id) => Some(id.to_string()),
        id => {
            return Err(
                format!("Unknown transition {id:?}; list_catalog transitions lists them.").into(),
            );
        }
    };
    let duration = args
        .opt_i64("duration_us")
        .unwrap_or(Transitions::DEFAULT_DURATION_US);
    if !(Transitions::MIN_DURATION_US..=Transitions::MAX_DURATION_US).contains(&duration) {
        return Err("duration_us is between 100000 and 2000000.".into());
    }
    let easing = match args.opt_str("easing") {
        Some(name) => {
            serde_json::from_value::<Easing>(json!(name)).map_err(|_| "Unknown easing.")?
        }
        None => Easing::EaseInOut,
    };
    if args.bool_or("all", false) {
        if args.has("clip_id") {
            return Err("Give clip_id or all, not both.".into());
        }
        let mut command = ApplyTransitionToAll::new(transition.as_deref());
        command.duration_us = duration;
        command.easing = easing;
        return call.edit(command);
    }
    let id = args
        .str("clip_id")
        .map_err(|_| ToolError::from("clip_id is required (or all)."))?;
    if project.find_clip(id).is_none() {
        return Err(format!("There is no clip {id:?}.").into());
    }
    let cut = project.cut_after(id).ok_or(
        "No clip with a picture of its own follows this one on its layer right where it ends \
         (sound, captions and adjustment clips take no transition), so there is no cut for a \
         transition.",
    )?;
    let mut command = SetTransition::new(cut.layer_id, cut.time_us(), transition.as_deref());
    command.duration_us = duration;
    command.easing = easing;
    call.edit(command)
}

/// A new adjustment clip's length (mobile `ADJUSTMENT_US`).
const ADJUSTMENT_US: i64 = 5_000_000;

fn add_adjustment(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let start = match args.opt_i64("start_us") {
        Some(t) => t,
        None => call.host.view()?.playhead_us,
    };
    let duration = args.opt_i64("duration_us").unwrap_or(ADJUSTMENT_US);
    if duration < clipra_model::MIN_CLIP_US {
        return Err("duration_us is too short.".into());
    }
    let clip = Clip::new(random_id(), ClipType::Adjustment, start.max(0), duration);
    let id = clip.id.clone();
    let edited = call.apply(AddAdjustment::new(clip, random_id()))?;
    call.host.select(vec![id.clone()])?;
    let mut answer = edited.summary();
    answer["clip_id"] = id.into();
    Ok(ToolResult::json(&answer))
}

/// The clip `id` of the open project with its media, for the analyses.
pub(super) fn clip_with_media(
    project: &Project,
    id: &str,
) -> Result<(Clip, clipra_model::MediaAsset), ToolError> {
    let (_, clip) = project
        .find_clip(id)
        .ok_or_else(|| format!("There is no clip {id:?}."))?;
    let asset = clip
        .source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id))
        .ok_or("The clip has no media of its own.")?;
    if describe::is_missing(asset) {
        return Err(format!("{}'s file is gone.", asset.display_name).into());
    }
    Ok((clip.clone(), asset.clone()))
}

fn stabilize(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?.to_string();
    if args.bool_or("off", false) {
        return call.edit(SetStabilize::new(id, None));
    }
    let (clip, asset) = clip_with_media(&project, &id)?;
    if clip.r#type != ClipType::Video {
        return Err("Only video clips can be stabilized.".into());
    }
    let strength = args.opt_i64("strength").unwrap_or(50);
    if !(0..=100).contains(&strength) {
        return Err("strength is 0 to 100.".into());
    }
    let stabilization = Stabilization {
        strength: strength as i32,
    };
    let host = call.host.clone();
    let project_id = project.id.clone();
    let title = format!("Stabilization of {}", asset.display_name);
    let job = call.jobs.start("stabilize", title, move |job| {
        let stabilizer = host.engine().stabilizer();
        job.progress(None, "analysing the camera motion");
        if !stabilizer.prepare(&asset, &|| job.cancelled()) {
            return if job.cancelled() {
                JobEnd::Cancelled
            } else {
                JobEnd::Failed("The camera motion couldn't be analysed.".into())
            };
        }
        let command = SetStabilize::new(id.clone(), Some(stabilization));
        match super::captions::apply_to(host.as_ref(), &project_id, Box::new(command)) {
            Ok(()) => JobEnd::Done(json!({"clip_id": id, "strength": strength})),
            Err(why) => JobEnd::Failed(why),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

fn fraction(args: &Args<'_>, name: &str) -> Result<Option<f32>, ToolError> {
    match args.opt_f64(name) {
        Some(f) if (0.0..=1.0).contains(&f) => Ok(Some(f as f32)),
        Some(_) => Err(format!("{name} is from 0 to 1.").into()),
        None => Ok(None),
    }
}

fn cutout(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let id = args.str("clip_id")?.to_string();
    let mode = args.str("mode")?;
    if mode == "off" {
        return call.edit(SetCutout::new(id, None));
    }
    let (clip, asset) = clip_with_media(&project, &id)?;
    if !matches!(clip.r#type, ClipType::Video | ClipType::Photo) {
        return Err("Only video and photo clips have a background to take away.".into());
    }
    let mut cutout = clip.cutout.clone().unwrap_or_default();
    if let Some(behind) = args.opt_str("behind") {
        cutout.behind = serde_json::from_value(json!(behind)).map_err(|_| "Unknown behind.")?;
    }
    if let Some(color) = args.opt_i64("color") {
        cutout.color = color;
    }
    if let Some(edge) = fraction(args, "edge_refine")? {
        cutout.edge_refine = edge;
    }
    if let Some(hair) = fraction(args, "hair_detail")? {
        cutout.hair_detail = hair;
    }
    if mode == "chroma_key" {
        let mut key = cutout.key.unwrap_or_default();
        if let Some(color) = args.opt_i64("key_color") {
            key.color = color;
        }
        if let Some(v) = fraction(args, "similarity")? {
            key.similarity = v;
        }
        if let Some(v) = fraction(args, "smoothness")? {
            key.smoothness = v;
        }
        if let Some(v) = fraction(args, "spill")? {
            key.spill = v;
        }
        cutout.key = Some(key);
        // A colour key needs no analysis.
        return call.edit(SetCutout::new(id, Some(cutout)));
    }
    cutout.key = None;
    let path = clipra_platform::uri_path(&asset.uri).ok_or("The clip's media is not a file.")?;
    let host = call.host.clone();
    let project_id = project.id.clone();
    let title = format!("Person cutout of {}", asset.display_name);
    let job = call.jobs.start("cutout", title, move |job| {
        let cutouts = host.engine().cutouts();
        job.progress(None, "finding the people in every frame");
        match cutouts.prepare(&asset, &path, &|| job.cancelled()) {
            Ok(true) => {}
            Ok(false) if job.cancelled() => return JobEnd::Cancelled,
            Ok(false) => return JobEnd::Failed("The media has no frames to cut out.".into()),
            Err(e) => return JobEnd::Failed(e.to_string()),
        }
        let command = SetCutout::new(id.clone(), Some(cutout));
        match super::captions::apply_to(host.as_ref(), &project_id, Box::new(command)) {
            Ok(()) => JobEnd::Done(json!({"clip_id": id, "cutout": "person"})),
            Err(why) => JobEnd::Failed(why),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

/// The built-in template `id` in the open project: the Text card in the project's colour (#93).
fn template(call: &Call<'_>, id: &str) -> Result<TextTemplate, ToolError> {
    let background = call.project()?.format.background;
    TextTemplates::built_in()
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.on(background))
        .ok_or_else(|| {
            format!("Unknown template {id:?}; list_catalog text_templates lists them.").into()
        })
}

fn add_text(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let words = args.str("text")?;
    if words.trim().is_empty() {
        return Err("text is empty.".into());
    }
    let start = match args.opt_i64("start_us") {
        Some(t) => t,
        None => call.host.view()?.playhead_us,
    };
    let mut look = template(call, args.opt_str("template").unwrap_or("title"))?;
    if let Some(style) = args.value("style") {
        let mut patch = style.clone();
        if let Some(map) = patch.as_object_mut() {
            map.remove("text");
        }
        look.spec = patched("style", &look.spec, &patch)?;
    }
    check_text(&look.spec)?;
    let mut clip = look.new_clip(random_id(), words, start);
    if let Some(duration) = args.opt_i64("duration_us") {
        if duration < clipra_model::MIN_CLIP_US {
            return Err("duration_us is too short.".into());
        }
        clip.duration_us = duration;
    }
    if let Some(x) = args.opt_f64("x") {
        clip.transform.value.x = x as f32;
    }
    if let Some(y) = args.opt_f64("y") {
        clip.transform.value.y = y as f32;
    }
    let id = clip.id.clone();
    let edited = call.apply(AddText::new(clip))?;
    call.host.select(vec![id.clone()])?;
    let mut answer = edited.summary();
    answer["clip_id"] = id.into();
    Ok(ToolResult::json(&answer))
}

fn apply_text_template(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let template = template(call, args.str("template")?)?;
    call.edit(ApplyTextTemplate::new(args.str("clip_id")?, template))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_patches_as_rfc_7396() {
        let mut target = json!({"a": "b", "c": {"d": "e", "f": "g"}});
        merge(&mut target, &json!({"a": "z", "c": {"f": null}}));
        assert_eq!(target, json!({"a": "z", "c": {"d": "e"}}));
        let mut target = json!({"a": [1, 2]});
        merge(&mut target, &json!({"a": [3]}));
        assert_eq!(target, json!({"a": [3]}));
    }

    #[test]
    fn a_patch_keeps_what_it_does_not_name() {
        let transform = Transform {
            x: 0.25,
            ..Transform::default()
        };
        let moved: Transform = patched("transform", &transform, &json!({"scale": 0.5})).unwrap();
        assert_eq!(moved.x, 0.25);
        assert_eq!(moved.scale, 0.5);
        let wrong = patched::<Transform>("transform", &transform, &json!({"scale": "big"}));
        assert!(wrong.is_err());
    }
}
