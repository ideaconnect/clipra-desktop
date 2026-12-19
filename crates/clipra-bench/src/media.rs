//! The bench media and the projects made of them.
//!
//! The sources stand in for phone and camera footage: noisy test patterns (so they cost what
//! real footage costs to decode), a key frame every second, B-frames, H.264 and HEVC, AAC
//! sound. `clipra-bench media` makes them with the `ffmpeg` program (libx264 and libx265, on
//! the developer's machine only; they are never shipped); `cargo xtask budgets` copies them to a
//! remote machine.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clipra_engine::import::inspect;
use clipra_model::{
    Clip, ClipType, Effect, Format, FrameRate, Keyframed, Layer, MediaAsset, MediaRef, Project,
    Resolution, Transform,
};

/// One generated source.
pub struct Source {
    pub name: &'static str,
    hevc: bool,
    size: (u32, u32),
    fps: u32,
    seconds: u32,
    mbps: u32,
    /// Hue turn of the pattern, so that no two sources are the same picture.
    hue: u32,
    tone_hz: u32,
}

const fn source(
    name: &'static str,
    hevc: bool,
    size: (u32, u32),
    fps: u32,
    seconds: u32,
) -> Source {
    Source {
        name,
        hevc,
        size,
        fps,
        seconds,
        mbps: 0,
        hue: 0,
        tone_hz: 330,
    }
}

const UHD: (u32, u32) = (3840, 2160);
const FHD: (u32, u32) = (1920, 1080);

/// 4K30 phone-like footage, 45 s (the 42 s exports read 42 s of each).
pub const UHD30: [Source; 3] = [
    Source {
        mbps: 45,
        ..source("uhd30-a-h264.mp4", false, UHD, 30, 45)
    },
    Source {
        mbps: 35,
        hue: 120,
        tone_hz: 440,
        ..source("uhd30-b-hevc.mp4", true, UHD, 30, 45)
    },
    Source {
        mbps: 45,
        hue: 240,
        tone_hz: 550,
        ..source("uhd30-c-h264.mp4", false, UHD, 30, 45)
    },
];

/// 1080p60 footage for the 6-layer project, 15 s each.
pub const FHD60: [Source; 6] = [
    Source {
        mbps: 20,
        ..source("fhd60-1.mp4", false, FHD, 60, 15)
    },
    Source {
        mbps: 20,
        hue: 60,
        ..source("fhd60-2.mp4", false, FHD, 60, 15)
    },
    Source {
        mbps: 20,
        hue: 120,
        ..source("fhd60-3.mp4", false, FHD, 60, 15)
    },
    Source {
        mbps: 20,
        hue: 180,
        ..source("fhd60-4.mp4", false, FHD, 60, 15)
    },
    Source {
        mbps: 20,
        hue: 240,
        ..source("fhd60-5.mp4", false, FHD, 60, 15)
    },
    Source {
        mbps: 20,
        hue: 300,
        ..source("fhd60-6.mp4", false, FHD, 60, 15)
    },
];

/// 1080p30 footage for the Cutout runs, 15 s.
pub const FHD30: Source = Source {
    mbps: 15,
    hue: 90,
    ..source("fhd30.mp4", false, FHD, 30, 15)
};

/// The mobile golden speech clip (42 s of English, `tests/media/speech-english-16k.wav`).
pub const SPEECH: &str = "speech.wav";

/// Every source, for `clipra-bench media`.
pub fn all() -> impl Iterator<Item = &'static Source> {
    UHD30
        .iter()
        .chain(FHD60.iter())
        .chain(std::iter::once(&FHD30))
}

/// The speech clip of this checkout, when the bench runs from one.
fn repo_speech() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/speech-english-16k.wav")
}

/// Makes the media that `dir` lacks. Needs the `ffmpeg` program with libx264 and libx265.
pub fn make(dir: &Path, speech: Option<&Path>) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let speech_out = dir.join(SPEECH);
    if !speech_out.is_file() {
        let from = speech.map(Path::to_path_buf).unwrap_or_else(repo_speech);
        std::fs::copy(&from, &speech_out)
            .with_context(|| format!("copy the speech clip from {}", from.display()))?;
    }
    for source in all() {
        let out = dir.join(source.name);
        if out.is_file() {
            continue;
        }
        eprintln!("making {}", out.display());
        let part = dir.join(format!("part-{}", source.name));
        let (w, h) = source.size;
        let pattern = format!(
            "testsrc2=size={w}x{h}:rate={fps},hue=h={hue},noise=alls=14:allf=t",
            fps = source.fps,
            hue = source.hue
        );
        let tone = format!("sine=frequency={}:sample_rate=48000", source.tone_hz);
        let gop = source.fps.to_string();
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "lavfi", "-i", &pattern, "-f", "lavfi", "-i", &tone])
            .args([
                "-t",
                &source.seconds.to_string(),
                "-map",
                "0:v",
                "-map",
                "1:a",
            ]);
        let rate = format!("{}M", source.mbps);
        let maxrate = format!("{}M", source.mbps * 6 / 5);
        let bufsize = format!("{}M", source.mbps * 2);
        if source.hevc {
            let params = format!("keyint={gop}:min-keyint={gop}:scenecut=0:log-level=error");
            cmd.args(["-c:v", "libx265", "-preset", "ultrafast", "-tag:v", "hvc1"])
                .args(["-x265-params", &params]);
        } else {
            cmd.args([
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-profile:v",
                "high",
            ])
            .args(["-g", &gop, "-keyint_min", &gop, "-sc_threshold", "0"]);
        }
        cmd.args(["-pix_fmt", "yuv420p", "-b:v", &rate, "-maxrate", &maxrate])
            .args([
                "-bufsize", &bufsize, "-c:a", "aac", "-b:a", "192k", "-ac", "2",
            ])
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(&part);
        let status = cmd
            .status()
            .context("start ffmpeg (the media are made with the ffmpeg program)")?;
        if !status.success() {
            bail!("ffmpeg failed making {}", source.name);
        }
        std::fs::rename(&part, &out)?;
    }
    Ok(())
}

