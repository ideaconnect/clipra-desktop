//! The runs: each makes one or more measurements, in a process of its own (so that its memory
//! and GPU state are its own and a crash costs only its rows).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clipra_engine::cache::MediaCache;
use clipra_engine::library::Library;
use clipra_model::export::VideoCodec;
use clipra_model::{Cutout, FrameRate, Project, Resolution};
use clipra_platform::AppDirs;

use crate::measure::{self, Measurement};
use crate::playback::{self, Gpu, PREVIEW_MAX, Preview, fit_within, preview_timeline};
use crate::{ai, exporting, media, window};

/// Where a run finds its inputs and puts its files.
#[derive(Clone, Debug)]
pub struct Paths {
    pub media: PathBuf,
    pub models: PathBuf,
    pub work: PathBuf,
    pub clipra: PathBuf,
}

/// A run and the measurements it makes.
pub struct Run {
    pub name: &'static str,
    /// Needs a Wayland display.
    pub windowed: bool,
    pub makes: &'static [&'static str],
}

pub const RUNS: &[Run] = &[
    Run {
        name: "start",
        windowed: true,
        makes: &["start", "start-first"],
    },
    Run {
        name: "open",
        windowed: false,
        makes: &["open"],
    },
    Run {
        name: "preview-4k30",
        windowed: false,
        makes: &["preview-4k30"],
    },
    Run {
        name: "preview-1080p60",
        windowed: false,
        makes: &["preview-1080p60"],
    },
    Run {
        name: "preview-1080p30",
        windowed: false,
        makes: &["preview-1080p30"],
    },
    Run {
        name: "seek-4k30",
        windowed: false,
        makes: &["seek-4k30", "seek-4k30-first", "step-4k30"],
    },
    Run {
        name: "seek-1080p30",
        windowed: false,
        makes: &["seek-1080p30", "seek-1080p30-first", "step-1080p30"],
    },
    Run {
        name: "export-4k30-hevc",
        windowed: false,
        makes: &["export-4k30-hevc"],
    },
    Run {
        name: "export-4k30-h264",
        windowed: false,
        makes: &["export-4k30-h264"],
    },
    Run {
        name: "export-4k30-av1",
        windowed: false,
        makes: &["export-4k30-av1"],
    },
    Run {
        name: "export-1080p30-hevc",
        windowed: false,
        makes: &["export-1080p30-hevc"],
    },
    Run {
        name: "export-1080p30-h264",
        windowed: false,
        makes: &["export-1080p30-h264"],
    },
    Run {
        name: "export-1080p30-av1",
        windowed: false,
        makes: &["export-1080p30-av1"],
    },
    Run {
        name: "captions",
        windowed: false,
        makes: &["captions-base"],
    },
    Run {
        name: "voice-cleanup",
        windowed: false,
        makes: &["voice-cleanup"],
    },
    Run {
        name: "cutout",
        windowed: false,
        makes: &["cutout-masks", "cutout-1080p", "cutout-720p"],
    },
    Run {
        name: "timeline",
        windowed: true,
        makes: &["timeline"],
    },
];

pub fn find(name: &str) -> Option<&'static Run> {
    RUNS.iter().find(|r| r.name == name)
}

/// The project duration of the 42 s budgets.
const EXPORT_US: i64 = 42_000_000;
/// How long the preview runs play before and while they count.
const WARM_UP: Duration = Duration::from_secs(1);
const PLAY: Duration = Duration::from_secs(10);
/// Seeks per seek run (and one more first, which opens the decoders).
const SEEKS: usize = 15;

fn files(dir: &Path, sources: &[media::Source]) -> Result<Vec<PathBuf>> {
    sources.iter().map(|s| media::file(dir, s.name)).collect()
}

/// The 3-layer 4K30 project of the reference budgets.
fn uhd30(paths: &Paths) -> Result<Project> {
    let sources = files(&paths.media, &media::UHD30)?;
    media::layered(
        "4k30",
        Resolution::Uhd,
        FrameRate::Fps30,
        &sources,
        true,
        EXPORT_US,
    )
}

/// The 3-layer 1080p30 project from 4K sources of the minimum machine's budgets.
fn fhd30(paths: &Paths) -> Result<Project> {
    let sources = files(&paths.media, &media::UHD30)?;
    media::layered(
        "1080p30",
        Resolution::Fhd,
        FrameRate::Fps30,
        &sources,
        true,
        EXPORT_US,
    )
}

/// The 6-layer 1080p60 project.
fn fhd60(paths: &Paths) -> Result<Project> {
    let sources = files(&paths.media, &media::FHD60)?;
    media::layered(
        "1080p60",
        Resolution::Fhd,
        FrameRate::Fps60,
        &sources,
        false,
        14_000_000,
    )
}

