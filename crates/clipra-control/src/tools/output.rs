//! What comes out: frames of the project to look at, the export, the jobs that run them, and
//! the AI models (the only thing a tool downloads, from its official source, checked).

use std::collections::BTreeSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use clipra_engine::export::{
    ExportControl, ExportError, ExportProgress, ExportResult, ExportServices, SoundServices,
    codec_kind, export_project, export_sound, file_name, free_export_path, picked_path,
};
use clipra_engine::proxy::ProxyMode;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::stills::draw_project_stills;
use clipra_media::{SAMPLE_RATE, VideoEncoder};
use clipra_ml::{AiModel, Downloaded, ModelCatalog, ModelDownloader, ModelGroup};
use clipra_model::export::{
    CaptionMode, ExportDefaults, ExportExtra, ExportQuality, ExportSettings, VideoCodec,
};
use clipra_model::{Project, SetExportSettings};
use serde_json::{Value, json};

use super::{
    Args, Call, Effect, Outcome, Tool, ToolResult, boolean, integer, number, one_of, schema,
    string, strings, time, wait_argument, wait_seconds,
};
use crate::describe::{self, RESOLUTIONS};
use crate::jobs::{JobEnd, JobHandle};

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
                GPU: the settings of the project's last export, or, for its first export, the \
                user's Export defaults at the project's format; when this machine can't encode \
                the codec it starts from, that codec becomes H264; changed by what is given. \
                A project that is only sound (something is heard, and no video, photo, text or \
                caption is on a layer that isn't hidden) becomes a 16-bit stereo WAV instead, \
                without the GPU: then only path, sound_rate, the Project extra and wait_seconds \
                count, and the picture's arguments have no effect. \
                Runs as a job; the file appears when it is complete.",
            effect: Effect::Edits,
            network: false,
            schema: schema(
                vec![
                    (
                        "path",
                        string(
                            "The file (absolute; an .mp4 of exactly this name is replaced; when \
                             .mp4 had to be added and that name is taken, a number is added; \
                             default: the export folder, named after the project). A sound's is \
                             a .wav by the same rules",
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
                    (
                        "codec",
                        one_of(
                            &["H264", "HEVC", "AV1"],
                            "Default: the last export's, or the Export defaults' (H264 until changed)",
                        ),
                    ),
                    (
                        "quality",
                        one_of(
                            &["Smaller", "Recommended", "High"],
                            "Default: the last export's, or the Export defaults' (Recommended until changed)",
                        ),
                    ),
                    (
                        "mbps",
                        number("A bitrate of your own instead of quality, 0.5 to 200"),
                    ),
                    (
                        "captions",
                        one_of(
                            &["BurnIn", "Srt", "Off"],
                            "Draw the captions, save them as .srt, or leave them out. Default: \
                             the last export's, or the Export defaults' (BurnIn until changed)",
                        ),
                    ),
                    (
                        "extras",
                        strings(
                            "Files to save next to the video: Captions (.srt), Audio (.m4a), Cover (.jpg), Project (.otio); next to a sound only Project",
                        ),
                    ),
                    ("cover_us", time("Where the cover frame is taken")),
                    (
                        "sound_rate",
                        integer(
                            "The WAV's sample rate in hertz, 44100 or 48000, when the project is \
                             only sound (default: the last export's, or 48000)",
                        ),
                    ),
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

/// The settings a project's export starts from (mobile `ExportViewModel`, #99): the project's
/// own, kept by its last export, else the Export defaults of Settings (`defaults`) at the
/// project's resolution and frame rate. When `encodes` says this machine can't encode the
/// codec, H.264 takes its place, keeping everything else (quality, captions, Custom bitrate,
/// extras and cover), as the Export screen's `fit` does for the same case.
fn starting_settings(
    project: &Project,
    defaults: Option<ExportDefaults>,
    encodes: impl Fn(VideoCodec) -> bool,
) -> ExportSettings {
    let settings = project
        .export_settings
        .clone()
        .unwrap_or_else(|| defaults.unwrap_or_default().for_project(&project.format));
    if encodes(settings.codec) {
        settings
    } else {
        ExportSettings {
            codec: VideoCodec::H264,
            ..settings
        }
    }
}

/// `settings` with what `args` say of the picture.
fn with_picture_arguments(
    mut settings: ExportSettings,
    args: &Args<'_>,
) -> Result<ExportSettings, super::ToolError> {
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
    if let Some(extras) = opt_extras(args)? {
        settings.extras = extras;
    }
    if let Some(cover) = args.opt_i64("cover_us") {
        settings.cover_us = cover;
    }
    Ok(settings)
}

/// `settings` with what `args` say of a sound file (#326). The picture's stay as they were
/// chosen, for when there is a picture again.
fn with_sound_arguments(
    mut settings: ExportSettings,
    args: &Args<'_>,
) -> Result<ExportSettings, super::ToolError> {
    if let Some(rate) = args.opt_i64("sound_rate") {
        settings.sound_rate = i32::try_from(rate)
            .ok()
            .filter(|rate| ExportSettings::SOUND_RATES.contains(rate))
            .ok_or("sound_rate is 44100 or 48000.")?;
    }
    if let Some(extras) = opt_extras(args)? {
        if extras.contains(&ExportExtra::Project) {
            settings.extras.insert(ExportExtra::Project);
        } else {
            settings.extras.remove(&ExportExtra::Project);
        }
    }
    Ok(settings)
}

fn opt_extras(args: &Args<'_>) -> Result<Option<BTreeSet<ExportExtra>>, super::ToolError> {
    let Some(extras) = args.opt_strs("extras")? else {
        return Ok(None);
    };
    let parsed = extras.iter().map(|e| parse::<ExportExtra>("extra", e));
    parsed.collect::<Result<_, _>>().map(Some)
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
    let engine = call.host.engine();
    let defaults = call.host.settings().export_defaults;
    // A sound file (#326) needs no GPU, so none is opened, and no codec is fitted to it.
    let (gpu, settings) = if project.is_sound_only() {
        let settings = starting_settings(&project, defaults, |_| true);
        (None, with_sound_arguments(settings, args)?)
    } else {
        let gpu = engine.gpu()?;
        let settings = starting_settings(&project, defaults, |codec| {
            !VideoEncoder::available(codec_kind(codec), gpu.hw.as_deref()).is_empty()
        });
        (Some(gpu), with_picture_arguments(settings, args)?)
    };
    let extension = settings.extension(&project);
    let out = match args.opt_str("path") {
        Some(p) => {
            let path = PathBuf::from(p);
            if !path.is_absolute() {
                return Err("path must be absolute.".into());
            }
            let extras = settings.saved_extras(&project);
            picked_path(path, extension, &extras, Path::exists)
        }
        None => free_export_path(
            engine
                .dirs
                .exports()
                .join(file_name(&project.name, extension)),
            &settings.saved_extras(&project),
            Path::exists,
        ),
    };
    // Offered again next time, as the Export screen keeps them.
    if project.export_settings.as_ref() != Some(&settings) {
        call.apply(SetExportSettings::new(settings.clone()))?;
    }
    let project = call.project()?;
    let host = call.host.clone();
    let title = format!("Export of {}", project.name);
    let job = call.jobs.start("export", title, move |job| {
        let engine = host.engine();
        let luts = engine.dirs.luts();
        let Some(gpu) = gpu else {
            let services = SoundServices {
                cache: &engine.cache,
                luts: &luts,
                voices: &engine.voices,
                analyzer: &engine.analyzer,
            };
            return export_job(job, Made::Sound, |control, progress| {
                export_sound(&services, &project, &settings, out, control, progress)
            });
        };
        let stabilizer = engine.stabilizer();
        let services = ExportServices {
            gpu: &gpu.device,
            hw: gpu.hw.as_ref(),
            importer: &gpu.importer,
            cache: &engine.cache,
            luts: &luts,
            voices: &engine.voices,
            analyzer: &engine.analyzer,
            stabilizer: &stabilizer,
        };
        export_job(job, Made::Video, |control, progress| {
            export_project(&services, &project, &settings, out, control, progress)
        })
    });
    Ok(call.wait_for(&job, wait_seconds(args)))
}

/// How often an export's job is checked for a cancel.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// What an export makes, for the words of its job.
#[derive(Clone, Copy, PartialEq)]
enum Made {
    Video,
    /// A project that is only sound (#326).
    Sound,
}

/// Runs an export (`export_project`, given its control and where its progress goes) as `job`'s
/// work: its progress becomes the job's, and what it made, or why it stopped, the job's end.
/// The job's cancel reaches the export's control wherever the export is (#181): in the
/// preparation before the first frame (the stabilization analysis and the sound), between
/// frames, or after the last one, where the export deletes what it wrote (#166).
fn export_job(
    job: &JobHandle,
    made: Made,
    export: impl FnOnce(
        &ExportControl,
        &mut dyn FnMut(ExportProgress),
    ) -> Result<ExportResult, ExportError>,
) -> JobEnd {
    let control = ExportControl::default();
    let preparing = match made {
        Made::Video => "preparing the stabilization and the sound",
        Made::Sound => "preparing the sound",
    };
    job.progress(Some(0.0), preparing);
    let mut last = -1.0f64;
    let result = cancelling(job, &control, || {
        export(&control, &mut |p| progress(job, made, &mut last, p))
    });
    match result {
        Ok(done) => {
            let bytes = std::fs::metadata(&done.path).map_or(0, |m| m.len());
            let extras: Vec<String> = done
                .extras
                .iter()
                .map(|(_, p)| p.to_string_lossy().into_owned())
                .collect();
            let length = match made {
                Made::Video => "frames",
                Made::Sound => "samples",
            };
            JobEnd::Done(json!({
                "path": done.path.to_string_lossy(),
                "bytes": bytes,
                length: done.frames,
                "encoder": done.encoder,
                "seconds": (done.elapsed.as_secs_f64() * 10.0).round() / 10.0,
                "extras": extras,
            }))
        }
        Err(ExportError::Cancelled) => JobEnd::Cancelled,
        Err(e) => JobEnd::Failed(e.to_string()),
    }
}

/// Runs `work` while a thread beside it checks every [`CANCEL_POLL`] whether `job` was
/// cancelled and then cancels `control`. The thread ends when `work` does.
fn cancelling<T>(job: &JobHandle, control: &ExportControl, work: impl FnOnce() -> T) -> T {
    std::thread::scope(|scope| {
        let (ended, end) = mpsc::channel::<()>();
        scope.spawn(move || {
            while end.recv_timeout(CANCEL_POLL) == Err(RecvTimeoutError::Timeout) {
                if job.cancelled() {
                    control.cancel();
                    return;
                }
            }
        });
        let out = work();
        drop(ended);
        out
    })
}

/// Reports an export's progress `p` as `job`'s, each half percent; `last` is the fraction
/// reported last.
fn progress(job: &JobHandle, made: Made, last: &mut f64, p: ExportProgress) {
    let f = f64::from(p.fraction());
    if f - *last < 0.005 {
        return;
    }
    *last = f;
    let done = match made {
        Made::Video => format!("{}/{} frames", p.frames_done, p.frames_total),
        Made::Sound => {
            let seconds = |frames: u64| frames / u64::from(SAMPLE_RATE);
            format!("{}/{} s", seconds(p.frames_done), seconds(p.frames_total))
        }
    };
    let note = match p.remaining() {
        Some(left) => format!("{done}, {} s left", left.as_secs()),
        None => done,
    };
    job.progress(Some(f), note);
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Instant;

    use super::*;
    use crate::jobs::{JobState, Jobs};
    use clipra_model::export::SoundFormat;
    use clipra_model::{FrameRate, Resolution};

    /// A format away from every default, so a test fails if a value slips through unchanged.
    fn project() -> Project {
        let mut project = Project::new("p", "Lisbon weekend");
        project.format.resolution = Resolution::Uhd;
        project.format.frame_rate = FrameRate::Fps60;
        project
    }

    const AV1_HIGH_OFF: ExportDefaults = ExportDefaults {
        codec: VideoCodec::Av1,
        quality: ExportQuality::High,
        captions: CaptionMode::Off,
    };

    const HEVC_HIGH_SRT: ExportDefaults = ExportDefaults {
        codec: VideoCodec::Hevc,
        quality: ExportQuality::High,
        captions: CaptionMode::Srt,
    };

    /// A never-exported project starts from the Export defaults, at its own resolution and
    /// frame rate; without any defaults, as `ExportSettings::for_project` (#99).
    #[test]
    fn a_never_exported_project_starts_from_the_export_defaults() {
        let project = project();
        assert_eq!(
            starting_settings(&project, Some(AV1_HIGH_OFF), |_| true),
            ExportSettings {
                codec: VideoCodec::Av1,
                quality: ExportQuality::High,
                captions: CaptionMode::Off,
                ..ExportSettings::for_project(&project.format)
            }
        );
        assert_eq!(
            starting_settings(&project, None, |_| true),
            ExportSettings::for_project(&project.format)
        );
    }

    /// A default codec this machine can't encode starts as H.264 instead, keeping the
    /// defaults' quality and captions.
    #[test]
    fn a_default_codec_this_machine_cannot_encode_starts_as_h264() {
        let project = project();
        let started = starting_settings(&project, Some(HEVC_HIGH_SRT), |codec| {
            codec != VideoCodec::Hevc
        });
        assert_eq!(
            started,
            ExportSettings {
                codec: VideoCodec::H264,
                ..HEVC_HIGH_SRT.for_project(&project.format)
            }
        );
    }

    /// A project with its own settings keeps them, whatever the Export defaults say.
    #[test]
    fn a_project_with_its_own_settings_keeps_them() {
        let mut project = project();
        let own = ExportSettings {
            resolution: Resolution::Hd,
            frame_rate: FrameRate::Fps24,
            codec: VideoCodec::Av1,
            quality: ExportQuality::Smaller,
            custom_mbps: Some(9.5),
            captions: CaptionMode::Off,
            extras: [ExportExtra::Cover].into(),
            cover_us: 1_000_000,
            sound_format: SoundFormat::Mp3,
            sound_rate: 44_100,
        };
        project.export_settings = Some(own.clone());
        assert_eq!(
            starting_settings(&project, Some(HEVC_HIGH_SRT), |_| true),
            own
        );
    }

    /// The same own settings, but with a codec this machine can't encode: only the codec moves
    /// to H.264, everything else of the project's own settings stays.
    #[test]
    fn an_own_codec_this_machine_cannot_encode_becomes_h264() {
        let mut project = project();
        let own = ExportSettings {
            resolution: Resolution::Hd,
            frame_rate: FrameRate::Fps24,
            codec: VideoCodec::Hevc,
            quality: ExportQuality::Smaller,
            custom_mbps: Some(9.5),
            captions: CaptionMode::Off,
            extras: [ExportExtra::Cover].into(),
            cover_us: 1_000_000,
            sound_format: SoundFormat::Mp3,
            sound_rate: 44_100,
        };
        project.export_settings = Some(own.clone());
        let started = starting_settings(&project, Some(HEVC_HIGH_SRT), |codec| {
            codec != VideoCodec::Hevc
        });
        assert_eq!(
            started,
            ExportSettings {
                codec: VideoCodec::H264,
                ..own
            }
        );
    }

    /// #181: a job's cancel during the preparation reaches the export at its next stop check,
    /// before the first frame, and the job ends cancelled within `job_cancel`'s wait. The export
    /// here prepares as `export_project` does (the stabilization analysis, then
    /// `sound_prep::prepare`), asking its control's stop check before each step, for up to 5 s,
    /// and only then renders a frame.
    #[test]
    fn a_cancel_during_the_preparation_stops_the_export_before_its_first_frame() {
        let jobs = Jobs::new("h");
        let rendered = Arc::new(AtomicU64::new(0));
        let frames = rendered.clone();
        let (preparing, prepares) = mpsc::channel();
        let job = jobs.start("export", "Export of Lisbon weekend", move |job| {
            export_job(job, Made::Video, |control, progress| {
                preparing.send(()).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while Instant::now() < until {
                    if control.stop_check() {
                        return Err(ExportError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                frames.fetch_add(1, Ordering::Relaxed);
                progress(ExportProgress {
                    frames_done: 1,
                    frames_total: 90,
                    elapsed: Duration::from_millis(30),
                });
                Err(if control.is_cancelled() {
                    ExportError::Cancelled
                } else {
                    ExportError::Gpu("the test renders one frame".into())
                })
            })
        });
        prepares.recv().unwrap();

        // As job_cancel does.
        job.cancel();
        let state = job.wait(Duration::from_secs(10), &AtomicBool::new(false), &|_, _| {});
        assert_eq!(state, JobState::Cancelled);
        assert_eq!(
            rendered.load(Ordering::Relaxed),
            0,
            "the cancel reached the export only after a frame"
        );
    }
}
