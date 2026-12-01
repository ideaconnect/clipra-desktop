//! Export (spec section 16; the mobile `ExportViewModel`, `ExportProgressViewModel`,
//! `ExportManager` and Saved screen): the export settings, the running export and the saved
//! video, the export's status in the editor header, and the questions asked before an export
//! leaves clips out or is cut short.
//!
//! One export at a time. It renders a snapshot of the project from the original media on its
//! own thread (`export_run`), so editing goes on meanwhile; the header shows how far it is, and a
//! desktop notification says when it ends while the window is in the background.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_engine::export::{ExportControl, ExportError, ExportResult};
use clipra_engine::resolver::DesktopResolver;
use clipra_gpu::VideoCodecOps;
use clipra_media::{EncoderBackend, VideoCodecKind, VideoEncoder, openh264};
use clipra_model::export::left_out::{LeftOut, LeftOutClip};
use clipra_model::export::work::{ExportWork, TimeLeft};
use clipra_model::export::{
    CaptionMode, ExportExtra, ExportQuality, ExportSettings, VideoCodec, format_estimate,
};
use clipra_model::{ClipType, FrameRate, Project, Resolution, SetExportSettings, Size, Srt};
use clipra_platform::pick_save_path;
use slint::platform::Key;
use slint::winit_030::WinitWindowAccessor;
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use crate::app::{Ui, post, with_ui};
use crate::export_run::{self, Failure, failure_of};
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

const QUALITIES: [ExportQuality; 3] = [
    ExportQuality::Smaller,
    ExportQuality::Recommended,
    ExportQuality::High,
];
/// The Quality row after the presets: Custom (desktop), a bitrate typed in Mbps.
const CUSTOM_QUALITY: usize = QUALITIES.len();
const CAPTION_MODES: [CaptionMode; 3] = [CaptionMode::BurnIn, CaptionMode::Srt, CaptionMode::Off];

/// How this machine encodes a codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// On the GPU (Vulkan Video).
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

/// How `codec` encodes, from the allowed encoders FFmpeg has (`backends`, where OpenH264 counts
/// only when the user allows it and it opens), the GPU's video encode operations (`ops`), and
/// whether OpenH264 could be downloaded for this machine (`openh264`). A Vulkan encoder needs
/// the GPU to encode that very codec. OpenH264 is never offered when the GPU encodes H.264.
pub fn encoding(
    codec: VideoCodec,
    backends: &[EncoderBackend],
    ops: VideoCodecOps,
    openh264: bool,
) -> Encoding {
    let op = match codec {
        VideoCodec::H264 => VideoCodecOps::ENCODE_H264,
        VideoCodec::Hevc => VideoCodecOps::ENCODE_H265,
        VideoCodec::Av1 => VideoCodecOps::ENCODE_AV1,
    };
    if backends.contains(&EncoderBackend::Vulkan) && ops.has(op) {
        Encoding::Hardware
    } else if backends.contains(&EncoderBackend::Software) {
        Encoding::Software
    } else if codec == VideoCodec::H264 && openh264 {
        Encoding::NeedsOpenH264
    } else {
        Encoding::Missing
    }
}

/// How each of [`VideoCodec::ALL`] encodes here.
fn encodings(ui: &Rc<Ui>) -> [Encoding; 3] {
    let hw = ui.ctx.hw.as_deref();
    // FFmpeg has the OpenH264 encoder and Clipra a download of Cisco's binary for this system.
    let openh264 = openh264::supported() && clipra_ml::codecs::openh264().is_some();
    VideoCodec::ALL.map(|codec| {
        let kind = match codec {
            VideoCodec::H264 => VideoCodecKind::H264,
            VideoCodec::Hevc => VideoCodecKind::Hevc,
            VideoCodec::Av1 => VideoCodecKind::Av1,
        };
        let backends: Vec<EncoderBackend> = VideoEncoder::available(kind, hw)
            .into_iter()
            .map(|(_, backend)| backend)
            .collect();
        encoding(codec, &backends, ui.ctx.gpu.caps.video, openh264)
    })
}

fn codec_index(codec: VideoCodec) -> usize {
    VideoCodec::ALL
        .iter()
        .position(|c| *c == codec)
        .unwrap_or(0)
}

