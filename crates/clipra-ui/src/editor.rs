//! The editor's view model (spec section 3): the session, the preview player, the timeline,
//! the inspector and the shortcuts (mobile `EditorViewModel` and the tablet editor screens).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use clipra_engine::TimelineCompositor;
use clipra_engine::cache::{self, Waveform};
use clipra_engine::export::{ExportControl, ExportRequest, export};
use clipra_engine::import::{inspect, uri_path};
use clipra_engine::jobs::Priority;
use clipra_engine::player::Player;
use clipra_engine::proxy::ProxyMode;
use clipra_engine::render::project_render::ProjectRender;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::session::Session;
use clipra_gpu::wgpu;
use clipra_model::export::ExportSettings;
use clipra_model::{
    AddClip, AddLayer, AddSound, AddToMosaic, BlendMode, Clip, ClipType, DeleteClip, DuplicateClip,
    Edge, EditCommand, EditRejected, ExtractAudio, FreezeFrame, LayerTarget, LinkClips, MediaAsset,
    MediaKind, MediaRef, MoveClip, Project, Reason, SetBlend, SetLayerHidden, SetLayerLocked,
    SetLayerMuted, SetStabilize, SetTransform, Snapping, SplitClip, Stabilization, TrimClip,
    UnlinkClip, random_id,
};
use clipra_platform::{FileKind, pick_files, pick_save_path};
use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{Ui, post, with_ui};
use crate::labels;
use crate::tr::{tr, trf};
use crate::{
    ClipInspectorView, ClipKind, ClipMenu, EditorMessage, EditorState, InspectorTab, LayerView,
    MediaItemView, MediaSource, TimelineClipView, TimelineTool, TransformField, TransitionView,
};

mod missing;
mod proxies;

/// A photo lasts 3 s on the timeline (mobile `PHOTO_DURATION_US`).
const PHOTO_US: i64 = 3_000_000;
/// Previous and next cut skip one this close to the playhead (mobile `CUT_SLOP_US`).
const CUT_SLOP_US: i64 = 10_000;
/// The preview is drawn at most this size; the export always draws the output size.
const PREVIEW_MAX: (u32, u32) = (1280, 720);
/// After a seek or an edit the preview is drawn again for this long, as decoders catch up.
const SETTLE: Duration = Duration::from_millis(400);
/// How long a toast stays.
const MESSAGE_TIME: Duration = Duration::from_secs(4);
/// The timeline's pixels per second at zoom 0.45, the board's 48.
const BASE_PPS: f32 = 48.0;

/// The pixels per second at `zoom` (0: the whole project, 1: single frames).
fn pixels_per_second(zoom: f32) -> f32 {
    BASE_PPS * 2f32.powf((zoom.clamp(0.0, 1.0) - 0.45) * 12.0)
}

/// Mobile `normalizeDegrees`: -180 (excluded) to 180.
fn normalize_degrees(degrees: f32) -> f32 {
    let mut value = degrees % 360.0;
    if value > 180.0 {
        value -= 360.0;
    }
    if value <= -180.0 {
        value += 360.0;
    }
    value
}

