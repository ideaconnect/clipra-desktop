//! What comes out: frames of the project to look at, the export, the jobs that run them, and
//! the AI models (the only thing a tool downloads, from its official source, checked).

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::export::{
    ExportControl, ExportError, ExportServices, as_mp4, export_project, file_name, free_path,
};
use clipra_engine::proxy::ProxyMode;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::stills::draw_project_stills;
use clipra_ml::{AiModel, Downloaded, ModelCatalog, ModelDownloader, ModelGroup};
use clipra_model::SetExportSettings;
use clipra_model::export::{CaptionMode, ExportExtra, ExportQuality, ExportSettings, VideoCodec};
use serde_json::{Value, json};

use super::{
    Args, Call, Effect, Outcome, Tool, ToolResult, boolean, integer, number, one_of, schema,
    string, strings, time, wait_argument, wait_seconds,
};
use crate::describe::{self, RESOLUTIONS};
use crate::jobs::JobEnd;

/// A frame's long side by default, and at most.
const FRAME_SIDE: u32 = 640;
const MAX_FRAME_SIDE: u32 = 1920;
/// Frames one call draws at most.
const MAX_FRAMES: usize = 8;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "render_frame",
            title: "Render frame",
            description: "Draws the project as it plays at a time (or several) and answers with \
                the pictures, so you can see the edit: every layer, effect, text and caption, \
                as the preview shows it.",
            effect: Effect::Reads,
            network: false,
            schema: schema(
                vec![
                    ("time_us", time("The time to draw (default: the playhead)")),
                    (
                        "times_us",
                        json!({"type": "array", "items": {"type": "integer"}, "description":
                            "Several times instead, up to 8 (microseconds)"}),
                    ),
                    (
                        "size",
                        integer("The picture's long side in pixels (default 640, at most 1920)"),
                    ),
                ],
                &[],
            ),
            run: render_frame,
        },
        Tool {
            name: "export",
            title: "Export",
            description: "Exports the open project to an MP4 from the original media, on the \
                GPU: the format of the last export (or the project's), changed by what is given. \
                Runs as a job; the file appears when it is complete.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "path",
                        string(
                            "The file (absolute; default: the export folder, named after the project)",
                        ),
                    ),
                    (
                        "resolution",
                        one_of(&RESOLUTIONS, "The short side (default: the project's)"),
                    ),
                    (
                        "frame_rate",
                        integer("24, 25, 30, 50 or 60 (default: the project's)"),
                    ),
                    ("codec", one_of(&["H264", "HEVC", "AV1"], "Default H264")),
                    (
                        "quality",
                        one_of(&["Smaller", "Recommended", "High"], "Default Recommended"),
                    ),
                    (
                        "mbps",
                        number("A bitrate of your own instead of quality, 0.5 to 200"),
                    ),
                    (
                        "captions",
                        one_of(
                            &["BurnIn", "Srt", "Off"],
                            "Draw the captions, save them as .srt, or leave them out",
                        ),
                    ),
                    (
                        "extras",
                        strings(
                            "Files to save next to the video: Captions (.srt), Audio (.m4a), Cover (.jpg), Project (.otio)",
                        ),
                    ),
                    ("cover_us", time("Where the cover frame is taken")),
                    ("wait_seconds", wait_argument()),
                ],
                &[],
            ),
            run: export,
        },
        Tool {
            name: "jobs",
            title: "Jobs",
            description: "The jobs (exports, transcriptions, translations, downloads), running \
                and finished, with their progress and results.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![], &[]),
            run: jobs,
        },
        Tool {
            name: "job_wait",
            title: "Wait for job",
            description: "Waits for a job to finish, and answers with its result or where it \
                stands.",
            effect: Effect::Reads,
            network: false,
            schema: schema(
                vec![
                    ("job_id", string("The job")),
                    ("wait_seconds", wait_argument()),
                ],
                &["job_id"],
            ),
            run: job_wait,
        },
        Tool {
            name: "job_cancel",
            title: "Cancel job",
            description: "Stops a job; an export's unfinished file is removed.",
            effect: Effect::Edits,
            network: false,
            schema: schema(vec![("job_id", string("The job"))], &["job_id"]),
            run: job_cancel,
        },
        Tool {
            name: "list_models",
            title: "List AI models",
            description: "The AI models Clipra uses: Whisper (auto_captions), the translation \
                models (translate_captions) and voice cleanup, whether each is on this machine, \
                and its download size.",
            effect: Effect::Reads,
            network: false,
            schema: schema(vec![], &[]),
            run: list_models,
        },
        Tool {
            name: "download_model",
            title: "Download AI model",
            description: "Downloads an AI model from its official source, checked against its \
                SHA-256, into Clipra's models. On a metered connection the user's settings may \
                ask first: then confirm with the user and pass allow_metered. Runs as a job.",
            effect: Effect::Edits,
            network: true,
            schema: schema(
                vec![
                    ("model_id", string("From list_models")),
                    (
                        "allow_metered",
                        boolean("The user agreed to download on a metered connection"),
                    ),
                    ("wait_seconds", wait_argument()),
                ],
                &["model_id"],
            ),
            run: download_model,
        },
    ]
}