/// A person cut out over a background video, at `resolution`.
fn cutout_project(paths: &Paths, resolution: Resolution) -> Result<Project> {
    let sources = vec![
        media::file(&paths.media, media::FHD60[0].name)?,
        media::file(&paths.media, media::FHD30.name)?,
    ];
    let mut project = media::layered(
        "cutout",
        resolution,
        FrameRate::Fps30,
        &sources,
        false,
        14_000_000,
    )?;
    let person = Arc::make_mut(&mut project.layers[1].clips[0]);
    person.transform.value = Default::default();
    person.cutout = Some(Cutout::default());
    Ok(project)
}

fn cache(paths: &Paths) -> MediaCache {
    MediaCache::new(paths.work.join("cache"))
}

/// The size the editor draws `project`'s preview at.
fn editor_preview(project: &Project) -> (u32, u32) {
    let size = project.format.output_size();
    fit_within((size.width as u32, size.height as u32), PREVIEW_MAX)
}

fn output_size(project: &Project) -> (u32, u32) {
    let size = project.format.output_size();
    (size.width as u32, size.height as u32)
}

fn play(
    gpu: &Gpu,
    paths: &Paths,
    id: &str,
    project: &Project,
    size: (u32, u32),
) -> Result<Measurement> {
    let timeline = preview_timeline(project, &cache(paths), size);
    let mut preview = Preview::new(gpu, timeline);
    let stats = preview.play(2_000_000, WARM_UP, PLAY);
    Ok(Measurement::new(
        id,
        stats.fps,
        "fps",
        format!(
            "{} s played, frames drawn in {:.1} ms (median), {:.1} ms (99th percentile)",
            PLAY.as_secs(),
            stats.frame_percentile(0.5),
            stats.frame_percentile(0.99)
        ),
    ))
}

fn seeks(
    gpu: &Gpu,
    paths: &Paths,
    id: &str,
    project: &Project,
    size: (u32, u32),
) -> Result<Vec<Measurement>> {
    let timeline = preview_timeline(project, &cache(paths), size);
    let frame_rate = timeline.frame_rate;
    let mut preview = Preview::new(gpu, timeline);
    // The decoders open on the first.
    preview
        .seek(500_000, Duration::from_secs(10))
        .context("the first frame never showed")?;
    let (mut exact, mut first) = (Vec::new(), Vec::new());
    for at in playback::seek_positions(preview.duration_us(), SEEKS, frame_rate) {
        let took = preview
            .seek(at, Duration::from_secs(5))
            .with_context(|| format!("the frame at {at} us never showed"))?;
        exact.push(took.exact.as_secs_f64() * 1000.0);
        first.push(took.first.as_secs_f64() * 1000.0);
    }
    // Frame steps (Right): ten, one frame each, from inside a GOP.
    let frame = 1_000_000 / i64::from(frame_rate.max(1));
    let from = 10_500_000 / frame * frame + frame / 3;
    preview
        .seek(from, Duration::from_secs(5))
        .context("the step's start never showed")?;
    let mut steps = Vec::new();
    for k in 1..=10 {
        let took = preview
            .seek(from + k * frame, Duration::from_secs(5))
            .context("a step's frame never showed")?;
        steps.push(took.exact.as_secs_f64() * 1000.0);
    }
    let step_id = id.replace("seek", "step");
    Ok(vec![
        Measurement::new(
            &step_id,
            measure::max(&steps),
            "ms",
            format!(
                "slowest of 10 steps of one frame (median {:.0} ms)",
                measure::median(&steps)
            ),
        ),
        Measurement::new(
            id,
            measure::max(&exact),
            "ms",
            format!(
                "slowest of {SEEKS} seeks to the exact frame due (median {:.0} ms); sources with a \
                 key frame every second",
                measure::median(&exact)
            ),
        ),
        Measurement::new(
            &format!("{id}-first"),
            measure::max(&first),
            "ms",
            format!(
                "slowest of {SEEKS} (median {:.0} ms): every layer shows a frame decoded on the way",
                measure::median(&first)
            ),
        ),
    ])
}