/// The size `w` × `h` fits in `max`, even, at least 2 × 2.
fn fit_within((w, h): (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let scale = (max.0 as f64 / w.max(1) as f64)
        .min(max.1 as f64 / h.max(1) as f64)
        .min(1.0);
    let even = |v: f64| ((v.round() as u32) / 2 * 2).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

/// A running export.
struct Exporting {
    control: Arc<ExportControl>,
    fraction: f32,
}

/// The preview's targets: three, so Slint shows one while the next is drawn.
struct Preview {
    size: (u32, u32),
    textures: Vec<wgpu::Texture>,
    next: usize,
}

impl Preview {
    fn new(gpu: &clipra_gpu::SharedDevice, size: (u32, u32)) -> Self {
        let textures = (0..3)
            .map(|_| {
                gpu.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("preview"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
            })
            .collect();
        Self {
            size,
            textures,
            next: 0,
        }
    }
}

/// The project being edited, and everything the editor shows of it.
pub struct EditorVm {
    session: Session,
    player: Player,
    compositor: TimelineCompositor,
    resolver: DesktopResolver,
    preview: Preview,
    /// The selected clips; the inspector shows the first.
    selection: Vec<String>,
    /// The timeline's clips in model order, and the library's media.
    clip_ids: Vec<String>,
    media_ids: Vec<String>,
    zoom: f32,
    /// Timeline pixels scrolled off the left.
    scroll: f32,
    /// The models on screen, kept so a refresh updates rows in place (a clip being dragged
    /// keeps its element).
    models: Models,
    /// Drawing again until then (decoders catching up after a seek or an edit).
    settle_until: Instant,
    /// The time last drawn.
    shown_us: i64,
    /// J: playing backwards at this many times real time, since the instant.
    reverse: Option<(f64, Instant)>,
    /// Linked was pressed on an unlinked clip: the next clip clicked is linked with it.
    linking: Option<String>,
    clipboard: Vec<Clip>,
    message: Option<Instant>,
    /// Waveforms by media id (`None`: no sound).
    waves: HashMap<String, Option<Arc<Waveform>>>,
    exporting: Option<Exporting>,
    /// Media whose camera motion is being analysed, and when that was last checked.
    stabilizing: HashSet<String>,
    /// Media whose file is gone, the Missing media sheet's rows (media ids), and a file picked
    /// for one that waits for the user's answer.
    missing: HashSet<String>,
    missing_rows: Vec<String>,
    relink_candidate: Option<missing::RelinkCandidate>,
    /// Videos whose need for a proxy was checked, and the proxies being made.
    proxies_checked: HashSet<String>,
    proxies_making: HashSet<String>,
    /// Set when the editor closes: background work for it stops.
    cancel: Arc<AtomicBool>,
    stabilize_checked: Instant,
}

impl EditorVm {
    pub fn open(ui: &Rc<Ui>, project: Project) -> Self {
        let ctx = &ui.ctx;
        let proxies = ctx.settings.borrow().proxies != ProxyMode::Off;
        let resolver = DesktopResolver::new(
            ctx.cache.clone(),
            ctx.dirs.luts(),
            Purpose::Preview { proxies },
        );
        let size = project.format.output_size();
        let preview_size = fit_within((size.width as u32, size.height as u32), PREVIEW_MAX);
        let timeline = ProjectRender::timeline_with(
            &project,
            &resolver,
            preview_size.0 as i32,
            preview_size.1 as i32,
            project.format.frame_rate.fps(),
        );
        let player = Player::new(
            ctx.gpu.clone(),
            ctx.hw.clone(),
            ctx.importer.clone(),
            Arc::new(timeline),
            true,
        );
        let state = ui.window.global::<EditorState>();
        state.set_tool(crate::EditorTool::Media);
        state.set_media_source(MediaSource::Project);
        state.set_inspector_tab(InspectorTab::Clip);
        state.set_timeline_zoom(0.45);
        state.set_timeline_scroll(0.0);
        state.set_message(EditorMessage::None);
        Self {
            session: Session::open(ctx.library.clone(), project),
            player,
            compositor: TimelineCompositor::new(preview_size.0.max(preview_size.1)),
            resolver,
            preview: Preview::new(&ctx.gpu, preview_size),
            selection: Vec::new(),
            clip_ids: Vec::new(),
            media_ids: Vec::new(),
            zoom: 0.45,
            scroll: 0.0,
            models: Models::bind(&state),
            settle_until: Instant::now() + SETTLE,
            shown_us: -1,
            reverse: None,
            linking: None,
            clipboard: Vec::new(),
            message: None,
            waves: HashMap::new(),
            exporting: None,
            stabilizing: HashSet::new(),
            missing: HashSet::new(),
            missing_rows: Vec::new(),
            relink_candidate: None,
            proxies_checked: HashSet::new(),
            proxies_making: HashSet::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            stabilize_checked: Instant::now(),
        }
    }

    /// Settings asks: an export reads the cache, so the cache is not cleared during one.
    pub fn is_exporting(&self) -> bool {
        self.exporting.is_some()
    }

    /// Another screen (Settings) opens over the editor: the preview stops.
    pub fn pause(&mut self) {
        self.reverse = None;
        self.player.pause();
    }

    /// Saves what is pending; the editor is closing.
    pub fn close(self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(e) = &self.exporting {
            e.control.cancel();
        }
        self.session.flush();
    }

    pub(crate) fn project(&self) -> Arc<Project> {
        self.session.project().clone()
    }

    pub(crate) fn playhead(&self) -> i64 {
        self.player.position_us()
    }

    // Edits.

    /// Applies an edit; a refused one says why in a toast.
    pub(crate) fn edit(&mut self, ui: &Rc<Ui>, command: impl EditCommand) -> bool {
        match self.session.apply(command) {
            Ok(_) => {
                self.changed(ui);
                true
            }
            Err(refused) => {
                self.say(ui, message_of(&refused));
                false
            }
        }
    }

    /// The project changed: draws it again and refreshes the panels.
    pub(crate) fn changed(&mut self, ui: &Rc<Ui>) {
        self.request_proxies(ui);
        let project = self.project();
        let live: HashSet<&str> = project
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .map(|c| c.id.as_str())
            .collect();
        self.selection.retain(|id| live.contains(id.as_str()));
        let timeline = ProjectRender::timeline_with(
            &project,
            &self.resolver,
            self.preview.size.0 as i32,
            self.preview.size.1 as i32,
            project.format.frame_rate.fps(),
        );
        self.player.set_timeline(Arc::new(timeline));
        self.settle();
        self.refresh(ui);
    }

    pub(crate) fn settle(&mut self) {
        self.settle_until = Instant::now() + SETTLE;
    }

    pub(crate) fn say(&mut self, ui: &Rc<Ui>, message: EditorMessage) {
        ui.window.global::<EditorState>().set_message(message);
        self.message = Some(Instant::now());
    }

    pub(crate) fn selected(&self) -> Option<String> {
        self.selection.first().cloned()
    }

    /// Runs `make` on the selected clip; without one, nothing happens.
    pub(crate) fn on_selected<C: EditCommand>(
        &mut self,
        ui: &Rc<Ui>,
        make: impl FnOnce(String) -> C,
    ) {
        if let Some(id) = self.selected() {
            self.edit(ui, make(id));
        }
    }

    pub fn select_first(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        self.selection = project
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .take(1)
            .map(|c| c.id.clone())
            .collect();
        self.refresh(ui);
    }

    pub(crate) fn select(&mut self, ui: &Rc<Ui>, id: String) {
        // A clip whose original is gone says what that means once it is picked, while its
        // proxy plays it (mobile #213).
        let newly = self.selection.first() != Some(&id);
        let project = self.project();
        let media = project.find_clip(&id).and_then(|(_, c)| c.source.as_ref());
        let preview_only = media.is_some_and(|m| {
            self.missing.contains(&m.media_id) && ui.ctx.cache.proxy(&m.media_id).is_file()
        });
        self.selection = vec![id];
        if newly && preview_only {
            self.say(ui, EditorMessage::OriginalMissing);
        }
        self.refresh(ui);
    }

    pub(crate) fn seek(&mut self, t: i64) {
        let end = self.project().duration_us();
        self.player.seek(t.clamp(0, end.max(0)));
        self.settle();
    }

    pub(crate) fn frame_us(&self) -> i64 {
        1_000_000 / self.project().format.frame_rate.fps().max(1) as i64
    }

    /// The cuts (clip starts and ends) of the project, in order.
    fn cuts(&self) -> Vec<i64> {
        let project = self.project();
        let mut cuts: Vec<i64> = project
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .flat_map(|c| [c.start_us, c.end_us()])
            .chain([0])
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }

    fn jump_to_cut(&mut self, forward: bool) {
        let t = self.playhead();
        let cuts = self.cuts();
        let target = if forward {
            cuts.into_iter().find(|&c| c > t + CUT_SLOP_US)
        } else {
            cuts.into_iter().rev().find(|&c| c < t - CUT_SLOP_US)
        };
        if let Some(c) = target {
            self.seek(c);
        }
    }

    /// Puts media `media_id` on the timeline at the playhead: on the lowest layer with room for
    /// it, or on a new layer on top (mobile `addToTimeline`).
    fn add_to_timeline(&mut self, ui: &Rc<Ui>, media_id: &str) {
        let project = self.project();
        let Some(asset) = project.asset(media_id) else {
            return;
        };
        let clip = clip_of(asset, self.playhead());
        let free = project.layers.iter().find(|layer| {
            !layer.locked
                && layer
                    .clips
                    .iter()
                    .all(|c| !(c.start_us < clip.end_us() && clip.start_us < c.end_us()))
        });
        let target = match free {
            Some(l) => LayerTarget::existing(l.id.clone()),
            None => LayerTarget::new_on_top(random_id()),
        };
        let id = clip.id.clone();
        if self.edit(ui, AddClip::new(clip, target)) {
            self.select(ui, id);
        }
    }

    /// Opens the file dialog and imports what is picked (spec section 3.2).
    pub fn import_media(&mut self, _ui: &Rc<Ui>) {
        let title = tr("Import media");
        slint::spawn_local(async move {
            let files = pick_files(FileKind::Media, &title, true).await;
            with_ui(|ui| import_files(ui, files));
        })
        .ok();
    }

    /// Places an imported asset (mobile `placeImported`): sounds at the playhead, pictures after
    /// the main layer's clips or into the next empty mosaic cell.
    fn place_imported(&mut self, ui: &Rc<Ui>, asset: MediaAsset) {
        struct Place {
            asset: MediaAsset,
            playhead: i64,
        }
        impl EditCommand for Place {
            fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
                let with_asset = project.with_asset(self.asset.clone());
                if self.asset.kind == MediaKind::Audio {
                    return AddSound::new(clip_of(&self.asset, self.playhead)).apply(&with_asset);
                }
                AddToMosaic::new(clip_of(&self.asset, 0), random_id()).apply(&with_asset)
            }
        }
        let playhead = self.playhead();
        self.edit(ui, Place { asset, playhead });
    }

    // The timeline toolbar.

    fn tool(&mut self, ui: &Rc<Ui>, tool: TimelineTool) {
        let playhead = self.playhead();
        let ripple = ui.window.global::<EditorState>().get_ripple();
        match tool {
            TimelineTool::Split => self.on_selected(ui, |id| SplitClip::new(id, playhead)),
            TimelineTool::Delete => {
                let ids = self.selection.clone();
                let commands: Vec<Box<dyn EditCommand>> = ids
                    .into_iter()
                    .map(|clip_id| Box::new(DeleteClip { clip_id, ripple }) as Box<dyn EditCommand>)
                    .collect();
                if !commands.is_empty() {
                    self.edit(ui, clipra_model::AllOf::new(commands));
                }
            }
            TimelineTool::Duplicate => self.on_selected(ui, DuplicateClip::new),
            TimelineTool::Speed => {
                ui.window
                    .global::<EditorState>()
                    .set_inspector_tab(InspectorTab::Speed);
            }
            TimelineTool::Freeze => self.on_selected(ui, |id| FreezeFrame::new(id, playhead)),
            TimelineTool::Stabilize => self.toggle_stabilize(ui),
            TimelineTool::DetachAudio => self.on_selected(ui, ExtractAudio::new),
            TimelineTool::Linked => {
                let Some(id) = self.selected() else { return };
                let project = self.project();
                if project.links.iter().any(|g| g.clip_ids.contains(&id)) {
                    if self.edit(ui, UnlinkClip::new(id)) {
                        self.say(ui, EditorMessage::Unlinked);
                    }
                } else {
                    self.linking = Some(id);
                    self.say(ui, EditorMessage::PickClipToLink);
                }
            }
            TimelineTool::AddLayer => {
                self.edit(ui, AddLayer::new(random_id()));
            }
        }
    }

    /// Steadies the selected video clip (#54), or stops; turned on, its media's camera motion
    /// is analysed in the background unless it is known (mobile `setStabilize` and
    /// `cancelStabilize`).
    fn toggle_stabilize(&mut self, ui: &Rc<Ui>) {
        let Some(id) = self.selected() else { return };
        let project = self.project();
        let Some((_, clip)) = project.find_clip(&id) else {
            return;
        };
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))
            .cloned();
        let Some(asset) = asset.filter(|_| clip.r#type == ClipType::Video) else {
            self.say(ui, EditorMessage::NotAvailable);
            return;
        };
        if clip.stabilize.is_some() {
            ui.ctx.stabilizer.cancel(&asset.id);
            self.stabilizing.remove(&asset.id);
            self.edit(ui, SetStabilize::new(id, None));
        } else if self.edit(ui, SetStabilize::new(id, Some(Stabilization::default())))
            && ui.ctx.stabilizer.request(&ui.ctx.jobs, &asset)
        {
            self.stabilizing.insert(asset.id);
        }
    }

    /// Draws the steadied clips once their analysis is done.
    fn check_stabilizing(&mut self, ui: &Rc<Ui>) {
        if self.stabilizing.is_empty()
            || self.stabilize_checked.elapsed() < Duration::from_millis(500)
        {
            return;
        }
        self.stabilize_checked = Instant::now();
        let failed = ui.ctx.stabilizer.failed();
        let working = ui.ctx.stabilizer.progress();
        let done: Vec<String> = self
            .stabilizing
            .iter()
            .filter(|id| !working.contains_key(*id))
            .filter(|id| failed.contains(*id) || ui.ctx.stabilizer.motion(id).is_some())
            .cloned()
            .collect();
        if done.is_empty() {
            return;
        }
        for id in &done {
            self.stabilizing.remove(id);
            if failed.contains(id) {
                self.say(ui, EditorMessage::NotAvailable);
            }
        }
        self.changed(ui);
    }

    fn clip_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(id) = usize::try_from(index)
            .ok()
            .and_then(|i| self.clip_ids.get(i))
            .cloned()
        else {
            return;
        };
        if let Some(first) = self.linking.take()
            && first != id
        {
            self.edit(ui, LinkClips::new(first, id.clone()));
        }
        self.select(ui, id);
    }

    fn layer_toggled(&mut self, ui: &Rc<Ui>, lane: i32, what: LayerToggle) {
        let project = self.project();
        let Some(layer) = usize::try_from(lane)
            .ok()
            .and_then(|i| project.layers.get(i))
        else {
            return;
        };
        let id = layer.id.clone();
        match what {
            LayerToggle::Hidden => self.edit(ui, SetLayerHidden::new(id, !layer.hidden)),
            LayerToggle::Muted => self.edit(ui, SetLayerMuted::new(id, !layer.muted)),
            LayerToggle::Locked => self.edit(ui, SetLayerLocked::new(id, !layer.locked)),
        };
    }

    // The inspector.

    fn transform_edited(&mut self, ui: &Rc<Ui>, field: TransformField, text: &str) {
        let Some(id) = self.selected() else { return };
        let Ok(value) = text.trim().replace(',', ".").parse::<f32>() else {
            self.refresh(ui);
            return;
        };
        let project = self.project();
        let Some((_, clip)) = project.find_clip(&id) else {
            return;
        };
        let frame = project.format.output_size();
        let at = self.playhead();
        let mut t = clip.transform_at(at - clip.start_us);
        match field {
            TransformField::X => t.x = value / frame.width as f32,
            TransformField::Y => t.y = value / frame.height as f32,
            TransformField::Scale => t.scale = (value / 100.0).clamp(0.01, 20.0),
            TransformField::Rotation => t.rotation = normalize_degrees(value),
        }
        let command = SetTransform::new(id, t);
        if clip.transform.keyframes.is_empty() {
            self.edit(ui, command);
        } else {
            self.edit(ui, command.at(at));
        }
    }

    fn opacity_changed(&mut self, ui: &Rc<Ui>, opacity: f32) {
        let Some(id) = self.selected() else { return };
        let project = self.project();
        let Some((_, clip)) = project.find_clip(&id) else {
            return;
        };
        let blend = clip.blend;
        self.edit(ui, SetBlend::new(id, blend, opacity.clamp(0.0, 1.0)));
    }

    // Copy and paste.

    fn copy(&mut self, cut: bool, ui: &Rc<Ui>) {
        let project = self.project();
        self.clipboard = self
            .selection
            .iter()
            .filter_map(|id| project.find_clip(id).map(|(_, c)| c.clone()))
            .collect();
        if cut {
            self.tool(ui, TimelineTool::Delete);
        }
    }

    /// Pastes the copied clips at the playhead, keeping their spacing, on the lowest layers
    /// with room (each clip like a click in the library).
    fn paste(&mut self, ui: &Rc<Ui>) {
        let Some(first) = self.clipboard.iter().map(|c| c.start_us).min() else {
            return;
        };
        let playhead = self.playhead();
        let mut pasted = Vec::new();
        for clip in self.clipboard.clone() {
            let project = self.project();
            let mut copy = clip.clone();
            copy.id = random_id();
            copy.start_us = playhead + (clip.start_us - first);
            let free = project.layers.iter().find(|layer| {
                !layer.locked
                    && layer
                        .clips
                        .iter()
                        .all(|c| !(c.start_us < copy.end_us() && copy.start_us < c.end_us()))
            });
            let target = match free {
                Some(l) => LayerTarget::existing(l.id.clone()),
                None => LayerTarget::new_on_top(random_id()),
            };
            let id = copy.id.clone();
            if self.edit(ui, AddClip::new(copy, target)) {
                pasted.push(id);
            }
        }
        if !pasted.is_empty() {
            self.selection = pasted;
            self.refresh(ui);
        }
    }

    // Export.

    /// Exports with the project's export settings to a file the user picks (spec section 17).
    fn export(&mut self, _ui: &Rc<Ui>) {
        if self.exporting.is_some() {
            return;
        }
        let project = self.project();
        let name = format!("{}.mp4", sanitize(&project.name));
        let title = tr("Export");
        slint::spawn_local(async move {
            let folder = with_ui_value(|ui| ui.ctx.dirs.exports());
            let _ = std::fs::create_dir_all(&folder);
            let Some(out) = pick_save_path(&title, &folder, &name).await else {
                return;
            };
            with_editor(|e, ui| e.start_export(ui, out));
        })
        .ok();
    }

    fn start_export(&mut self, ui: &Rc<Ui>, out: PathBuf) {
        let project = self.project();
        let settings = project
            .export_settings
            .clone()
            .unwrap_or_else(|| ExportSettings::for_project(&project.format));
        let drawn = settings.drawn(&project);
        let size = settings.output_size(&project);
        let fps = settings.frame_rate.fps();
        let resolver =
            DesktopResolver::new(ui.ctx.cache.clone(), ui.ctx.dirs.luts(), Purpose::Export);
        let timeline =
            ProjectRender::timeline_with(&drawn, &resolver, size.width, size.height, fps);
        let request = ExportRequest {
            timeline: Arc::new(timeline),
            codec: settings.codec,
            bitrate: settings.video_bitrate() as i64,
            fps,
            out,
            extras: settings.saved_extras(&project),
            project: Some(project.clone()),
            cover_us: settings.cover_us,
        };
        let control = Arc::new(ExportControl::default());
        self.exporting = Some(Exporting {
            control: control.clone(),
            fraction: 0.0,
        });
        self.player.pause();
        let (gpu, hw, importer) = (
            ui.ctx.gpu.clone(),
            ui.ctx.hw.clone(),
            ui.ctx.importer.clone(),
        );
        let max_side = size.width.max(size.height) as u32;
        std::thread::Builder::new()
            .name("export".into())
            .spawn(move || {
                let mut compositor = TimelineCompositor::new(max_side);
                let mut last = Instant::now();
                let result = export(
                    &gpu,
                    hw.as_ref(),
                    &importer,
                    &mut compositor,
                    &request,
                    &control,
                    &mut |p| {
                        if last.elapsed() > Duration::from_millis(200) {
                            last = Instant::now();
                            let fraction = p.fraction();
                            post(move |_| {
                                with_editor(|e, ui| {
                                    if let Some(x) = e.exporting.as_mut() {
                                        x.fraction = fraction;
                                    }
                                    e.refresh_header(ui);
                                })
                            });
                        }
                    },
                );
                post(move |_| {
                    with_editor(|e, ui| {
                        e.exporting = None;
                        e.refresh_header(ui);
                    });
                    match result {
                        Ok(done) => {
                            log::info!(
                                "exported {} frames with {} in {:.1} s",
                                done.frames,
                                done.encoder,
                                done.elapsed.as_secs_f64()
                            );
                            if let Err(e) = clipra_platform::show_in_folder(&done.path) {
                                log::warn!("can't show the export: {e}");
                            }
                        }
                        Err(e) => log::warn!("export failed: {e}"),
                    }
                });
            })
            .expect("start the export");
        self.refresh_header(ui);
    }

    // Keys.

    /// A key no focused control took (spec section 3.1); whether it was a shortcut.
    pub fn key(&mut self, ui: &Rc<Ui>, text: &str, control: bool, shift: bool, alt: bool) -> bool {
        if alt {
            return false;
        }
        let key = |k: Key| SharedString::from(k);
        let is = |k: Key| text == key(k).as_str();
        let state = ui.window.global::<EditorState>();
        let lower = text.to_lowercase();
        match () {
            _ if control && (lower == "z") && shift => self.redo(ui),
            _ if control && lower == "z" => self.undo(ui),
            _ if control && lower == "y" => self.redo(ui),
            _ if control && lower == "b" => self.tool(ui, TimelineTool::Split),
            _ if control && lower == "c" => self.copy(false, ui),
            _ if control && lower == "x" => self.copy(true, ui),
            _ if control && lower == "v" => self.paste(ui),
            _ if control && lower == "d" => self.tool(ui, TimelineTool::Duplicate),
            _ if control && lower == "a" => {
                self.selection = self
                    .project()
                    .layers
                    .iter()
                    .flat_map(|l| &l.clips)
                    .map(|c| c.id.clone())
                    .collect();
                self.refresh(ui);
            }
            _ if control && (text == "+" || text == "=") => self.set_zoom(ui, self.zoom + 0.1),
            _ if control && text == "-" => self.set_zoom(ui, self.zoom - 0.1),
            _ if control && lower == "e" => self.export(ui),
            _ if control && lower == "i" => self.import_media(ui),
            _ if control => return false,
            _ if text == " " => self.play_pause(),
            _ if lower == "k" => {
                self.reverse = None;
                self.player.pause();
            }
            _ if lower == "l" => {
                self.reverse = None;
                self.player.play();
            }
            _ if lower == "j" => {
                self.player.pause();
                let speed = self.reverse.map_or(1.0, |(s, _)| (s * 2.0).min(8.0));
                self.reverse = Some((speed, Instant::now()));
            }
            _ if is(Key::LeftArrow) && shift => self.seek(self.playhead() - 1_000_000),
            _ if is(Key::RightArrow) && shift => self.seek(self.playhead() + 1_000_000),
            _ if is(Key::LeftArrow) => self.seek(self.playhead() - self.frame_us()),
            _ if is(Key::RightArrow) => self.seek(self.playhead() + self.frame_us()),
            _ if is(Key::Home) => self.seek(0),
            _ if is(Key::End) => self.seek(self.project().duration_us()),
            _ if is(Key::UpArrow) => self.jump_to_cut(false),
            _ if is(Key::DownArrow) => self.jump_to_cut(true),
            _ if lower == "i" || lower == "o" => {
                let edge = if lower == "i" { Edge::Start } else { Edge::End };
                let at = self.playhead();
                self.on_selected(ui, |id| TrimClip::new(id, edge, at));
            }
            _ if lower == "s" => self.tool(ui, TimelineTool::Split),
            _ if is(Key::Delete) || is(Key::Backspace) => self.tool(ui, TimelineTool::Delete),
            _ if lower == "n" => {
                let snap = !state.get_snap();
                state.set_snap(snap);
            }
            _ if is(Key::Escape) => {
                self.linking = None;
                self.selection.clear();
                self.refresh(ui);
            }
            _ => return false,
        }
        true
    }

    fn play_pause(&mut self) {
        self.reverse = None;
        if self.player.is_playing() {
            self.player.pause();
        } else {
            if self.player.at_end() {
                self.player.seek(0);
            }
            self.player.play();
        }
    }

    fn undo(&mut self, ui: &Rc<Ui>) {
        if self.session.can_undo() {
            self.session.undo();
            self.changed(ui);
        }
    }

    fn redo(&mut self, ui: &Rc<Ui>) {
        if self.session.can_redo() {
            self.session.redo();
            self.changed(ui);
        }
    }

    fn set_zoom(&mut self, ui: &Rc<Ui>, zoom: f32) {
        // Zooming from the toolbar or the keys keeps the playhead where it is on screen.
        let at = self.playhead() as f32 / 1e6 * pixels_per_second(self.zoom);
        self.zoom_around(ui, zoom, at);
    }

    /// Zooms to `zoom`, keeping the time at timeline pixel `at` under the same screen spot.
    fn zoom_around(&mut self, ui: &Rc<Ui>, zoom: f32, at: f32) {
        let old = pixels_per_second(self.zoom);
        self.zoom = zoom.clamp(0.0, 1.0);
        let new = pixels_per_second(self.zoom);
        let on_screen = at - self.scroll;
        let scroll = at / old * new - on_screen;
        ui.window
            .global::<EditorState>()
            .set_timeline_zoom(self.zoom);
        self.scroll_to(ui, scroll);
        self.refresh(ui);
    }

    /// Scrolls the timeline to `scroll` pixels, within the project and a screen past its end.
    fn scroll_to(&mut self, ui: &Rc<Ui>, scroll: f32) {
        let state = ui.window.global::<EditorState>();
        let view = state.get_timeline_view_width().max(1.0);
        let end = self.project().duration_us() as f32 / 1e6 * pixels_per_second(self.zoom);
        self.scroll = scroll.clamp(0.0, (end - view * 0.5).max(0.0));
        state.set_timeline_scroll(self.scroll);
    }

    /// While playing, turns the page when the playhead nears the right edge.
    fn follow_playhead(&mut self, ui: &Rc<Ui>) {
        let view = ui.window.global::<EditorState>().get_timeline_view_width();
        if view <= 0.0 {
            return;
        }
        let x = self.playhead() as f32 / 1e6 * pixels_per_second(self.zoom);
        if x > self.scroll + view * 0.95 || x < self.scroll {
            self.scroll_to(ui, x - view * 0.1);
        }
    }

    // Timeline gestures.

    /// The snapping distance: 8 px at the current zoom when Snap is on (mobile `thresholdUs`).
    fn snap_threshold(&self, ui: &Rc<Ui>) -> i64 {
        if ui.window.global::<EditorState>().get_snap() {
            (8.0 / pixels_per_second(self.zoom) * 1e6) as i64
        } else {
            0
        }
    }

    fn clip_at(&self, index: i32) -> Option<String> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.clip_ids.get(i))
            .cloned()
    }

    /// A clip dragged `dx` pixels along onto `lane` (mobile `Timeline` drag end): snapped, and
    /// past the last layer onto a new one on top.
    fn clip_moved(&mut self, ui: &Rc<Ui>, index: i32, dx: f32, lane: i32) {
        let Some(id) = self.clip_at(index) else {
            return;
        };
        let project = self.project();
        let Some((layer, clip)) = project.find_clip(&id) else {
            return;
        };
        let wanted = clip.start_us + (dx / pixels_per_second(self.zoom) * 1e6) as i64;
        let targets = Snapping::targets(&project, self.playhead(), Some(&id), &[]);
        let start =
            Snapping::snap_move(wanted, clip.duration_us, &targets, self.snap_threshold(ui)).max(0);
        let from = project.layer_index_of(&layer.id);
        let target = match usize::try_from(lane) {
            Ok(to) if to as i32 != from && to >= project.layers.len() => {
                LayerTarget::new_on_top(random_id())
            }
            Ok(to) if to as i32 != from => LayerTarget::existing(project.layers[to].id.clone()),
            _ => LayerTarget::existing(layer.id.clone()),
        };
        self.edit(ui, MoveClip::new(id, start).to(target));
    }

    /// A trim handle dragged `dx` pixels: that edge moves to the snapped time.
    fn clip_trimmed(&mut self, ui: &Rc<Ui>, index: i32, start: bool, dx: f32) {
        let Some(id) = self.clip_at(index) else {
            return;
        };
        let project = self.project();
        let Some((_, clip)) = project.find_clip(&id) else {
            return;
        };
        let edge_us = if start { clip.start_us } else { clip.end_us() };
        let targets = Snapping::targets(&project, self.playhead(), Some(&id), &[]);
        let to = Snapping::snap(
            edge_us + (dx / pixels_per_second(self.zoom) * 1e6) as i64,
            &targets,
            self.snap_threshold(ui),
        );
        let edge = if start { Edge::Start } else { Edge::End };
        self.edit(ui, TrimClip::new(id, edge, to));
    }

    /// An entry of a clip's menu: on that clip.
    fn clip_menu(&mut self, ui: &Rc<Ui>, index: i32, action: ClipMenu) {
        let Some(id) = self.clip_at(index) else {
            return;
        };
        if !self.selection.contains(&id) {
            self.select(ui, id);
        }
        match action {
            ClipMenu::Split => self.tool(ui, TimelineTool::Split),
            ClipMenu::Duplicate => self.tool(ui, TimelineTool::Duplicate),
            ClipMenu::Freeze => self.tool(ui, TimelineTool::Freeze),
            ClipMenu::DetachAudio => self.tool(ui, TimelineTool::DetachAudio),
            ClipMenu::Linked => self.tool(ui, TimelineTool::Linked),
            ClipMenu::Cut => self.copy(true, ui),
            ClipMenu::Copy => self.copy(false, ui),
            ClipMenu::Paste => self.paste(ui),
            ClipMenu::Delete => self.tool(ui, TimelineTool::Delete),
        }
    }

    // Drawing.

    /// Draws the preview when it plays or changed; called every few milliseconds.
    pub fn tick(&mut self, ui: &Rc<Ui>) {
        self.check_stabilizing(ui);
        if let Some((speed, since)) = self.reverse {
            let back = (since.elapsed().as_secs_f64() * speed * 1e6) as i64;
            self.reverse = Some((speed, Instant::now()));
            let t = self.playhead() - back;
            self.seek(t);
            if t <= 0 {
                self.reverse = None;
            }
        }
        if self.player.is_playing() && self.player.at_end() {
            self.player.pause();
        }
        let t = self.playhead();
        let playing = self.player.is_playing();
        if playing || t != self.shown_us || Instant::now() < self.settle_until {
            self.draw();
            self.shown_us = t;
            let state = ui.window.global::<EditorState>();
            state.set_timecode(labels::timecode(t).into());
            state.set_playhead(t as f32 / 1e6 * pixels_per_second(self.zoom));
            state.set_playing(playing);
            if playing {
                self.follow_playhead(ui);
            }
            let image = &self.preview.textures[(self.preview.next + 2) % 3];
            if let Ok(image) = slint::Image::try_from(image.clone()) {
                state.set_frame(image);
            }
        }
        if let Some(since) = self.message
            && since.elapsed() > MESSAGE_TIME
        {
            self.message = None;
            ui.window
                .global::<EditorState>()
                .set_message(EditorMessage::None);
        }
    }

    fn draw(&mut self) {
        let target = self.preview.textures[self.preview.next].clone();
        self.preview.next = (self.preview.next + 1) % self.preview.textures.len();
        let view = target.create_view(&Default::default());
        let size = self.preview.size;
        self.player.render(&mut self.compositor, &view, size);
    }

    /// The header: name, format line (or the export's progress), undo and redo.
    pub(crate) fn refresh_header(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<EditorState>();
        state.set_project_name(project.name.clone().into());
        let proxies = self.proxy_state(ui);
        let line = match &self.exporting {
            Some(e) => trf("Exporting · {}%", &[&((e.fraction * 100.0).round() as i32)]),
            None => labels::format_line(&project.format, proxies),
        };
        state.set_format_line(line.into());
        state.set_format_label(labels::format_badge(&project.format).into());
        state.set_can_undo(self.session.can_undo());
        state.set_can_redo(self.session.can_redo());
    }

    /// Fills every panel from the project.
    pub fn refresh(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<EditorState>();
        self.refresh_header(ui);
        let size = project.format.output_size();
        state.set_frame_aspect(size.width as f32 / size.height.max(1) as f32);
        state.set_duration(labels::timecode(project.duration_us()).into());
        state.set_zoom_label(
            trf(
                "Fit · {}%",
                &[
                    &((self.preview.size.0 as f32 / size.width.max(1) as f32 * 100.0).round()
                        as i32),
                ],
            )
            .into(),
        );

        self.missing = self.find_missing_media();
        if state.get_missing_shown() {
            self.refresh_missing(ui);
        }

        // The library.
        let used: HashSet<&str> = project
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .filter_map(|c| c.source.as_ref().map(|s| s.media_id.as_str()))
            .collect();
        self.media_ids = project.media.iter().map(|m| m.id.clone()).collect();
        let media: Vec<MediaItemView> = project
            .media
            .iter()
            .map(|m| MediaItemView {
                name: m.display_name.clone().into(),
                duration: match m.kind {
                    MediaKind::Photo => "IMG".into(),
                    _ => labels::duration(m.duration_us).into(),
                },
                kind: match m.kind {
                    MediaKind::Video => ClipKind::Video,
                    MediaKind::Photo => ClipKind::Photo,
                    MediaKind::Audio if m.recorded => ClipKind::Voice,
                    MediaKind::Audio => ClipKind::Audio,
                },
                thumbnail: match m.kind {
                    MediaKind::Audio => Default::default(),
                    _ => crate::home::thumbnail(ui, &m.id, &m.uri).unwrap_or_default(),
                },
                used: used.contains(m.id.as_str()),
            })
            .collect();
        update_rows(&self.models.media, media);

        // The timeline.
        let pps = pixels_per_second(self.zoom);
        state.set_pixels_per_second(pps);
        let px = |us: i64| us as f32 / 1e6 * pps;
        let selection = self.selection.clone();
        let selected: HashSet<&str> = selection.iter().map(String::as_str).collect();
        let linked: HashSet<&str> = project
            .links
            .iter()
            .flat_map(|g| &g.clip_ids)
            .map(String::as_str)
            .collect();
        let partners: HashSet<&str> = project
            .links
            .iter()
            .filter(|g| g.clip_ids.iter().any(|id| selected.contains(id.as_str())))
            .flat_map(|g| &g.clip_ids)
            .map(String::as_str)
            .filter(|id| !selected.contains(id))
            .collect();
        let mut clips = Vec::new();
        self.clip_ids.clear();
        for (lane, layer) in project.layers.iter().enumerate() {
            for clip in &layer.clips {
                let asset = clip
                    .source
                    .as_ref()
                    .and_then(|s| project.asset(&s.media_id));
                let width = px(clip.duration_us);
                clips.push(TimelineClipView {
                    x: px(clip.start_us),
                    width,
                    lane: lane as i32,
                    kind: kind_of(clip, asset),
                    label: label_of(clip, asset).into(),
                    selected: selected.contains(clip.id.as_str()),
                    duration: labels::seconds_spoken(clip.duration_us).into(),
                    linked: linked.contains(clip.id.as_str()),
                    partner: partners.contains(clip.id.as_str()),
                    filmstrip: self.filmstrip(ui, clip, asset).unwrap_or_default(),
                    wave: ModelRc::new(VecModel::from(self.wave(ui, clip, asset, width))),
                    beats: ModelRc::default(),
                    missing: asset.is_some_and(|a| self.missing.contains(&a.id)),
                });
                self.clip_ids.push(clip.id.clone());
            }
        }
        update_rows(&self.models.clips, clips);
        let layers: Vec<LayerView> = project
            .layers
            .iter()
            .map(|l| LayerView {
                hidden: l.hidden,
                muted: l.muted,
                locked: l.locked,
            })
            .collect();
        update_rows(&self.models.layers, layers);
        let transitions: Vec<TransitionView> = project
            .transitions
            .iter()
            .map(|t| TransitionView {
                x: px(t.cut_time_us),
                lane: project.layer_index_of(&t.layer_id),
                name: t.r#type.clone().into(),
            })
            .collect();
        update_rows(&self.models.transitions, transitions);
        state.set_playhead(px(self.playhead()));

        // The inspector.
        let current = self.selected().and_then(|id| {
            project
                .layers
                .iter()
                .enumerate()
                .find_map(|(i, l)| l.clips.iter().find(|c| c.id == id).map(|c| (i, c)))
        });
        state.set_has_selection(current.is_some());
        state.set_clip_tools_enabled(current.is_some());
        state.set_current_layer(current.map_or(-1, |(i, _)| i as i32));
        state.set_linked(current.is_some_and(|(_, c)| linked.contains(c.id.as_str())));
        if let Some((lane, clip)) = current {
            let asset = clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id));
            let t = clip.transform_at(self.playhead() - clip.start_us);
            let opacity = clip.opacity_at(self.playhead() - clip.start_us);
            state.set_clip(ClipInspectorView {
                name: label_of(clip, asset).into(),
                kind: kind_of(clip, asset),
                layer: lane as i32,
                length: labels::seconds(clip.duration_us).into(),
                x: ((t.x * size.width as f32).round() as i32)
                    .to_string()
                    .into(),
                y: ((t.y * size.height as f32).round() as i32)
                    .to_string()
                    .into(),
                scale: ((t.scale * 100.0).round() as i32).to_string().into(),
                rotation: (t.rotation.round() as i32).to_string().into(),
                opacity,
                blend: blend_name(clip.blend).into(),
                effects: ModelRc::new(VecModel::from(
                    clip.effects
                        .iter()
                        .map(|e| SharedString::from(effect_name(&e.r#type)))
                        .collect::<Vec<_>>(),
                )),
            });
        }
    }

    /// The filmstrip frame of a video clip (its first frame), or a photo's thumbnail.
    fn filmstrip(
        &self,
        ui: &Rc<Ui>,
        clip: &Clip,
        asset: Option<&MediaAsset>,
    ) -> Option<slint::Image> {
        let asset = asset?;
        match asset.kind {
            MediaKind::Photo => crate::home::thumbnail(ui, &asset.id, &asset.uri),
            MediaKind::Video => {
                let in_point = clip.source.as_ref().map_or(0, |s| s.in_point_us);
                let index = (in_point / 1_000_000) as u32;
                let file = ui.ctx.cache.filmstrip_frame(&asset.id, index);
                if file.exists() {
                    return ui.image(&file);
                }
                let path = uri_path(&asset.uri).filter(|p| p.is_file())?;
                let (cache, id) = (ui.ctx.cache.clone(), asset.id.clone());
                ui.ctx.jobs.add(
                    format!("filmstrip {id} {index}"),
                    Priority::Visible,
                    move || match cache::filmstrip_frame(&cache, &id, &path, index) {
                        Ok(_) => post(|ui| ui.refresh()),
                        Err(e) => log::warn!("no filmstrip for {}: {e}", path.display()),
                    },
                );
                None
            }
            MediaKind::Audio => None,
        }
    }

    /// The peaks along a clip with sound, one per 4 px (made in the background).
    fn wave(
        &mut self,
        ui: &Rc<Ui>,
        clip: &Clip,
        asset: Option<&MediaAsset>,
        width: f32,
    ) -> Vec<f32> {
        let Some(asset) = asset.filter(|a| a.kind == MediaKind::Audio || a.has_audio) else {
            return Vec::new();
        };
        let Some(source) = clip.source.as_ref() else {
            return Vec::new();
        };
        let wave = match self.waves.get(&asset.id) {
            Some(Some(w)) => w.clone(),
            Some(None) => return Vec::new(),
            None => {
                if let Some(path) = uri_path(&asset.uri).filter(|p| p.is_file()) {
                    let (cache, id) = (ui.ctx.cache.clone(), asset.id.clone());
                    ui.ctx
                        .jobs
                        .add(format!("waveform {id}"), Priority::Visible, move || {
                            let wave = cache::waveform(&cache, &id, &path)
                                .map_err(|e| log::warn!("no waveform for {}: {e}", path.display()))
                                .ok()
                                .flatten()
                                .map(Arc::new);
                            post(move |_| {
                                with_editor(|e, ui| {
                                    e.waves.insert(id, wave);
                                    e.refresh(ui);
                                })
                            });
                        });
                }
                return Vec::new();
            }
        };
        let n = ((width / 4.0) as usize).clamp(1, 600);
        let (from, to) = (
            source.in_point_us,
            source.out_point_us.max(source.in_point_us + 1),
        );
        (0..n)
            .map(|i| {
                let a = from + (to - from) * i as i64 / n as i64;
                let b = from + (to - from) * (i as i64 + 1) / n as i64;
                wave.peak_between(a, b)
            })
            .collect()
    }
}