fn png(size: (u32, u32), pixels: Vec<u8>) -> Result<Vec<u8>, String> {
    let image = image::RgbaImage::from_raw(size.0, size.1, pixels)
        .ok_or("The frame came back the wrong size.")?;
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(bytes.into_inner())
}

fn render_frame(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    let times: Vec<i64> = match args.value("times_us").and_then(Value::as_array) {
        Some(list) => {
            let times: Option<Vec<i64>> = list.iter().map(super::as_integer).collect();
            times
                .filter(|t| !t.is_empty())
                .ok_or("times_us is a list of times.")?
        }
        None => vec![match args.opt_i64("time_us") {
            Some(t) => t,
            None => call.host.view()?.playhead_us,
        }],
    };
    if times.len() > MAX_FRAMES {
        return Err(format!("At most {MAX_FRAMES} frames a call.").into());
    }
    let side = args.opt_i64("size").map_or(FRAME_SIDE, |s| {
        s.clamp(64, i64::from(MAX_FRAME_SIDE)) as u32
    });
    let engine = call.host.engine();
    let gpu = engine.gpu()?;
    let proxies = call.host.settings().proxies != ProxyMode::Off;
    let resolver = DesktopResolver::new(
        engine.cache.clone(),
        engine.dirs.luts(),
        Purpose::Preview { proxies },
    );
    call.progress(None, "drawing");
    let mut frames: Vec<((u32, u32), Vec<u8>)> = Vec::new();
    draw_project_stills(
        &gpu.device,
        gpu.hw.as_ref(),
        &gpu.importer,
        &resolver,
        &project,
        &times,
        side,
        |_, size, pixels| frames.push((size, pixels)),
    );
    let end = project.duration_us();
    let mut described = Vec::new();
    let mut pictures = Vec::new();
    for (t, (size, pixels)) in times.iter().zip(frames) {
        described.push(json!({
            "time_us": (*t).clamp(0, (end - 1).max(0)),
            "width": size.0,
            "height": size.1,
        }));
        pictures.push(png(size, pixels)?);
    }
    let mut result = ToolResult::json(&json!({ "frames": described }));
    for picture in &pictures {
        result = result.with_png(picture);
    }
    Ok(result)
}

fn parse<T: serde::de::DeserializeOwned>(name: &str, text: &str) -> Result<T, super::ToolError> {
    serde_json::from_value(json!(text)).map_err(|_| format!("Unknown {name} {text:?}.").into())
}