/// The file of a medium in `dir`, or an error that says how to make it.
pub fn file(dir: &Path, name: &str) -> Result<PathBuf> {
    let path = dir.join(name);
    if !path.is_file() {
        bail!(
            "{} is missing: make the media with `clipra-bench media --out {}`",
            path.display(),
            dir.display()
        );
    }
    Ok(path)
}

/// The effects of each layer of the "2 effects each" projects: a look and a stylized effect.
const EFFECTS: [[(&str, f32); 2]; 3] = [
    [("cinematic", 1.0), ("vignette", 1.0)],
    [("vivid", 1.0), ("grain", 1.0)],
    [("warm", 1.0), ("blur", 0.5)],
];

/// Where layer `index` of `count` sits: the first fills the frame, the others are smaller and
/// spread over it, so every layer shows.
fn placement(index: usize, count: usize) -> Transform {
    let mut t = Transform::default();
    if index == 0 {
        return t;
    }
    if count <= 3 {
        t.scale = 0.5;
        t.x = if index == 1 { -0.25 } else { 0.25 };
    } else {
        const SPOTS: [(f32, f32); 5] = [
            (-0.3, -0.3),
            (0.3, -0.3),
            (-0.3, 0.3),
            (0.3, 0.3),
            (0.0, 0.0),
        ];
        let (x, y) = SPOTS[(index - 1) % SPOTS.len()];
        t.scale = 0.35;
        t.x = x;
        t.y = y;
    }
    t
}

/// A project of one clip per layer, each `duration_us` long from the start of its source, at
/// `resolution` and `frame_rate`; with two effects per clip when `effects` is set.
pub fn layered(
    name: &str,
    resolution: Resolution,
    frame_rate: FrameRate,
    sources: &[PathBuf],
    effects: bool,
    duration_us: i64,
) -> Result<Project> {
    let mut project = Project::new(format!("bench-{name}"), format!("Bench {name}"));
    project.format = Format {
        resolution,
        frame_rate,
        ..Format::default()
    };
    project.layers.clear();
    for (i, path) in sources.iter().enumerate() {
        let asset = asset(path)?;
        let mut clip = Clip::new(format!("clip-{}", i + 1), ClipType::Video, 0, duration_us);
        clip.source = Some(MediaRef::new(asset.id.clone(), 0, duration_us));
        clip.transform = Keyframed::new(placement(i, sources.len()));
        if effects {
            clip.effects = EFFECTS[i % EFFECTS.len()]
                .iter()
                .map(|(id, strength)| Effect::new(*id, *strength))
                .collect();
        }
        let mut layer = Layer::new(format!("L{}", i + 1));
        layer.clips.push(Arc::new(clip));
        project.layers.push(layer);
        if !project.media.iter().any(|m| m.id == asset.id) {
            project.media.push(asset);
        }
    }
    Ok(project)
}

/// The asset of the file at `path`, as an import makes it.
pub fn asset(path: &Path) -> Result<MediaAsset> {
    inspect(path).with_context(|| format!("inspect {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layer_shows() {
        assert_eq!(placement(0, 3), Transform::default());
        assert!(placement(1, 3).scale < 1.0 && placement(1, 3).x < 0.0);
        assert!(placement(2, 3).x > 0.0);
        let spots: Vec<(f32, f32)> = (1..6)
            .map(|i| (placement(i, 6).x, placement(i, 6).y))
            .collect();
        for (i, s) in spots.iter().enumerate() {
            assert!(!spots[..i].contains(s), "two layers at {s:?}");
        }
    }

    #[test]
    fn names_are_unique() {
        let names: Vec<&str> = all().map(|s| s.name).collect();
        for (i, n) in names.iter().enumerate() {
            assert!(!names[..i].contains(n), "{n}");
        }
    }
}
