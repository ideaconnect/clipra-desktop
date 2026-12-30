//! Captions: Auto captions (Whisper, on the machine), offline translation (Marian), .srt files
//! in and out, and caption editing and styling.
//!
//! Transcription and translation run as jobs: their result goes into the project open when they
//! started, as one undo step, as the editor's own dialogs do.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use clipra_engine::export::free_path;
use clipra_engine::transcribe::{TranscribeError, TranscribeRequest, transcribe};
use clipra_ml::whisper::AUTO;
use clipra_ml::{AiModel, CaptionTranslator, Marian, ModelCatalog, TranslateError, Whisper};
use clipra_model::caption_sources::{ListenTo, heard};
use clipra_model::{
    CaptionOptions, CaptionPosition, CaptionStyle, CaptionsIfTheyFit, EditCaptionWord, EditCommand,
    ImportCaptions, MergeCaptions, ReplaceInCaptions, SetCaptionLook, ShowCaptionLanguage,
    SplitCaption, Srt, Transcript, TranslateCaptions,
};
use serde_json::{Value, json};

use super::{
    Args, Call, Effect, Outcome, Tool, ToolError, ToolResult, apply_on, boolean, integer, number,
    one_of, schema, string, strings, wait_argument, wait_seconds,
};
use crate::host::{Host, HostError};
use crate::jobs::JobEnd;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "auto_captions",
            title: "Auto captions",
            description: "Transcribes speech with Whisper on this machine and adds word-timed \
                captions linked to the clips they were heard in (generating again replaces \
                them). A clip deleted or given other media while it runs is left out \
                (left_out). Needs a Whisper model (list_models, download_model). Runs as a job.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "listen_to",
                        one_of(
                            &["main_clips", "voiceover", "all_layers"],
                            "The videos with sound on the lowest layer that has any (default), \
                             the sound clips, or every clip with sound",
                        ),
                    ),
                    ("clip_ids", strings("These clips instead of listen_to")),
                    (
                        "language",
                        string("The spoken language, ISO 639-1, or auto (default)"),
                    ),
                    (
                        "model",
                        string("A Whisper model id (default: the one used last, or base)"),
                    ),
                    (
                        "translate_to_english",
                        boolean("Captions in English, whatever is spoken"),
                    ),
                    (
                        "highlight_words",
                        boolean("Highlight each word as it is said"),
                    ),
                    ("remove_fillers", boolean("Leave out um, uh and the like")),
                    (
                        "new_layer",
                        boolean("Put the captions on a new layer on top"),
                    ),
                    ("wait_seconds", wait_argument()),
                ],
                &[],
            ),
            run: auto_captions,
        },
        Tool {
            name: "translate_captions",
            title: "Translate captions",
            description: "Translates the captions offline (Marian, on the CPU) into a copy on a \
                layer of its own, shown instead of the others. Needs the translation models of \
                the route (list_models). Runs as a job.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "language",
                        string("The language to translate into, ISO 639-1"),
                    ),
                    (
                        "from",
                        string("The captions' language, when the transcript doesn't say"),
                    ),
                    ("wait_seconds", wait_argument()),
                ],
                &["language"],
            ),
            run: translate_captions,
        },
        Tool {
            name: "show_caption_language",
            title: "Show caption language",
            description: "Shows the captions in one language and hides the other languages' \
                caption layers; \"\" for the captions as heard.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![("language", string("ISO 639-1, or \"\" for the original"))],
                &["language"],
            ),
            run: show_caption_language,
        },
        Tool {
            name: "import_captions",
            title: "Import captions",
            description: "Puts the captions of an .srt file in place of the project's \
                captions, one caption clip per cue; a cue shorter than a frame or without words \
                is left out.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![("path", string("The .srt file, an absolute path"))],
                &["path"],
            ),
            run: import_captions,
        },
        Tool {
            name: "save_captions",
            title: "Save captions",
            description: "Writes the captions shown as an .srt file.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![(
                    "path",
                    string(
                        "Where to write it (default: the export folder, named after the project)",
                    ),
                )],
                &[],
            ),
            run: save_captions,
        },
        Tool {
            name: "set_caption_look",
            title: "Set caption look",
            description: "Restyles every caption: style, position, size, word highlight, two \
                lines at most.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "style",
                        one_of(
                            &["Clean", "BoldPop", "Boxed", "Karaoke", "Minimal"],
                            "The style",
                        ),
                    ),
                    (
                        "position",
                        one_of(&["Top", "Middle", "Bottom"], "Where they sit"),
                    ),
                    ("scale", number("Their size, 0.5 to 2")),
                    ("highlight", boolean("Highlight each word as it is said")),
                    ("max_two_lines", boolean("Two lines at most")),
                ],
                &[],
            ),
            run: set_caption_look,
        },
        Tool {
            name: "replace_in_captions",
            title: "Replace in captions",
            description: "Replaces a word or phrase in every caption (find and replace).",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("find", string("What to find")),
                    ("replacement", string("What to put instead")),
                ],
                &["find", "replacement"],
            ),
            run: replace_in_captions,
        },
        Tool {
            name: "edit_caption_word",
            title: "Edit caption word",
            description: "Retypes one word of a caption (index from 0); empty text takes it \
                out, and a caption left with no words goes.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The caption clip")),
                    ("index", integer("The word, from 0")),
                    ("text", string("Its new text")),
                ],
                &["clip_id", "index", "text"],
            ),
            run: edit_caption_word,
        },
        Tool {
            name: "split_caption",
            title: "Split caption",
            description: "Splits a caption in two where the word at index starts.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    ("clip_id", string("The caption clip")),
                    (
                        "index",
                        integer("The first word of the second caption, from 1"),
                    ),
                ],
                &["clip_id", "index"],
            ),
            run: split_caption,
        },
        Tool {
            name: "merge_captions",
            title: "Merge captions",
            description: "Merges a caption with the next one.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![("clip_id", string("The caption clip"))], &["clip_id"]),
            run: merge_captions,
        },
    ]
}

