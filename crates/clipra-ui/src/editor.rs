//! The editor's view model (spec section 3): the session, the preview player, the timeline,
//! the inspector and the shortcuts (mobile `EditorViewModel` and the tablet editor screens).

mod inspector;

#[cfg(test)]
pub(crate) use inspector::texts_of;
pub(crate) use inspector::{animation_lengths, command, parse_number};

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use clipra_engine::TimelineCompositor;
use clipra_engine::cache::{self, Waveform};
use clipra_engine::import::{inspect, uri_path};
use clipra_engine::jobs::Priority;
use clipra_engine::player::Player;
use clipra_engine::proxy::ProxyMode;
use clipra_engine::render::project_render::ProjectRender;
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::session::Session;
use clipra_gpu::wgpu;
use clipra_model::{
    AddClip, AddLayer, AddSound, AddToMosaic, Background, Clip, ClipType, CopiedClips, DeleteClips,
    DuplicateClip, Edge, EditCommand, EditRejected, ExtractAudio, FreezeFrame, LayerTarget,
    LinkClips, MediaAsset, MediaKind, MoveClip, MoveClips, MoveKeyframe, MoveLayer, PasteClips,
    Project, Reason, SetLayerHidden, SetLayerLocked, SetLayerMuted, Snapping, SplitClip,
    SplitClips, TrimClip, UnlinkClip, random_id,
};
use clipra_platform::{FileKind, pick_files};
use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{Ui, after_event, leave_after_event, post, with_ui};
use crate::labels;
use crate::tr::{tr, trf};
use crate::{
    ClipKind, EditorMessage, EditorState, InspectorTab, LayerMenu, LayerView, MediaItemView,
    MediaSource, TimelineClipView, TimelineTool, TransitionView,
};

mod clip_menu;
mod missing;
mod proxies;
mod rename;
mod replace;
mod reversed;
mod settle;
mod shuttle;
mod sound;
mod stabilize;

/// Previous and next cut skip one this close to the playhead (mobile `CUT_SLOP_US`).
const CUT_SLOP_US: i64 = 10_000;
/// The preview is drawn at most this size; the export always draws the output size.
const PREVIEW_MAX: (u32, u32) = (1280, 720);
/// How long a toast stays.
const MESSAGE_TIME: Duration = Duration::from_secs(4);
/// The timeline's pixels per second at zoom 0.45, the board's 48.
const BASE_PPS: f32 = 48.0;

/// The pixels per second at `zoom` (0: the whole project, 1: single frames).
fn pixels_per_second(zoom: f32) -> f32 {
    BASE_PPS * 2f32.powf((zoom.clamp(0.0, 1.0) - 0.45) * 12.0)
}

