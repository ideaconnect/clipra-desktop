//! Export (spec section 16; the mobile `ExportViewModel`, `ExportProgressViewModel`,
//! `ExportManager` and Saved screen): the export settings, the running export and the saved
//! video, the export's status in the editor header, and the questions asked before an export
//! leaves clips out or is cut short.
//!
//! One export at a time. It renders a snapshot of the project from the original media on its
//! own thread (`export_run`), so editing goes on meanwhile; the header shows how far it is, and a
//! desktop notification says when it ends while the window is in the background.
//!
//! A project that is only sound (`Project::is_sound_only`, #326) exports a sound file, whatever
//! this machine encodes. Every page asks that of the project it shows: the opened one, the running
//! export's or the saved one, as the open project may have changed since.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_engine::export::{ExportControl, ExportError, ExportResult};
use clipra_engine::resolver::DesktopResolver;
use clipra_gpu::EncodeExtent;
use clipra_media::{
    EncoderBackend, EncoderChoice, FrameLimit, SoftwareLimit, VideoCodecKind, VideoEncoder,
    openh264,
};
use clipra_model::export::left_out::{LeftOut, LeftOutClip};
use clipra_model::export::work::{ExportClock, ExportWork, TimeLeft};
use clipra_model::export::{
    CaptionMode, ExportDefaults, ExportExtra, ExportQuality, ExportSettings, SoundFormat,
    VideoCodec, format_estimate,
};
use clipra_model::{
    ClipType, Format, FrameRate, Project, Resolution, SetExportSettings, Size, Srt,
};
use clipra_platform::pick_save_path;
use slint::platform::Key;
use slint::winit_030::WinitWindowAccessor;
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use crate::app::{Ui, leave_after_event, with_ui};
use crate::export_run::{self, Failure};
use crate::labels;
use crate::tr::{tr, tr_n, trf};
use crate::{
    ExportCodecView, ExportExtraView, ExportPage, ExportQuestion, ExportState, ExportStatus,
    LeftOutView, Screen, SegmentItem,
};

/// The cover's long side (mobile `COVER_SIDE`) and the filmstrip frames' (`STRIP_SIDE`).
const COVER_SIDE: u32 = 1280;
const STRIP_SIDE: u32 = 160;
/// Frames in the filmstrip (mobile `STRIP_FRAMES`).
const STRIP_FRAMES: i64 = 12;
/// How long quitting waits for a cancelled export to delete its partial file.
const QUIT_WAIT: Duration = Duration::from_secs(5);

/// The Quality presets, in the row's order (Export, and Settings' Export defaults).
pub const QUALITIES: [ExportQuality; 3] = [
    ExportQuality::Smaller,
    ExportQuality::Recommended,
    ExportQuality::High,
];
/// The Quality row after the presets: Custom (desktop), a bitrate typed in Mbps.
const CUSTOM_QUALITY: usize = QUALITIES.len();
/// The Captions row's modes, in its order (Export, and Settings' Export defaults).
pub const CAPTION_MODES: [CaptionMode; 3] =
    [CaptionMode::BurnIn, CaptionMode::Srt, CaptionMode::Off];

/// The formats Export offers for a sound file (#326), in the row's order: MP3 has no encoder yet
/// (#348).
const SOUND_FORMATS: [SoundFormat; 1] = [SoundFormat::Wav];

/// How this machine encodes a codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// On the GPU (Vulkan Video, or VA-API where Vulkan Video can't).
    Hardware,
    /// With an allowed software encoder: slower, so the screen says so.
    Software,
    /// H.264 that the GPU can't encode, without a working OpenH264 the user allows: Cisco's
    /// binary can be downloaded (or turned back on), and the screen offers it (ADR 0002).
    NeedsOpenH264,
    /// Not at all: the codec is shown, disabled, with the reason.
    Missing,
}

impl Encoding {
    /// Whether an export can start with it.
    pub fn encodes(self) -> bool {
        matches!(self, Encoding::Hardware | Encoding::Software)
    }
}

fn codec_kind(codec: VideoCodec) -> VideoCodecKind {
    match codec {
        VideoCodec::H264 => VideoCodecKind::H264,
        VideoCodec::Hevc => VideoCodecKind::Hevc,
        VideoCodec::Av1 => VideoCodecKind::Av1,
    }
}

/// How `codec` encodes, from the backends of the encoders this machine may use for it
/// (`backends`, from [`VideoEncoder::available`], which lists a GPU encoder only when the GPU
/// encodes that very codec, and OpenH264 only when the user allows it and it opens), and whether
/// OpenH264 could be downloaded for this machine (`openh264`). OpenH264 is never offered when the
/// GPU encodes H.264, through Vulkan Video or VA-API.
pub fn encoding(codec: VideoCodec, backends: &[EncoderBackend], openh264: bool) -> Encoding {
    if backends.iter().any(|b| b.is_hardware()) {
        Encoding::Hardware
    } else if backends.contains(&EncoderBackend::Software) {
        Encoding::Software
    } else if codec == VideoCodec::H264 && openh264 {
        Encoding::NeedsOpenH264
    } else {
        Encoding::Missing
    }
}

/// The largest frames a codec's encoders take here (#21, #22).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameLimits {
    /// The GPU's encoder through Vulkan Video, from its maximum coded extent; `None` when Vulkan
    /// Video doesn't encode the codec here or the driver gave no extent (with no VA-API limit
    /// either, every size is offered then, as before).
    pub gpu: Option<EncodeExtent>,
    /// The GPU's encoder through VA-API, from its surfaces, which the export tries after Vulkan
    /// Video; `None` when VA-API doesn't encode the codec here, or when Vulkan Video, tried
    /// first, takes every size.
    pub vaapi: Option<EncodeExtent>,
    /// The software encoder's, when one encodes the codec here or will once OpenH264 is there.
    pub software: Option<SoftwareLimit>,
}

/// The frame limits of `codec`'s encoders (`encoders`, from [`VideoEncoder::available`]): the
/// GPU's through Vulkan Video and VA-API, and the software encoder's when it is among them, or
/// when H.264 waits for OpenH264 (`encoding`).
pub fn frame_limits(
    codec: VideoCodec,
    encoding: Encoding,
    encoders: &[EncoderChoice],
) -> FrameLimits {
    let limit = |backend| {
        encoders
            .iter()
            .find(|e| e.backend == backend)
            .map(|e| e.limit)
    };
    let gpu = |limit: Option<FrameLimit>| match limit {
        Some(FrameLimit::Gpu(extent)) => Some(extent),
        _ => None,
    };
    let vulkan = limit(EncoderBackend::Vulkan);
    let software = limit(EncoderBackend::Software).is_some() || encoding == Encoding::NeedsOpenH264;
    FrameLimits {
        gpu: gpu(vulkan),
        vaapi: if vulkan == Some(FrameLimit::Unknown) {
            None
        } else {
            gpu(limit(EncoderBackend::Vaapi))
        },
        software: if software {
            codec_kind(codec).software_limit()
        } else {
            None
        },
    }
}

/// Why a frame size is off for a codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooLarge {
    /// Larger than the GPU's encoders take, with no software encoder here that takes it: the
    /// limit of the last one the export tries (VA-API's where it encodes the codec, else Vulkan
    /// Video's).
    ForGpu(EncodeExtent),
    /// Larger than the software encoder takes.
    ForSoftware,
}

/// How a codec that encodes as `encoding` encodes a frame of `size` with its encoders'
/// `limits`, in the order the export opens them: on the GPU where Vulkan Video or VA-API takes
/// the frame; in software where neither does and the software encoder can; or not, and why. A
/// codec that is `Missing` stays so.
pub fn encoding_at(
    encoding: Encoding,
    limits: FrameLimits,
    size: Size,
) -> Result<Encoding, TooLarge> {
    let (width, height) = (size.width.max(0) as u32, size.height.max(0) as u32);
    let software = limits.software.is_none_or(|l| l.takes(width, height));
    match encoding {
        Encoding::Hardware => match limits.vaapi.or(limits.gpu) {
            Some(last)
                if ![limits.gpu, limits.vaapi]
                    .iter()
                    .flatten()
                    .any(|gpu| gpu.takes(width, height)) =>
            {
                if limits.software.is_some() && software {
                    Ok(Encoding::Software)
                } else {
                    Err(TooLarge::ForGpu(last))
                }
            }
            _ => Ok(Encoding::Hardware),
        },
        Encoding::Software | Encoding::NeedsOpenH264 if !software => Err(TooLarge::ForSoftware),
        _ => Ok(encoding),
    }
}

/// The output size of `resolution` in the project's format: its ratio, at that short side.
fn size_at(format: &Format, resolution: Resolution) -> Size {
    Format {
        resolution,
        ..*format
    }
    .output_size()
}

/// [`encoding_at`] of every resolution, in [`Resolution::ALL`] order, for `settings`' codec in
/// the project's `format`, with the output size it checked: the Resolution row enables the `Ok`
/// ones.
pub fn resolutions_at(
    settings: &ExportSettings,
    encodings: &[Encoding; 3],
    limits: &[FrameLimits; 3],
    format: &Format,
) -> [(Size, Result<Encoding, TooLarge>); 4] {
    let codec = codec_index(settings.codec);
    Resolution::ALL.map(|resolution| {
        let size = size_at(format, resolution);
        (size, encoding_at(encodings[codec], limits[codec], size))
    })
}

/// Why resolutions of the row are off: the reason of the smallest one (#21), or nothing while
/// every one is on.
pub fn resolution_notice(codec: VideoCodec, rows: &[(Size, Result<Encoding, TooLarge>)]) -> String {
    match rows
        .iter()
        .find_map(|(size, at)| at.err().map(|e| (size, e)))
    {
        Some((_, TooLarge::ForGpu(gpu))) => trf(
            "This GPU encodes {} up to {} × {}.",
            &[&codec_label(codec), &gpu.max_width, &gpu.max_height],
        ),
        Some((size, TooLarge::ForSoftware)) => trf(
            "The software {} encoder can't encode {} × {}.",
            &[&codec_label(codec), &size.width, &size.height],
        ),
        None => String::new(),
    }
}

/// The note under the codecs: that the chosen codec (`encoding` here, `at` at the chosen
/// `size`) encodes in software, which is slower; at this size only, where the GPU encodes the
/// codec but not a frame this large (#21).
pub fn codec_notice(
    codec: VideoCodec,
    encoding: Encoding,
    at: Result<Encoding, TooLarge>,
    size: Size,
) -> String {
    match (encoding, at) {
        (Encoding::Software, _) => trf(
            "This GPU can't encode {}: Clipra uses a slower software encoder.",
            &[&codec_label(codec)],
        ),
        (Encoding::Hardware, Ok(Encoding::Software)) => trf(
            "This GPU can't encode {} at {} × {}: Clipra uses a slower software encoder.",
            &[&codec_label(codec), &size.width, &size.height],
        ),
        _ => String::new(),
    }
}

/// How each of [`VideoCodec::ALL`] encodes here, and its encoders' frame limits: what
/// [`VideoEncoder::available`] lists, the encoders the export opens in that order.
pub fn encodings(ui: &Rc<Ui>) -> ([Encoding; 3], [FrameLimits; 3]) {
    let hw = ui.ctx.hw.as_deref();
    // FFmpeg has the OpenH264 encoder and Clipra a download of Cisco's binary for this system.
    let openh264 = openh264::supported() && clipra_ml::codecs::openh264().is_some();
    let each = VideoCodec::ALL.map(|codec| {
        let encoders = VideoEncoder::available(codec_kind(codec), hw);
        let backends: Vec<EncoderBackend> = encoders.iter().map(|e| e.backend).collect();
        let encoding = encoding(codec, &backends, openh264);
        (encoding, frame_limits(codec, encoding, &encoders))
    });
    (
        each.map(|(encoding, _)| encoding),
        each.map(|(_, limits)| limits),
    )
}

pub fn codec_index(codec: VideoCodec) -> usize {
    VideoCodec::ALL
        .iter()
        .position(|c| *c == codec)
        .unwrap_or(0)
}

fn resolution_index(resolution: Resolution) -> usize {
    Resolution::ALL
        .iter()
        .position(|r| *r == resolution)
        .unwrap_or(0)
}

/// `settings` that this machine encodes (mobile `fit`): H.264 instead of a codec it can't
/// encode, then the largest resolution up to the chosen one whose frame, in the project's
/// `format`, the codec's encoders take (#21). 720p stays when nothing fits.
pub fn fit(
    settings: ExportSettings,
    encodings: &[Encoding; 3],
    limits: &[FrameLimits; 3],
    format: &Format,
) -> ExportSettings {
    let mut fitted = if encodings[codec_index(settings.codec)] == Encoding::Missing {
        ExportSettings {
            codec: VideoCodec::H264,
            ..settings
        }
    } else {
        settings
    };
    let codec = codec_index(fitted.codec);
    let mut at = resolution_index(fitted.resolution);
    while at > 0
        && encoding_at(
            encodings[codec],
            limits[codec],
            size_at(format, Resolution::ALL[at]),
        )
        .is_err()
    {
        at -= 1;
    }
    fitted.resolution = Resolution::ALL[at];
    fitted
}