/// `settings` with a codec this machine encodes: H.264 instead of one it can't (mobile `fit`).
pub fn fit(settings: ExportSettings, encodings: &[Encoding; 3]) -> ExportSettings {
    if encodings[codec_index(settings.codec)] == Encoding::Missing {
        ExportSettings {
            codec: VideoCodec::H264,
            ..settings
        }
    } else {
        settings
    }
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

/// "64.3 MB", in decimal units (mobile `formatSize`).
pub fn size_text(bytes: u64, decimal: char) -> String {
    trf(
        "{} MB",
        &[&one_decimal(bytes as f64 / 1_000_000.0, decimal)],
    )
}

/// "lisbon-weekend.mp4": the project name as a plain file name (mobile `ExportManager.fileName`).
pub fn file_name(project_name: &str) -> String {
    // "ł" has no decomposition, so it is mapped by hand.
    let latin = project_name.replace('ł', "l").replace('Ł', "L");
    let plain: String = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&latin)
        .chars()
        .filter(|c| !is_combining_mark(*c))
        .collect();
    let mut slug = String::new();
    for c in plain.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    if slug.is_empty() {
        "clipra.mp4".into()
    } else {
        format!("{slug}.mp4")
    }
}

/// The combining marks NFD leaves after a letter (Kotlin's `\p{M}` for the scripts a file name
/// keeps; any other mark is not `[a-z0-9]` and becomes a hyphen anyway).
fn is_combining_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}')
}

/// `name` in `folder`, numbered when `taken` says a file of that name is there already:
/// "lisbon-weekend.mp4", then "lisbon-weekend (1).mp4" (as MediaStore names them on mobile).
pub fn free_path(folder: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let first = folder.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|path| !taken(path))
        .unwrap_or(first)
}

/// The path the Save dialog gave, as an MP4: the extension added when there is none, and put
/// in place of another video container's.
pub fn as_mp4(path: PathBuf) -> PathBuf {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match extension.as_deref() {
        Some("mp4") => path,
        Some("mov" | "m4v" | "mkv" | "webm" | "avi") | None => path.with_extension("mp4"),
        Some(_) => {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(".mp4");
            path.with_file_name(name)
        }
    }
}