fn open(gpu: &Gpu, paths: &Paths) -> Result<Measurement> {
    let dirs = AppDirs::under(&paths.work.join("open"));
    let library = Library::new(dirs);
    let project = uhd30(paths)?;
    library.save(&project)?;
    let cache = cache(paths);
    let mut times = Vec::new();
    for _ in 0..5 {
        let started = std::time::Instant::now();
        let project = library.load(&project.id)?;
        let size = editor_preview(&project);
        let mut preview = Preview::new(gpu, preview_timeline(&project, &cache, size));
        preview
            .seek(0, Duration::from_secs(10))
            .context("the first frame never showed")?;
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(Measurement::new(
        "open",
        measure::median(&times),
        "ms",
        format!(
            "median of 5: read, render timeline, decoders and first frame drawn (first {:.0} ms)",
            times[0]
        ),
    ))
}

fn export(
    gpu: &Gpu,
    paths: &Paths,
    id: &str,
    project: &Project,
    codec: VideoCodec,
) -> Result<Measurement> {
    let out = paths.work.join(format!("{id}.mp4"));
    let done = exporting::run(gpu, &cache(paths), project, codec, &out)?;
    let secs = done.elapsed.as_secs_f64();
    Ok(Measurement::new(
        id,
        secs,
        "s",
        format!(
            "{} frames with {} ({:.0} fps), {:.0} MB",
            done.frames,
            done.encoder,
            done.frames as f64 / secs,
            done.megabytes
        ),
    ))
}

fn captions(paths: &Paths) -> Result<Measurement> {
    let mut times = Vec::new();
    let mut place = String::new();
    for _ in 0..3 {
        let (took, on) = ai::captions(&paths.models, &paths.media, &cache(paths))?;
        times.push(took.as_secs_f64());
        place = on;
    }
    Ok(Measurement::new(
        "captions-base",
        measure::median(&times),
        "s",
        format!(
            "median of 3 (first {:.2} s): model loaded, sound read, language detected, on {place}",
            times[0]
        ),
    ))
}

fn voice_cleanup(paths: &Paths) -> Result<Measurement> {
    let mut times = Vec::new();
    let mut detail = String::new();
    for _ in 0..3 {
        let (took, length, place) = ai::voice_cleanup(&paths.models, &paths.media)?;
        times.push(took.as_secs_f64());
        detail = format!(
            "{:.0} s of 48 kHz speech on the {place}",
            length.as_secs_f64()
        );
    }
    Ok(Measurement::new(
        "voice-cleanup",
        measure::median(&times),
        "s",
        format!("median of 3, {detail}"),
    ))
}

fn cutout(gpu: &Gpu, paths: &Paths) -> Result<Vec<Measurement>> {
    let cache = cache(paths);
    let person = media::file(&paths.media, media::FHD30.name)?;
    let (took, frames) = ai::cutout_masks(&cache, &person)?;
    let masks = Measurement::new(
        "cutout-masks",
        frames as f64 / took.as_secs_f64(),
        "fps",
        format!(
            "{frames} frames in {:.1} s (decoded in software, as the job does)",
            took.as_secs_f64()
        ),
    );
    let fhd = cutout_project(paths, Resolution::Fhd)?;
    let hd = cutout_project(paths, Resolution::Hd)?;
    Ok(vec![
        masks,
        play(gpu, paths, "cutout-1080p", &fhd, output_size(&fhd))?,
        play(gpu, paths, "cutout-720p", &hd, output_size(&hd))?,
    ])
}

/// Makes the measurements of run `name`.
pub fn run(name: &str, paths: &Paths) -> Result<Vec<Measurement>> {
    std::fs::create_dir_all(&paths.work)?;
    if let Some(run) = find(name)
        && run.windowed
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            bail!("no Wayland display");
        }
        return match name {
            "start" => window::start(&paths.clipra, &paths.work, &paths.media, 5),
            _ => Ok(vec![window::timeline(&paths.clipra, &paths.work)?]),
        };
    }
    let gpu = Gpu::new()?;
    log::info!("GPU: {}", gpu.describe());
    let codec = |id: &str| {
        if id.ends_with("hevc") {
            VideoCodec::Hevc
        } else if id.ends_with("av1") {
            VideoCodec::Av1
        } else {
            VideoCodec::H264
        }
    };
    Ok(match name {
        "open" => vec![open(&gpu, paths)?],
        "preview-4k30" => {
            let p = uhd30(paths)?;
            vec![play(&gpu, paths, name, &p, editor_preview(&p))?]
        }
        "preview-1080p60" => {
            let p = fhd60(paths)?;
            vec![play(&gpu, paths, name, &p, editor_preview(&p))?]
        }
        "preview-1080p30" => {
            let p = fhd30(paths)?;
            vec![play(&gpu, paths, name, &p, output_size(&p))?]
        }
        "seek-4k30" => {
            let p = uhd30(paths)?;
            seeks(&gpu, paths, name, &p, editor_preview(&p))?
        }
        "seek-1080p30" => {
            let p = fhd30(paths)?;
            seeks(&gpu, paths, name, &p, output_size(&p))?
        }
        _ if name.starts_with("export-4k30-") => {
            vec![export(&gpu, paths, name, &uhd30(paths)?, codec(name))?]
        }
        _ if name.starts_with("export-1080p30-") => {
            vec![export(&gpu, paths, name, &fhd30(paths)?, codec(name))?]
        }
        "captions" => vec![captions(paths)?],
        "voice-cleanup" => vec![voice_cleanup(paths)?],
        "cutout" => cutout(&gpu, paths)?,
        other => bail!("no run {other}"),
    })
}