/// [`fit`] for `project`'s export. A sound file (#326) needs no encoder, so the picture's settings
/// stay as they were chosen, for when there is a picture again.
fn fit_project(
    project: &Project,
    settings: ExportSettings,
    encodings: &[Encoding; 3],
    limits: &[FrameLimits; 3],
) -> ExportSettings {
    if project.is_sound_only() {
        settings
    } else {
        fit(settings, encodings, limits, &project.format)
    }
}

/// Whether Export can start on `project`: it has something in it, and this machine encodes the
/// frame chosen (`at`, from [`resolutions_at`]), which a sound file (#326) doesn't ask.
fn can_export(project: &Project, at: Result<Encoding, TooLarge>) -> bool {
    project.duration_us() > 0 && (project.is_sound_only() || at.is_ok_and(Encoding::encodes))
}

/// The settings Export opens with (mobile `ExportViewModel`): the project's own, kept by its last
/// export (#58), or for its first export the Export defaults of Settings (`defaults`, #25) at the
/// project's resolution and frame rate; then what this machine encodes ([`fit`]). The cover
/// starts at the `playhead`.
pub fn opening_settings(
    project: &Project,
    defaults: Option<ExportDefaults>,
    playhead: i64,
    encodings: &[Encoding; 3],
    limits: &[FrameLimits; 3],
) -> ExportSettings {
    let wanted = project
        .export_settings
        .clone()
        .unwrap_or_else(|| defaults.unwrap_or_default().for_project(&project.format));
    fit_project(
        project,
        ExportSettings {
            // Not the very end, where nothing is on screen any more.
            cover_us: playhead.clamp(0, (project.duration_us() - 1).max(0)),
            ..wanted
        },
        encodings,
        limits,
    )
}

/// The Quality row the settings show: their preset, or Custom.
pub fn quality_row(settings: &ExportSettings) -> usize {
    match settings.custom_mbps {
        Some(_) => CUSTOM_QUALITY,
        None => QUALITIES
            .iter()
            .position(|q| *q == settings.quality)
            .unwrap_or(1),
    }
}

/// The settings with Quality row `row` picked: a preset, or Custom, which starts from the
/// bitrate shown, to one decimal.
pub fn with_quality(settings: &ExportSettings, row: usize) -> Option<ExportSettings> {
    if let Some(&quality) = QUALITIES.get(row) {
        return Some(ExportSettings {
            quality,
            custom_mbps: None,
            ..settings.clone()
        });
    }
    if row != CUSTOM_QUALITY {
        return None;
    }
    let shown = (settings.video_mbps() * 10.0).round() / 10.0;
    Some(ExportSettings {
        custom_mbps: Some(ExportSettings::custom(shown)),
        ..settings.clone()
    })
}

/// The settings with a Custom bitrate typed in Mbps, kept within what Custom takes; `None` when
/// the text isn't a number.
pub fn with_custom_mbps(settings: &ExportSettings, text: &str) -> Option<ExportSettings> {
    let mbps = crate::editor::parse_number(text)?;
    Some(ExportSettings {
        custom_mbps: Some(ExportSettings::custom(f64::from(mbps))),
        ..settings.clone()
    })
}

/// "720p", "1080p", "2K", "4K" (mobile `exportLabel`).
pub fn resolution_label(resolution: Resolution) -> &'static str {
    match resolution {
        Resolution::Hd => "720p",
        Resolution::Fhd => "1080p",
        Resolution::Qhd => "2K",
        Resolution::Uhd => "4K",
    }
}

pub fn codec_label(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H.264",
        VideoCodec::Hevc => "HEVC",
        VideoCodec::Av1 => "AV1",
    }
}

/// What the codec is good for, or that this machine has no encoder for it.
fn codec_note(codec: VideoCodec, encoding: Encoding) -> String {
    match (encoding, codec) {
        (Encoding::Missing, _) => tr("Not on this GPU"),
        (Encoding::NeedsOpenH264, _) => tr("Needs OpenH264"),
        (_, VideoCodec::H264) => tr("Plays everywhere"),
        (_, VideoCodec::Hevc) => tr("Smaller files"),
        (_, VideoCodec::Av1) => tr("Smallest files"),
    }
}

/// The codecs as Export offers them (`encodings`, in [`VideoCodec::ALL`] order): each with what
/// it is good for; one this machine can't encode is shown disabled, with the reason. Settings'
/// Export defaults offers the same.
pub fn codec_views(encodings: &[Encoding; 3]) -> Vec<ExportCodecView> {
    VideoCodec::ALL
        .iter()
        .zip(encodings)
        .map(|(&codec, &encoding)| ExportCodecView {
            name: codec_label(codec).into(),
            note: codec_note(codec, encoding).into(),
            available: encoding != Encoding::Missing,
        })
        .collect()
}

fn sound_format_label(format: SoundFormat) -> &'static str {
    match format {
        SoundFormat::Wav => "WAV",
        SoundFormat::Mp3 => "MP3",
    }
}

/// What a sound format is good for, under its name.
fn sound_format_note(format: SoundFormat) -> String {
    match format {
        SoundFormat::Wav => tr("Lossless"),
        SoundFormat::Mp3 => tr("Smaller files"),
    }
}

/// "44.1 kHz", "48 kHz".
fn kilohertz(rate: i32, decimal: char) -> String {
    let value = if rate % 1000 == 0 {
        (rate / 1000).to_string()
    } else {
        one_decimal(f64::from(rate) / 1000.0, decimal)
    };
    trf("{} kHz", &[&value])
}

/// "WAV · 48 kHz · stereo": the sound file `settings` make.
fn sound_line(settings: &ExportSettings, decimal: char) -> String {
    let written = settings.with_writable_sound();
    trf(
        "{} · {} · stereo",
        &[
            &sound_format_label(written.sound_format),
            &kilohertz(written.sound_rate, decimal),
        ],
    )
}

/// The decimal separator of the interface language.
fn decimal() -> char {
    if crate::tr::locale() == "pl" {
        ','
    } else {
        '.'
    }
}

/// `value` with one decimal and the language's separator: "27.0", "27,0".
fn one_decimal(value: f64, decimal: char) -> String {
    format!("{value:.1}").replace('.', &decimal.to_string())
}

/// "~143 MB": the estimated size (spec section 16).
pub fn estimate_text(settings: &ExportSettings, duration_us: i64, decimal: char) -> String {
    trf(
        "{} MB",
        &[&format_estimate(
            settings.estimated_megabytes(duration_us),
            decimal,
        )],
    )
}

/// "27.0 Mbps · HEVC".
pub fn rate_text(settings: &ExportSettings, decimal: char) -> String {
    trf(
        "{} Mbps · {}",
        &[
            &one_decimal(settings.video_mbps(), decimal),
            &codec_label(settings.codec),
        ],
    )
}

/// "~8.1 MB": the size of the sound file (#326).
fn sound_estimate_text(settings: &ExportSettings, duration_us: i64, decimal: char) -> String {
    let megabytes = settings
        .with_writable_sound()
        .estimated_sound_megabytes(duration_us);
    trf("{} MB", &[&format_estimate(megabytes, decimal)])
}

/// "1.5 Mbps · WAV".
fn sound_rate_text(settings: &ExportSettings, decimal: char) -> String {
    let written = settings.with_writable_sound();
    trf(
        "{} Mbps · {}",
        &[
            &one_decimal(written.sound_mbps(), decimal),
            &sound_format_label(written.sound_format),
        ],
    )
}

/// "64.3 MB", in decimal units (mobile `formatSize`).
pub fn size_text(bytes: u64, decimal: char) -> String {
    trf(
        "{} MB",
        &[&one_decimal(bytes as f64 / 1_000_000.0, decimal)],
    )
}

pub use clipra_engine::export::{
    file_name, free_export_path, free_path, picked_path, with_file_type,
};

/// The Also save chips the project offers (mobile `AlsoSave`): the cover and the project always,
/// the captions when it has some, the sound when something plays some. Next to a sound file (#326)
/// only the project.
pub fn offered_extras(project: &Project) -> Vec<ExportExtra> {
    if project.is_sound_only() {
        return vec![ExportExtra::Project];
    }
    [
        ExportExtra::Cover,
        ExportExtra::Project,
        ExportExtra::Captions,
        ExportExtra::Audio,
    ]
    .into_iter()
    .filter(|extra| match extra {
        ExportExtra::Captions => !Srt::cues(project).is_empty(),
        ExportExtra::Audio => project.has_sound(),
        _ => true,
    })
    .collect()
}

/// Whether Also save shows `extra` checked and fixed: the captions while they are a separate
/// `.srt` anyway.
fn fixed(settings: &ExportSettings, extra: ExportExtra) -> bool {
    extra == ExportExtra::Captions && settings.captions == CaptionMode::Srt
}

/// `settings` with `extra` checked or unchecked; a fixed one stays.
pub fn toggled(settings: &ExportSettings, extra: ExportExtra) -> ExportSettings {
    let mut toggled = settings.clone();
    if fixed(settings, extra) {
        return toggled;
    }
    if !toggled.extras.remove(&extra) {
        toggled.extras.insert(extra);
    }
    toggled
}

fn extra_label(extra: ExportExtra) -> String {
    match extra {
        ExportExtra::Captions => tr("Captions .srt"),
        ExportExtra::Audio => tr("Audio-only .m4a"),
        ExportExtra::Cover => tr("Cover .jpg"),
        ExportExtra::Project => tr("Project .otio"),
    }
}

/// What a saved extra is, after its file name: "lisbon-weekend.jpg · cover".
fn extra_kind(extra: ExportExtra) -> String {
    match extra {
        ExportExtra::Captions => tr("captions"),
        ExportExtra::Audio => tr("audio"),
        ExportExtra::Cover => tr("cover"),
        ExportExtra::Project => tr("project"),
    }
}

/// "About 40 s left", "Paused", or "Starting" before there is a pace to measure.
fn left_line(paused: bool, seconds_left: Option<i32>) -> String {
    match (paused, seconds_left) {
        (true, _) => tr("Paused"),
        (false, None) => tr("Starting"),
        (false, Some(seconds)) => trf("About {} s left", &[&seconds]),
    }
}

/// Why an export didn't finish, a video's or (`sound`, #326) a sound file's, which has no codec or
/// resolution to change.
fn failure_text(failure: &Failure, sound: bool) -> String {
    match (failure, sound) {
        (Failure::Unsupported, false) => {
            tr("This GPU can't encode that format. Try H.264 or a lower resolution.")
        }
        (Failure::MissingMedia, _) => {
            tr("A clip's sound can't be read any more. Check the clips marked as missing.")
        }
        (Failure::Storage, false) => {
            tr("There is not enough space to save the video. Free some space and try again.")
        }
        (Failure::Storage, true) => {
            tr("There is not enough space to save the sound. Free some space and try again.")
        }
        (Failure::ReplacesOriginal, _) => {
            tr("This file is one of the project's originals. Choose another name.")
        }
        (Failure::Clip(file), _) => trf(
            "Clipra can't read {} to the end of its clip. Check the file, or replace or remove the clip, and try again.",
            &[file],
        ),
        (Failure::Photo(file), _) => trf(
            "Clipra can't read {}. Check the file, or replace or remove the clip, and try again.",
            &[file],
        ),
        (Failure::Other, _) | (Failure::Unsupported, true) => {
            tr("Something went wrong while exporting. Try again.")
        }
    }
}

/// The Saved screen's title, the header's status and the notification.
fn saved_text(sound: bool) -> String {
    if sound {
        tr("Sound saved")
    } else {
        tr("Video saved")
    }
}

/// "0:42 · 16:9 · 6 layers", or without the ratio when nothing is seen (#326).
fn project_line(project: &Project) -> String {
    let length = labels::duration(project.duration_us());
    let layers = tr_n("{n} layer", "{n} layers", project.layers.len() as i64);
    if project.is_sound_only() {
        format!("{length} · {layers}")
    } else {
        format!("{length} · {} · {layers}", project.format.ratio.label())
    }
}

/// "Video · L1 · 0:19-0:23" (mobile `LeftOutRow`), up to the second the clip ends in, so even a
/// short clip shows a stretch of time.
fn left_out_title(clip: &LeftOutClip) -> String {
    let kind = match clip.r#type {
        ClipType::Photo => tr("Photo"),
        ClipType::Audio => tr("Sound"),
        _ => tr("Video"),
    };
    let end = (clip.end_us + 999_999) / 1_000_000 * 1_000_000;
    format!(
        "{kind} · L{} · {}-{}",
        clip.layer,
        labels::duration(clip.start_us),
        labels::duration(end)
    )
}