/// The editor's lists on screen.
struct Models {
    media: Rc<VecModel<MediaItemView>>,
    clips: Rc<VecModel<TimelineClipView>>,
    layers: Rc<VecModel<LayerView>>,
    transitions: Rc<VecModel<TransitionView>>,
}

impl Models {
    fn bind(state: &EditorState<'_>) -> Self {
        let models = Self {
            media: Rc::new(VecModel::default()),
            clips: Rc::new(VecModel::default()),
            layers: Rc::new(VecModel::default()),
            transitions: Rc::new(VecModel::default()),
        };
        state.set_media(ModelRc::from(models.media.clone()));
        state.set_clips(ModelRc::from(models.clips.clone()));
        state.set_layers(ModelRc::from(models.layers.clone()));
        state.set_transitions(ModelRc::from(models.transitions.clone()));
        models
    }
}

/// Puts `rows` in `model`: changed rows in place when the count is the same (their elements
/// stay, so a gesture on one goes on), all of them otherwise.
fn update_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    use slint::Model;
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

/// Imports `files` on a job thread and places them in the open project, in their order.
pub fn import_files(ui: &Rc<Ui>, files: Vec<PathBuf>) {
    if files.is_empty() {
        return;
    }
    let key = format!("import {}", files[0].display());
    ui.ctx.jobs.add(key, Priority::Now, move || {
        let assets: Vec<_> = files.into_iter().map(|f| (inspect(&f), f)).collect();
        post(move |_| {
            with_editor(|e, ui| {
                for (asset, file) in assets {
                    match asset {
                        Ok(asset) => e.place_imported(ui, asset),
                        Err(err) => {
                            log::warn!("can't import {}: {err}", file.display());
                            e.say(ui, EditorMessage::ImportFailed);
                        }
                    }
                }
            })
        });
    });
}