/// The size `w` × `h` fits in `max`, even, at least 2 × 2.
fn fit_within((w, h): (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let scale = (max.0 as f64 / w.max(1) as f64)
        .min(max.1 as f64 / h.max(1) as f64)
        .min(1.0);
    let even = |v: f64| ((v.round() as u32) / 2 * 2).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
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
    /// The selected clips; the inspector shows the first, and its changes go to all of them
    /// that have them (#261).
    selection: Vec<String>,
    /// The timeline's clips in model order, and the library's media.
    clip_ids: Vec<String>,
    media_ids: Vec<String>,
    zoom: f32,
    /// Timeline pixels scrolled off the left.
    scroll: f32,
    /// `scroll` when the filmstrips last asked for the frames around the view.
    strip_scroll: f32,
    /// The models on screen, kept so a refresh updates rows in place (a clip being dragged
    /// keeps its element).
    models: Models,
    /// Drawing again after a seek, an edit or a pause, until the picture due shows.
    settle: settle::Settle,
    /// The time last drawn.
    shown_us: i64,
    /// J, and L above 1x: the scan under way, if any (spec 3.1, "press again to speed up").
    shuttle: Option<shuttle::Shuttle>,
    /// Linked was pressed on an unlinked clip: the next clip clicked is linked with it.
    linking: Option<String>,
    clipboard: Option<CopiedClips>,
    message: Option<Instant>,
    /// The last value of `session.save_failing()`: a toast shows only on the false-to-true
    /// edge, not on every tick while saves keep failing.
    save_failing: bool,
    /// A request to close the window was refused because the project couldn't be saved: the
    /// next one while saves still fail closes anyway (#230).
    pub(crate) quit_refused: bool,
    /// Waveforms by media id (`None`: no sound).
    waves: HashMap<String, Option<Arc<Waveform>>>,
    /// Media whose camera motion is being analysed, and when that was last checked.
    stabilizing: HashSet<String>,
    /// The clip the Stabilize panel is about.
    stabilize_clip: Option<String>,
    stabilize_filled: stabilize::Filled,
    /// Media whose file is gone, the Missing media sheet's rows (media ids), and a file picked
    /// for one that waits for the user's answer.
    missing: HashSet<String>,
    missing_rows: Vec<String>,
    relink_candidate: Option<missing::RelinkCandidate>,
    /// Videos whose need for a proxy was checked, and the proxies being made.
    proxies_checked: HashSet<String>,
    proxies_making: HashSet<String>,
    /// Reversed clips' pictures laid out back to front for the preview (#229), one at a time;
    /// what is being made stops when the editor closes.
    reversed: clipra_engine::reversed::ReversedVideos,
    /// Set when the editor closes: background work for it stops.
    cancel: Arc<AtomicBool>,
    stabilize_checked: Instant,
    /// The inspector's tabs and the preview's handles (`inspector`).
    inspector: inspector::InspectorVm,
    /// Auto captions, caption editing, translation and Edit by text (src/captions/).
    pub(crate) captions: crate::captions::CaptionsVm,
    /// The Audio, Text, Effects and Transitions panels (src/library).
    pub(crate) library: crate::library::Library,
    /// Voice cleanup, speech and beats in the background (`sound`).
    sound: sound::SoundWork,
    /// The Mask and Cutout panels (src/masks, src/cutout).
    pub(crate) masks: crate::masks::MasksVm,
    pub(crate) cutout: crate::cutout::CutoutVm,
}

impl EditorVm {
    /// The editor on `session`'s project.
    pub fn open(ui: &Rc<Ui>, session: Session) -> Self {
        let ctx = &ui.ctx;
        let project = session.project().clone();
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
        state.set_timeline_zoom(0.45);
        state.set_timeline_scroll(0.0);
        state.set_message(EditorMessage::None);
        // No Rename project question left open by the project before.
        state.set_rename_shown(false);
        Self {
            session,
            player,
            compositor: TimelineCompositor::for_preview(preview_size.0.max(preview_size.1)),
            resolver,
            preview: Preview::new(&ctx.gpu, preview_size),
            selection: Vec::new(),
            clip_ids: Vec::new(),
            media_ids: Vec::new(),
            zoom: 0.45,
            scroll: 0.0,
            strip_scroll: 0.0,
            models: Models::bind(&state),
            settle: settle::Settle::new(Instant::now()),
            shown_us: -1,
            shuttle: None,
            linking: None,
            clipboard: None,
            message: None,
            save_failing: false,
            quit_refused: false,
            waves: HashMap::new(),
            stabilizing: HashSet::new(),
            stabilize_clip: None,
            stabilize_filled: stabilize::Filled::default(),
            missing: HashSet::new(),
            missing_rows: Vec::new(),
            relink_candidate: None,
            proxies_checked: HashSet::new(),
            proxies_making: HashSet::new(),
            reversed: clipra_engine::reversed::ReversedVideos::new(
                ctx.cache.clone(),
                ctx.gpu.clone(),
                ctx.hw.clone(),
                ctx.importer.clone(),
            ),
            cancel: Arc::new(AtomicBool::new(false)),
            stabilize_checked: Instant::now(),
            inspector: inspector::InspectorVm::new(ui),
            captions: crate::captions::CaptionsVm::new(ui),
            library: crate::library::Library::new(ui),
            sound: sound::SoundWork::new(ctx.cache.voice_version()),
            masks: crate::masks::MasksVm::new(ui),
            cutout: crate::cutout::CutoutVm::new(ui),
        }
    }

    /// Another screen (Settings, Export) opens over the editor: the preview stops.
    pub fn pause(&mut self) {
        self.shuttle = None;
        self.player.pause();
    }

    /// Saves what is pending now and waits for it: the save's result (#230). The editor closes
    /// only after this answered `Ok`, so a failed save keeps it open with its edits.
    pub fn save(&self) -> Result<(), clipra_engine::library::LibraryError> {
        self.session.flush()
    }

    /// The editor is closing (`save` answered `Ok` first): what closing commits is saved too.
    pub fn close(mut self) {
        self.captions.stop();
        crate::library::closing(&mut self);
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        // A failure here is in the log; the session tries once more as it ends.
        let _ = self.session.flush();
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
        match self.try_edit(ui, command) {
            Ok(()) => true,
            Err(refused) => {
                self.refused(ui, &refused);
                false
            }
        }
    }

    /// Applies an edit; why it was refused, with no toast (the caller decides what to say).
    pub(crate) fn try_edit(
        &mut self,
        ui: &Rc<Ui>,
        command: impl EditCommand,
    ) -> Result<(), EditRejected> {
        self.session.apply(command)?;
        self.changed(ui);
        Ok(())
    }

    /// Says in a toast why an edit was refused.
    pub(crate) fn refused(&mut self, ui: &Rc<Ui>, refused: &EditRejected) {
        self.say(ui, message_of(refused));
    }

    /// The project changed: draws it again and refreshes the panels.
    pub(crate) fn changed(&mut self, ui: &Rc<Ui>) {
        self.request_proxies(ui);
        self.request_sound(ui);
        self.request_reversed(ui);
        self.request_stabilizing(ui);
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
        // An edit that shortens the project brings the playhead back to its new end.
        let end = project.duration_us().max(0);
        if self.playhead() > end {
            self.player.seek(end);
            self.follow_playhead(ui);
        }
        self.settle();
        self.refresh(ui);
    }

    pub(crate) fn settle(&mut self) {
        self.settle.restart(Instant::now());
    }

    /// Plays the project without sound from the playhead, or pauses it with its sound back
    /// (mobile: a voiceover records while the project plays along, muted).
    pub(crate) fn play_silently(&mut self, on: bool) {
        let project = self.project();
        let mut timeline = ProjectRender::timeline_with(
            &project,
            &self.resolver,
            self.preview.size.0 as i32,
            self.preview.size.1 as i32,
            project.format.frame_rate.fps(),
        );
        for layer in &mut timeline.layers {
            layer.muted |= on;
        }
        self.player.set_timeline(Arc::new(timeline));
        self.shuttle = None;
        if on {
            self.player.play();
        } else {
            self.player.pause();
        }
        self.settle();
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
            self.missing.contains(&m.media_id)
                && project
                    .asset(&m.media_id)
                    .is_some_and(|a| ui.ctx.cache.proxy_of(a).is_some())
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

    /// Where Next frame and Right (`forward`), or Previous frame and Left, move the playhead.
    pub(crate) fn frame_step(&self, forward: bool) -> i64 {
        frame_step(&self.project(), self.playhead(), forward)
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
        let clip = clip_of(asset, self.playhead(), project.format.background);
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

    /// Library item `index` dropped on the timeline (mobile tablet media bin, #69): at the
    /// snapped time under the pointer, on that lane, or past the top layer on a new one.
    fn media_dropped(&mut self, ui: &Rc<Ui>, index: i32) {
        let state = ui.window.global::<EditorState>();
        let lane = state.get_drop_lane();
        let Ok(lane) = usize::try_from(lane) else {
            return;
        };
        let Some(id) = usize::try_from(index)
            .ok()
            .and_then(|i| self.media_ids.get(i))
            .cloned()
        else {
            return;
        };
        let project = self.project();
        let Some(asset) = project.asset(&id) else {
            return;
        };
        let mut clip = clip_of(asset, 0, project.format.background);
        clip.start_us = self.drop_start(ui, &project, state.get_drop_x(), clip.duration_us);
        let target = lane_target(&project, lane);
        let clip_id = clip.id.clone();
        if self.edit(ui, AddClip::new(clip, target)) {
            self.select(ui, clip_id);
        }
    }

    /// Where something `duration_us` long dropped at timeline pixel `x` starts: the time there,
    /// snapped.
    fn drop_start(&self, ui: &Rc<Ui>, project: &Project, x: f32, duration_us: i64) -> i64 {
        let wanted = ((x / pixels_per_second(self.zoom) * 1e6) as i64).max(0);
        let targets = Snapping::targets(project, self.playhead(), None, &[]);
        Snapping::snap_move(wanted, duration_us, &targets, self.snap_threshold(ui)).max(0)
    }

    /// Files dropped on the timeline from another app (spec section 2): imported on a job
    /// thread, then placed one after another from the snapped time under the pointer at timeline
    /// pixel `x`, on `lane` or on a new layer past the top one.
    pub(crate) fn import_dropped(&mut self, ui: &Rc<Ui>, files: Vec<PathBuf>, lane: usize, x: f32) {
        let Some(first) = files.first() else {
            return;
        };
        let key = format!("drop {}", first.display());
        ui.ctx.jobs.add(key, Priority::Now, move || {
            let assets: Vec<_> = files.into_iter().map(|f| (inspect(&f), f)).collect();
            post(move |_| {
                with_editor(|e, ui| {
                    let mut imported = Vec::new();
                    for (asset, file) in assets {
                        match asset {
                            Ok(asset) => imported.push(asset),
                            Err(err) => {
                                log::warn!("can't import {}: {err}", file.display());
                                e.say(ui, EditorMessage::ImportFailed);
                            }
                        }
                    }
                    e.place_dropped(ui, imported, lane, x);
                })
            });
        });
    }

    /// Adds dropped `assets` to the project, their clips end to end from timeline pixel `x` on
    /// `lane`, as one edit. Clips that don't fit there leave the media in the library.
    fn place_dropped(&mut self, ui: &Rc<Ui>, assets: Vec<MediaAsset>, lane: usize, x: f32) {
        let Some(first) = assets.first() else {
            return;
        };
        let project = self.project();
        let background = project.format.background;
        let start = self.drop_start(ui, &project, x, clip_of(first, 0, background).duration_us);
        let placed = PlaceDropped::new(
            assets.clone(),
            start,
            lane_target(&project, lane),
            background,
        );
        let first = placed.clips[0].id.clone();
        if self.edit(ui, placed) {
            self.select(ui, first);
        } else {
            // Refused (it says why): the media still goes to the library.
            self.edit(ui, PlaceDropped::media_only(assets));
        }
    }

    /// Opens the file dialog and imports what is picked (spec section 3.2).
    pub fn import_media(&mut self, _ui: &Rc<Ui>) {
        let title = tr("Import media");
        slint::spawn_local(async move {
            let files = pick_files(FileKind::Media, &title, labels::file_type, true).await;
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
                let background = project.format.background;
                if self.asset.kind == MediaKind::Audio {
                    return AddSound::new(clip_of(&self.asset, self.playhead, background))
                        .apply(&with_asset);
                }
                AddToMosaic::new(clip_of(&self.asset, 0, background), random_id())
                    .apply(&with_asset)
            }
        }
        let playhead = self.playhead();
        self.edit(ui, Place { asset, playhead });
    }

    /// The tool rail's `tool`: its panel in the library column (the clip menu's Filters opens
    /// Effects).
    pub(crate) fn show_tool(&mut self, ui: &Rc<Ui>, tool: crate::EditorTool) {
        ui.window.global::<EditorState>().set_tool(tool);
        self.refresh_library(ui);
    }

    // The timeline toolbar.

    fn tool(&mut self, ui: &Rc<Ui>, tool: TimelineTool) {
        let playhead = self.playhead();
        let ripple = ui.window.global::<EditorState>().get_ripple();
        match tool {
            // Several clips selected (Ctrl+A, paste, an agent's `select_clips`): every one the
            // playhead crosses, as one edit (#159).
            TimelineTool::Split if self.selection.len() > 1 => {
                let cut = split_targets(&self.project(), &self.selection, playhead);
                if cut.is_empty() {
                    self.say(ui, EditorMessage::CantSplitHere);
                } else if self.edit(ui, SplitClips::new(cut.clone(), playhead)) {
                    self.selection =
                        selection_after_split(&self.project(), &self.selection, &cut, playhead);
                    self.refresh(ui);
                }
            }
            TimelineTool::Split => {
                let Some(id) = self.selected() else { return };
                if self.edit(ui, SplitClip::new(id.clone(), playhead)) {
                    // As on the board (Editor--after-split) the right part is selected, so the
                    // next split further along the playhead cuts it again.
                    if let Some(right) = right_part(&self.project(), &id, playhead) {
                        self.select(ui, right);
                    }
                }
            }
            TimelineTool::Delete => {
                let clip_ids = self.selection.clone();
                if !clip_ids.is_empty() {
                    self.edit(ui, DeleteClips { clip_ids, ripple });
                }
            }
            TimelineTool::Duplicate => self.on_selected(ui, DuplicateClip::new),
            // The Speed tab is in the clip's inspector, which other panels can cover.
            TimelineTool::Speed => self.open_tab(ui, InspectorTab::Speed),
            TimelineTool::Freeze => self.on_selected(ui, |id| FreezeFrame::new(id, playhead)),
            TimelineTool::Stabilize => self.open_stabilize(ui),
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

    /// Ctrl or Shift with a click on a clip, or with Enter or Space on it (#261): it joins the
    /// selection, first, so the inspector shows it, or leaves it.
    fn clip_toggled(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some(id) = self.clip_at(index) else {
            return;
        };
        self.selection = toggled(&self.selection, &id);
        self.refresh(ui);
    }

    /// A rectangle dragged over the lanes (#261), from timeline pixel `from_x` to `to_x` over
    /// lanes `low` to `high`: the clips it touches on unlocked layers become the selection, or
    /// join it (`add`).
    fn marquee_selected(
        &mut self,
        ui: &Rc<Ui>,
        (from_x, to_x): (f32, f32),
        (low, high): (i32, i32),
        add: bool,
    ) {
        let pps = pixels_per_second(self.zoom);
        let us = |x: f32| (x.max(0.0) / pps * 1e6) as i64;
        let touched = clips_in(&self.project(), us(from_x), us(to_x), low, high);
        if add {
            for id in touched {
                if !self.selection.contains(&id) {
                    self.selection.push(id);
                }
            }
        } else {
            self.selection = touched;
        }
        self.refresh(ui);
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

    // Copy and paste.

    fn copy(&mut self, cut: bool, ui: &Rc<Ui>) {
        if self.selection.is_empty() {
            return;
        }
        let project = self.project();
        let copied = match CopiedClips::of(&project, &self.selection) {
            Ok(copied) => copied,
            Err(refused) => {
                self.say(ui, message_of(&refused));
                return;
            }
        };
        if cut {
            let ripple = ui.window.global::<EditorState>().get_ripple();
            let clip_ids = self.selection.clone();
            if self.edit(ui, DeleteClips { clip_ids, ripple }) {
                self.clipboard = Some(copied);
            }
        } else {
            self.clipboard = Some(copied);
        }
    }

    /// Pastes the clipboard at the playhead, keeping its clips' spacing and layers, as one undo
    /// step.
    fn paste(&mut self, ui: &Rc<Ui>) {
        let Some(copied) = self.clipboard.clone() else {
            return;
        };
        let playhead = self.playhead();
        let selected_ids: VecDeque<String> = copied.clip_ids.iter().map(|_| random_id()).collect();
        let selection: Vec<String> = selected_ids.iter().cloned().collect();
        let remaining = std::sync::Mutex::new(selected_ids);
        let command = PasteClips::new(copied, playhead).ids(move || {
            remaining
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(random_id)
        });
        if self.edit(ui, command) {
            self.selection = selection;
            self.refresh(ui);
        }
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
                self.selection = select_all(&self.project());
                self.refresh(ui);
            }
            _ if control && (text == "+" || text == "=") => self.set_zoom(ui, self.zoom + 0.1),
            _ if control && text == "-" => self.set_zoom(ui, self.zoom - 0.1),
            _ if control && lower == "e" => crate::export_vm::open_later(),
            _ if control && lower == "i" => self.import_media(ui),
            _ if text == "\\" && !control && self.compare_available() => self.start_compare(),
            _ if text == "\\" && !control => return false,
            _ if control => return false,
            _ if text == " " => self.play_pause(),
            _ if lower == "k" => {
                self.shuttle = None;
                self.player.pause();
            }
            _ if lower == "l" => {
                match shuttle::Shuttle::pressed_l(self.shuttle, self.player.is_playing()) {
                    Some(scan) => {
                        self.player.pause();
                        self.shuttle = Some(scan);
                    }
                    None => {
                        self.shuttle = None;
                        self.player.play();
                    }
                }
            }
            _ if lower == "j" => {
                self.player.pause();
                self.shuttle = Some(shuttle::Shuttle::pressed_j(self.shuttle));
            }
            _ if is(Key::LeftArrow) && shift => self.seek_in_view(ui, self.playhead() - 1_000_000),
            _ if is(Key::RightArrow) && shift => self.seek_in_view(ui, self.playhead() + 1_000_000),
            _ if is(Key::LeftArrow) => self.seek_in_view(ui, self.frame_step(false)),
            _ if is(Key::RightArrow) => self.seek_in_view(ui, self.frame_step(true)),
            _ if is(Key::Home) => self.seek_in_view(ui, 0),
            _ if is(Key::End) => self.seek_in_view(ui, self.project().duration_us()),
            _ if is(Key::UpArrow) => {
                self.jump_to_cut(false);
                self.follow_playhead(ui);
            }
            _ if is(Key::DownArrow) => {
                self.jump_to_cut(true);
                self.follow_playhead(ui);
            }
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
            _ if is(Key::Escape) && state.get_full_screen_shown() => self.toggle_full_screen(ui),
            _ if lower == "f" => self.toggle_full_screen(ui),
            _ if is(Key::Escape) => {
                self.linking = None;
                self.selection.clear();
                self.refresh(ui);
            }
            _ => return false,
        }
        true
    }

    /// A key no focused control took was let go (spec section 3.1): any release of `\` ends the
    /// compare, whatever Ctrl or Alt are doing by then. Slint carries the modifiers held at
    /// release time, not at press, so a release cannot tell whether its press started a compare;
    /// it does not need to, since `end_compare` is already a no-op when nothing is on.
    pub fn key_released(
        &mut self,
        _ui: &Rc<Ui>,
        text: &str,
        _control: bool,
        _shift: bool,
        _alt: bool,
    ) -> bool {
        if text != "\\" {
            return false;
        }
        self.end_compare();
        true
    }

    /// The preview over the whole screen, or back (F, Esc; spec section 3.1).
    fn toggle_full_screen(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<EditorState>();
        let on = !state.get_full_screen_shown();
        state.set_full_screen_shown(on);
        ui.window.window().set_fullscreen(on);
        ui.window.invoke_focus_shortcuts();
    }

    fn play_pause(&mut self) {
        if self.shuttle.take().is_some() {
            self.player.pause();
            return;
        }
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

    // AI agents (`crate::control`, `clipra --mcp`): the editor as the tools drive it, through
    // the same paths as the user's clicks and keys.

    /// Applies an agent's edit as one undo step; why it was refused, with no toast (the agent
    /// is told).
    pub(crate) fn apply_from_agent(
        &mut self,
        ui: &Rc<Ui>,
        command: Box<dyn EditCommand>,
    ) -> Result<Arc<Project>, EditRejected> {
        let project = self.session.apply(command)?;
        self.changed(ui);
        Ok(project)
    }

    /// Undoes the last edit for an agent; `None` when there was nothing to undo.
    pub(crate) fn undo_for_agent(&mut self, ui: &Rc<Ui>) -> Option<Arc<Project>> {
        let can = self.session.can_undo();
        self.undo(ui);
        can.then(|| self.project())
    }

    pub(crate) fn redo_for_agent(&mut self, ui: &Rc<Ui>) -> Option<Arc<Project>> {
        let can = self.session.can_redo();
        self.redo(ui);
        can.then(|| self.project())
    }

    /// The playhead, whether it plays (a J or L scan too), the selection and the undo state.
    pub(crate) fn agent_view(&self) -> clipra_control::View {
        clipra_control::View {
            playhead_us: self.playhead(),
            playing: self.player.is_playing() || self.shuttle.is_some(),
            selection: self.selection.clone(),
            can_undo: self.session.can_undo(),
            can_redo: self.session.can_redo(),
        }
    }

    /// Moves the playhead for an agent, the timeline following it.
    pub(crate) fn seek_for_agent(&mut self, ui: &Rc<Ui>, t: i64) {
        self.seek_in_view(ui, t);
        self.refresh(ui);
    }

    /// Plays from the playhead at 1x, or pauses, for an agent; either ends a J or L scan.
    pub(crate) fn play_for_agent(&mut self, on: bool) {
        self.shuttle = None;
        if on != self.player.is_playing() {
            self.play_pause();
        }
    }

    /// Selects the clips an agent works on, so the user sees them in the timeline and the
    /// inspector.
    pub(crate) fn select_for_agent(&mut self, ui: &Rc<Ui>, ids: Vec<String>) {
        let project = self.project();
        self.selection = ids
            .into_iter()
            .filter(|id| project.find_clip(id).is_some())
            .collect();
        self.refresh(ui);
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
        // The filmstrips ask for the frames a view either side of the one shown: past that,
        // they ask again.
        if (self.scroll - self.strip_scroll).abs() > view {
            self.refresh(ui);
        }
    }

    /// Seeks from the keys: the timeline scrolls to keep the playhead in view.
    fn seek_in_view(&mut self, ui: &Rc<Ui>, t: i64) {
        self.seek(t);
        self.follow_playhead(ui);
    }

    /// Turns the page when the playhead nears the right edge or is out of view (while playing
    /// or scanning, and after a jump from the keys or an edit that shortened the project). A
    /// backward scan (J) turns it the other way: near the left edge, the playhead lands near the
    /// right one, so the way it goes stays in view.
    fn follow_playhead(&mut self, ui: &Rc<Ui>) {
        let view = ui.window.global::<EditorState>().get_timeline_view_width();
        if view <= 0.0 {
            return;
        }
        let x = self.playhead() as f32 / 1e6 * pixels_per_second(self.zoom);
        if self.shuttle.is_some_and(shuttle::Shuttle::is_backward) {
            if x < self.scroll + view * 0.05 || x > self.scroll + view {
                self.scroll_to(ui, x - view * 0.9);
            }
        } else if x > self.scroll + view * 0.95 || x < self.scroll {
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
    /// past the last layer onto a new one on top. One of several selected clips takes the rest
    /// along (`selection_moved`).
    fn clip_moved(&mut self, ui: &Rc<Ui>, index: i32, dx: f32, lane: i32) {
        let Some(id) = self.clip_at(index) else {
            return;
        };
        if self.selection.len() > 1 && self.selection.contains(&id) {
            self.selection_moved(ui, &id, dx, lane);
            return;
        }
        let project = self.project();
        let Some((layer, clip)) = project.find_clip(&id) else {
            return;
        };
        let wanted = clip.start_us + (dx / pixels_per_second(self.zoom) * 1e6) as i64;
        let beats = self.beat_times(ui);
        let targets = Snapping::targets(&project, self.playhead(), Some(&id), &beats);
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

    /// Clip `id`, one of several selected, dragged `dx` pixels along onto `lane` (#261): every
    /// selected clip moves as far as the dragged one, which snaps, and as many layers up or down,
    /// as one edit. What is linked to them follows in time; nothing starts before 0 and nothing
    /// goes below L1.
    fn selection_moved(&mut self, ui: &Rc<Ui>, id: &str, dx: f32, lane: i32) {
        let project = self.project();
        let Some((layer, clip)) = project.find_clip(id) else {
            return;
        };
        let wanted = clip.start_us + (dx / pixels_per_second(self.zoom) * 1e6) as i64;
        let beats = self.beat_times(ui);
        let targets = Snapping::targets_without(&project, self.playhead(), &self.selection, &beats);
        let start =
            Snapping::snap_move(wanted, clip.duration_us, &targets, self.snap_threshold(ui));
        let (earliest, lowest) = selection_reach(&project, &self.selection);
        let delta_us = (start - clip.start_us).max(-earliest);
        let from = project.layer_index_of(&layer.id);
        let layers = if lane < 0 {
            0
        } else {
            (lane - from).max(-lowest)
        };
        if delta_us != 0 || layers != 0 {
            self.edit(
                ui,
                MoveClips::new(self.selection.clone(), delta_us).layers(layers),
            );
        }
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
        let beats = self.beat_times(ui);
        let targets = Snapping::targets(&project, self.playhead(), Some(&id), &beats);
        let to = Snapping::snap(
            edge_us + (dx / pixels_per_second(self.zoom) * 1e6) as i64,
            &targets,
            self.snap_threshold(ui),
        );
        let edge = if start { Edge::Start } else { Edge::End };
        self.edit(ui, TrimClip::new(id, edge, to));
    }

    /// The keyframe `keyframe` of clip `index`: its time in the clip.
    fn keyframe_of(&self, index: i32, keyframe: i32) -> Option<(Clip, i64)> {
        let id = self.clip_at(index)?;
        let project = self.project();
        let (_, clip) = project.find_clip(&id)?;
        let time = *clip_keyframes(clip).get(usize::try_from(keyframe).ok()?)?;
        Some((clip.clone(), time))
    }

    /// The keyframe `keyframe` of `before`, at `time` in it, once a value typed was reported: the
    /// clip as it is now, and the keyframe's time in it (`keyframe_now`).
    fn keyframe_again(&self, before: &Clip, keyframe: i32, time: i64) -> Option<(Clip, i64)> {
        let project = self.project();
        let (_, now) = project.find_clip(&before.id)?;
        Some((now.clone(), keyframe_now(before, now, keyframe, time)?))
    }

    /// The marker of `clip`'s keyframe at `time` clicked: the playhead goes to it (mobile
    /// `onSeek`).
    fn timeline_keyframe_clicked(&mut self, clip: &Clip, time: i64) {
        self.seek(clip.start_us + time);
    }

    /// The marker of `clip`'s keyframe at `time` dragged `dx` pixels: it moves there, snapped
    /// (mobile `onMoveKeyframe`).
    fn timeline_keyframe_moved(&mut self, ui: &Rc<Ui>, clip: &Clip, time: i64, dx: f32) {
        let project = self.project();
        let targets = Snapping::targets(&project, self.playhead(), Some(&clip.id), &[]);
        let to = Snapping::snap(
            clip.start_us + time + (dx / pixels_per_second(self.zoom) * 1e6) as i64,
            &targets,
            self.snap_threshold(ui),
        );
        self.edit(
            ui,
            MoveKeyframe::new(clip.id.clone(), time, to - clip.start_us),
        );
    }

    /// An entry of a layer's menu (right click on its header).
    fn layer_menu(&mut self, ui: &Rc<Ui>, lane: i32, action: LayerMenu) {
        let project = self.project();
        let Some(layer) = usize::try_from(lane)
            .ok()
            .and_then(|i| project.layers.get(i))
        else {
            return;
        };
        let id = layer.id.clone();
        match action {
            LayerMenu::Hide => self.layer_toggled(ui, lane, LayerToggle::Hidden),
            LayerMenu::Mute => self.layer_toggled(ui, lane, LayerToggle::Muted),
            LayerMenu::Lock => self.layer_toggled(ui, lane, LayerToggle::Locked),
            LayerMenu::MoveUp => {
                self.edit(ui, MoveLayer::new(id, lane + 1));
            }
            LayerMenu::MoveDown => {
                self.edit(ui, MoveLayer::new(id, lane - 1));
            }
        }
    }

    /// A layer header dragged up or down (#8): moves the layer to `to` (0 = L1), one undo step.
    fn layer_moved(&mut self, ui: &Rc<Ui>, lane: i32, to: i32) {
        let project = self.project();
        let Some(layer) = usize::try_from(lane)
            .ok()
            .and_then(|i| project.layers.get(i))
        else {
            return;
        };
        if to != lane {
            self.edit(ui, MoveLayer::new(layer.id.clone(), to));
        }
    }

    /// A media item's "Show in file manager".
    fn media_show_file(&self, index: i32) {
        let Some(id) = usize::try_from(index)
            .ok()
            .and_then(|i| self.media_ids.get(i))
        else {
            return;
        };
        let project = self.project();
        let Some(path) = project.asset(id).and_then(DesktopResolver::original) else {
            return;
        };
        if let Err(e) = clipra_platform::show_in_folder(&path) {
            log::warn!("can't show {}: {e}", path.display());
        }
    }

    // Drawing.

    /// Draws the preview when it plays or changed; called every few milliseconds.
    pub fn tick(&mut self, ui: &Rc<Ui>) {
        self.check_stabilizing(ui);
        self.tick_captions(ui);
        self.tick_sound(ui);
        // A scan moved the playhead this tick (its last step too, at the start or the end).
        let scanned = self.shuttle.is_some();
        if let Some(scan) = self.shuttle {
            let dt = scan.since().elapsed();
            let (t, going) = scan.after(self.playhead(), dt, self.project().duration_us());
            self.shuttle = going.then(|| scan.ticked());
            self.seek(t);
        }
        if self.player.is_playing() && self.player.at_end() {
            self.player.pause();
        }
        let t = self.playhead();
        let playing = self.player.is_playing();
        let moved = t != self.shown_us;
        if self.settle.draws(Instant::now(), playing, moved) {
            self.draw();
            self.shown_us = t;
            let state = ui.window.global::<EditorState>();
            state.set_timecode(labels::timecode(t).into());
            state.set_playhead(t as f32 / 1e6 * pixels_per_second(self.zoom));
            // A scan shows Pause, as Space and the button stop it.
            state.set_playing(playing || self.shuttle.is_some());
            if playing || scanned {
                self.follow_playhead(ui);
            }
            let image = &self.preview.textures[(self.preview.next + 2) % 3];
            if let Ok(image) = slint::Image::try_from(image.clone()) {
                state.set_frame(image);
            }
        }
        self.inspector_tick(ui);
        // A toast when saving starts to fail, not on every tick while it keeps failing.
        let save_failing = self.session.save_failing();
        if save_failing && !self.save_failing {
            self.say(ui, EditorMessage::NotSaved);
        }
        self.save_failing = save_failing;
        // A refused quit counts for this run of failed saves only (#230).
        if !save_failing {
            self.quit_refused = false;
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
        let complete = self.player.render(&mut self.compositor, &view, size);
        self.settle
            .drawn(Instant::now(), complete, self.player.decoded_frames());
    }

    /// The header: name, format line, undo and redo (the export's progress is beside Export).
    pub(crate) fn refresh_header(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<EditorState>();
        state.set_project_name(project.name.clone().into());
        let proxies = self.proxy_state(ui);
        state.set_format_line(labels::format_line(&project.format, proxies).into());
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
        let zoom = (self.preview.size.0 as f32 / size.width.max(1) as f32 * 100.0).round() as i32;
        state.set_zoom_label(trf("Fit · {}%", &[&zoom]).into());
        // What the zoom chip shows when the transport is too narrow for the whole label.
        state.set_zoom_short_label(trf("{}%", &[&zoom]).into());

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
                    MediaKind::Photo => tr("IMG").into(),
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
        let partners = partners_of(&project, &selection);
        state.set_selected_count(selection.len() as i32);
        let mut lowest_selected = None;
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
                    effect_count: clip.effects.len() as i32,
                    linked: linked.contains(clip.id.as_str()),
                    partner: partners.contains(clip.id.as_str()),
                    filmstrip: self.filmstrip(ui, clip, asset).unwrap_or_default(),
                    frames: ModelRc::new(VecModel::from(self.filmstrip_frames(
                        ui,
                        clip,
                        asset,
                        px(clip.start_us),
                        width,
                        pps,
                    ))),
                    frame_width: FILMSTRIP_TILE_PX,
                    wave: ModelRc::new(VecModel::from(self.wave(ui, clip, asset, width))),
                    beats: ModelRc::new(VecModel::from(self.beats_view(ui, clip, pps))),
                    missing: asset.is_some_and(|a| self.missing.contains(&a.id)),
                    keyframes: if selected.contains(clip.id.as_str()) {
                        ModelRc::new(VecModel::from(
                            clip_keyframes(clip)
                                .into_iter()
                                .map(&px)
                                .collect::<Vec<_>>(),
                        ))
                    } else {
                        ModelRc::default()
                    },
                    tools: ModelRc::new(VecModel::from(clip_menu::clip_tools(&project, clip))),
                });
                self.clip_ids.push(clip.id.clone());
                if selected.contains(clip.id.as_str()) {
                    lowest_selected.get_or_insert(lane as i32);
                }
            }
        }
        // Lanes go up from L1, so the first selected clip met is on the lowest.
        state.set_lowest_selected_lane(lowest_selected.unwrap_or(0));
        update_rows(&self.models.clips, clips);
        self.strip_scroll = self.scroll;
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
        state.set_clip_tools_enabled(current.is_some());
        state.set_can_detach_audio(current.is_some_and(|(_, c)| project.can_detach_audio(c)));
        state.set_current_layer(current.map_or(-1, |(i, _)| i as i32));
        state.set_linked(current.is_some_and(|(_, c)| linked.contains(c.id.as_str())));
        self.refresh_inspector(ui);
        self.refresh_captions(ui);
        self.refresh_library(ui);
        self.refresh_masks(ui);
        self.refresh_cutout(ui);
        self.refresh_stabilize(ui);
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
                // As a thumbnail (`home::thumbnail`): an older Clipra's until it is made.
                let old = ui.ctx.cache.old_filmstrip_frame(&asset.id, index);
                let shown = ui.image_or_old(&file, &old);
                if file.exists() {
                    return shown;
                }
                let Some(path) = uri_path(&asset.uri).filter(|p| p.is_file()) else {
                    return shown;
                };
                let (cache, id) = (ui.ctx.cache.clone(), asset.id.clone());
                ui.ctx.jobs.add(
                    format!("filmstrip {id} {index}"),
                    Priority::Visible,
                    move || match cache::filmstrip_frame(&cache, &id, &path, index) {
                        Ok(_) => post(|ui| ui.refresh()),
                        Err(e) => log::warn!("no filmstrip for {}: {e}", path.display()),
                    },
                );
                shown
            }
            MediaKind::Audio => None,
        }
    }

    /// The frames along a video clip at `x`, `width` timeline pixels long (mobile: one a second of
    /// its media), one per `FILMSTRIP_TILE_PX`: the ones made, and an older Clipra's or the
    /// nearest made one in place of the others, which are made in the background while they are
    /// within a view of the one shown. Empty while there is none.
    fn filmstrip_frames(
        &self,
        ui: &Rc<Ui>,
        clip: &Clip,
        asset: Option<&MediaAsset>,
        x: f32,
        width: f32,
        pps: f32,
    ) -> Vec<slint::Image> {
        let Some(asset) = asset.filter(|a| a.kind == MediaKind::Video) else {
            return Vec::new();
        };
        let Some(path) = uri_path(&asset.uri).filter(|p| p.is_file()) else {
            return Vec::new();
        };
        let view = ui
            .window
            .global::<EditorState>()
            .get_timeline_view_width()
            .max(1.0);
        let (near_from, near_to) = (self.scroll - x - view, self.scroll - x + 2.0 * view);
        let tiles = (width / FILMSTRIP_TILE_PX).ceil().max(1.0) as usize;
        let mut frames: Vec<Option<slint::Image>> = Vec::with_capacity(tiles);
        for k in 0..tiles {
            let left = k as f32 * FILMSTRIP_TILE_PX;
            let middle_us = ((left + FILMSTRIP_TILE_PX / 2.0) / pps * 1e6) as i64;
            let media_us = clip
                .media_time_at(middle_us.clamp(0, (clip.duration_us - 1).max(0)))
                .unwrap_or(0);
            let index = (media_us.max(0) / cache::FILMSTRIP_STEP_US) as u32;
            let file = ui.ctx.cache.filmstrip_frame(&asset.id, index);
            let old = ui.ctx.cache.old_filmstrip_frame(&asset.id, index);
            frames.push(ui.image_or_old(&file, &old));
            if file.exists() || left + FILMSTRIP_TILE_PX < near_from || left > near_to {
                continue;
            }
            let (cache, id, path) = (ui.ctx.cache.clone(), asset.id.clone(), path.clone());
            ui.ctx.jobs.add(
                format!("filmstrip {id} {index}"),
                Priority::Visible,
                move || match cache::filmstrip_frame(&cache, &id, &path, index) {
                    Ok(_) => post(|ui| ui.refresh()),
                    Err(e) => log::warn!("no filmstrip for {}: {e}", path.display()),
                },
            );
        }
        fill_gaps(frames)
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
        let Some(wave) = self.media_wave(ui, asset) else {
            return Vec::new();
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

    /// The waveform of `asset`'s sound, made in the background the first time it is asked for;
    /// `None` until then, and for media without sound.
    fn media_wave(&mut self, ui: &Rc<Ui>, asset: &MediaAsset) -> Option<Arc<Waveform>> {
        if let Some(wave) = self.waves.get(&asset.id) {
            return wave.clone();
        }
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
        None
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
pub(crate) fn update_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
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

/// The clip's keyframe times inside it (mobile `keyframeTimes` within the clip's length).
fn clip_keyframes(clip: &Clip) -> Vec<i64> {
    clip.keyframe_times()
        .into_iter()
        .filter(|t| (0..=clip.duration_us).contains(t))
        .collect()
}

/// Where the keyframe `index` of `before`, at `time` in it, is in `now`, the same clip once a value
/// typed was reported (#361). A speed moves every keyframe of the clip (#312) and of its captions
/// (#338) and adds none, so the number holds. Any other value moves none and can add one, so the
/// time does.
fn keyframe_now(before: &Clip, now: &Clip, index: i32, time: i64) -> Option<i64> {
    let times = clip_keyframes(now);
    if times.len() == clip_keyframes(before).len() {
        times.get(usize::try_from(index).ok()?).copied()
    } else {
        Some(time)
    }
}

/// A new clip of all of `asset` at `start_us` (photos 3 s) in a project on `background`: shown
/// whole on Blur (#93), covering the frame otherwise.
fn clip_of(asset: &MediaAsset, start_us: i64, background: Background) -> Clip {
    asset.clip_on(random_id(), start_us, background)
}

/// Files dropped on the timeline (spec section 2): their media added to the project and their
/// clips end to end on one layer, as one edit.
struct PlaceDropped {
    assets: Vec<MediaAsset>,
    clips: Vec<Clip>,
    layer: LayerTarget,
}

impl PlaceDropped {
    /// The clips of `assets` one after another from `start_us` on `layer`, in a project on
    /// `background`.
    fn new(
        assets: Vec<MediaAsset>,
        start_us: i64,
        layer: LayerTarget,
        background: Background,
    ) -> Self {
        let mut start_us = start_us;
        let clips = assets
            .iter()
            .map(|asset| {
                let clip = clip_of(asset, start_us, background);
                start_us = clip.end_us();
                clip
            })
            .collect();
        Self {
            assets,
            clips,
            layer,
        }
    }

    /// The media alone, in the library, for clips that didn't fit.
    fn media_only(assets: Vec<MediaAsset>) -> Self {
        Self {
            assets,
            clips: Vec::new(),
            layer: LayerTarget::existing(""),
        }
    }
}

impl EditCommand for PlaceDropped {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut placed = self
            .assets
            .iter()
            .fold(project.clone(), |p, asset| p.with_asset(asset.clone()));
        let mut layer = self.layer.clone();
        for clip in &self.clips {
            placed = AddClip::new(clip.clone(), layer).apply(&placed)?;
            // A new layer is made once; the next clips go on it.
            layer = LayerTarget::existing(match &self.layer {
                LayerTarget::Existing(id) | LayerTarget::NewOnTop(id) => id.clone(),
            });
        }
        Ok(placed)
    }
}

/// The layer of timeline lane `lane` (0 = L1), or a new one on top past the top layer.
fn lane_target(project: &Project, lane: usize) -> LayerTarget {
    match project.layers.get(lane) {
        Some(layer) => LayerTarget::existing(layer.id.clone()),
        None => LayerTarget::new_on_top(random_id()),
    }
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
    // A caption shows its words, as on the board; screen readers read them too.
    if let Some(words) = clip
        .caption
        .as_ref()
        .map(|c| c.text())
        .filter(|w| !w.is_empty())
    {
        return words;
    }
    match clip.r#type {
        ClipType::Caption => tr("Captions"),
        ClipType::Adjustment => tr("Adjustment clip"),
        _ => asset.map(|a| a.display_name.clone()).unwrap_or_default(),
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

/// Runs `f` with the open editor once the event at hand is handled (`after_event`). For a click
/// that gives the keyboard back to the shortcuts and changes what the inspector shows, both in one
/// handler: the clip, the tab or the time. A field left with a value typed and no Enter reports it
/// after that handler, and has to find the clip it was typed for still selected (#335).
pub(crate) fn later(f: impl FnOnce(&mut EditorVm, &Rc<Ui>) + 'static) {
    after_event(move |_| with_editor(f));
}

/// Runs `act` with the open editor and what `find` finds in it, for a control that names a row of
/// a list by its number. A value typed without Enter is reported between the two: before `act`,
/// as for any click (`KeyboardFocus.leave-value-field`), and after `find`, since it can add a row
/// before that one (#361): a value typed between two keyframes becomes a keyframe there.
pub(crate) fn find_then<T>(
    find: impl FnOnce(&EditorVm) -> Option<T>,
    act: impl FnOnce(&mut EditorVm, &Rc<Ui>, T),
) {
    let mut found = None;
    with_editor(|e, _| found = find(e));
    with_ui(|ui| ui.window.invoke_leave_value_field());
    if let Some(found) = found {
        with_editor(|e, ui| act(e, ui, found));
    }
}

/// Runs `act` for the marker of keyframe `keyframe` of clip `index` on the timeline, with the clip
/// and the keyframe's time as a value typed leaves them (`find_then`): unlike in the Clip tab, that
/// can be a speed, which moves the keyframes.
fn with_timeline_keyframe(
    index: i32,
    keyframe: i32,
    act: impl FnOnce(&mut EditorVm, &Rc<Ui>, &Clip, i64),
) {
    find_then(
        |e| e.keyframe_of(index, keyframe),
        |e, ui, (before, time)| {
            if let Some((clip, time)) = e.keyframe_again(&before, keyframe, time) {
                act(e, ui, &clip, time);
            }
        },
    );
}

/// Connects the editor's callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<EditorState>();
    missing::bind(&state);
    rename::bind(&state);
    replace::bind(ui);
    stabilize::bind(ui);
    state.on_close(|| leave_after_event(crate::export_vm::close_project));
    state.on_undo(|| with_editor(|e, ui| e.undo(ui)));
    state.on_redo(|| with_editor(|e, ui| e.redo(ui)));
    state.on_export(crate::export_vm::open_later);
    // The format pill opens Auto-reframe, a copy of the project in another ratio (#53).
    state.on_format_clicked(crate::reframe::open_later);
    state.on_tool_changed(|tool| with_editor(|e, ui| e.show_tool(ui, tool)));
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
    state.on_media_dropped(|index| with_editor(|e, ui| e.media_dropped(ui, index)));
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
    state.on_previous_frame(|| with_editor(|e, _| e.seek(e.frame_step(false))));
    state.on_next_frame(|| with_editor(|e, _| e.seek(e.frame_step(true))));
    state.on_preview_zoom_clicked(|| {});
    state.on_full_screen(|| with_editor(|e, ui| e.toggle_full_screen(ui)));
    state.on_compare_held(|on| {
        with_editor(|e, _| {
            if on {
                e.start_compare()
            } else {
                e.end_compare()
            }
        });
    });
    state.on_timeline_tool(|tool| with_editor(|e, ui| e.tool(ui, tool)));
    state.on_snap_changed(|on| with_ui(|ui| ui.window.global::<EditorState>().set_snap(on)));
    state.on_ripple_changed(|on| with_ui(|ui| ui.window.global::<EditorState>().set_ripple(on)));
    state.on_timeline_zoom_changed(|zoom| with_editor(|e, ui| e.set_zoom(ui, zoom)));
    state.on_zoom_in(|| with_editor(|e, ui| e.set_zoom(ui, e.zoom + 0.1)));
    state.on_zoom_out(|| with_editor(|e, ui| e.set_zoom(ui, e.zoom - 0.1)));
    state.on_clip_clicked(|index| later(move |e, ui| e.clip_clicked(ui, index)));
    state.on_clip_toggled(|index| later(move |e, ui| e.clip_toggled(ui, index)));
    state.on_marquee_selected(|from, to, low, high, add| {
        with_editor(|e, ui| e.marquee_selected(ui, (from, to), (low, high), add));
    });
    state.on_seek(|x| {
        later(move |e, _| e.seek((x / pixels_per_second(e.zoom) * 1e6) as i64));
    });
    state.on_transition_clicked(|index| with_editor(|e, ui| e.transition_clicked(ui, index)));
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
    state.on_layer_menu(|lane, action| with_editor(|e, ui| e.layer_menu(ui, lane, action)));
    state.on_layer_moved(|lane, to| with_editor(|e, ui| e.layer_moved(ui, lane, to)));
    state.on_media_show_file(|index| with_editor(|e, _| e.media_show_file(index)));
    state.on_timeline_keyframe_clicked(|index, k| {
        with_timeline_keyframe(index, k, |e, _, clip, time| {
            e.timeline_keyframe_clicked(clip, time);
        });
    });
    state.on_timeline_keyframe_moved(|index, k, dx| {
        with_timeline_keyframe(index, k, |e, ui, clip, time| {
            e.timeline_keyframe_moved(ui, clip, time, dx);
        });
    });
    state.on_layer_lock_toggled(|lane| {
        with_editor(|e, ui| e.layer_toggled(ui, lane, LayerToggle::Locked));
    });
    inspector::bind(ui);
    crate::captions::bind(ui);
    crate::library::bind(ui);
    crate::reframe::bind(ui);
    crate::masks::bind(ui);
    crate::cutout::bind(ui);
}

/// Timeline pixels per filmstrip frame: a 16:9 frame at the height of the main lane.
const FILMSTRIP_TILE_PX: f32 = 56.0;

/// `frames` with each missing one replaced by the nearest made one before it (or the first made
/// one, at the start); empty when none is made.
fn fill_gaps<T: Clone>(frames: Vec<Option<T>>) -> Vec<T> {
    let Some(first) = frames.iter().flatten().next().cloned() else {
        return Vec::new();
    };
    let mut last = first;
    frames
        .into_iter()
        .map(|f| {
            if let Some(f) = f {
                last = f;
            }
            last.clone()
        })
        .collect()
}

/// The clips outlined as the selection's partners: everything linked to the selected clips, as
/// far as the links reach (#208), so the clips that move with them, without the selected ones.
fn partners_of(project: &Project, selection: &[String]) -> HashSet<String> {
    let mut partners = HashSet::new();
    for id in selection {
        // A clip already reached has the same chain as the one that reached it.
        if !partners.contains(id) {
            partners.extend(project.linked_chain(id));
        }
    }
    for id in selection {
        partners.remove(id);
    }
    partners
}

/// The right part of clip `id` split at `at_us`: the clip on its layer that starts there.
fn right_part(project: &Project, id: &str, at_us: i64) -> Option<String> {
    let (layer, _) = project.find_clip(id)?;
    layer
        .clips
        .iter()
        .find(|c| c.start_us == at_us)
        .map(|c| c.id.clone())
}

/// The playhead `t` one frame of `project`'s frame rate on (`forward`) or back: Next frame and
/// Right, Previous frame and Left (#184). [`clipra_model::FrameRate::frame_us`] rounds the frame
/// up, so a step from a clip's edge lands where Split works.
fn frame_step(project: &Project, t: i64, forward: bool) -> i64 {
    let frame_us = project.format.frame_rate.frame_us();
    if forward { t + frame_us } else { t - frame_us }
}

/// The selection with `id` in it, first, or without it when it was in it (Ctrl or Shift with a
/// click, #261).
fn toggled(selection: &[String], id: &str) -> Vec<String> {
    if selection.iter().any(|s| s == id) {
        selection.iter().filter(|s| *s != id).cloned().collect()
    } else {
        std::iter::once(id.to_string())
            .chain(selection.iter().cloned())
            .collect()
    }
}

/// The clips on the unlocked layers with places `low` to `high` (0 = L1) that play any time
/// between `from_us` and `to_us`, layer by layer: what a rectangle dragged over the lanes
/// selects (#261). A rectangle with no width takes the clips under its line.
fn clips_in(project: &Project, from_us: i64, to_us: i64, low: i32, high: i32) -> Vec<String> {
    let to_us = to_us.max(from_us + 1);
    project
        .layers
        .iter()
        .enumerate()
        .filter(|(i, l)| (low..=high).contains(&(*i as i32)) && !l.locked)
        .flat_map(|(_, l)| &l.clips)
        .filter(|c| c.start_us < to_us && from_us < c.end_us())
        .map(|c| c.id.clone())
        .collect()
}

/// How far the selection can go as one (#261): the earliest start of its clips and of what is
/// linked to them, which a move keeps at 0 or after, and the lowest layer it is on (0 = L1),
/// which a move keeps on L1 or above. 0 and 0 without a selection.
fn selection_reach(project: &Project, selection: &[String]) -> (i64, i32) {
    let selected: HashSet<&str> = selection.iter().map(String::as_str).collect();
    let partners = partners_of(project, selection);
    let (mut earliest, mut lowest): (Option<i64>, Option<i32>) = (None, None);
    for (lane, layer) in project.layers.iter().enumerate() {
        for clip in &layer.clips {
            let is_selected = selected.contains(clip.id.as_str());
            if is_selected || partners.contains(&clip.id) {
                earliest = Some(earliest.map_or(clip.start_us, |e| e.min(clip.start_us)));
            }
            if is_selected {
                lowest = Some(lowest.map_or(lane as i32, |l| l.min(lane as i32)));
            }
        }
    }
    (earliest.unwrap_or(0), lowest.unwrap_or(0))
}

/// Every clip id on the unlocked layers, layer by layer (Ctrl+A).
fn select_all(project: &Project) -> Vec<String> {
    project
        .layers
        .iter()
        .filter(|l| !l.locked)
        .flat_map(|l| &l.clips)
        .map(|c| c.id.clone())
        .collect()
}

/// The clips Split cuts when several are selected (#159): the selected ones on unlocked layers
/// that the playhead crosses with at least [`clipra_model::MIN_CLIP_US`] on each side
/// ([`SplitClip::can_split`]), in the selection's order.
fn split_targets(project: &Project, selection: &[String], at_us: i64) -> Vec<String> {
    selection
        .iter()
        .filter(|id| {
            project
                .find_clip(id)
                .is_some_and(|(layer, clip)| !layer.locked && SplitClip::can_split(clip, at_us))
        })
        .cloned()
        .collect()
}

/// The selection after Split cut `cut` at `at_us` (#159): each cut clip gives its place to its
/// right part, so the next Split further along cuts it again. A cut clip whose right part went
/// (a caption part without words) stays selected as its left part, one whose left part went
/// drops out, and the clips the playhead missed stay selected.
fn selection_after_split(
    project: &Project,
    selection: &[String],
    cut: &[String],
    at_us: i64,
) -> Vec<String> {
    selection
        .iter()
        .filter_map(|id| {
            if !cut.contains(id) {
                return Some(id.clone());
            }
            right_part(project, id, at_us).or_else(|| project.find_clip(id).map(|_| id.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use clipra_model::{KeyframeTarget, MediaRef, SetSpeed, Speed, ToggleKeyframe};

    use super::*;

    #[test]
    fn a_caption_is_labelled_with_its_words() {
        let mut caption = Clip::new("c", ClipType::Caption, 0, 2_000_000);
        caption.caption = Some(clipra_model::CaptionSpec::new(vec![
            clipra_model::Word::new("You're", 0, 400_000),
            clipra_model::Word::new("a", 400_000, 500_000),
            clipra_model::Word::new("jerk.", 500_000, 900_000),
        ]));
        assert_eq!("You're a jerk.", label_of(&caption, None));
        // No words yet: what it is.
        caption.caption = Some(clipra_model::CaptionSpec::new(Vec::new()));
        assert_eq!("Captions", label_of(&caption, None));
    }

    /// #208: a video's outline reaches the captions of its detached sound, which are linked to
    /// the sound, not to it, as Move takes them along.
    #[test]
    fn the_outline_reaches_a_detached_sounds_captions() {
        let clip = |id: &str, kind| Clip::new(id, kind, 0, 2_000_000);
        let layer = |id: &str, clips| clipra_model::Layer {
            clips,
            ..clipra_model::Layer::new(id)
        };
        let group = |id: &str, ids: &[&str]| clipra_model::LinkGroup {
            id: id.into(),
            clip_ids: ids.iter().map(|s| s.to_string()).collect(),
        };
        let mut project = Project::new("p", "Outline");
        project.layers = vec![
            layer("l1", vec![Arc::new(clip("video", ClipType::Video))]),
            layer("l2", vec![Arc::new(clip("sound", ClipType::Audio))]),
            layer("l3", vec![Arc::new(clip("caption", ClipType::Caption))]),
            layer("l4", vec![Arc::new(clip("other", ClipType::Video))]),
        ];
        project.links = vec![
            Arc::new(group("g", &["video", "sound"])),
            Arc::new(group("gc", &["sound", "caption"])),
        ];
        let outlined = |selection: &[&str]| {
            let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
            let mut ids: Vec<String> = partners_of(&project, &selection).into_iter().collect();
            ids.sort();
            ids
        };
        assert_eq!(vec!["caption", "sound"], outlined(&["video"]));
        assert_eq!(vec!["sound", "video"], outlined(&["caption"]));
        assert_eq!(vec!["caption"], outlined(&["video", "sound"]));
        assert!(outlined(&["video", "sound", "caption"]).is_empty());
        assert!(outlined(&["other"]).is_empty());
    }

    #[test]
    fn filmstrip_gaps_take_the_nearest_frame() {
        assert_eq!(
            vec![2, 2, 2, 5, 5],
            fill_gaps(vec![None, Some(2), None, Some(5), None])
        );
        assert!(fill_gaps::<i32>(vec![None, None]).is_empty());
    }

    #[test]
    fn a_split_hands_on_to_its_right_part() {
        let clip = |id: &str, start_us: i64| Clip::new(id, ClipType::Video, start_us, 10_000_000);
        let mut layer = clipra_model::Layer::new("l1");
        layer.clips = vec![Arc::new(clip("a", 0)), Arc::new(clip("b", 10_000_000))];
        let mut project = Project::new("p", "Split");
        project.layers = vec![layer];
        let split = SplitClip::new("a", 4_000_000).apply(&project).unwrap();
        let right = right_part(&split, "a", 4_000_000).expect("a right part");
        assert_ne!("a", right);
        assert_eq!(4_000_000, split.find_clip(&right).unwrap().1.start_us);
        // Splitting that one further along hands on again.
        let again = SplitClip::new(right.clone(), 7_000_000)
            .apply(&split)
            .unwrap();
        let next = right_part(&again, &right, 7_000_000).unwrap();
        assert_eq!(7_000_000, again.find_clip(&next).unwrap().1.start_us);
    }

    /// #184: one Next frame (or Right) from a clip's start, and one Previous frame (or Left) from
    /// its end, land where Split works. At 60 fps it takes two steps.
    #[test]
    fn a_frame_step_from_a_clip_edge_lands_where_split_works() {
        let mut layer = clipra_model::Layer::new("l1");
        layer.clips = vec![Arc::new(Clip::new(
            "v",
            ClipType::Video,
            2_000_000,
            4_000_000,
        ))];
        let mut project = Project::new("p", "Frames");
        project.layers = vec![layer];
        let clip = project.layers[0].clips[0].clone();
        let (start, end) = (clip.start_us, clip.end_us());
        let splits = |t| SplitClip::can_split(&clip, t);

        assert_eq!(clipra_model::FrameRate::Fps30, project.format.frame_rate);
        assert!(splits(frame_step(&project, start, true)));
        assert!(splits(frame_step(&project, end, false)));

        project.format.frame_rate = clipra_model::FrameRate::Fps60;
        let once = |t, forward| frame_step(&project, t, forward);
        assert!(!splits(once(start, true)));
        assert!(splits(once(once(start, true), true)));
        assert!(splits(once(once(end, false), false)));
    }

    fn photo(id: &str) -> MediaAsset {
        MediaAsset::new(id, format!("file:///home/me/{id}.jpg"), MediaKind::Photo)
    }

    /// #361: a marker pressed with a value typed keeps its keyframe, whether the value adds a
    /// keyframe before it or, as a speed, moves them all.
    #[test]
    fn a_marker_keeps_its_keyframe_when_a_typed_value_is_reported() {
        let clip = |project: &Project| project.find_clip("v").unwrap().1.clone();
        let keyed = |project: &Project, at_us| {
            ToggleKeyframe::new("v", at_us, KeyframeTarget::Transform)
                .apply(project)
                .unwrap()
        };
        let mut project = one_video();
        Arc::make_mut(&mut project.layers[0].clips[0]).source =
            Some(MediaRef::new("m", 0, 4_000_000));
        for at_us in [0, 1_000_000, 2_000_000] {
            project = keyed(&project, at_us);
        }
        let before = clip(&project);
        // The marker at 1 s.
        let now = |now: &Clip| keyframe_now(&before, now, 1, 1_000_000);

        // Twice as fast: another keyframe is at 1 s now.
        let speed = Speed {
            rate: 2.0,
            ..Speed::default()
        };
        let fast = clip(&SetSpeed::new("v", speed).apply(&project).unwrap());
        assert_eq!(clip_keyframes(&fast), [0, 500_000, 1_000_000]);
        assert_eq!(now(&fast), Some(500_000));
        // A caption's keyframes move with the clip it was said in, and its own speed stays (#338).
        let caption = Clip {
            speed: before.speed.clone(),
            ..fast
        };
        assert_eq!(now(&caption), Some(500_000));

        // A value typed at 0.5 s: the one at 1 s is the third now.
        let added = clip(&keyed(&project, 500_000));
        assert_eq!(clip_keyframes(&added), [0, 500_000, 1_000_000, 2_000_000]);
        assert_eq!(now(&added), Some(1_000_000));
        // A value typed on a keyframe changes neither.
        assert_eq!(now(&before), Some(1_000_000));
    }

    fn one_video() -> Project {
        let mut layer = clipra_model::Layer::new("l1");
        layer.clips = vec![Arc::new(Clip::new("v", ClipType::Video, 0, 4_000_000))];
        let mut project = Project::new("p", "Drops");
        project.layers = vec![layer];
        project
    }

    #[test]
    fn dropped_files_go_end_to_end_on_a_new_layer_above_the_top() {
        let assets = vec![photo("a"), photo("b")];
        let placed = PlaceDropped::new(
            assets,
            2_000_000,
            LayerTarget::new_on_top("l2"),
            Background::Black,
        )
        .apply(&one_video())
        .unwrap();
        assert_eq!(2, placed.media.len());
        assert_eq!(2, placed.layers.len());
        let clips: Vec<_> = placed.layers[1]
            .clips
            .iter()
            .map(|c| (c.start_us, c.end_us()))
            .collect();
        // Photos last 3 s.
        assert_eq!(vec![(2_000_000, 5_000_000), (5_000_000, 8_000_000)], clips);
    }

    /// #93: dropped on a Blur project, pictures show whole, so the blurred fill shows around
    /// them.
    #[test]
    fn dropped_pictures_show_whole_on_a_blur_background() {
        let fits = |background| {
            let placed = PlaceDropped::new(
                vec![photo("a")],
                4_000_000,
                LayerTarget::existing("l1"),
                background,
            );
            placed.clips[0].transform.value.fit
        };
        assert_eq!(fits(Background::Blur), clipra_model::Fit::Fit);
        assert_eq!(fits(Background::White), clipra_model::Fit::Fill);
    }

    #[test]
    fn dropped_files_that_dont_fit_leave_their_media_in_the_library() {
        let project = one_video();
        let over_the_video = PlaceDropped::new(
            vec![photo("a")],
            1_000_000,
            LayerTarget::existing("l1"),
            Background::Black,
        );
        assert!(over_the_video.apply(&project).is_err());
        let media = PlaceDropped::media_only(vec![photo("a")])
            .apply(&project)
            .unwrap();
        assert_eq!(1, media.media.len());
        assert_eq!(project.layers, media.layers);
        // After the video they fit on its layer.
        let after = PlaceDropped::new(
            vec![photo("a")],
            4_000_000,
            LayerTarget::existing("l1"),
            Background::Black,
        )
        .apply(&project)
        .unwrap();
        assert_eq!(2, after.layers[0].clips.len());
    }

    #[test]
    fn sizes() {
        assert_eq!(fit_within((3840, 2160), PREVIEW_MAX), (1280, 720));
        assert_eq!(fit_within((1080, 1920), PREVIEW_MAX), (404, 720));
        assert_eq!(fit_within((640, 360), PREVIEW_MAX), (640, 360));
        assert!((pixels_per_second(0.45) - BASE_PPS).abs() < 1e-3);
    }

    /// Ctrl+A then Delete on a detached sound, with a locked layer in the mix (#87): the locked
    /// layer's clip is left out of the selection and survives the delete.
    #[test]
    fn select_all_leaves_out_locked_layers_and_deletes_the_rest() {
        let mut video_layer = clipra_model::Layer::new("l1");
        video_layer.clips = vec![Arc::new(Clip::new("video", ClipType::Video, 0, 4_000_000))];
        let mut sound_layer = clipra_model::Layer::new("l2");
        sound_layer.clips = vec![Arc::new(Clip::new("sound", ClipType::Audio, 0, 4_000_000))];
        let mut locked_layer = clipra_model::Layer::new("l3");
        locked_layer.clips = vec![Arc::new(Clip::new("locked", ClipType::Video, 0, 4_000_000))];
        locked_layer.locked = true;
        let mut project = Project::new("p", "Select all");
        project.layers = vec![video_layer, sound_layer, locked_layer];
        project.links = vec![Arc::new(clipra_model::LinkGroup {
            id: "g".into(),
            clip_ids: vec!["video".into(), "sound".into()],
        })];

        let selected = select_all(&project);
        assert_eq!(vec!["video".to_string(), "sound".to_string()], selected);

        let deleted = DeleteClips {
            clip_ids: selected,
            ripple: true,
        }
        .apply(&project)
        .unwrap();
        assert!(deleted.layers[0].clips.is_empty());
        assert!(deleted.layers[1].clips.is_empty());
        assert_eq!(1, deleted.layers[2].clips.len());
    }

    /// L1: a 0-4 s, b 4-8 s; L2: c 0-8 s (#159's issue).
    fn abc_project() -> Project {
        let mut l1 = clipra_model::Layer::new("l1");
        l1.clips = vec![
            Arc::new(Clip::new("a", ClipType::Video, 0, 4_000_000)),
            Arc::new(Clip::new("b", ClipType::Video, 4_000_000, 4_000_000)),
        ];
        let mut l2 = clipra_model::Layer::new("l2");
        l2.clips = vec![Arc::new(Clip::new("c", ClipType::Video, 0, 8_000_000))];
        let mut project = Project::new("p", "Split several");
        project.layers = vec![l1, l2];
        project
    }

    fn bounds(project: &Project, id: &str) -> (i64, i64) {
        let (_, clip) = project.find_clip(id).unwrap();
        (clip.start_us, clip.end_us())
    }

    /// #159: Ctrl+A then Split cuts every selected clip the playhead crosses, as one edit, and
    /// hands each cut clip's place to its right part so the next Split further along cuts it
    /// again.
    #[test]
    fn split_targets_cuts_every_selected_clip_the_playhead_crosses() {
        let project = abc_project();
        let selected = select_all(&project);
        assert_eq!(vec!["a", "b", "c"], selected);

        let cut = split_targets(&project, &selected, 6_000_000);
        assert_eq!(vec!["b", "c"], cut);

        let split = SplitClips::new(cut.clone(), 6_000_000)
            .apply(&project)
            .unwrap();
        assert_eq!(5, split.layers.iter().map(|l| l.clips.len()).sum::<usize>());
        assert_eq!((0, 4_000_000), bounds(&split, "a"));
        assert_eq!((4_000_000, 6_000_000), bounds(&split, "b"));
        assert_eq!((0, 6_000_000), bounds(&split, "c"));
        let b_right = right_part(&split, "b", 6_000_000).expect("b's right part");
        let c_right = right_part(&split, "c", 6_000_000).expect("c's right part");
        assert_eq!((6_000_000, 8_000_000), bounds(&split, &b_right));
        assert_eq!((6_000_000, 8_000_000), bounds(&split, &c_right));

        let after = selection_after_split(&split, &selected, &cut, 6_000_000);
        assert_eq!(vec!["a".to_string(), b_right, c_right], after);
    }

    /// #159: `split_targets` needs at least [`clipra_model::MIN_CLIP_US`] of a selected clip on
    /// each side of the playhead.
    #[test]
    fn split_targets_needs_the_minimum_clip_length_on_each_side() {
        let project = abc_project();
        let selected = vec!["a".to_string(), "b".to_string()];
        let empty: Vec<String> = Vec::new();
        assert_eq!(empty, split_targets(&project, &selected, 4_000_000));
        assert_eq!(empty, split_targets(&project, &selected, 4_000_001));
        assert_eq!(empty, split_targets(&project, &selected, 3_999_999));
        assert_eq!(empty, split_targets(&project, &selected, 9_000_000));
        assert_eq!(
            vec!["b"],
            split_targets(&project, &selected, 4_000_000 + clipra_model::MIN_CLIP_US)
        );
        assert_eq!(
            vec!["a"],
            split_targets(&project, &selected, 4_000_000 - clipra_model::MIN_CLIP_US)
        );
    }

    /// #159: a selected clip the playhead misses is left out of `split_targets` and whole after
    /// the edit.
    #[test]
    fn split_targets_only_counts_clips_the_playhead_crosses() {
        let project = abc_project();
        let selected = vec!["c".to_string(), "a".to_string()];
        assert_eq!(vec!["c"], split_targets(&project, &selected, 6_000_000));

        let split = SplitClips::new(vec!["c".to_string()], 6_000_000)
            .apply(&project)
            .unwrap();
        assert_eq!((4_000_000, 8_000_000), bounds(&split, "b"));
    }

    /// #159: a selected clip on a locked layer is left out of `split_targets`, as `SplitClips`
    /// would refuse the whole edit for it.
    #[test]
    fn split_targets_leaves_out_a_locked_layer() {
        let mut project = abc_project();
        let mut locked_layer = clipra_model::Layer::new("l3");
        locked_layer.clips = vec![Arc::new(Clip::new("d", ClipType::Video, 0, 8_000_000))];
        locked_layer.locked = true;
        project.layers.push(locked_layer);

        let selected = vec!["d".to_string(), "b".to_string()];
        assert_eq!(vec!["b"], split_targets(&project, &selected, 6_000_000));

        let split = SplitClips::new(vec!["b".to_string()], 6_000_000)
            .apply(&project)
            .unwrap();
        assert_eq!((0, 8_000_000), bounds(&split, "d"));
        assert_eq!((4_000_000, 6_000_000), bounds(&split, "b"));
    }

    /// #159: a multi-select Split keeps linked partners linked in their right parts.
    #[test]
    fn split_clips_keeps_linked_partners_linked_in_the_right_parts() {
        let mut v_layer = clipra_model::Layer::new("l1");
        v_layer.clips = vec![Arc::new(Clip::new("v", ClipType::Video, 0, 8_000_000))];
        let mut s_layer = clipra_model::Layer::new("l2");
        s_layer.clips = vec![Arc::new(Clip::new("s", ClipType::Audio, 0, 8_000_000))];
        let mut project = Project::new("p", "Linked split");
        project.layers = vec![v_layer, s_layer];
        project.links = vec![Arc::new(clipra_model::LinkGroup {
            id: "g".into(),
            clip_ids: vec!["v".into(), "s".into()],
        })];

        let selected = select_all(&project);
        assert_eq!(vec!["v", "s"], selected);
        let cut = split_targets(&project, &selected, 6_000_000);
        assert_eq!(vec!["v", "s"], cut);

        let split = SplitClips::new(cut.clone(), 6_000_000)
            .apply(&project)
            .unwrap();
        assert_eq!(4, split.layers.iter().map(|l| l.clips.len()).sum::<usize>());
        let v_right = right_part(&split, "v", 6_000_000).expect("v's right part");
        let s_right = right_part(&split, "s", 6_000_000).expect("s's right part");
        assert_eq!(vec![s_right.clone()], split.linked_partners(&v_right));

        let after = selection_after_split(&split, &selected, &cut, 6_000_000);
        assert_eq!(vec![v_right, s_right], after);
    }

    /// #159: a cut caption whose part lost its words (#147) drops out of the selection, while
    /// one whose cut the playhead missed stays selected under its own id.
    #[test]
    fn split_clips_drops_a_wordless_caption_part_from_the_selection() {
        let mut video_layer = clipra_model::Layer::new("l1");
        video_layer.clips = vec![Arc::new(Clip::new("x", ClipType::Video, 0, 8_000_000))];
        let mut early_layer = clipra_model::Layer::new("l2");
        let mut early = Clip::new("early", ClipType::Caption, 0, 8_000_000);
        early.caption = Some(clipra_model::CaptionSpec::new(vec![
            clipra_model::Word::new("hi", 1_000_000, 2_000_000),
        ]));
        early_layer.clips = vec![Arc::new(early)];
        let mut late_layer = clipra_model::Layer::new("l3");
        let mut late = Clip::new("late", ClipType::Caption, 0, 8_000_000);
        late.caption = Some(clipra_model::CaptionSpec::new(vec![
            clipra_model::Word::new("bye", 7_000_000, 8_000_000),
        ]));
        late_layer.clips = vec![Arc::new(late)];
        let mut project = Project::new("p", "Caption split");
        project.layers = vec![video_layer, early_layer, late_layer];

        let selected = select_all(&project);
        assert_eq!(vec!["x", "early", "late"], selected);
        let cut = split_targets(&project, &selected, 6_000_000);
        assert_eq!(vec!["x", "early", "late"], cut);

        let split = SplitClips::new(cut.clone(), 6_000_000)
            .apply(&project)
            .unwrap();
        // "late"'s left part had no words (its only word is after the cut) and went; "early"'s
        // right part had no words (its only word is before the cut) and went instead.
        assert!(split.find_clip("late").is_none());
        assert!(split.find_clip("early").is_some());

        let x_right = right_part(&split, "x", 6_000_000).expect("x's right part");
        let after = selection_after_split(&split, &selected, &cut, 6_000_000);
        assert_eq!(vec![x_right, "early".to_string()], after);
    }

    /// Three layers, L3 locked: "a" 0 to 2 s, "b" 3 to 5 s and "v" 6 to 8 s on L1; "s" 0.5 to
    /// 1.5 s, linked to "v", and "c" 1.6 to 4 s on L2.
    fn three_clips() -> Project {
        let clip = |id: &str, start_us: i64, end_us: i64| {
            Arc::new(Clip::new(id, ClipType::Video, start_us, end_us - start_us))
        };
        let mut l1 = clipra_model::Layer::new("l1");
        l1.clips = vec![
            clip("a", 0, 2_000_000),
            clip("b", 3_000_000, 5_000_000),
            clip("v", 6_000_000, 8_000_000),
        ];
        let mut l2 = clipra_model::Layer::new("l2");
        l2.clips = vec![
            clip("s", 500_000, 1_500_000),
            clip("c", 1_600_000, 4_000_000),
        ];
        let mut l3 = clipra_model::Layer::new("l3");
        l3.locked = true;
        l3.clips = vec![clip("locked", 0, 9_000_000)];
        let mut project = Project::new("p", "Selection");
        project.layers = vec![l1, l2, l3];
        project.links = vec![Arc::new(clipra_model::LinkGroup {
            id: "g".into(),
            clip_ids: vec!["v".into(), "s".into()],
        })];
        project
    }

    /// #261: Ctrl or Shift with a click puts a clip first in the selection, so the inspector
    /// shows it, or takes it out.
    #[test]
    fn a_toggle_puts_the_clip_first_or_takes_it_out() {
        let ids = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(ids(&["b", "a"]), toggled(&ids(&["a"]), "b"));
        assert_eq!(ids(&["a", "c"]), toggled(&ids(&["a", "b", "c"]), "b"));
        assert!(toggled(&ids(&["a"]), "a").is_empty());
        assert_eq!(ids(&["a"]), toggled(&[], "a"));
    }

    /// #261: a rectangle takes the clips it touches on the layers it spans, layer by layer, and
    /// never those on a locked layer; one with no width takes what is under its line.
    #[test]
    fn a_rectangle_takes_the_clips_it_touches() {
        let project = three_clips();
        assert_eq!(
            vec!["b", "c"],
            clips_in(&project, 2_500_000, 3_500_000, 0, 2)
        );
        assert_eq!(
            vec!["a", "b", "s", "c"],
            clips_in(&project, 1_000_000, 3_000_001, 0, 1)
        );
        // An edge that only meets a clip's end does not touch it.
        assert_eq!(vec!["b"], clips_in(&project, 2_000_000, 3_500_000, 0, 0));
        assert_eq!(vec!["c"], clips_in(&project, 2_000_000, 2_000_000, 1, 1));
        assert!(clips_in(&project, 0, 9_000_000, 2, 2).is_empty(), "locked");
        assert!(
            clips_in(&project, 0, 9_000_000, 1, 0).is_empty(),
            "no layer"
        );
    }

    /// #261: a selection moves as one, so it stops where its earliest clip, or what is linked to
    /// it, would start before 0, and where its lowest clip would go below L1.
    #[test]
    fn a_selection_reaches_as_far_as_its_earliest_and_lowest_clip() {
        let project = three_clips();
        let ids = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!((1_600_000, 0), selection_reach(&project, &ids(&["c", "b"])));
        assert_eq!((1_600_000, 1), selection_reach(&project, &ids(&["c"])));
        // "v" takes "s" along, which starts at 0.5 s.
        assert_eq!((500_000, 0), selection_reach(&project, &ids(&["v", "c"])));
        assert_eq!((0, 0), selection_reach(&project, &[]));
    }
}