/// The frames an export of `duration_us` draws (the engine's count).
fn frames_in(duration_us: i64, fps: i32) -> u64 {
    ((duration_us as f64 * fps as f64) / 1e6).ceil().max(1.0) as u64
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn image_of((w, h): (u32, u32), pixels: &[u8]) -> Image {
    if pixels.len() < (w * h * 4) as usize {
        return Image::default();
    }
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &pixels[..(w * h * 4) as usize],
        w,
        h,
    ))
}

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

/// The export running now, of the project as it was when it started.
struct Run {
    control: Arc<ExportControl>,
    thread: Option<JoinHandle<()>>,
    project: Arc<Project>,
    settings: ExportSettings,
    out: PathBuf,
    size: Size,
    /// Clips exported without their missing media (#212).
    left_out: usize,
    work: ExportWork,
    frames_done: u64,
    frames_total: u64,
    /// The time left's clock (#167): runs from the render's first progress, pauses don't count.
    clock: ExportClock,
    seconds_left: Option<i32>,
    paused: bool,
    /// Cancelled; the thread is still ending (and deleting its partial file).
    cancelled: bool,
}

impl Run {
    fn fraction(&self) -> f32 {
        self.frames_done as f32 / self.frames_total.max(1) as f32
    }

    /// "Frame 781 of 1260", or how much of a sound is done (#326): "0:26 of 0:42".
    fn done_line(&self) -> String {
        if !self.project.is_sound_only() {
            return trf("Frame {} of {}", &[&self.frames_done, &self.frames_total]);
        }
        let length = self.project.duration_us();
        let done = length as f64 * self.frames_done as f64 / self.frames_total.max(1) as f64;
        trf(
            "{} of {}",
            &[&labels::duration(done as i64), &labels::duration(length)],
        )
    }

    /// "H.264 · 1080×1920 · 30 fps · from originals", "WAV · 48 kHz · stereo · from originals".
    fn settings_line(&self, decimal: char) -> String {
        if self.project.is_sound_only() {
            return trf(
                "{} · from originals",
                &[&sound_line(&self.settings, decimal)],
            );
        }
        trf(
            "{} · {}×{} · {} fps · from originals",
            &[
                &codec_label(self.settings.codec),
                &self.size.width,
                &self.size.height,
                &self.settings.frame_rate.fps(),
            ],
        )
    }
}

/// A saved video or sound file (mobile `ExportState.Done`).
struct Saved {
    project: Arc<Project>,
    settings: ExportSettings,
    path: PathBuf,
    bytes: u64,
    size: Size,
    extras: Vec<(ExportExtra, PathBuf)>,
    left_out: usize,
}

impl Saved {
    /// "0:42 · 64.3 MB", "1080×1920 · 30 fps", "H.264 · captions burned in"; a sound (#326) has
    /// "WAV · 48 kHz · stereo" after its length and size.
    fn lines(&self, decimal: char) -> Vec<String> {
        let length = labels::duration(self.project.duration_us());
        let file = format!("{length} · {}", size_text(self.bytes, decimal));
        if self.project.is_sound_only() {
            return vec![file, sound_line(&self.settings, decimal)];
        }
        let fps = self.settings.frame_rate.fps();
        let burned =
            self.settings.captions == CaptionMode::BurnIn && !Srt::cues(&self.project).is_empty();
        let mut codec = codec_label(self.settings.codec).to_string();
        if burned {
            codec = format!("{codec} · {}", tr("captions burned in"));
        }
        let frame = format!(
            "{}×{} · {}",
            self.size.width,
            self.size.height,
            trf("{} fps", &[&fps])
        );
        vec![file, frame, codec]
    }
}

/// How the last export ended, until it is seen.
enum Outcome {
    Saved(Saved),
    /// Why it failed, and whether it was a sound file's (#326).
    Failed(Failure, bool),
}

/// The export screens and the export.
pub struct ExportVm {
    /// The project as Export opened it; the export renders this snapshot.
    project: Option<Arc<Project>>,
    settings: ExportSettings,
    encodings: [Encoding; 3],
    /// The frame limits of each codec's encoders (#21).
    limits: [FrameLimits; 3],
    /// Where the video goes.
    out: PathBuf,
    /// The folder last chosen in the Save dialog, for the next export.
    folder: Option<PathBuf>,
    /// The clips the export would leave out; while there are some, a dialog asks.
    left_out: Vec<LeftOutClip>,
    /// Bumped each time Export opens, so stills of an earlier opening are dropped.
    generation: u64,
    cover: Image,
    /// What `cover` shows (its time and whether captions are burned in), and whether one is
    /// being drawn.
    cover_shown: Option<(i64, bool)>,
    cover_busy: bool,
    strip: Vec<Image>,
    run: Option<Run>,
    outcome: Option<Outcome>,
}

thread_local! {
    static EXPORT: RefCell<ExportVm> = RefCell::new(ExportVm::new());
}

/// Runs `f` with the export's state (UI thread).
fn with_export<T>(f: impl FnOnce(&mut ExportVm) -> T) -> T {
    EXPORT.with(|x| f(&mut x.borrow_mut()))
}

/// Runs `f` with the export and the app (UI thread).
fn on(f: impl FnOnce(&mut ExportVm, &Rc<Ui>)) {
    with_ui(|ui| with_export(|x| f(x, ui)));
}

impl ExportVm {
    fn new() -> Self {
        Self {
            project: None,
            settings: ExportSettings::default(),
            encodings: [Encoding::Missing; 3],
            limits: [FrameLimits::default(); 3],
            out: PathBuf::new(),
            folder: None,
            left_out: Vec::new(),
            generation: 0,
            cover: Image::default(),
            cover_shown: None,
            cover_busy: false,
            strip: Vec::new(),
            run: None,
            outcome: None,
        }
    }

    /// An export runs (and was not cancelled).
    fn exporting(&self) -> bool {
        self.run.as_ref().is_some_and(|r| !r.cancelled)
    }

    // Pages.

    /// Export, from the editor: the settings, or the progress while an export runs (one at a
    /// time). The cover starts at the playhead (#59).
    fn open(&mut self, ui: &Rc<Ui>, project: Arc<Project>, playhead: i64) {
        if self.exporting() {
            self.show_progress(ui);
            self.show_page(ui, ExportPage::Progress);
            return;
        }
        self.outcome = None;
        (self.encodings, self.limits) = encodings(ui);
        let defaults = ui.ctx.settings.borrow().export_defaults;
        self.settings =
            opening_settings(&project, defaults, playhead, &self.encodings, &self.limits);
        let folder = self.folder.clone().unwrap_or_else(|| ui.ctx.dirs.exports());
        self.out = free_export_path(
            folder.join(file_name(&project.name, self.settings.extension(&project))),
            &self.settings.saved_extras(&project),
            Path::exists,
        );
        self.left_out.clear();
        self.generation += 1;
        self.cover = Image::default();
        self.cover_shown = None;
        self.cover_busy = false;
        self.strip = if project.is_sound_only() {
            Vec::new()
        } else {
            vec![Image::default(); STRIP_FRAMES as usize]
        };
        self.project = Some(project.clone());
        self.show_header(ui, &project);
        self.show_settings(ui);
        self.show_status(ui);
        self.show_page(ui, ExportPage::Settings);
        self.update_cover(ui);
        self.load_strip(ui);
    }

    fn show_page(&self, ui: &Rc<Ui>, page: ExportPage) {
        let state = ui.window.global::<ExportState>();
        state.set_page(page);
        state.set_path_copied(false);
        ui.window.set_screen(Screen::Export);
        ui.window.invoke_focus_shortcuts();
    }

    /// Back to the editor. A result shown is done with (mobile `dismiss`).
    fn back_to_editor(&mut self, ui: &Rc<Ui>) {
        let page = ui.window.global::<ExportState>().get_page();
        let seen = match self.outcome {
            Some(Outcome::Saved(_)) => page == ExportPage::Saved,
            Some(Outcome::Failed(..)) => page == ExportPage::Progress,
            None => false,
        };
        if seen && ui.window.get_screen() == Screen::Export {
            self.outcome = None;
        }
        self.left_out.clear();
        ui.window.set_screen(Screen::Editor);
        ui.window.invoke_focus_shortcuts();
        self.show_status(ui);
    }

    /// The header's export status was clicked: the progress, or the result.
    fn status_clicked(&mut self, ui: &Rc<Ui>) {
        match (&self.outcome, self.exporting()) {
            (_, true) | (Some(Outcome::Failed(..)), _) => {
                self.show_progress(ui);
                self.show_page(ui, ExportPage::Progress);
            }
            (Some(Outcome::Saved(_)), _) => {
                self.show_saved(ui);
                self.show_page(ui, ExportPage::Saved);
            }
            (None, false) => {}
        }
    }

    // The settings.

    fn change(&mut self, ui: &Rc<Ui>, edit: impl FnOnce(&mut ExportSettings)) {
        let mut settings = self.settings.clone();
        edit(&mut settings);
        self.settings = self.fitted(settings);
        self.show_settings(ui);
        self.update_cover(ui);
    }

    /// [`fit_project`] with this machine's encoders.
    fn fitted(&self, settings: ExportSettings) -> ExportSettings {
        match &self.project {
            Some(project) => fit_project(project, settings, &self.encodings, &self.limits),
            None => settings,
        }
    }

    fn extra_toggled(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let offered = offered_extras(&project);
        if let Some(&extra) = usize::try_from(index).ok().and_then(|i| offered.get(i)) {
            let settings = toggled(&self.settings, extra);
            self.change(ui, |s| *s = settings);
        }
    }

    /// A click or drag on the filmstrip: the cover moves there (only its time and frame change,
    /// so dragging stays light).
    fn cover_picked(&mut self, ui: &Rc<Ui>, position: f32) {
        let duration = self.project.as_ref().map_or(0, |p| p.duration_us());
        let at = (duration as f64 * position.clamp(0.0, 1.0) as f64) as i64;
        self.settings.cover_us = at.min((duration - 1).max(0));
        self.show_cover_time(ui);
        self.update_cover(ui);
    }

    /// The Save dialog, in the folder of the file chosen so far.
    fn choose_location(&mut self) {
        let title = tr("Export");
        let folder = self.out.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = display_name(&self.out);
        slint::spawn_local(async move {
            let _ = std::fs::create_dir_all(&folder);
            let Some(picked) = pick_save_path(&title, &folder, &name).await else {
                return;
            };
            on(|x, ui| {
                let Some(project) = &x.project else {
                    return;
                };
                let extras = x.settings.saved_extras(project);
                let extension = x.settings.extension(project);
                x.out = picked_path(picked, extension, &extras, Path::exists);
                x.folder = x.out.parent().map(Path::to_path_buf);
                x.show_settings(ui);
            });
        })
        .ok();
    }

    /// Export: checks that every clip's original can be read (#212), then starts; with
    /// originals missing, it asks first.
    fn start(&mut self, ui: &Rc<Ui>) {
        if self.run.is_some() {
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        let drawn = self.settings.drawn(&project);
        self.left_out = LeftOut::clips(&drawn, |asset| DesktopResolver::original(asset).is_some());
        if self.left_out.is_empty() {
            self.begin(ui, 0);
        } else {
            self.show_settings(ui);
        }
    }

    fn export_anyway(&mut self, ui: &Rc<Ui>) {
        let left_out = std::mem::take(&mut self.left_out).len();
        if left_out > 0 {
            self.begin(ui, left_out);
        }
    }

    fn keep_left_out(&mut self, ui: &Rc<Ui>) {
        self.left_out.clear();
        self.show_settings(ui);
        ui.window.invoke_focus_shortcuts();
    }

    /// Remembers the settings in the project (#58) and starts the export.
    fn begin(&mut self, ui: &Rc<Ui>, left_out: usize) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let settings = self.settings.clone();
        if let Some(editor) = ui.editor.borrow_mut().as_mut() {
            editor.edit(ui, SetExportSettings::new(settings.clone()));
        }
        let control = Arc::new(ExportControl::default());
        let started = export_run::start(
            ui,
            project.clone(),
            settings.clone(),
            self.out.clone(),
            control.clone(),
            progressed,
            finished,
        );
        match started {
            Ok(thread) => {
                let size = settings.output_size(&project);
                self.run = Some(Run {
                    control,
                    thread: Some(thread),
                    work: ExportWork::new(&project, size),
                    frames_total: frames_in(project.duration_us(), settings.frame_rate.fps()),
                    frames_done: 0,
                    project,
                    settings,
                    out: self.out.clone(),
                    size,
                    left_out,
                    clock: ExportClock::default(),
                    seconds_left: None,
                    paused: false,
                    cancelled: false,
                });
                self.outcome = None;
            }
            Err(e) => {
                log::warn!("can't start the export: {e}");
                self.outcome = Some(Outcome::Failed(Failure::Other, project.is_sound_only()));
            }
        }
        self.show_progress(ui);
        self.show_status(ui);
        self.show_page(ui, ExportPage::Progress);
    }