fn whisper_model(call: &Call<'_>, id: Option<&str>) -> Result<&'static AiModel, ToolError> {
    let catalog = ModelCatalog::get();
    let id = id
        .map(str::to_string)
        .or_else(|| call.host.settings().caption_model)
        .unwrap_or_else(|| catalog.whisper_base.id.clone());
    catalog
        .whisper()
        .into_iter()
        .find(|m| m.id == id)
        .ok_or_else(|| {
            let ids: Vec<&str> = catalog.whisper().iter().map(|m| m.id.as_str()).collect();
            format!("Unknown Whisper model {id:?}; the models are {ids:?}.").into()
        })
}

/// Applies what a job made to the project it started on, if that is still the open one.
pub(super) fn apply_to(
    host: &dyn Host,
    project_id: &str,
    command: Box<dyn EditCommand>,
) -> Result<(), String> {
    match host.project() {
        Ok(Some(p)) if p.id == project_id => {}
        Ok(_) => {
            return Err(
                "The project was closed before the job finished; nothing was added.".into(),
            );
        }
        Err(e) => return Err(e.to_string()),
    }
    apply_on(host, command)
        .map(drop)
        .map_err(|e: HostError| e.to_string())
}

fn auto_captions(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    if !Whisper::is_available() {
        return Err("This build of Clipra has no Whisper, so it can't transcribe.".into());
    }
    let clip_ids: Vec<String> = match args.opt_strs("clip_ids")? {
        Some(ids) => {
            if let Some(unknown) = ids.iter().find(|id| project.find_clip(id).is_none()) {
                return Err(format!("There is no clip {unknown:?}.").into());
            }
            ids
        }
        None => {
            let listen_to = match args.opt_str("listen_to").unwrap_or("main_clips") {
                "voiceover" => ListenTo::Voiceover,
                "all_layers" => ListenTo::AllTracks,
                _ => ListenTo::MainClips,
            };
            heard(&project, listen_to, false)
                .iter()
                .map(|c| c.id.clone())
                .collect()
        }
    };
    if clip_ids.is_empty() {
        return Err(
            "No clip with sound to listen to: import a video with sound or a voiceover, \
                    or pick other clips."
                .into(),
        );
    }
    let model = whisper_model(call, args.opt_str("model"))?;
    let store = call.host.engine().models();
    let Some(model_path) = model
        .download
        .as_ref()
        .and_then(|f| store.file(model, f.installed_name()))
        .filter(|_| store.is_installed(model))
    else {
        return Err(format!(
            "The Whisper model {} is not on this machine: download_model {} downloads it \
             ({}).",
            model.id,
            model.id,
            clipra_ml::decimal_size(model.download_bytes())
        )
        .into());
    };
    let defaults = project.caption_options;
    let options = CaptionOptions {
        highlight_words: args.bool_or("highlight_words", defaults.highlight_words),
        remove_fillers: args.bool_or("remove_fillers", defaults.remove_fillers),
        new_layer: args.bool_or("new_layer", defaults.new_layer),
    };
    let request = TranscribeRequest {
        clip_ids: clip_ids.clone(),
        model_id: model.id.clone(),
        model_path,
        language: args.opt_str("language").unwrap_or(AUTO).to_string(),
        translate: args.bool_or("translate_to_english", false),
        use_gpu: call.host.settings().use_gpu,
    };
    let host = call.host.clone();
    let cache = call.host.engine().cache.clone();
    let title = format!("Auto captions of {}", project.name);
    let job = call.jobs.start("auto_captions", title, move |job| {
        let stop = job.cancel_flag();
        let mut last = -1.0f32;
        let result = transcribe(
            &project,
            &request,
            &cache,
            &mut |p| {
                if p - last >= 0.01 {
                    last = p;
                    job.progress(
                        Some((f64::from(p) * 1000.0).round() / 1000.0),
                        "transcribing",
                    );
                }
            },
            &stop,
        );
        match result {
            Ok(transcripts) => add_captions(
                host.as_ref(),
                CaptionsIfTheyFit::new(project, clip_ids, transcripts, options),
            ),
            Err(TranscribeError::Cancelled) => JobEnd::Cancelled,
            Err(e) => JobEnd::Failed(e.to_string()),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

/// Puts what Auto captions heard into the project it started on, for the clips it still fits
/// (#387), and answers with what came of it.
pub(super) fn add_captions(host: &dyn Host, heard: CaptionsIfTheyFit) -> JobEnd {
    if let Err(why) = apply_to(host, &heard.started.id, Box::new(heard.clone())) {
        return JobEnd::Failed(why);
    }
    let Ok(Some(project)) = host.project() else {
        return JobEnd::Failed("The project was closed as the captions were added.".into());
    };
    let fitting = heard.fitting(&project);
    let fits = |id: &str| fitting.iter().any(|(_, heard_in)| heard_in == id);
    let kept: Vec<&Transcript> = heard
        .transcripts
        .iter()
        .filter(|t| fits(&t.clip_id))
        .collect();
    let mut answer = json!({
        "captions": project.original_captions().len(),
        "words": kept.iter().map(|t| t.words.len()).sum::<usize>(),
        "clips": fitting.iter().map(|(clip_id, _)| clip_id).collect::<Vec<_>>(),
        "languages": kept.iter().map(|t| &t.language).collect::<Vec<_>>(),
    });
    // By its own id: a replaced clip's words can still go to a part split off it.
    let left_out: Vec<&String> = heard
        .clip_ids
        .iter()
        .filter(|id| !fitting.iter().any(|(clip_id, _)| clip_id == *id))
        .collect();
    if !left_out.is_empty() {
        answer["left_out"] = json!(left_out);
    }
    JobEnd::Done(answer)
}

fn translate_captions(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let originals = project.original_captions();
    if originals.is_empty() {
        return Err("There are no captions to translate: auto_captions makes them.".into());
    }
    if !Marian::is_available() {
        return Err("This build of Clipra has no Marian, so it can't translate.".into());
    }
    let to = args.str("language")?.to_string();
    let from = args
        .opt_str("from")
        .map(str::to_string)
        .or_else(|| project.spoken_caption_language())
        .ok_or("The transcript doesn't say which language the captions are in: give from.")?;
    if CaptionTranslator::route(&from, &to).is_none() {
        return Err(format!(
            "Captions in {from:?} can't be translated into {to:?}; they go into: {:?}.",
            CaptionTranslator::targets(&from)
        )
        .into());
    }
    let store = call.host.engine().models();
    let missing: Vec<&str> = CaptionTranslator::route(&from, &to)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| !store.is_installed(m))
        .map(|m| m.id.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "The translation needs models that are not on this machine: {missing:?}; \
             download_model downloads each."
        )
        .into());
    }
    let ids: Vec<String> = originals.iter().map(|c| c.id.clone()).collect();
    let texts: Vec<String> = originals
        .iter()
        .map(|c| c.caption.as_ref().map(|s| s.text()).unwrap_or_default())
        .collect();
    let host = call.host.clone();
    let project_id = project.id.clone();
    let title = format!("Translation of the captions into {to}");
    let job = call.jobs.start("translate_captions", title, move |job| {
        job.progress(None, "translating");
        let store = host.engine().models();
        let stop = job.cancel_flag();
        let result = CaptionTranslator::new(&store)
            .translate_captions(&texts, &from, &to, &|| stop.load(Ordering::Relaxed));
        match result {
            Ok(lines) => {
                let count = lines.len();
                let map: HashMap<String, String> = ids.into_iter().zip(lines).collect();
                match apply_to(
                    host.as_ref(),
                    &project_id,
                    Box::new(TranslateCaptions::new(to.clone(), map)),
                ) {
                    Ok(()) => JobEnd::Done(json!({"language": to, "captions": count})),
                    Err(why) => JobEnd::Failed(why),
                }
            }
            Err(TranslateError::Cancelled) => JobEnd::Cancelled,
            Err(e) => JobEnd::Failed(e.to_string()),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

fn show_caption_language(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let language = args.str("language")?;
    let known = language.is_empty()
        || project
            .translated_caption_languages()
            .iter()
            .any(|l| l == language);
    if !known {
        return Err(format!(
            "There are no captions in {language:?}; the translations are {:?}.",
            project.translated_caption_languages()
        )
        .into());
    }
    call.edit(ShowCaptionLanguage::new(language))
}

fn import_captions(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.project()?;
    let path = args.str("path")?;
    let bytes = std::fs::read(path).map_err(|e| format!("{path:?} can't be read: {e}"))?;
    let language = call.host.settings().language.code();
    let cues = Srt::read(&Srt::decode(&bytes, Srt::legacy_encoding(&language)));
    if cues.is_empty() {
        return Err(format!("{path:?} has no captions an .srt file would have.").into());
    }
    let edited = call.apply(ImportCaptions::new(cues))?;
    let mut answer = edited.summary();
    answer["captions"] = edited.added_clips().len().into();
    Ok(ToolResult::json(&answer))
}

fn save_captions(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let cues = Srt::cues(&project);
    if cues.is_empty() {
        return Err("There are no captions to save.".into());
    }
    let path = match args.opt_str("path") {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let name = clipra_engine::export::file_name(&project.name, "srt");
            free_path(
                &call.host.engine().dirs.exports(),
                &name,
                std::path::Path::exists,
            )
        }
    };
    if !path.is_absolute() {
        return Err("path must be absolute.".into());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&path, Srt::write(&cues)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(ToolResult::json(&json!({
        "saved": path.to_string_lossy(),
        "captions": cues.len(),
        "language": Srt::language(&project),
    })))
}

fn set_caption_look(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let enum_of = |name: &str| -> Option<Value> { args.opt_str(name).map(|s| json!(s)) };
    let style: Option<CaptionStyle> = enum_of("style")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Unknown style.")?;
    let position: Option<CaptionPosition> = enum_of("position")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Unknown position.")?;
    let scale = args.opt_f64("scale").map(|s| s as f32);
    if scale.is_some_and(|s| !(SetCaptionLook::MIN_SCALE..=SetCaptionLook::MAX_SCALE).contains(&s))
    {
        return Err("scale is from 0.5 to 2.".into());
    }
    let look = SetCaptionLook {
        style,
        position,
        scale,
        highlight: args.opt_bool("highlight"),
        max_two_lines: args.opt_bool("max_two_lines"),
    };
    if look == SetCaptionLook::default() {
        return Err("Give style, position, scale, highlight or max_two_lines.".into());
    }
    if call.project()?.original_captions().is_empty() {
        return Err("There are no captions to restyle.".into());
    }
    call.edit(look)
}

fn replace_in_captions(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let find = args.str("find")?;
    if find.is_empty() {
        return Err("find is empty.".into());
    }
    call.edit(ReplaceInCaptions::new(find, args.str("replacement")?))
}

fn index(args: &Args<'_>) -> Result<i32, ToolError> {
    i32::try_from(args.i64("index")?).map_err(|_| "index is too large.".into())
}

fn edit_caption_word(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(EditCaptionWord::new(
        args.str("clip_id")?,
        index(args)?,
        args.str("text")?,
    ))
}

fn split_caption(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(SplitCaption::new(args.str("clip_id")?, index(args)?))
}

fn merge_captions(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    call.edit(MergeCaptions::new(args.str("clip_id")?))
}