/// A new clip of all of `asset` at `start_us` (photos 3 s).
fn clip_of(asset: &MediaAsset, start_us: i64) -> Clip {
    let duration = if asset.kind == MediaKind::Photo {
        PHOTO_US
    } else {
        asset.duration_us
    };
    let r#type = match asset.kind {
        MediaKind::Video => ClipType::Video,
        MediaKind::Photo => ClipType::Photo,
        MediaKind::Audio => ClipType::Audio,
    };
    let out_point = if asset.kind == MediaKind::Photo {
        0
    } else {
        duration
    };
    let mut clip = Clip::new(random_id(), r#type, start_us, duration);
    clip.source = Some(MediaRef::new(asset.id.clone(), 0, out_point));
    clip
}

fn kind_of(clip: &Clip, asset: Option<&MediaAsset>) -> ClipKind {
    match clip.r#type {
        ClipType::Video => ClipKind::Video,
        ClipType::Photo => ClipKind::Photo,
        ClipType::TextCard => ClipKind::TextCard,
        ClipType::Text => ClipKind::Text,
        ClipType::Caption => ClipKind::Caption,
        ClipType::Audio if asset.is_some_and(|a| a.recorded) => ClipKind::Voice,
        ClipType::Audio => ClipKind::Audio,
        ClipType::Adjustment => ClipKind::Adjustment,
    }
}