    // The cover and the filmstrip.

    /// Draws the cover at its time, as the video will show it, unless it shows that already;
    /// one at a time, so dragging along the filmstrip draws only the latest. A sound has none.
    fn update_cover(&mut self, ui: &Rc<Ui>) {
        let Some(project) = self.project.clone().filter(|p| !p.is_sound_only()) else {
            return;
        };
        let want = (
            self.settings.cover_us,
            self.settings.captions == CaptionMode::BurnIn,
        );
        if project.duration_us() <= 0 || self.cover_busy || self.cover_shown == Some(want) {
            return;
        }
        let drawn = ExportSettings {
            captions: if want.1 {
                CaptionMode::BurnIn
            } else {
                CaptionMode::Off
            },
            ..ExportSettings::default()
        }
        .drawn(&project);
        let generation = self.generation;
        self.cover_busy = export_run::stills(
            ui,
            format!("export cover {generation} {} {}", want.0, want.1),
            drawn,
            vec![want.0],
            COVER_SIDE,
            move |ui, _, size, pixels| {
                with_export(|x| {
                    if x.generation != generation {
                        return;
                    }
                    x.cover_busy = false;
                    x.cover_shown = Some(want);
                    x.cover = image_of(size, &pixels);
                    ui.window.global::<ExportState>().set_cover(x.cover.clone());
                    x.update_cover(ui);
                });
            },
        );
    }

    /// Draws the frames along the project (mobile `loadPreview`), each shown as it comes. A sound
    /// has none.
    fn load_strip(&mut self, ui: &Rc<Ui>) {
        let Some(project) = self.project.clone().filter(|p| !p.is_sound_only()) else {
            return;
        };
        let duration = project.duration_us();
        if duration <= 0 {
            return;
        }
        let times = (0..STRIP_FRAMES)
            .map(|i| duration * (2 * i + 1) / (2 * STRIP_FRAMES))
            .collect();
        let generation = self.generation;
        export_run::stills(
            ui,
            format!("export strip {generation}"),
            (*project).clone(),
            times,
            STRIP_SIDE,
            move |ui, i, size, pixels| {
                with_export(|x| {
                    if x.generation != generation {
                        return;
                    }
                    if let Some(slot) = x.strip.get_mut(i) {
                        *slot = image_of(size, &pixels);
                    }
                    ui.window
                        .global::<ExportState>()
                        .set_strip(model(x.strip.clone()));
                });
            },
        );
    }

    // The running export.

    fn pause(&mut self, ui: &Rc<Ui>) {
        if let Some(run) = self.run.as_mut().filter(|r| !r.cancelled && !r.paused) {
            run.control.pause();
            run.clock.pause(Instant::now());
            run.paused = true;
        }
        self.show_progress(ui);
        self.show_status(ui);
    }

    fn resume(&mut self, ui: &Rc<Ui>) {
        if let Some(run) = self.run.as_mut().filter(|r| !r.cancelled && r.paused) {
            run.clock.resume(Instant::now());
            run.control.resume();
            run.paused = false;
        }
        self.show_progress(ui);
        self.show_status(ui);
    }

    /// Cancel export: nothing is kept (the engine or the Export screen deletes what it wrote),
    /// back to editing.
    fn cancel(&mut self, ui: &Rc<Ui>) {
        if let Some(run) = self.run.as_mut() {
            run.control.cancel();
            run.cancelled = true;
        }
        self.back_to_editor(ui);
    }

    // Showing it.

    fn show_header(&self, ui: &Rc<Ui>, project: &Project) {
        let state = ui.window.global::<ExportState>();
        state.set_project_name(project.name.clone().into());
        state.set_project_line(project_line(project).into());
    }

    /// The cover at the video's `size`, or a square without a picture for a sound (#326).
    fn show_cover_shape(&self, ui: &Rc<Ui>, sound: bool, size: Size, fps: i32) {
        let state = ui.window.global::<ExportState>();
        state.set_sound_only(sound);
        if sound {
            state.set_cover_aspect(1.0);
            state.set_cover(Image::default());
            return;
        }
        state.set_cover_aspect(size.width as f32 / size.height.max(1) as f32);
        state.set_cover_label(
            format!(
                "{} × {} · {}",
                size.width,
                size.height,
                trf("{} fps", &[&fps])
            )
            .into(),
        );
        state.set_cover(self.cover.clone());
    }

    fn show_settings(&self, ui: &Rc<Ui>) {
        let Some(project) = &self.project else {
            return;
        };
        let state = ui.window.global::<ExportState>();
        let settings = &self.settings;
        let sound = project.is_sound_only();
        let decimal = decimal();
        // The resolutions the chosen codec's encoders take, in the project's ratio (#21).
        let rows = resolutions_at(settings, &self.encodings, &self.limits, &project.format);
        state.set_resolutions(model(Resolution::ALL.iter().zip(rows).map(
            |(&resolution, (size, _))| SegmentItem {
                label: resolution_label(resolution).into(),
                detail: format!("{}×{}", size.width, size.height).into(),
            },
        )));
        state.set_resolutions_off(model(rows.iter().map(|(_, at)| at.is_err())));
        state.set_resolution_notice(resolution_notice(settings.codec, &rows).into());
        let (size, at) = rows[resolution_index(settings.resolution)];
        let index = |found: Option<usize>| found.unwrap_or(0) as i32;
        state.set_resolution(index(
            Resolution::ALL
                .iter()
                .position(|r| *r == settings.resolution),
        ));
        state.set_frame_rate(index(
            FrameRate::ALL
                .iter()
                .position(|f| *f == settings.frame_rate),
        ));
        state.set_codecs(model(codec_views(&self.encodings)));
        let codec = codec_index(settings.codec);
        state.set_codec(codec as i32);
        state
            .set_codec_notice(codec_notice(settings.codec, self.encodings[codec], at, size).into());
        state.set_codec_needs_openh264(!sound && self.encodings[codec] == Encoding::NeedsOpenH264);
        state.set_quality(quality_row(settings) as i32);
        state.set_custom_mbps(one_decimal(settings.video_mbps(), decimal).into());
        state.set_captions(index(
            CAPTION_MODES.iter().position(|c| *c == settings.captions),
        ));
        state.set_extras(model(offered_extras(project).into_iter().map(|extra| {
            let fixed = fixed(settings, extra);
            ExportExtraView {
                label: extra_label(extra).into(),
                checked: fixed || settings.extras.contains(&extra),
                fixed,
            }
        })));

        // What the file will be, so MP3 (#348) and a rate that isn't offered show as they export.
        let written = settings.with_writable_sound();
        state.set_sound_formats(model(SOUND_FORMATS.map(|format| ExportCodecView {
            name: sound_format_label(format).into(),
            note: sound_format_note(format).into(),
            available: true,
        })));
        state.set_sound_format(index(
            SOUND_FORMATS
                .iter()
                .position(|f| *f == written.sound_format),
        ));
        state.set_sound_rates(model(ExportSettings::SOUND_RATES.map(|rate| SegmentItem {
            label: kilohertz(rate, decimal).into(),
            detail: SharedString::default(),
        })));
        state.set_sound_rate(index(
            ExportSettings::SOUND_RATES
                .iter()
                .position(|r| *r == written.sound_rate),
        ));
        state.set_sound_label(sound_line(settings, decimal).into());

        let size = settings.output_size(project);
        self.show_cover_shape(ui, sound, size, settings.frame_rate.fps());
        state.set_strip(model(self.strip.clone()));
        self.show_cover_time(ui);
        let duration = project.duration_us();
        state.set_file_name(display_name(&self.out).into());
        state.set_folder(
            self.out
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
                .into(),
        );
        let (estimate, rate) = if sound {
            (
                sound_estimate_text(settings, duration, decimal),
                sound_rate_text(settings, decimal),
            )
        } else {
            (
                estimate_text(settings, duration, decimal),
                rate_text(settings, decimal),
            )
        };
        state.set_estimate(estimate.into());
        state.set_rate(rate.into());
        state.set_can_export(can_export(project, at) && self.run.is_none());
        state.set_left_out(model(self.left_out.iter().map(|clip| LeftOutView {
            title: left_out_title(clip).into(),
            file: clip.file_name.clone().into(),
        })));
    }

    /// Where the cover is along the filmstrip, and its time.
    fn show_cover_time(&self, ui: &Rc<Ui>) {
        let Some(project) = &self.project else {
            return;
        };
        let state = ui.window.global::<ExportState>();
        let (duration, at) = (project.duration_us(), self.settings.cover_us);
        state.set_cover_position(if duration > 0 {
            at as f32 / duration as f32
        } else {
            0.0
        });
        state.set_cover_seconds(at as f32 / 1e6);
        state.set_duration_seconds(duration as f32 / 1e6);
        state.set_start_time(labels::timecode(0).into());
        state.set_cover_time(labels::timecode(at).into());
        state.set_end_time(labels::timecode(duration).into());
    }

    fn show_progress(&self, ui: &Rc<Ui>) {
        let state = ui.window.global::<ExportState>();
        match &self.outcome {
            Some(Outcome::Failed(failure, sound)) => {
                state.set_failed(true);
                state.set_paused(false);
                state.set_failure(failure_text(failure, *sound).into());
            }
            _ => state.set_failed(false),
        }
        let Some(run) = &self.run else {
            return;
        };
        let fraction = run.fraction();
        state.set_paused(run.paused);
        state.set_progress(fraction);
        state.set_percent(format!("{}%", (fraction * 100.0) as i32).into());
        state.set_frames_line(run.done_line().into());
        state.set_left_line(left_line(run.paused, run.seconds_left).into());
        state.set_settings_line(run.settings_line(decimal()).into());
        state.set_file_name(display_name(&run.out).into());
        let (sound, fps) = (run.project.is_sound_only(), run.settings.frame_rate.fps());
        self.show_cover_shape(ui, sound, run.size, fps);
    }

    fn show_saved(&self, ui: &Rc<Ui>) {
        let Some(Outcome::Saved(saved)) = &self.outcome else {
            return;
        };
        let state = ui.window.global::<ExportState>();
        let lines = saved.lines(decimal());
        state.set_saved_lines(model(lines.into_iter().map(SharedString::from)));
        state.set_left_out_line(
            if saved.left_out > 0 {
                tr_n(
                    "{n} clip was left out: its file is missing",
                    "{n} clips were left out: their files are missing",
                    saved.left_out as i64,
                )
            } else {
                String::new()
            }
            .into(),
        );
        state.set_saved_extras(model(saved.extras.iter().map(|(extra, path)| {
            SharedString::from(format!("{} · {}", display_name(path), extra_kind(*extra)))
        })));
        state.set_saved_path(saved.path.display().to_string().into());
        state.set_file_name(display_name(&saved.path).into());
        let (sound, fps) = (
            saved.project.is_sound_only(),
            saved.settings.frame_rate.fps(),
        );
        self.show_cover_shape(ui, sound, saved.size, fps);
    }

    /// The editor header's status: the export's progress, or how it ended.
    fn show_status(&self, ui: &Rc<Ui>) {
        let state = ui.window.global::<ExportState>();
        let (status, label) = match (self.run.as_ref().filter(|r| !r.cancelled), &self.outcome) {
            (Some(run), _) => {
                let percent = (run.fraction() * 100.0) as i32;
                state.set_progress(run.fraction());
                if run.paused {
                    (
                        ExportStatus::Paused,
                        trf("Export paused · {}%", &[&percent]),
                    )
                } else {
                    (ExportStatus::Running, trf("Exporting · {}%", &[&percent]))
                }
            }
            (None, Some(Outcome::Saved(saved))) => (
                ExportStatus::Saved,
                saved_text(saved.project.is_sound_only()),
            ),
            (None, Some(Outcome::Failed(..))) => (ExportStatus::Failed, tr("Export failed")),
            (None, None) => (ExportStatus::None, String::new()),
        };
        state.set_status(status);
        state.set_status_label(label.into());
    }
}

/// Progress from the export thread.
fn progressed(ui: &Rc<Ui>, done: u64, total: u64) {
    with_export(|x| {
        let Some(run) = x.run.as_mut().filter(|r| !r.cancelled && !r.paused) else {
            return;
        };
        run.frames_done = done;
        run.frames_total = total;
        let fraction = run.fraction();
        let elapsed_ms = run.clock.progressed(Instant::now()).as_millis() as i64;
        let work = &run.work;
        // Time left follows the work, not the time: a 4K stretch is slower than photos (#183).
        let left = TimeLeft::new(|p| work.share(p)).update(elapsed_ms, fraction);
        run.seconds_left = left;
        x.show_progress(ui);
        x.show_status(ui);
    });
}