/// The Also save chips the project offers (mobile `AlsoSave`): the cover and the project always,
/// the captions when it has some, the sound when something plays some.
pub fn offered_extras(project: &Project) -> Vec<ExportExtra> {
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

fn failure_text(failure: Failure) -> String {
    match failure {
        Failure::Unsupported => {
            tr("This GPU can't encode that format. Try H.264 or a lower resolution.")
        }
        Failure::MissingMedia => {
            tr("A clip's photo or video can't be read any more. Check the clips marked as missing.")
        }
        Failure::Storage => {
            tr("There is not enough space to save the video. Free some space and try again.")
        }
        Failure::Other => tr("Something went wrong while exporting. Try again."),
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

/// The export running now.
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
    /// The time it ran before the last resume, and when that was: pauses don't count.
    ran: Duration,
    resumed: Instant,
    seconds_left: Option<i32>,
    paused: bool,
    /// Cancelled; the thread is still ending (and deleting its partial file).
    cancelled: bool,
}

impl Run {
    fn fraction(&self) -> f32 {
        self.frames_done as f32 / self.frames_total.max(1) as f32
    }
}

/// A saved video (mobile `ExportState.Done`).
struct Saved {
    project: Arc<Project>,
    settings: ExportSettings,
    path: PathBuf,
    bytes: u64,
    size: Size,
    extras: Vec<(ExportExtra, PathBuf)>,
    left_out: usize,
}

/// How the last export ended, until it is seen.
enum Outcome {
    Saved(Saved),
    Failed(Failure),
}

/// The export screens and the export.
pub struct ExportVm {
    /// The project as Export opened it; the export renders this snapshot.
    project: Option<Arc<Project>>,
    settings: ExportSettings,
    encodings: [Encoding; 3],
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
        self.encodings = encodings(ui);
        let wanted = project
            .export_settings
            .clone()
            .unwrap_or_else(|| ExportSettings::for_project(&project.format));
        self.settings = fit(
            ExportSettings {
                // Not the very end, where nothing is on screen any more.
                cover_us: playhead.clamp(0, (project.duration_us() - 1).max(0)),
                ..wanted
            },
            &self.encodings,
        );
        let folder = self.folder.clone().unwrap_or_else(|| ui.ctx.dirs.exports());
        self.out = free_path(&folder, &file_name(&project.name), Path::exists);
        self.left_out.clear();
        self.generation += 1;
        self.cover = Image::default();
        self.cover_shown = None;
        self.cover_busy = false;
        self.strip = vec![Image::default(); STRIP_FRAMES as usize];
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
            Some(Outcome::Failed(_)) => page == ExportPage::Progress,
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
            (_, true) | (Some(Outcome::Failed(_)), _) => {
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
        self.settings = fit(settings, &self.encodings);
        self.show_settings(ui);
        self.update_cover(ui);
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
                x.out = as_mp4(picked);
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
                    ran: Duration::ZERO,
                    resumed: Instant::now(),
                    seconds_left: None,
                    paused: false,
                    cancelled: false,
                });
                self.outcome = None;
            }
            Err(e) => {
                log::warn!("can't start the export: {e}");
                self.outcome = Some(Outcome::Failed(Failure::Other));
            }
        }
        self.show_progress(ui);
        self.show_status(ui);
        self.show_page(ui, ExportPage::Progress);
    }

    // The cover and the filmstrip.

    /// Draws the cover at its time, as the video will show it, unless it shows that already;
    /// one at a time, so dragging along the filmstrip draws only the latest.
    fn update_cover(&mut self, ui: &Rc<Ui>) {
        let Some(project) = self.project.clone() else {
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

    /// Draws the frames along the project (mobile `loadPreview`), each shown as it comes.
    fn load_strip(&mut self, ui: &Rc<Ui>) {
        let Some(project) = self.project.clone() else {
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
            run.ran += run.resumed.elapsed();
            run.paused = true;
        }
        self.show_progress(ui);
        self.show_status(ui);
    }

    fn resume(&mut self, ui: &Rc<Ui>) {
        if let Some(run) = self.run.as_mut().filter(|r| !r.cancelled && r.paused) {
            run.resumed = Instant::now();
            run.control.resume();
            run.paused = false;
        }
        self.show_progress(ui);
        self.show_status(ui);
    }

    /// Cancel export: nothing is kept (the engine deletes its partial file), back to editing.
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
        let layers = project.layers.len() as i64;
        state.set_project_line(
            format!(
                "{} · {} · {}",
                labels::duration(project.duration_us()),
                project.format.ratio.label(),
                tr_n("{n} layer", "{n} layers", layers)
            )
            .into(),
        );
    }

    fn show_cover_shape(&self, ui: &Rc<Ui>, size: Size, fps: i32) {
        let state = ui.window.global::<ExportState>();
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
        let decimal = decimal();
        state.set_resolutions(model(Resolution::ALL.iter().map(|&resolution| {
            let size = ExportSettings {
                resolution,
                ..settings.clone()
            }
            .output_size(project);
            SegmentItem {
                label: resolution_label(resolution).into(),
                detail: format!("{}×{}", size.width, size.height).into(),
            }
        })));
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
        state.set_codecs(model(VideoCodec::ALL.iter().zip(self.encodings).map(
            |(&codec, encoding)| ExportCodecView {
                name: codec_label(codec).into(),
                note: codec_note(codec, encoding).into(),
                available: encoding != Encoding::Missing,
            },
        )));
        let codec = codec_index(settings.codec);
        state.set_codec(codec as i32);
        state.set_codec_notice(
            match self.encodings[codec] {
                Encoding::Software => trf(
                    "This GPU can't encode {}: Clipra uses a slower software encoder.",
                    &[&codec_label(settings.codec)],
                ),
                _ => String::new(),
            }
            .into(),
        );
        state.set_codec_needs_openh264(self.encodings[codec] == Encoding::NeedsOpenH264);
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

        let size = settings.output_size(project);
        self.show_cover_shape(ui, size, settings.frame_rate.fps());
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
        state.set_estimate(estimate_text(settings, duration, decimal).into());
        state.set_rate(rate_text(settings, decimal).into());
        state.set_can_export(duration > 0 && self.encodings[codec].encodes() && self.run.is_none());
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
            Some(Outcome::Failed(failure)) => {
                state.set_failed(true);
                state.set_paused(false);
                state.set_failure(failure_text(*failure).into());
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
        state.set_frames_line(trf("Frame {} of {}", &[&run.frames_done, &run.frames_total]).into());
        state.set_left_line(left_line(run.paused, run.seconds_left).into());
        state.set_settings_line(
            trf(
                "{} · {}×{} · {} fps · from originals",
                &[
                    &codec_label(run.settings.codec),
                    &run.size.width,
                    &run.size.height,
                    &run.settings.frame_rate.fps(),
                ],
            )
            .into(),
        );
        state.set_file_name(display_name(&run.out).into());
        self.show_cover_shape(ui, run.size, run.settings.frame_rate.fps());
    }

    fn show_saved(&self, ui: &Rc<Ui>) {
        let Some(Outcome::Saved(saved)) = &self.outcome else {
            return;
        };
        let state = ui.window.global::<ExportState>();
        let decimal = decimal();
        let fps = saved.settings.frame_rate.fps();
        let burned =
            saved.settings.captions == CaptionMode::BurnIn && !Srt::cues(&saved.project).is_empty();
        let mut codec = codec_label(saved.settings.codec).to_string();
        if burned {
            codec = format!("{codec} · {}", tr("captions burned in"));
        }
        state.set_saved_lines(model(
            [
                format!(
                    "{} · {}",
                    labels::duration(saved.project.duration_us()),
                    size_text(saved.bytes, decimal)
                ),
                format!(
                    "{}×{} · {}",
                    saved.size.width,
                    saved.size.height,
                    trf("{} fps", &[&fps])
                ),
                codec,
            ]
            .map(SharedString::from),
        ));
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
        self.show_cover_shape(ui, saved.size, fps);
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
            (None, Some(Outcome::Saved(_))) => (ExportStatus::Saved, tr("Video saved")),
            (None, Some(Outcome::Failed(_))) => (ExportStatus::Failed, tr("Export failed")),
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
        let elapsed_ms = (run.ran + run.resumed.elapsed()).as_millis() as i64;
        let work = &run.work;
        // Time left follows the work, not the time: a 4K stretch is slower than photos (#183).
        let left = TimeLeft::new(|p| work.share(p)).update(elapsed_ms, fraction);
        run.seconds_left = left;
        x.show_progress(ui);
        x.show_status(ui);
    });
}