/// The media's file name, or the words of a text, caption or adjustment clip.
fn label_of(clip: &Clip, asset: Option<&MediaAsset>) -> String {
    if let Some(text) = &clip.text {
        return text.text.clone();
    }
    match clip.r#type {
        ClipType::Caption => tr("Captions"),
        ClipType::Adjustment => tr("Adjustment"),
        _ => asset.map(|a| a.display_name.clone()).unwrap_or_default(),
    }
}

fn blend_name(blend: BlendMode) -> String {
    match blend {
        BlendMode::Normal => tr("Normal"),
        BlendMode::Multiply => tr("Multiply"),
        BlendMode::Screen => tr("Screen"),
        BlendMode::Overlay => tr("Overlay"),
        BlendMode::SoftLight => tr("Soft light"),
        BlendMode::HardLight => tr("Hard light"),
        BlendMode::Darken => tr("Darken"),
        BlendMode::Lighten => tr("Lighten"),
        BlendMode::Dodge => tr("Dodge"),
        BlendMode::Burn => tr("Burn"),
        BlendMode::Add => tr("Add"),
        BlendMode::Difference => tr("Difference"),
        BlendMode::Exclusion => tr("Exclusion"),
        BlendMode::Hue => tr("Hue"),
        BlendMode::Color => tr("Color"),
        BlendMode::Luminosity => tr("Luminosity"),
    }
}