/// The export thread ended: the saved file, why it failed, or nothing (cancelled).
fn finished(ui: &Rc<Ui>, result: Result<ExportResult, ExportError>) {
    let note = with_export(|x| {
        let mut run = x.run.take()?;
        if let Some(thread) = run.thread.take() {
            thread.join().ok();
        }
        let sound = run.project.is_sound_only();
        let watching = ui.window.get_screen() == Screen::Export
            && ui.window.global::<ExportState>().get_page() == ExportPage::Progress;
        let note = match export_run::ended(run.cancelled, result) {
            export_run::Ended::Cancelled => None,
            export_run::Ended::Saved(done) => {
                log::info!(
                    "exported {} frames with {} in {:.1} s",
                    done.frames,
                    done.encoder,
                    done.elapsed.as_secs_f64()
                );
                let name = display_name(&done.path);
                x.outcome = Some(Outcome::Saved(Saved {
                    bytes: std::fs::metadata(&done.path).map_or(0, |m| m.len()),
                    path: done.path,
                    extras: done.extras,
                    project: run.project,
                    settings: run.settings,
                    size: run.size,
                    left_out: run.left_out,
                }));
                // Watching it: the saved video at once (mobile, without Ad 2).
                if watching {
                    x.show_saved(ui);
                    x.show_page(ui, ExportPage::Saved);
                }
                Some((saved_text(sound), name))
            }
            export_run::Ended::Failed(failure) => {
                let why = failure_text(&failure, sound);
                x.outcome = Some(Outcome::Failed(failure, sound));
                if watching {
                    x.show_progress(ui);
                }
                Some((tr("The export didn't finish"), why))
            }
        };
        x.show_status(ui);
        // Export opened again while a cancelled export ended: it can start now.
        if ui.window.get_screen() == Screen::Export
            && ui.window.global::<ExportState>().get_page() == ExportPage::Settings
        {
            x.show_settings(ui);
        }
        note
    });
    if let Some((title, body)) = note {
        notify_unless_focused(ui, title, body);
    }
}

/// A desktop notification, unless the window has the keyboard (the user sees the app).
fn notify_unless_focused(ui: &Rc<Ui>, title: String, body: String) {
    let focused = ui
        .window
        .window()
        .with_winit_window(|w| w.has_focus())
        .unwrap_or(false);
    if focused {
        return;
    }
    std::thread::Builder::new()
        .name("notify".into())
        .spawn(move || {
            if let Err(e) = clipra_platform::notify(&title, &body) {
                log::warn!("no desktop notification: {e}");
            }
        })
        .ok();
}

/// Opens Export (the header's Export, Ctrl+E) once the event at hand is handled, as it needs the
/// editor.
pub fn open_later() {
    leave_after_event(open);
}

fn open(ui: &Rc<Ui>) {
    let Some((project, playhead)) = ui.editor.borrow_mut().as_mut().map(|e| {
        e.pause();
        (e.project(), e.playhead())
    }) else {
        return;
    };
    with_export(|x| x.open(ui, project, playhead));
}

/// What OpenH264 may encode with changed (a download finished, a removal, the switch): Export's
/// settings, if they are on screen, offer the codecs again.
pub fn codecs_changed(ui: &Rc<Ui>) {
    with_export(|x| {
        if x.project.is_none()
            || ui.window.get_screen() != Screen::Export
            || ui.window.global::<ExportState>().get_page() != ExportPage::Settings
        {
            return;
        }
        (x.encodings, x.limits) = encodings(ui);
        x.settings = x.fitted(x.settings.clone());
        x.show_settings(ui);
    });
}

/// Whether an export is running (it reads the cache, so Settings doesn't clear it then).
pub fn is_exporting() -> bool {
    with_export(|x| x.exporting())
}

/// Closes the project, after asking when that would cancel an export.
pub fn close_project(ui: &Rc<Ui>) {
    let asked = with_export(|x| {
        if x.exporting() {
            ui.window
                .global::<ExportState>()
                .set_question(ExportQuestion::CloseProject);
            return true;
        }
        x.outcome = None;
        x.show_status(ui);
        false
    });
    if !asked {
        // A failed save keeps the editor open with its message (#230).
        ui.show_home().ok();
    }
}

/// Back to the editor from Export, as Escape goes (a refused quit shows the editor's message).
pub fn back_to_editor(ui: &Rc<Ui>) {
    with_export(|x| x.back_to_editor(ui));
}

/// A key no control took while Export is on screen; whether it was used.
pub fn key(ui: &Rc<Ui>, text: &str) -> bool {
    if text != SharedString::from(Key::Escape).as_str() {
        return false;
    }
    with_export(|x| {
        let state = ui.window.global::<ExportState>();
        if state.get_page() == ExportPage::Settings && !x.left_out.is_empty() {
            x.keep_left_out(ui);
        } else {
            x.back_to_editor(ui);
        }
    });
    true
}

/// Quitting: a running export is cancelled, and given a moment to delete its partial file. The
/// state goes now, while Slint can still free its pictures.
pub fn shutdown() {
    let state = with_export(|x| std::mem::replace(x, ExportVm::new()));
    let Some(mut run) = state.run else {
        return;
    };
    run.control.cancel();
    if let Some(thread) = run.thread.take() {
        let until = Instant::now() + QUIT_WAIT;
        while !thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        if thread.is_finished() {
            thread.join().ok();
        }
    }
    std::fs::remove_file(export_run::partial_path(&run.out)).ok();
}