fn export(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let project = call.project()?;
    if project.duration_us() <= 0 {
        return Err("The project is empty: there is nothing to export.".into());
    }
    let missing: Vec<&str> = project
        .media
        .iter()
        .filter(|m| describe::is_missing(m))
        .filter(|m| {
            project
                .layers
                .iter()
                .flat_map(|l| &l.clips)
                .any(|c| c.source.as_ref().is_some_and(|s| s.media_id == m.id))
        })
        .map(|m| m.display_name.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "These files of the project are gone, so it can't export: {missing:?}. Relink them \
             in the editor (Missing media)."
        )
        .into());
    }
    let mut settings = project
        .export_settings
        .clone()
        .unwrap_or_else(|| ExportSettings::for_project(&project.format));
    if let Some(name) = args.opt_str("resolution") {
        settings.resolution = describe::parse_resolution(name).ok_or("Unknown resolution.")?;
    }
    if let Some(fps) = args.opt_i64("frame_rate") {
        settings.frame_rate =
            describe::parse_frame_rate(fps).ok_or("frame_rate is one of 24, 25, 30, 50 and 60.")?;
    }
    if let Some(name) = args.opt_str("codec") {
        settings.codec = parse::<VideoCodec>("codec", name)?;
    }
    if let Some(name) = args.opt_str("quality") {
        settings.quality = parse::<ExportQuality>("quality", name)?;
        settings.custom_mbps = None;
    }
    if let Some(mbps) = args.opt_f64("mbps") {
        if !(ExportSettings::CUSTOM_MBPS_MIN..=ExportSettings::CUSTOM_MBPS_MAX).contains(&mbps) {
            return Err("mbps is from 0.5 to 200.".into());
        }
        settings.custom_mbps = Some(mbps);
    }
    if let Some(name) = args.opt_str("captions") {
        settings.captions = parse::<CaptionMode>("captions", name)?;
    }
    if let Some(extras) = args.opt_strs("extras")? {
        settings.extras = extras
            .iter()
            .map(|e| parse::<ExportExtra>("extra", e))
            .collect::<Result<_, _>>()?;
    }
    if let Some(cover) = args.opt_i64("cover_us") {
        settings.cover_us = cover;
    }
    let engine = call.host.engine();
    let out = match args.opt_str("path") {
        Some(p) => {
            let path = PathBuf::from(p);
            if !path.is_absolute() {
                return Err("path must be absolute.".into());
            }
            as_mp4(path)
        }
        None => free_path(
            &engine.dirs.exports(),
            &file_name(&project.name),
            Path::exists,
        ),
    };
    // Offered again next time, as the Export screen keeps them.
    if project.export_settings.as_ref() != Some(&settings) {
        call.apply(SetExportSettings::new(settings.clone()))?;
    }
    let project = call.project()?;
    let gpu = engine.gpu()?;
    let host = call.host.clone();
    let title = format!("Export of {}", project.name);
    let job = call.jobs.start("export", title, move |job| {
        let engine = host.engine();
        let control = ExportControl::default();
        let luts = engine.dirs.luts();
        let services = ExportServices {
            gpu: &gpu.device,
            hw: gpu.hw.as_ref(),
            importer: &gpu.importer,
            cache: &engine.cache,
            luts: &luts,
            voices: &engine.voices,
            analyzer: &engine.analyzer,
        };
        job.progress(Some(0.0), "preparing the sound");
        let mut last = -1.0f64;
        let result = export_project(
            &services,
            &project,
            &settings,
            out.clone(),
            &control,
            &mut |p| {
                if job.cancelled() {
                    control.cancel();
                }
                let f = f64::from(p.fraction());
                if f - last >= 0.005 {
                    last = f;
                    let note = match p.remaining() {
                        Some(left) => format!(
                            "{}/{} frames, {} s left",
                            p.frames_done,
                            p.frames_total,
                            left.as_secs()
                        ),
                        None => format!("{}/{} frames", p.frames_done, p.frames_total),
                    };
                    job.progress(Some(f), note);
                }
            },
        );
        match result {
            Ok(done) => {
                let bytes = std::fs::metadata(&done.path).map_or(0, |m| m.len());
                let extras: Vec<String> = done
                    .extras
                    .iter()
                    .map(|(_, p)| p.to_string_lossy().into_owned())
                    .collect();
                JobEnd::Done(json!({
                    "path": done.path.to_string_lossy(),
                    "bytes": bytes,
                    "frames": done.frames,
                    "encoder": done.encoder,
                    "seconds": (done.elapsed.as_secs_f64() * 10.0).round() / 10.0,
                    "extras": extras,
                }))
            }
            Err(ExportError::Cancelled) => JobEnd::Cancelled,
            Err(e) => JobEnd::Failed(e.to_string()),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

fn jobs(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let jobs: Vec<Value> = call.jobs.list().iter().map(|j| j.describe()).collect();
    Ok(ToolResult::json(&json!({ "jobs": jobs })))
}

fn job_of(call: &Call<'_>, args: &Args<'_>) -> Result<Arc<crate::jobs::Job>, super::ToolError> {
    let id = args.str("job_id")?;
    call.jobs
        .get(id)
        .ok_or_else(|| format!("There is no job {id:?}; jobs lists them.").into())
}

fn job_wait(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let job = job_of(call, args)?;
    Ok(call.wait_for(&job, wait_seconds(args)))
}

fn job_cancel(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let job = job_of(call, args)?;
    job.cancel();
    Ok(call.wait_for(&job, 10))
}

fn group(model: &AiModel) -> &'static str {
    match model.group {
        ModelGroup::Captions => "captions",
        ModelGroup::VoiceCleanup => "voice_cleanup",
        ModelGroup::Translation => "translation",
        ModelGroup::Codec => "codec",
    }
}

fn list_models(call: &Call<'_>, _: &Args<'_>) -> Outcome {
    let store = call.host.engine().models();
    let models: Vec<Value> = ModelCatalog::get()
        .all()
        .iter()
        .map(|m| {
            json!({
                "model_id": m.id,
                "name": m.name,
                "group": group(m),
                "built_in": m.is_built_in(),
                "installed": m.is_built_in() || store.is_installed(m),
                "download": clipra_ml::decimal_size(m.download_bytes()),
                "default": m.is_default,
            })
        })
        .collect();
    Ok(ToolResult::json(&json!({ "models": models })))
}

fn download_model(call: &Call<'_>, args: &Args<'_>) -> Outcome {
    let id = args.str("model_id")?;
    let model = ModelCatalog::get()
        .by_id(id)
        .filter(|m| m.group != ModelGroup::Codec)
        .ok_or_else(|| format!("There is no model {id:?}; list_models lists them."))?;
    let store = call.host.engine().models();
    if model.is_built_in() || store.is_installed(model) {
        return Ok(ToolResult::text(format!(
            "{} is on this machine already.",
            model.id
        )));
    }
    let asks = call.host.settings().ask_on_metered;
    if asks
        && !args.bool_or("allow_metered", false)
        && clipra_platform::network_is_metered() == Some(true)
    {
        return Err(format!(
            "The connection is metered and the user's settings ask before downloading on one \
             ({} to download). Ask the user; if they agree, call again with allow_metered.",
            clipra_ml::decimal_size(model.download_bytes())
        )
        .into());
    }
    let model = model.clone();
    let host = call.host.clone();
    let total = model.download_bytes().max(1);
    let title = format!("Download of {}", model.id);
    let job = call.jobs.start("download_model", title, move |job| {
        let store = host.engine().models();
        let result = ModelDownloader::new(&store).download(
            &model,
            &mut |bytes| {
                job.progress(
                    Some(bytes as f64 / total as f64),
                    clipra_ml::decimal_size(bytes),
                )
            },
            &|| job.cancelled(),
        );
        host.models_changed();
        match result {
            Ok(Downloaded::Installed) => {
                JobEnd::Done(json!({"model_id": model.id, "installed": true}))
            }
            Ok(Downloaded::Stopped) => JobEnd::Cancelled,
            Err(e) => JobEnd::Failed(e.to_string()),
        }
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}