/// An effect's name from its id ("vivid" is "Vivid").
fn effect_name(id: &str) -> String {
    let mut chars = id.chars();
    match chars.next() {
        Some(first) => first
            .to_uppercase()
            .chain(chars)
            .collect::<String>()
            .replace(['-', '_'], " "),
        None => String::new(),
    }
}

/// A file name from a project name.
fn sanitize(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_matches('.').to_string();
    if clean.is_empty() {
        tr("Untitled project")
    } else {
        clean
    }
}

/// The toast for a refused edit (mobile `EditRejected.toMessage`).
fn message_of(refused: &EditRejected) -> EditorMessage {
    match refused.reason {
        Reason::LayerLocked => EditorMessage::LayerLocked,
        Reason::Overlap => EditorMessage::NoRoom,
        Reason::OutOfRange => EditorMessage::CantSplitHere,
        Reason::WrongKind => EditorMessage::RelinkWrongKind,
        _ => EditorMessage::NotAvailable,
    }
}

#[derive(Clone, Copy)]
enum LayerToggle {
    Hidden,
    Muted,
    Locked,
}

/// Runs `f` with the open editor.
pub fn with_editor(f: impl FnOnce(&mut EditorVm, &Rc<Ui>)) {
    with_ui(|ui| {
        if let Some(editor) = ui.editor.borrow_mut().as_mut() {
            f(editor, ui);
        }
    });
}