/// The export thread ended: the saved video, why it failed, or nothing (cancelled).
fn finished(ui: &Rc<Ui>, result: Result<ExportResult, ExportError>) {
    let note = with_export(|x| {
        let mut run = x.run.take()?;
        if let Some(thread) = run.thread.take() {
            thread.join().ok();
        }
        let watching = ui.window.get_screen() == Screen::Export
            && ui.window.global::<ExportState>().get_page() == ExportPage::Progress;
        let note = match (run.cancelled, result) {
            (true, _) | (_, Err(ExportError::Cancelled)) => None,
            (false, Ok(done)) => {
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
                Some((tr("Video saved"), name))
            }
            (false, Err(e)) => {
                log::warn!("export failed: {e}");
                let failure = failure_of(&e).unwrap_or(Failure::Other);
                x.outcome = Some(Outcome::Failed(failure));
                if watching {
                    x.show_progress(ui);
                }
                Some((tr("The export didn't finish"), failure_text(failure)))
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
    post(open);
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
        x.encodings = encodings(ui);
        x.settings = fit(x.settings.clone(), &x.encodings);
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
        ui.show_home();
    }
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
                    ui.window.hide().ok();
                }
                ExportQuestion::CloseProject => ui.show_home(),
                ExportQuestion::None => {}
            }
        })
    });
    ui.window.window().on_close_requested(|| {
        let mut keep = false;
        on(|x, ui| {
            if x.exporting() {
                ui.window
                    .global::<ExportState>()
                    .set_question(ExportQuestion::Quit);
                keep = true;
            }
        });
        if keep {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AspectRatio, Clip, Format, Layer, MediaAsset, MediaKind, MediaRef};

    #[test]
    fn project_names_become_plain_file_names() {
        // The mobile `ExportFileNameTest`.
        assert_eq!(file_name("Lisbon weekend"), "lisbon-weekend.mp4");
        assert_eq!(file_name("Wycieczka do Łodzi!"), "wycieczka-do-lodzi.mp4");
        assert_eq!(file_name("Żółta łódź"), "zolta-lodz.mp4");
        assert_eq!(file_name("???"), "clipra.mp4");
        assert_eq!(file_name("Café crème"), "cafe-creme.mp4");
        assert_eq!(file_name(&"a".repeat(80)).len(), 60 + 4);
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
        assert_eq!(as_mp4(dir.join("trip.mp4")), dir.join("trip.mp4"));
        assert_eq!(as_mp4(dir.join("trip.MP4")), dir.join("trip.MP4"));
        assert_eq!(as_mp4(dir.join("trip")), dir.join("trip.mp4"));
        assert_eq!(as_mp4(dir.join("trip.mov")), dir.join("trip.mp4"));
        assert_eq!(as_mp4(dir.join("trip v1.2")), dir.join("trip v1.2.mp4"));
    }

    #[test]
    fn codecs_encode_on_the_gpu_in_software_or_not_at_all() {
        use EncoderBackend::{Software, Vulkan};
        let h264_hevc = VideoCodecOps(VideoCodecOps::ENCODE_H264 | VideoCodecOps::ENCODE_H265);
        let none = VideoCodecOps::default();
        assert_eq!(
            encoding(VideoCodec::H264, &[Vulkan, Software], h264_hevc, true),
            Encoding::Hardware
        );
        assert_eq!(
            encoding(VideoCodec::Hevc, &[Vulkan], h264_hevc, true),
            Encoding::Hardware
        );
        // The GPU encodes video, but not AV1: SVT-AV1 does, slower.
        assert_eq!(
            encoding(VideoCodec::Av1, &[Vulkan, Software], h264_hevc, true),
            Encoding::Software
        );
        // No Vulkan Video: H.264 falls back to OpenH264, HEVC has no allowed software encoder.
        assert_eq!(
            encoding(VideoCodec::H264, &[Software], none, true),
            Encoding::Software
        );
        assert_eq!(
            encoding(VideoCodec::Hevc, &[], none, true),
            Encoding::Missing
        );
        assert_eq!(
            encoding(VideoCodec::Hevc, &[Vulkan], none, true),
            Encoding::Missing
        );
    }

    /// H.264 and OpenH264 (ADR 0002): the download is offered only when the GPU can't encode
    /// H.264 and no OpenH264 that the user allows opens.
    #[test]
    fn h264_needs_openh264_only_without_the_gpu_and_a_working_openh264() {
        use EncoderBackend::{Software, Vulkan};
        let h264 = VideoCodecOps(VideoCodecOps::ENCODE_H264);
        let none = VideoCodecOps::default();
        // The GPU encodes H.264: no download, even with OpenH264 missing or off.
        assert_eq!(
            encoding(VideoCodec::H264, &[Vulkan], h264, true),
            Encoding::Hardware
        );
        // No GPU encoder; OpenH264 on, downloaded (or the system's) and it opens: software.
        assert_eq!(
            encoding(VideoCodec::H264, &[Software], none, true),
            Encoding::Software
        );
        // No GPU encoder and no OpenH264: the download is offered.
        assert_eq!(
            encoding(VideoCodec::H264, &[], none, true),
            Encoding::NeedsOpenH264
        );
        // A Vulkan encoder that does not do H.264 is no help either.
        assert_eq!(
            encoding(VideoCodec::H264, &[Vulkan], none, true),
            Encoding::NeedsOpenH264
        );
        // Turned off, OpenH264 is not among the encoders: it needs OpenH264 again, or is
        // missing where FFmpeg has no OpenH264 encoder or Clipra no download for the system.
        assert_eq!(
            encoding(VideoCodec::H264, &[], none, false),
            Encoding::Missing
        );
        // Only H.264 is offered OpenH264.
        assert_eq!(
            encoding(VideoCodec::Av1, &[], none, true),
            Encoding::Missing
        );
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
            fit(ExportSettings::default(), &encodings).codec,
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
        assert_eq!(fit(hevc, &encodings).codec, VideoCodec::H264);
        let av1 = ExportSettings {
            codec: VideoCodec::Av1,
            ..ExportSettings::default()
        };
        assert_eq!(fit(av1.clone(), &encodings), av1);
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
        layer.clips.push(clip);
        if captions {
            let mut caption = Clip::new("c2", ClipType::Caption, 9_000_000, 2_000_000);
            caption.caption = Some(clipra_model::CaptionSpec::new(vec![
                clipra_model::Word::new("Lisbon", 0, 500_000),
            ]));
            layer.clips.push(caption);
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