/// Connects the export screens' callbacks, and asks before the window closes during an export.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<ExportState>();
    state.on_back(|| on(|x, ui| x.back_to_editor(ui)));
    state.on_resolution_changed(|i| {
        on(|x, ui| {
            if let Some(&r) = usize::try_from(i).ok().and_then(|i| Resolution::ALL.get(i)) {
                x.change(ui, |s| s.resolution = r);
            }
        })
    });
    state.on_frame_rate_changed(|i| {
        on(|x, ui| {
            if let Some(&f) = usize::try_from(i).ok().and_then(|i| FrameRate::ALL.get(i)) {
                x.change(ui, |s| s.frame_rate = f);
            }
        })
    });
    state.on_codec_changed(|i| {
        on(|x, ui| {
            if let Some(&c) = usize::try_from(i).ok().and_then(|i| VideoCodec::ALL.get(i)) {
                x.change(ui, |s| s.codec = c);
            }
        })
    });
    state.on_quality_changed(|i| {
        on(|x, ui| {
            if let Some(settings) = usize::try_from(i)
                .ok()
                .and_then(|i| with_quality(&x.settings, i))
            {
                x.change(ui, |s| *s = settings);
            }
        })
    });
    state.on_custom_mbps_edited(|text| {
        on(|x, ui| match with_custom_mbps(&x.settings, &text) {
            Some(settings) => x.change(ui, |s| *s = settings),
            None => x.show_settings(ui),
        })
    });
    state.on_captions_changed(|i| {
        on(|x, ui| {
            if let Some(&c) = usize::try_from(i).ok().and_then(|i| CAPTION_MODES.get(i)) {
                x.change(ui, |s| s.captions = c);
            }
        })
    });
    state.on_sound_format_changed(|i| {
        on(|x, ui| {
            if let Some(&f) = usize::try_from(i).ok().and_then(|i| SOUND_FORMATS.get(i)) {
                x.change(ui, |s| s.sound_format = f);
            }
        })
    });
    state.on_sound_rate_changed(|i| {
        on(|x, ui| {
            let rates = ExportSettings::SOUND_RATES;
            if let Some(&r) = usize::try_from(i).ok().and_then(|i| rates.get(i)) {
                x.change(ui, |s| s.sound_rate = r);
            }
        })
    });
    state.on_extra_toggled(|i| on(|x, ui| x.extra_toggled(ui, i)));
    state.on_cover_picked(|position| on(|x, ui| x.cover_picked(ui, position)));
    state.on_choose_location(|| on(|x, _| x.choose_location()));
    state.on_start(|| on(|x, ui| x.start(ui)));
    state.on_export_anyway(|| on(|x, ui| x.export_anyway(ui)));
    state.on_keep_left_out(|| on(|x, ui| x.keep_left_out(ui)));
    state.on_keep_editing(|| on(|x, ui| x.back_to_editor(ui)));
    state.on_pause(|| on(|x, ui| x.pause(ui)));
    state.on_resume(|| on(|x, ui| x.resume(ui)));
    state.on_cancel(|| on(|x, ui| x.cancel(ui)));
    state.on_open_video(|| {
        with_ui(|ui| {
            let path = ui.window.global::<ExportState>().get_saved_path();
            if let Err(e) = clipra_platform::open_file(Path::new(path.as_str())) {
                log::warn!("can't open the video: {e}");
            }
        })
    });
    state.on_show_in_folder(|| {
        with_ui(|ui| {
            let path = ui.window.global::<ExportState>().get_saved_path();
            if let Err(e) = clipra_platform::show_in_folder(Path::new(path.as_str())) {
                log::warn!("can't show the video: {e}");
            }
        })
    });
    state.on_status_clicked(|| on(|x, ui| x.status_clicked(ui)));
    state.on_keep_exporting(|| {
        with_ui(|ui| {
            ui.window
                .global::<ExportState>()
                .set_question(ExportQuestion::None);
            ui.window.invoke_focus_shortcuts();
        })
    });
    state.on_stop_export(|| {
        with_ui(|ui| {
            let state = ui.window.global::<ExportState>();
            let question = state.get_question();
            state.set_question(ExportQuestion::None);
            with_export(|x| {
                if let Some(run) = x.run.as_mut() {
                    run.control.cancel();
                    run.cancelled = true;
                }
                x.outcome = None;
                x.show_status(ui);
            });
            match question {
                ExportQuestion::Quit => {
                    // The export is cancelled; the project is saved before the window goes, and
                    // a failed save keeps it (#230).
                    if ui.quit_requested(false) == slint::CloseRequestResponse::HideWindow {
                        ui.window.hide().ok();
                    }
                }
                // A failed save keeps the editor open with its message (#230).
                ExportQuestion::CloseProject => {
                    ui.show_home().ok();
                }
                ExportQuestion::None => {}
            }
        })
    });
    // Slint keeps one handler: quitting asks about a running export first, then saves (#230).
    ui.window.window().on_close_requested(|| {
        let mut answer = slint::CloseRequestResponse::HideWindow;
        with_ui(|ui| {
            // Reported now, a value typed without Enter is saved with the rest, and a save that
            // fails keeps the window with it. Posted, it would come after the window is gone:
            // Slint runs no change handler for a request to close (#361).
            ui.window.invoke_leave_value_field();
            answer = ui.quit_requested(is_exporting());
        });
        answer
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AspectRatio, Clip, Format, Layer, MediaAsset, MediaKind, MediaRef};

    #[test]
    fn project_names_become_plain_file_names() {
        // The mobile `ExportFileNameTest`.
        let mp4 = |name: &str| file_name(name, "mp4");
        assert_eq!(mp4("Lisbon weekend"), "lisbon-weekend.mp4");
        assert_eq!(mp4("Wycieczka do Łodzi!"), "wycieczka-do-lodzi.mp4");
        assert_eq!(mp4("Żółta łódź"), "zolta-lodz.mp4");
        assert_eq!(mp4("???"), "clipra.mp4");
        assert_eq!(mp4("Café crème"), "cafe-creme.mp4");
        assert_eq!(mp4(&"a".repeat(80)).len(), 60 + 4);
        assert_eq!(file_name("Lisbon weekend", "wav"), "lisbon-weekend.wav");
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let folder = Path::new("videos");
        let taken = [
            folder.join("lisbon-weekend.mp4"),
            folder.join("lisbon-weekend (1).mp4"),
        ];
        let is_taken = |p: &Path| taken.iter().any(|t| t == p);
        assert_eq!(
            free_path(folder, "day-one.mp4", is_taken),
            folder.join("day-one.mp4")
        );
        assert_eq!(
            free_path(folder, "lisbon-weekend.mp4", is_taken),
            folder.join("lisbon-weekend (2).mp4")
        );
    }

    #[test]
    fn saved_files_are_mp4() {
        let dir = Path::new("videos");
        let as_mp4 = |name: &str| with_file_type(dir.join(name), "mp4");
        assert_eq!(as_mp4("trip.mp4"), dir.join("trip.mp4"));
        assert_eq!(as_mp4("trip.MP4"), dir.join("trip.MP4"));
        assert_eq!(as_mp4("trip"), dir.join("trip.mp4"));
        assert_eq!(as_mp4("trip.mov"), dir.join("trip.mp4"));
        assert_eq!(as_mp4("trip v1.2"), dir.join("trip v1.2.mp4"));
    }

    /// The backends come from `VideoEncoder::available`, which lists a GPU encoder only for a
    /// codec the GPU encodes (`clipra_media::choose_encoders`).
    #[test]
    fn codecs_encode_on_the_gpu_in_software_or_not_at_all() {
        use EncoderBackend::{Software, Vaapi, Vulkan};
        assert_eq!(
            encoding(VideoCodec::H264, &[Vulkan, Software], true),
            Encoding::Hardware
        );
        assert_eq!(
            encoding(VideoCodec::Hevc, &[Vulkan], true),
            Encoding::Hardware
        );
        // VA-API on the same GPU is the GPU too (#22): no software notice.
        assert_eq!(
            encoding(VideoCodec::Hevc, &[Vaapi], true),
            Encoding::Hardware
        );
        assert_eq!(
            encoding(VideoCodec::Av1, &[Vaapi, Software], true),
            Encoding::Hardware
        );
        // The GPU encodes video, but not AV1: SVT-AV1 does, slower.
        assert_eq!(
            encoding(VideoCodec::Av1, &[Software], true),
            Encoding::Software
        );
        // No GPU encoder: H.264 falls back to OpenH264, HEVC has no allowed software encoder.
        assert_eq!(
            encoding(VideoCodec::H264, &[Software], true),
            Encoding::Software
        );
        assert_eq!(encoding(VideoCodec::Hevc, &[], true), Encoding::Missing);
    }

    /// H.264 and OpenH264 (ADR 0002): the download is offered only when the GPU can't encode
    /// H.264 and no OpenH264 that the user allows opens.
    #[test]
    fn h264_needs_openh264_only_without_the_gpu_and_a_working_openh264() {
        use EncoderBackend::{Software, Vaapi, Vulkan};
        // The GPU encodes H.264: no download, even with OpenH264 missing or off.
        assert_eq!(
            encoding(VideoCodec::H264, &[Vulkan], true),
            Encoding::Hardware
        );
        // Through VA-API too (#22).
        assert_eq!(
            encoding(VideoCodec::H264, &[Vaapi], true),
            Encoding::Hardware
        );
        // No GPU encoder; OpenH264 on, downloaded (or the system's) and it opens: software.
        assert_eq!(
            encoding(VideoCodec::H264, &[Software], true),
            Encoding::Software
        );
        // No GPU encoder and no OpenH264: the download is offered.
        assert_eq!(
            encoding(VideoCodec::H264, &[], true),
            Encoding::NeedsOpenH264
        );
        // Turned off, OpenH264 is not among the encoders: it needs OpenH264 again, or is
        // missing where FFmpeg has no OpenH264 encoder or Clipra no download for the system.
        assert_eq!(encoding(VideoCodec::H264, &[], false), Encoding::Missing);
        // Only H.264 is offered OpenH264.
        assert_eq!(encoding(VideoCodec::Av1, &[], true), Encoding::Missing);
        assert!(!Encoding::NeedsOpenH264.encodes());
        assert!(!Encoding::Missing.encodes());
        assert!(Encoding::Software.encodes() && Encoding::Hardware.encodes());
        assert_eq!(
            codec_note(VideoCodec::H264, Encoding::NeedsOpenH264),
            "Needs OpenH264"
        );
        // A codec that needs OpenH264 stays chosen: the screen offers the download.
        let encodings = [
            Encoding::NeedsOpenH264,
            Encoding::Missing,
            Encoding::Software,
        ];
        assert_eq!(
            fit(
                ExportSettings::default(),
                &encodings,
                &NO_LIMITS,
                &Format::default()
            )
            .codec,
            VideoCodec::H264
        );
    }

    #[test]
    fn a_codec_this_machine_cannot_encode_falls_back_to_h264() {
        let encodings = [Encoding::Software, Encoding::Missing, Encoding::Software];
        let hevc = ExportSettings {
            codec: VideoCodec::Hevc,
            ..ExportSettings::default()
        };
        let format = Format::default();
        assert_eq!(
            fit(hevc, &encodings, &NO_LIMITS, &format).codec,
            VideoCodec::H264
        );
        let av1 = ExportSettings {
            codec: VideoCodec::Av1,
            ..ExportSettings::default()
        };
        assert_eq!(fit(av1.clone(), &encodings, &NO_LIMITS, &format), av1);
    }

    const HEVC_HIGH_SRT: ExportDefaults = ExportDefaults {
        codec: VideoCodec::Hevc,
        quality: ExportQuality::High,
        captions: CaptionMode::Srt,
    };

    /// #25: a project's first export opens with the Export defaults, at the project's resolution
    /// and frame rate, with the cover at the playhead; without defaults, as before.
    #[test]
    fn the_first_export_opens_with_the_export_defaults() {
        let mut project = project(true, true);
        project.format.resolution = Resolution::Qhd;
        project.format.frame_rate = FrameRate::Fps25;
        let encodings = [Encoding::Hardware; 3];
        let opened = opening_settings(
            &project,
            Some(HEVC_HIGH_SRT),
            4_000_000,
            &encodings,
            &NO_LIMITS,
        );
        assert_eq!(
            opened,
            ExportSettings {
                resolution: Resolution::Qhd,
                frame_rate: FrameRate::Fps25,
                codec: VideoCodec::Hevc,
                quality: ExportQuality::High,
                captions: CaptionMode::Srt,
                cover_us: 4_000_000,
                ..ExportSettings::default()
            }
        );
        assert_eq!(
            opening_settings(&project, None, 4_000_000, &encodings, &NO_LIMITS),
            ExportSettings {
                cover_us: 4_000_000,
                ..ExportSettings::for_project(&project.format)
            }
        );
    }

    /// A default codec this machine can't encode goes through `fit` as a saved one does: H.264,
    /// with the default quality and captions kept.
    #[test]
    fn a_default_codec_this_machine_cannot_encode_opens_as_h264() {
        let project = project(true, true);
        let encodings = [Encoding::Hardware, Encoding::Missing, Encoding::Software];
        let opened = opening_settings(&project, Some(HEVC_HIGH_SRT), 0, &encodings, &NO_LIMITS);
        assert_eq!(opened.codec, VideoCodec::H264);
        assert_eq!(opened.quality, ExportQuality::High);
        assert_eq!(opened.captions, CaptionMode::Srt);
        // A default resolution follows the project's and moves down as a saved one does.
        let mut uhd = project.clone();
        uhd.format.resolution = Resolution::Uhd;
        let mut limits = NO_LIMITS;
        limits[0].gpu = gpu(1920, 1088);
        assert_eq!(
            opening_settings(&uhd, Some(HEVC_HIGH_SRT), 0, &encodings, &limits).resolution,
            Resolution::Fhd
        );
    }

    /// A project that was exported opens with its own settings, whatever the defaults say.
    #[test]
    fn a_project_with_its_own_settings_keeps_them() {
        let mut project = project(true, true);
        let own = ExportSettings {
            resolution: Resolution::Hd,
            frame_rate: FrameRate::Fps60,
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
        let encodings = [Encoding::Hardware; 3];
        assert_eq!(
            opening_settings(
                &project,
                Some(HEVC_HIGH_SRT),
                2_000_000,
                &encodings,
                &NO_LIMITS
            ),
            ExportSettings {
                cover_us: 2_000_000,
                ..own.clone()
            }
        );
        assert_eq!(project.export_settings, Some(own));
    }

    const NO_LIMITS: [FrameLimits; 3] = [FrameLimits {
        gpu: None,
        vaapi: None,
        software: None,
    }; 3];

    /// A GPU encoder's largest picture, in 16 x 16 blocks.
    fn gpu(max_width: u32, max_height: u32) -> Option<EncodeExtent> {
        Some(EncodeExtent {
            max_width,
            max_height,
            granularity_width: 16,
            granularity_height: 16,
        })
    }

    fn format(ratio: AspectRatio) -> Format {
        Format {
            ratio,
            ..Format::default()
        }
    }

    /// Each resolution's check for `codec` in `ratio`.
    fn row(
        codec: VideoCodec,
        encodings: [Encoding; 3],
        limits: [FrameLimits; 3],
        ratio: AspectRatio,
    ) -> [Result<Encoding, TooLarge>; 4] {
        let settings = ExportSettings {
            codec,
            ..ExportSettings::default()
        };
        resolutions_at(&settings, &encodings, &limits, &format(ratio)).map(|(_, at)| at)
    }

    /// The limits of the software encoders, as `frame_limits` gives them.
    const OPENH264: Option<SoftwareLimit> = Some(SoftwareLimit::Macroblocks(36_864));
    const SVT_AV1: Option<SoftwareLimit> = Some(SoftwareLimit::Extent {
        width: 16_384,
        height: 8_704,
    });

    /// #21: the Resolution row offers the resolutions whose real output frame (the project's
    /// ratio) the chosen codec's encoder takes, width and height each.
    #[test]
    fn resolutions_follow_the_largest_frame_of_the_codecs_encoder() {
        use AspectRatio::{Cinema21x9, Landscape16x9, Portrait9x16, Square1x1};
        use Encoding::{Hardware, NeedsOpenH264, Software};
        // A GPU that encodes HEVC up to 4096 x 2304: 16:9 4K fits, 9:16 2K (1440 x 2560) and
        // 4K (2160 x 3840) are too tall, a 1:1 4K (2160 x 2160) fits. No software HEVC.
        let hevc_4096 = FrameLimits {
            gpu: gpu(4096, 2304),
            vaapi: None,
            software: None,
        };
        let encodings = [Hardware, Hardware, Hardware];
        let limits = [FrameLimits::default(), hevc_4096, FrameLimits::default()];
        let too_tall = Err(TooLarge::ForGpu(gpu(4096, 2304).unwrap()));
        assert_eq!(
            row(VideoCodec::Hevc, encodings, limits, Landscape16x9),
            [Ok(Hardware); 4]
        );
        assert_eq!(
            row(VideoCodec::Hevc, encodings, limits, Portrait9x16),
            [Ok(Hardware), Ok(Hardware), too_tall, too_tall]
        );
        assert_eq!(
            row(VideoCodec::Hevc, encodings, limits, Square1x1),
            [Ok(Hardware); 4]
        );
        // The GPU's H.264 up to 4096 x 4096 refuses 21:9 4K (5040 x 2160), and so does
        // OpenH264 (42525 macroblocks).
        let h264 = FrameLimits {
            gpu: gpu(4096, 4096),
            vaapi: None,
            software: OPENH264,
        };
        assert_eq!(
            row(VideoCodec::H264, encodings, [h264; 3], Cinema21x9),
            [
                Ok(Hardware),
                Ok(Hardware),
                Ok(Hardware),
                Err(TooLarge::ForGpu(gpu(4096, 4096).unwrap()))
            ]
        );
        // A GPU that encodes H.264 only up to 1920 x 1088: OpenH264 takes the larger frames,
        // in software; without it they are off.
        let small_gpu = FrameLimits {
            gpu: gpu(1920, 1088),
            vaapi: None,
            software: OPENH264,
        };
        assert_eq!(
            row(VideoCodec::H264, encodings, [small_gpu; 3], Landscape16x9),
            [Ok(Hardware), Ok(Hardware), Ok(Software), Ok(Software)]
        );
        let alone = FrameLimits {
            software: None,
            ..small_gpu
        };
        assert_eq!(
            row(VideoCodec::H264, encodings, [alone; 3], Landscape16x9),
            [
                Ok(Hardware),
                Ok(Hardware),
                Err(TooLarge::ForGpu(gpu(1920, 1088).unwrap())),
                Err(TooLarge::ForGpu(gpu(1920, 1088).unwrap()))
            ]
        );
        // Software encoders: OpenH264 takes 4K in 16:9 and 9:16 but not 21:9; it is the
        // limit while H.264 waits for the download too. SVT-AV1 takes every size.
        let software = [Software, Software, Software];
        let openh264 = FrameLimits {
            gpu: None,
            vaapi: None,
            software: OPENH264,
        };
        assert_eq!(
            row(VideoCodec::H264, software, [openh264; 3], Portrait9x16),
            [Ok(Software); 4]
        );
        assert_eq!(
            row(VideoCodec::H264, software, [openh264; 3], Cinema21x9),
            [
                Ok(Software),
                Ok(Software),
                Ok(Software),
                Err(TooLarge::ForSoftware)
            ]
        );
        assert_eq!(
            row(
                VideoCodec::H264,
                [NeedsOpenH264, Software, Software],
                [openh264; 3],
                Cinema21x9
            )[3],
            Err(TooLarge::ForSoftware)
        );
        let svt_av1 = FrameLimits {
            gpu: None,
            vaapi: None,
            software: SVT_AV1,
        };
        assert_eq!(
            row(VideoCodec::Av1, software, [svt_av1; 3], Cinema21x9),
            [Ok(Software); 4]
        );
        // A driver that gave no extent: every size, as before.
        assert_eq!(
            row(VideoCodec::Hevc, encodings, NO_LIMITS, Portrait9x16),
            [Ok(Hardware); 4]
        );
    }

    /// #21: a saved or default 4K that the codec's encoder can't take moves down to the largest
    /// resolution that fits; one that fits stays.
    #[test]
    fn fit_moves_the_resolution_down_to_the_largest_that_fits() {
        use Encoding::{Hardware, Missing, Software};
        let hevc_4k = ExportSettings {
            resolution: Resolution::Uhd,
            codec: VideoCodec::Hevc,
            ..ExportSettings::default()
        };
        let encodings = [Hardware, Hardware, Missing];
        let limits = [
            FrameLimits {
                gpu: gpu(4096, 4096),
                vaapi: None,
                software: OPENH264,
            },
            FrameLimits {
                gpu: gpu(4096, 2304),
                vaapi: None,
                software: None,
            },
            FrameLimits::default(),
        ];
        let portrait = format(AspectRatio::Portrait9x16);
        assert_eq!(
            fit(hevc_4k.clone(), &encodings, &limits, &portrait),
            ExportSettings {
                resolution: Resolution::Fhd,
                ..hevc_4k.clone()
            }
        );
        let landscape = format(AspectRatio::Landscape16x9);
        assert_eq!(
            fit(hevc_4k.clone(), &encodings, &limits, &landscape),
            hevc_4k
        );
        // An AV1 choice this machine can't encode becomes H.264, then 21:9 4K goes to 2K.
        let av1_4k = ExportSettings {
            codec: VideoCodec::Av1,
            ..hevc_4k.clone()
        };
        let cinema = format(AspectRatio::Cinema21x9);
        let fitted = fit(av1_4k, &encodings, &limits, &cinema);
        assert_eq!(
            (fitted.codec, fitted.resolution),
            (VideoCodec::H264, Resolution::Qhd)
        );
        // Lower resolutions never move up, and 720p stays when nothing fits.
        let hd = ExportSettings {
            resolution: Resolution::Hd,
            ..hevc_4k.clone()
        };
        assert_eq!(fit(hd.clone(), &encodings, &limits, &portrait), hd);
        let tiny = [FrameLimits {
            gpu: gpu(640, 480),
            vaapi: None,
            software: None,
        }; 3];
        assert_eq!(
            fit(hevc_4k.clone(), &[Hardware; 3], &tiny, &landscape).resolution,
            Resolution::Hd
        );
        // Software only: OpenH264 moves 21:9 4K down too.
        let openh264 = [FrameLimits {
            gpu: None,
            vaapi: None,
            software: OPENH264,
        }; 3];
        let h264_4k = ExportSettings {
            codec: VideoCodec::H264,
            ..hevc_4k
        };
        assert_eq!(
            fit(h264_4k, &[Software; 3], &openh264, &cinema).resolution,
            Resolution::Qhd
        );
    }

    /// #21: the reason under the Resolution row, and the software notice when the GPU encodes
    /// the codec but not the chosen size.
    #[test]
    fn the_reason_names_the_encoders_largest_frame() {
        let hevc = FrameLimits {
            gpu: gpu(4096, 2304),
            vaapi: None,
            software: None,
        };
        let settings = ExportSettings {
            codec: VideoCodec::Hevc,
            ..ExportSettings::default()
        };
        let encodings = [Encoding::Hardware; 3];
        let portrait = resolutions_at(
            &settings,
            &encodings,
            &[hevc; 3],
            &format(AspectRatio::Portrait9x16),
        );
        assert_eq!(
            resolution_notice(VideoCodec::Hevc, &portrait),
            "This GPU encodes HEVC up to 4096 × 2304."
        );
        let landscape = resolutions_at(
            &settings,
            &encodings,
            &[hevc; 3],
            &format(AspectRatio::Landscape16x9),
        );
        assert_eq!(resolution_notice(VideoCodec::Hevc, &landscape), "");
        let openh264 = FrameLimits {
            gpu: None,
            vaapi: None,
            software: OPENH264,
        };
        let cinema = resolutions_at(
            &ExportSettings::default(),
            &[Encoding::Software; 3],
            &[openh264; 3],
            &format(AspectRatio::Cinema21x9),
        );
        assert_eq!(
            resolution_notice(VideoCodec::H264, &cinema),
            "The software H.264 encoder can't encode 5040 × 2160."
        );

        let qhd = Size::new(2560, 1440);
        assert_eq!(
            codec_notice(
                VideoCodec::H264,
                Encoding::Hardware,
                Ok(Encoding::Software),
                qhd
            ),
            "This GPU can't encode H.264 at 2560 × 1440: Clipra uses a slower software encoder."
        );
        assert_eq!(
            codec_notice(
                VideoCodec::Av1,
                Encoding::Software,
                Ok(Encoding::Software),
                qhd
            ),
            "This GPU can't encode AV1: Clipra uses a slower software encoder."
        );
        assert_eq!(
            codec_notice(
                VideoCodec::Hevc,
                Encoding::Hardware,
                Ok(Encoding::Hardware),
                qhd
            ),
            ""
        );
    }

    /// An encoder of `VideoEncoder::available`'s list.
    fn on(name: &'static str, backend: EncoderBackend, limit: FrameLimit) -> EncoderChoice {
        EncoderChoice {
            name,
            backend,
            limit,
        }
    }

    /// #21, #22: the GPU's limits come from its encoders, Vulkan Video's and VA-API's; the
    /// software encoder's only when FFmpeg has it allowed, or H.264 waits for OpenH264.
    #[test]
    fn frame_limits_come_from_the_encoders_here() {
        use EncoderBackend::{Software, Vaapi, Vulkan};
        let at = |w, h| FrameLimit::Gpu(gpu(w, h).unwrap());
        let h264 = [
            on("h264_vulkan", Vulkan, at(4096, 4096)),
            on("h264_vaapi", Vaapi, at(4096, 2304)),
            on(
                "libopenh264",
                Software,
                FrameLimit::Software(OPENH264.unwrap()),
            ),
        ];
        assert_eq!(
            frame_limits(VideoCodec::H264, Encoding::Hardware, &h264),
            FrameLimits {
                gpu: gpu(4096, 4096),
                vaapi: gpu(4096, 2304),
                software: OPENH264,
            }
        );
        assert_eq!(
            frame_limits(
                VideoCodec::Hevc,
                Encoding::Hardware,
                &[on("hevc_vulkan", Vulkan, at(8192, 4352))]
            ),
            FrameLimits {
                gpu: gpu(8192, 4352),
                vaapi: None,
                software: None,
            }
        );
        let hevc_vaapi = on("hevc_vaapi", Vaapi, at(4096, 2304));
        assert_eq!(
            frame_limits(VideoCodec::Hevc, Encoding::Hardware, &[hevc_vaapi]),
            FrameLimits {
                gpu: None,
                vaapi: gpu(4096, 2304),
                software: None,
            }
        );
        // A Vulkan driver that gave no extent takes every size first: VA-API's limit never
        // applies then.
        assert_eq!(
            frame_limits(
                VideoCodec::Hevc,
                Encoding::Hardware,
                &[on("hevc_vulkan", Vulkan, FrameLimit::Unknown), hevc_vaapi]
            ),
            FrameLimits::default()
        );
        assert_eq!(
            frame_limits(VideoCodec::H264, Encoding::NeedsOpenH264, &[]).software,
            OPENH264
        );
        assert_eq!(
            frame_limits(VideoCodec::H264, Encoding::Hardware, &h264[..2]).software,
            None
        );
        assert_eq!(
            frame_limits(
                VideoCodec::Av1,
                Encoding::Software,
                &[on(
                    "libsvtav1",
                    Software,
                    FrameLimit::Software(SVT_AV1.unwrap())
                )]
            ),
            FrameLimits {
                gpu: None,
                vaapi: None,
                software: SVT_AV1,
            }
        );
    }

    /// #22: VA-API's limit joins the Resolution row after Vulkan Video's, in the order the
    /// export opens the encoders, before the software encoder; the reason names the last GPU
    /// encoder tried.
    #[test]
    fn vaapi_takes_the_sizes_vulkan_video_refuses() {
        use AspectRatio::{Landscape16x9, Portrait9x16};
        use Encoding::{Hardware, Software};
        let encodings = [Hardware; 3];
        // VA-API only (a GPU without Vulkan Video HEVC encode): on the GPU, up to its surfaces.
        let vaapi_only = FrameLimits {
            gpu: None,
            vaapi: gpu(4096, 2304),
            software: None,
        };
        assert_eq!(
            row(VideoCodec::Hevc, encodings, [vaapi_only; 3], Landscape16x9),
            [Ok(Hardware); 4]
        );
        let too_tall = Err(TooLarge::ForGpu(gpu(4096, 2304).unwrap()));
        assert_eq!(
            row(VideoCodec::Hevc, encodings, [vaapi_only; 3], Portrait9x16),
            [Ok(Hardware), Ok(Hardware), too_tall, too_tall]
        );
        // Both: a size Vulkan Video refuses and VA-API takes stays on the GPU, before OpenH264.
        let both = FrameLimits {
            gpu: gpu(1920, 1088),
            vaapi: gpu(4096, 4096),
            software: None,
        };
        assert_eq!(
            row(VideoCodec::Hevc, encodings, [both; 3], Landscape16x9),
            [Ok(Hardware); 4]
        );
        let h264_both = FrameLimits {
            software: OPENH264,
            ..both
        };
        assert_eq!(
            row(VideoCodec::H264, encodings, [h264_both; 3], Landscape16x9),
            [Ok(Hardware); 4]
        );
        // Neither takes 4K: software where it can, else the reason is VA-API's limit.
        let small = FrameLimits {
            gpu: gpu(1920, 1088),
            vaapi: gpu(2560, 1600),
            software: None,
        };
        assert_eq!(
            row(VideoCodec::Hevc, encodings, [small; 3], Landscape16x9),
            [
                Ok(Hardware),
                Ok(Hardware),
                Ok(Hardware),
                Err(TooLarge::ForGpu(gpu(2560, 1600).unwrap()))
            ]
        );
        let small_h264 = FrameLimits {
            software: OPENH264,
            ..small
        };
        assert_eq!(
            row(VideoCodec::H264, encodings, [small_h264; 3], Landscape16x9)[3],
            Ok(Software)
        );

        // The reason under the Resolution row, and the software notice.
        let hevc = ExportSettings {
            codec: VideoCodec::Hevc,
            ..ExportSettings::default()
        };
        let rows = resolutions_at(&hevc, &encodings, &[small; 3], &format(Landscape16x9));
        assert_eq!(
            resolution_notice(VideoCodec::Hevc, &rows),
            "This GPU encodes HEVC up to 2560 × 1600."
        );
        let rows = resolutions_at(&hevc, &encodings, &[vaapi_only; 3], &format(Portrait9x16));
        assert_eq!(
            resolution_notice(VideoCodec::Hevc, &rows),
            "This GPU encodes HEVC up to 4096 × 2304."
        );
        let uhd = Size::new(3840, 2160);
        assert_eq!(
            codec_notice(
                VideoCodec::H264,
                Hardware,
                encoding_at(Hardware, h264_both, uhd),
                uhd
            ),
            ""
        );
        assert_eq!(
            codec_notice(
                VideoCodec::H264,
                Hardware,
                encoding_at(Hardware, small_h264, uhd),
                uhd
            ),
            "This GPU can't encode H.264 at 3840 × 2160: Clipra uses a slower software encoder."
        );

        // A saved 4K stays where VA-API takes it, and moves down where neither does.
        let hevc_4k = ExportSettings {
            resolution: Resolution::Uhd,
            ..hevc
        };
        let landscape = format(Landscape16x9);
        assert_eq!(
            fit(hevc_4k.clone(), &encodings, &[both; 3], &landscape),
            hevc_4k
        );
        assert_eq!(
            fit(hevc_4k.clone(), &encodings, &[small; 3], &landscape).resolution,
            Resolution::Qhd
        );
        assert_eq!(
            fit(hevc_4k, &encodings, &[vaapi_only; 3], &format(Portrait9x16)).resolution,
            Resolution::Fhd
        );
    }

    #[test]
    fn the_estimate_reads_as_the_design_shows_it() {
        // TabletExport: 4K HEVC Recommended, 42 s.
        let settings = ExportSettings {
            resolution: Resolution::Uhd,
            codec: VideoCodec::Hevc,
            ..ExportSettings::default()
        };
        assert_eq!(estimate_text(&settings, 42_000_000, '.'), "~143 MB");
        assert_eq!(rate_text(&settings, '.'), "27.0 Mbps · HEVC");
        // TabletExport--720p-h264.
        let settings = ExportSettings {
            resolution: Resolution::Hd,
            ..ExportSettings::default()
        };
        assert_eq!(estimate_text(&settings, 42_000_000, '.'), "~40.7 MB");
        assert_eq!(rate_text(&settings, ','), "7,5 Mbps · H.264");
        assert_eq!(size_text(64_300_000, '.'), "64.3 MB");
        assert_eq!(size_text(64_300_000, ','), "64,3 MB");
    }

    /// Desktop: Custom starts from the bitrate shown and takes the one typed, kept within 0.5 to
    /// 200 Mbps; a preset picked again drops it.
    #[test]
    fn custom_quality_takes_a_typed_bitrate() {
        let hevc_4k = ExportSettings {
            resolution: Resolution::Uhd,
            codec: VideoCodec::Hevc,
            ..ExportSettings::default()
        };
        assert_eq!(quality_row(&hevc_4k), 1);
        let custom = with_quality(&hevc_4k, 3).unwrap();
        assert_eq!(custom.custom_mbps, Some(27.0));
        assert_eq!(quality_row(&custom), 3);
        assert_eq!(rate_text(&custom, '.'), "27.0 Mbps · HEVC");

        let typed = with_custom_mbps(&custom, "35,5").unwrap();
        assert_eq!(typed.custom_mbps, Some(35.5));
        assert_eq!(estimate_text(&typed, 42_000_000, '.'), "~188 MB");
        assert_eq!(
            with_custom_mbps(&custom, "1000").unwrap().custom_mbps,
            Some(200.0)
        );
        assert_eq!(with_custom_mbps(&custom, "fast"), None);
        // Custom picked again keeps what was typed.
        assert_eq!(with_quality(&typed, 3).unwrap(), typed);

        let high = with_quality(&typed, 2).unwrap();
        assert_eq!(high.custom_mbps, None);
        assert_eq!(high.quality, ExportQuality::High);
        assert_eq!(quality_row(&high), 2);
        assert_eq!(with_quality(&typed, 4), None);
    }

    #[test]
    fn labels_follow_the_board() {
        let labels: Vec<_> = Resolution::ALL
            .iter()
            .map(|r| resolution_label(*r))
            .collect();
        assert_eq!(labels, ["720p", "1080p", "2K", "4K"]);
        let codecs: Vec<_> = VideoCodec::ALL.iter().map(|c| codec_label(*c)).collect();
        assert_eq!(codecs, ["H.264", "HEVC", "AV1"]);
        assert_eq!(
            codec_note(VideoCodec::Av1, Encoding::Software),
            "Smallest files"
        );
        assert_eq!(
            codec_note(VideoCodec::Hevc, Encoding::Missing),
            "Not on this GPU"
        );
        assert_eq!(left_line(false, None), "Starting");
        assert_eq!(left_line(false, Some(40)), "About 40 s left");
        assert_eq!(left_line(true, Some(40)), "Paused");
        assert_eq!(frames_in(42_000_000, 30), 1260);
        assert_eq!(frames_in(0, 30), 1);
    }

    fn project(captions: bool, sound: bool) -> Project {
        let mut project = Project::new("p", "Lisbon weekend");
        project.format = Format {
            ratio: AspectRatio::Landscape16x9,
            ..project.format
        };
        let mut video = MediaAsset::new("m1", "file:///v.mp4", MediaKind::Video);
        video.has_audio = sound;
        video.duration_us = 9_000_000;
        project.media.push(video);
        let mut clip = Clip::new("c1", ClipType::Video, 0, 9_000_000);
        clip.source = Some(MediaRef::new("m1", 0, 9_000_000));
        let mut layer = Layer::new("l1");
        layer.clips.push(Arc::new(clip));
        if captions {
            let mut caption = Clip::new("c2", ClipType::Caption, 9_000_000, 2_000_000);
            caption.caption = Some(clipra_model::CaptionSpec::new(vec![
                clipra_model::Word::new("Lisbon", 0, 500_000),
            ]));
            layer.clips.push(Arc::new(caption));
        }
        project.layers.push(layer);
        project
    }

    #[test]
    fn also_save_offers_what_the_project_has() {
        assert_eq!(
            offered_extras(&project(false, false)),
            [ExportExtra::Cover, ExportExtra::Project]
        );
        assert_eq!(
            offered_extras(&project(true, true)),
            [
                ExportExtra::Cover,
                ExportExtra::Project,
                ExportExtra::Captions,
                ExportExtra::Audio
            ]
        );
    }

    /// 42 s of [`project`]'s video with sound, on a hidden layer: heard and never seen (#326).
    fn sound() -> Project {
        let mut sound = project(true, true);
        for layer in &mut sound.layers {
            layer.hidden = true;
            for clip in &mut layer.clips {
                Arc::make_mut(clip).duration_us = 42_000_000 - clip.start_us;
            }
        }
        assert!(sound.is_sound_only());
        sound
    }

    const NO_ENCODER: [Encoding; 3] = [Encoding::Missing; 3];

    /// #326: a sound needs no video encoder. Export is on where a video's is off, and the
    /// picture's settings stay as they were chosen, also ones this machine can't encode.
    #[test]
    fn a_sound_exports_without_any_video_encoder() {
        let chosen = ExportSettings {
            resolution: Resolution::Uhd,
            codec: VideoCodec::Hevc,
            sound_rate: 44_100,
            ..ExportSettings::default()
        };
        let mut limits = NO_LIMITS;
        limits[1].gpu = gpu(640, 480);
        let opened = |project: &Project| {
            let project = Project {
                export_settings: Some(chosen.clone()),
                ..project.clone()
            };
            opening_settings(&project, None, 0, &NO_ENCODER, &limits)
        };
        let allowed = |project: &Project| {
            let settings = opened(project);
            let rows = resolutions_at(&settings, &NO_ENCODER, &limits, &project.format);
            can_export(project, rows[resolution_index(settings.resolution)].1)
        };
        let (sound, video) = (sound(), project(true, true));
        assert!(allowed(&sound));
        assert_eq!(opened(&sound), chosen);
        // The same machine turns the video's codec into H.264, which it can't encode either.
        assert!(!allowed(&video));
        assert_eq!(opened(&video).codec, VideoCodec::H264);
        // Nothing to hear for any time is nothing to export.
        assert!(!can_export(
            &Project::new("p", "Empty"),
            Ok(Encoding::Hardware)
        ));
    }

    /// What the settings show of a sound: how long it is without a ratio, the size of its samples,
    /// what is written, and only the project next to it.
    #[test]
    fn a_sounds_settings_say_what_is_written() {
        let sound = sound();
        assert_eq!(project_line(&sound), "0:42 · 2 layers");
        assert_eq!(
            project_line(&project(false, true)),
            "0:09 · 16:9 · 2 layers"
        );
        assert_eq!(offered_extras(&sound), [ExportExtra::Project]);

        let at = |sound_format, sound_rate| ExportSettings {
            sound_format,
            sound_rate,
            ..ExportSettings::default()
        };
        let cd = at(SoundFormat::Wav, 44_100);
        assert_eq!(sound_estimate_text(&cd, 42_000_000, '.'), "~7.4 MB");
        assert_eq!(sound_rate_text(&cd, '.'), "1.4 Mbps · WAV");
        assert_eq!(sound_line(&cd, ','), "WAV · 44,1 kHz · stereo");
        // MP3 (#348) and a rate that isn't offered: what they are exported as.
        for settings in [ExportSettings::default(), at(SoundFormat::Mp3, 96_000)] {
            assert_eq!(sound_estimate_text(&settings, 42_000_000, '.'), "~8.1 MB");
            assert_eq!(sound_rate_text(&settings, ','), "1,5 Mbps · WAV");
            assert_eq!(sound_line(&settings, '.'), "WAV · 48 kHz · stereo");
        }
    }

    fn run(project: Project) -> Run {
        let settings = ExportSettings::default();
        let size = settings.output_size(&project);
        Run {
            control: Arc::default(),
            thread: None,
            work: ExportWork::new(&project, size),
            project: Arc::new(project),
            settings,
            out: PathBuf::new(),
            size,
            left_out: 0,
            frames_done: 0,
            frames_total: 0,
            clock: ExportClock::default(),
            seconds_left: None,
            paused: false,
            cancelled: false,
        }
    }

    /// The progress and the Saved screen follow the project that was exported: a sound's count
    /// time and name its file's format, a video's its frames and codec.
    #[test]
    fn a_running_and_a_saved_sound_speak_of_a_sound() {
        let mut sound = run(sound());
        assert_eq!(sound.done_line(), "0:00 of 0:42");
        (sound.frames_done, sound.frames_total) = (12 * 48_000 + 24_000, 42 * 48_000);
        assert_eq!(sound.done_line(), "0:12 of 0:42");
        assert_eq!(
            sound.settings_line('.'),
            "WAV · 48 kHz · stereo · from originals"
        );
        sound.frames_done = sound.frames_total;
        assert_eq!(sound.done_line(), "0:42 of 0:42");

        let mut video = run(project(true, true));
        (video.frames_done, video.frames_total) = (781, 1260);
        assert_eq!(video.done_line(), "Frame 781 of 1260");
        assert_eq!(
            video.settings_line('.'),
            "H.264 · 1920×1080 · 30 fps · from originals"
        );

        let saved = |run: Run| {
            Saved {
                project: run.project,
                settings: run.settings,
                path: PathBuf::new(),
                bytes: 8_064_044,
                size: run.size,
                extras: Vec::new(),
                left_out: 0,
            }
            .lines('.')
        };
        assert_eq!(saved(sound), ["0:42 · 8.1 MB", "WAV · 48 kHz · stereo"]);
        assert_eq!(
            saved(video),
            [
                "0:11 · 8.1 MB",
                "1920×1080 · 30 fps",
                "H.264 · captions burned in"
            ]
        );
    }

    /// No text about a sound's export speaks of a video, a frame or a codec, in either language.
    #[test]
    fn a_sounds_texts_name_no_video() {
        use Failure::{Clip, MissingMedia, Other, ReplacesOriginal, Storage, Unsupported};
        let texts = || {
            let failures = [
                Unsupported,
                MissingMedia,
                Storage,
                ReplacesOriginal,
                Other,
                Clip("song.mp3".into()),
            ];
            let mut texts = failures.map(|f| failure_text(&f, true)).to_vec();
            texts.push(saved_text(true));
            texts.push(run(sound()).done_line());
            texts.push(run(sound()).settings_line('.'));
            texts
        };
        let english = texts();
        let polish = crate::tr::in_polish(texts);
        for (text, words) in [
            (english, ["video", "photo", "frame", "GPU"]),
            (polish.clone(), ["film", "zdję", "klatk", "graficzn"]),
        ] {
            for text in text {
                let found = words.iter().find(|w| {
                    let lower = text.to_lowercase();
                    lower.contains(&w.to_lowercase())
                });
                assert_eq!(found, None, "{text}");
            }
        }
        assert_eq!(polish[6], "Dźwięk zapisany");
        assert_eq!(polish[7], "0:00 z 0:42");
        assert_eq!(saved_text(false), "Video saved");
        assert!(failure_text(&Storage, false).contains("video"));
    }

    /// The file that can't be read is named, in both languages, for a video's export and a
    /// sound's (#423).
    #[test]
    fn a_clip_that_cant_be_read_is_named() {
        let failure = Failure::Clip("beach.mp4".into());
        let texts = || [false, true].map(|sound| failure_text(&failure, sound));
        let english = "Clipra can't read beach.mp4 to the end of its clip. Check the file, or \
                       replace or remove the clip, and try again.";
        assert_eq!(texts(), [english; 2]);
        let polish = "Clipra nie może odczytać pliku beach.mp4 do końca klipu. Sprawdź plik albo \
                      zamień lub usuń klip i spróbuj ponownie.";
        assert_eq!(crate::tr::in_polish(texts), [polish; 2]);
    }

    /// The photo that can't be read is named, in both languages (#444).
    #[test]
    fn a_photo_that_cant_be_read_is_named() {
        let failure = Failure::Photo("beach.heic".into());
        let texts = || [failure_text(&failure, false)];
        assert_eq!(
            texts(),
            [
                "Clipra can't read beach.heic. Check the file, or replace or remove the clip, and \
              try again."
            ]
        );
        assert_eq!(
            crate::tr::in_polish(texts),
            [
                "Clipra nie może odczytać pliku beach.heic. Sprawdź plik albo zamień lub usuń klip \
              i spróbuj ponownie."
            ]
        );
    }

    #[test]
    fn captions_as_a_separate_file_stay_checked() {
        let srt = ExportSettings {
            captions: CaptionMode::Srt,
            ..ExportSettings::default()
        };
        assert_eq!(toggled(&srt, ExportExtra::Captions), srt);
        let cover = toggled(&srt, ExportExtra::Cover);
        assert!(cover.extras.contains(&ExportExtra::Cover));
        assert!(
            !toggled(&cover, ExportExtra::Cover)
                .extras
                .contains(&ExportExtra::Cover)
        );
    }

    #[test]
    fn left_out_clips_say_what_where_and_when() {
        let clip = LeftOutClip {
            clip_id: "c".into(),
            r#type: ClipType::Video,
            layer: 1,
            start_us: 19_000_000,
            end_us: 22_400_000,
            media_id: "m".into(),
            file_name: "beach.mp4".into(),
        };
        assert_eq!(left_out_title(&clip), "Video · L1 · 0:19-0:23");
    }
}