fn with_ui_value<T: Default>(f: impl FnOnce(&Rc<Ui>) -> T) -> T {
    let mut out = T::default();
    with_ui(|ui| out = f(ui));
    out
}

/// Connects the editor's callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<EditorState>();
    missing::bind(&state);
    state.on_close(|| with_ui(|ui| ui.show_home()));
    state.on_undo(|| with_editor(|e, ui| e.undo(ui)));
    state.on_redo(|| with_editor(|e, ui| e.redo(ui)));
    state.on_export(|| with_editor(|e, ui| e.export(ui)));
    state.on_format_clicked(|| log::info!("project format: not built yet"));
    state.on_tool_changed(|tool| {
        with_ui(|ui| ui.window.global::<EditorState>().set_tool(tool));
    });
    state.on_media_source_changed(|source| {
        with_editor(|e, ui| {
            // Files opens the native dialog; the library keeps showing the project's media.
            if source == MediaSource::Files {
                e.import_media(ui);
            }
            ui.window
                .global::<EditorState>()
                .set_media_source(MediaSource::Project);
        })
    });
    state.on_import_media(|| with_editor(|e, ui| e.import_media(ui)));
    state.on_media_activated(|index| {
        with_editor(|e, ui| {
            if let Some(id) = usize::try_from(index)
                .ok()
                .and_then(|i| e.media_ids.get(i))
                .cloned()
            {
                e.add_to_timeline(ui, &id);
            }
        })
    });
    state.on_play_pause(|| with_editor(|e, _| e.play_pause()));
    state.on_previous_frame(|| with_editor(|e, _| e.seek(e.playhead() - e.frame_us())));
    state.on_next_frame(|| with_editor(|e, _| e.seek(e.playhead() + e.frame_us())));
    state.on_preview_zoom_clicked(|| {});
    state.on_full_screen(|| log::info!("full-screen preview: not built yet"));
    state.on_inspector_tab_changed(|tab| {
        with_ui(|ui| ui.window.global::<EditorState>().set_inspector_tab(tab));
    });
    state.on_transform_edited(|field, text| {
        with_editor(|e, ui| e.transform_edited(ui, field, &text));
    });
    state.on_opacity_changed(|opacity| with_editor(|e, ui| e.opacity_changed(ui, opacity)));
    state.on_timeline_tool(|tool| with_editor(|e, ui| e.tool(ui, tool)));
    state.on_snap_changed(|on| with_ui(|ui| ui.window.global::<EditorState>().set_snap(on)));
    state.on_ripple_changed(|on| with_ui(|ui| ui.window.global::<EditorState>().set_ripple(on)));
    state.on_timeline_zoom_changed(|zoom| with_editor(|e, ui| e.set_zoom(ui, zoom)));
    state.on_zoom_in(|| with_editor(|e, ui| e.set_zoom(ui, e.zoom + 0.1)));
    state.on_zoom_out(|| with_editor(|e, ui| e.set_zoom(ui, e.zoom - 0.1)));
    state.on_clip_clicked(|index| with_editor(|e, ui| e.clip_clicked(ui, index)));
    state.on_seek(|x| {
        with_editor(|e, _| e.seek((x / pixels_per_second(e.zoom) * 1e6) as i64));
    });
    state.on_transition_clicked(|_| {
        with_ui(|ui| {
            ui.window
                .global::<EditorState>()
                .set_tool(crate::EditorTool::Transitions)
        });
    });
    state.on_layer_visibility_toggled(|lane| {
        with_editor(|e, ui| e.layer_toggled(ui, lane, LayerToggle::Hidden));
    });
    state.on_layer_mute_toggled(|lane| {
        with_editor(|e, ui| e.layer_toggled(ui, lane, LayerToggle::Muted));
    });
    state.on_clip_moved(|index, dx, lane| {
        with_editor(|e, ui| e.clip_moved(ui, index, dx, lane));
    });
    state.on_clip_trimmed(|index, start, dx| {
        with_editor(|e, ui| e.clip_trimmed(ui, index, start, dx));
    });
    state.on_timeline_scrolled(|dx| with_editor(|e, ui| e.scroll_to(ui, e.scroll + dx)));
    state.on_timeline_zoomed(|steps, at| {
        with_editor(|e, ui| e.zoom_around(ui, e.zoom + steps * 0.05, at));
    });
    state.on_clip_menu(|index, action| with_editor(|e, ui| e.clip_menu(ui, index, action)));
    state.on_layer_lock_toggled(|lane| {
        with_editor(|e, ui| e.layer_toggled(ui, lane, LayerToggle::Locked));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degrees_and_sizes() {
        assert_eq!(normalize_degrees(190.0), -170.0);
        assert_eq!(normalize_degrees(-180.0), 180.0);
        assert_eq!(normalize_degrees(45.0), 45.0);
        assert_eq!(fit_within((3840, 2160), PREVIEW_MAX), (1280, 720));
        assert_eq!(fit_within((1080, 1920), PREVIEW_MAX), (404, 720));
        assert_eq!(fit_within((640, 360), PREVIEW_MAX), (640, 360));
        assert!((pixels_per_second(0.45) - BASE_PPS).abs() < 1e-3);
    }

    #[test]
    fn names() {
        assert_eq!(effect_name("vivid"), "Vivid");
        assert_eq!(sanitize("Lisbon: day/one"), "Lisbon_ day_one");
        assert_eq!(sanitize("..."), "Untitled project");
    }
}
