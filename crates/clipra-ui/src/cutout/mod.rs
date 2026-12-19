//! The Cutout panel (#50, #51, spec section 14; mobile `CutoutViewModel` and `CutoutScreen`):
//! Remove background (AI) finds the people in every frame of a video or photo clip on this
//! machine, and shows the layer below, a blur of the clip, nothing or a colour behind them;
//! Chroma key keys a colour out instead, picked from the clip's own picture. The panel takes
//! the inspector's place while it is open; the result shows live on the preview.
//!
//! Opening the panel cuts the people out, and their masks are made in the background
//! ([`Cutouts`]), once per media; the clip shows whole until they are there. A chroma key needs
//! no masks: switching to it stops the search unless another clip of the media still cuts its
//! people out, and switching back starts it again (#240). Without ONNX Runtime the search says
//! so instead of running for ever.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::cache;
use clipra_engine::cutouts::{CutoutFailure, Cutouts};
use clipra_engine::import::uri_path;
use clipra_engine::jobs::Priority;
use clipra_engine::render::CutoutMasks;
use clipra_ml::onnx::ModelOptions;
use clipra_ml::vision::DEFAULT_DEVICE;
use clipra_model::cutout_math::CutoutMath;
use clipra_model::{
    Behind, ChromaKey, Clip, Cutout, MediaAsset, MediaKind, Project, SetCutout, TextColors,
};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::app::{Ui, post};
use crate::editor::{EditorVm, with_editor};
use crate::masks::tool_clip;
use crate::tr::{tr, trf};
use crate::{CutoutPanelView, CutoutSlider, CutoutState, EditorMessage};

/// The clip's picture is read no larger than this (mobile `FRAME_SIDE`).
const FRAME_SIDE: u32 = 720;
/// The eyedropper averages a square this many pixels out from the click (mobile
/// `PICK_RADIUS`).
const PICK_RADIUS: i32 = 3;
/// How often the search for people is looked at.
const TICK: Duration = Duration::from_millis(250);

/// The colours that can go behind the person, in the panel's order (mobile `SWATCHES`).
pub(crate) const SWATCHES: [i64; 6] = [
    TextColors::GREEN,
    TextColors::BLUE,
    TextColors::BLACK,
    TextColors::WHITE,
    TextColors::YELLOW,
    TextColors::RED,
];

/// What can show behind the subject, in the panel's order.
const BEHIND: [Behind; 4] = [
    Behind::LayerBelow,
    Behind::Blur,
    Behind::Clear,
    Behind::Color,
];

thread_local! {
    /// The person masks of every project, made in the background on the app's jobs.
    static CUTOUTS: OnceCell<Arc<Cutouts>> = const { OnceCell::new() };
}

/// The app's person masks, kept in its media cache.
pub(crate) fn cutouts(ui: &Rc<Ui>) -> Arc<Cutouts> {
    CUTOUTS.with(|c| {
        c.get_or_init(|| {
            Arc::new(Cutouts::new(
                ui.ctx.cache.clone(),
                ModelOptions::new(DEFAULT_DEVICE),
            ))
        })
        .clone()
    })
}

/// Where finding the people in a clip stands (#50; mobile `PersonSearch`, with why it can't on
/// this machine).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PersonSearch {
    /// The masks are being made: how far along, 0 to 1.
    Finding(f32),
    Found,
    NotFound,
    /// ONNX Runtime is not there: nobody can be found on this machine.
    Unavailable,
    /// The clip could not be read, or the model failed.
    Failed,
}

/// The search for the people of a clip's media: from its job's `progress`, whether its masks
/// `found` anyone once they are made, and why the last try failed.
pub(crate) fn person_search(
    has_media: bool,
    progress: Option<f32>,
    found: Option<bool>,
    failure: Option<CutoutFailure>,
) -> PersonSearch {
    if !has_media {
        return PersonSearch::NotFound;
    }
    if let Some(done) = progress {
        return PersonSearch::Finding(done);
    }
    match (found, failure) {
        (Some(true), _) => PersonSearch::Found,
        (Some(false), _) => PersonSearch::NotFound,
        (None, Some(CutoutFailure::Unavailable)) => PersonSearch::Unavailable,
        (None, Some(CutoutFailure::Failed)) => PersonSearch::Failed,
        (None, None) => PersonSearch::Finding(0.0),
    }
}

/// "Person found" over the preview, how far the search is, or "Keyed" (`None`) for a chroma
/// key (mobile `SearchChip`).
pub(crate) fn search_text(search: Option<PersonSearch>) -> String {
    match search {
        None => tr("Keyed"),
        Some(PersonSearch::Finding(done)) => {
            trf("Finding people {}%", &[&((done * 100.0).round() as i32)])
        }
        Some(PersonSearch::Found) => tr("Person found"),
        Some(PersonSearch::NotFound) => tr("No person found"),
        Some(PersonSearch::Unavailable) => tr("AI cutout unavailable"),
        Some(PersonSearch::Failed) => tr("Couldn't find people"),
    }
}

/// What the note under the person cutout's sliders says, and whether it warns.
pub(crate) fn person_note(search: PersonSearch) -> (String, bool) {
    match search {
        PersonSearch::Unavailable => (
            tr(
                "Finding people needs ONNX Runtime, which this copy of Clipra doesn't have. Chroma key works without it.",
            ),
            true,
        ),
        PersonSearch::Failed => (tr("Couldn't read this clip to find people in it."), true),
        _ => (
            tr("Finds people on this computer, frame by frame. No green screen needed."),
            false,
        ),
    }
}

/// "sunset.mp4 · L3 · AI person cutout", or "· chroma key".
pub(crate) fn subtitle(name: &str, layer: usize, chroma: bool) -> String {
    if chroma {
        trf("{} · L{} · chroma key", &[&name, &(layer + 1)])
    } else {
        trf("{} · L{} · AI person cutout", &[&name, &(layer + 1)])
    }
}

/// What switching between the person cutout and a chroma key does to the search for people
/// (#240).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchChange {
    Start,
    Stop,
    Keep,
}

/// Switching `clip` to a chroma key (`chroma`) stops the search unless another clip of its
/// media cuts out its people; switching back starts it again (mobile `setChroma`).
pub(crate) fn search_change(project: &Project, clip: &Clip, chroma: bool) -> SearchChange {
    if !chroma {
        return SearchChange::Start;
    }
    let Some(media) = clip.source.as_ref().map(|s| s.media_id.as_str()) else {
        return SearchChange::Keep;
    };
    let others = project.layers.iter().flat_map(|l| &l.clips).any(|other| {
        other.id != clip.id
            && other.source.as_ref().is_some_and(|s| s.media_id == media)
            && other.cutout.as_ref().is_some_and(|c| c.key.is_none())
    });
    if others {
        SearchChange::Keep
    } else {
        SearchChange::Stop
    }
}

/// The clip's own picture at the playhead, RGBA, for the chroma key's Original and eyedropper.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Original {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Original {
    /// Its pixels as ARGB, as [`CutoutMath::guess_key`] reads them.
    fn argb(&self) -> Vec<i32> {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                (0xFF00_0000u32 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32) as i32
            })
            .collect()
    }

    /// The key colour at (`x`, `y`) (0 to 1 across and down), averaged over a few pixels so
    /// noise doesn't pick it (mobile `pickAt`).
    pub fn pick(&self, x: f32, y: f32) -> Option<i64> {
        let (w, h) = (self.width as i32, self.height as i32);
        if w == 0 || h == 0 {
            return None;
        }
        let cx = ((x * w as f32) as i32).clamp(0, w - 1);
        let cy = ((y * h as f32) as i32).clamp(0, h - 1);
        let (mut r, mut g, mut b, mut n) = (0i64, 0i64, 0i64, 0i64);
        for py in cy - PICK_RADIUS..=cy + PICK_RADIUS {
            for px in cx - PICK_RADIUS..=cx + PICK_RADIUS {
                if !(0..w).contains(&px) || !(0..h).contains(&py) {
                    continue;
                }
                let i = ((py * w + px) * 4) as usize;
                r += self.rgba[i] as i64;
                g += self.rgba[i + 1] as i64;
                b += self.rgba[i + 2] as i64;
                n += 1;
            }
        }
        Some(0xFF00_0000 | (r / n) << 16 | (g / n) << 8 | (b / n))
    }

    /// The strongest colour round the picture's edges, the key a chroma key starts from.
    pub fn guess_key(&self) -> Option<i64> {
        CutoutMath::guess_key(&self.argb(), self.width as i32, self.height as i32)
    }
}

/// The Cutout panel's state while a project is open.
pub(crate) struct CutoutVm {
    /// The clip the panel shows; `None` while it is closed.
    clip: Option<String>,
    /// The clip's picture where the playhead was when the panel opened, and what it shows.
    original: Option<(String, Arc<Original>)>,
    /// The cutout a slider is making, drawn instead of the clip's own until it lands.
    live: Option<Cutout>,
    /// Media whose people are being looked for, to show the cutout once the masks are there.
    searching: HashSet<String>,
    /// Whether the made masks of a media found anyone.
    found: HashMap<String, bool>,
    _tick: slint::Timer,
}

impl CutoutVm {
    pub(crate) fn new(ui: &Rc<Ui>) -> Self {
        let tick = slint::Timer::default();
        tick.start(slint::TimerMode::Repeated, TICK, || {
            with_editor(|e, ui| e.cutout_tick(ui));
        });
        let state = ui.window.global::<CutoutState>();
        state.set_open(false);
        state.set_picking(false);
        state.set_has_original(false);
        state.set_original(Image::default());
        Self {
            clip: None,
            original: None,
            live: None,
            searching: HashSet::new(),
            found: HashMap::new(),
            _tick: tick,
        }
    }
}

fn asset_of<'p>(project: &'p Project, clip: &Clip) -> Option<&'p MediaAsset> {
    clip.source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id))
}

/// Clips the Cutout panel opens on: videos and photos, with a picture of their own.
pub(crate) fn takes_cutout(clip: &Clip) -> bool {
    clip.takes_filters() && clip.source.is_some()
}

/// An ARGB colour as Slint's.
fn color(argb: i64) -> slint::Color {
    slint::Color::from_argb_encoded(argb as u32)
}

impl EditorVm {
    fn cutout_clip(&self) -> Option<Clip> {
        let id = self.cutout.clip.as_ref()?;
        self.project().find_clip(id).map(|(_, c)| c.clone())
    }

    /// The cutout the panel shows: the one a slider is making, else the clip's (mobile
    /// `CutoutUiState.cutout`).
    fn shown_cutout(&self, clip: &Clip) -> Cutout {
        self.cutout
            .live
            .clone()
            .or_else(|| clip.cutout.clone())
            .unwrap_or_default()
    }

    /// Where the search for the people of `clip`'s media stands.
    fn search_of(&mut self, ui: &Rc<Ui>, project: &Project, clip: &Clip) -> PersonSearch {
        let Some(asset) = asset_of(project, clip) else {
            return person_search(false, None, None, None);
        };
        let cutouts = cutouts(ui);
        let found = match self.cutout.found.get(&asset.id) {
            Some(&found) => Some(found),
            None => {
                let found = cutouts.masks(&asset.id).map(|m| m.found());
                if let Some(found) = found {
                    self.cutout.found.insert(asset.id.clone(), found);
                }
                found
            }
        };
        person_search(
            true,
            cutouts.progress().get(&asset.id).copied(),
            found,
            cutouts.failure(&asset.id),
        )
    }

    /// Makes the masks of `asset` in the background unless they are there or being made.
    fn request_masks(&mut self, ui: &Rc<Ui>, asset: &MediaAsset) {
        let path = uri_path(&asset.uri).unwrap_or_default();
        cutouts(ui).request(&ui.ctx.jobs, asset, path);
        self.cutout.searching.insert(asset.id.clone());
    }

    /// Opens the Cutout panel (Cutout in the clip's menu and the Clip tab) on the selected
    /// video or photo, or the one at the playhead. Opening it cuts the people out, and their
    /// masks are made in the background (mobile `CutoutViewModel`).
    pub(crate) fn open_cutout(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let selected = self.selected();
        let Some(clip) = tool_clip(&project, selected.as_deref(), self.playhead(), takes_cutout)
        else {
            self.say(ui, EditorMessage::NeedsPicture);
            return;
        };
        self.close_masks(ui);
        self.pause();
        if !clip.contains(self.playhead()) {
            self.seek(clip.start_us);
        }
        if clip.cutout.is_none() {
            self.edit(ui, SetCutout::new(clip.id.clone(), Some(Cutout::default())));
        }
        let project = self.project();
        if let Some(asset) = asset_of(&project, &clip).cloned() {
            let keyed = project
                .find_clip(&clip.id)
                .and_then(|(_, c)| c.cutout.as_ref())
                .is_some_and(|c| c.key.is_some());
            if !keyed {
                self.request_masks(ui, &asset);
            }
            self.read_original(ui, &clip, &asset);
        }
        self.cutout.clip = Some(clip.id.clone());
        self.cutout.live = None;
        let state = ui.window.global::<CutoutState>();
        state.set_picking(false);
        state.set_open(true);
        self.select(ui, clip.id);
    }

    /// Closes the Cutout panel: Done, Remove cutout, another clip, another panel.
    pub(crate) fn close_cutout(&mut self, ui: &Rc<Ui>) {
        if self.cutout.clip.take().is_none() {
            return;
        }
        if self.cutout.live.take().is_some() {
            self.clear_live();
        }
        let state = ui.window.global::<CutoutState>();
        state.set_open(false);
        state.set_picking(false);
    }

    /// Reads the clip's picture where the playhead is (from the proxy when there is one), for
    /// the chroma key's Original and eyedropper (mobile `frame`).
    fn read_original(&mut self, ui: &Rc<Ui>, clip: &Clip, asset: &MediaAsset) {
        let media_us = match asset.kind {
            MediaKind::Photo => 0,
            _ => {
                let at = self.playhead().clamp(clip.start_us, clip.end_us() - 1) - clip.start_us;
                clip.media_time_at(at).unwrap_or(0)
            }
        };
        let key = format!("{}@{media_us}", asset.id);
        if self
            .cutout
            .original
            .as_ref()
            .is_some_and(|(k, _)| *k == key)
        {
            self.show_original(ui);
            return;
        }
        self.cutout.original = None;
        self.show_original(ui);
        let proxy = ui.ctx.cache.proxy(&asset.id);
        let path = if proxy.is_file() {
            Some(proxy)
        } else {
            uri_path(&asset.uri).filter(|p| p.is_file())
        };
        let Some(path) = path else {
            return;
        };
        ui.ctx
            .jobs
            .add(format!("original {key}"), Priority::Visible, move || {
                let picture = cache::still(&path, media_us, FRAME_SIDE)
                    .map_err(|e| log::warn!("no picture of {}: {e}", path.display()))
                    .ok()
                    .map(|image| Original {
                        width: image.width,
                        height: image.height,
                        rgba: image.pixels,
                    });
                post(move |_| {
                    with_editor(|e, ui| {
                        if let Some(picture) = picture {
                            e.cutout.original = Some((key, Arc::new(picture)));
                            e.show_original(ui);
                        }
                    })
                });
            });
    }

    fn show_original(&self, ui: &Rc<Ui>) {
        let state = ui.window.global::<CutoutState>();
        match &self.cutout.original {
            Some((_, picture))
                if picture.rgba.len() == (picture.width * picture.height * 4) as usize =>
            {
                state.set_original(Image::from_rgba8(
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        &picture.rgba,
                        picture.width,
                        picture.height,
                    ),
                ));
                state.set_has_original(true);
            }
            _ => {
                state.set_has_original(false);
                state.set_picking(false);
            }
        }
    }

    /// Asks for the masks every person cutout needs (mobile `requestAll`), and fills the panel
    /// when it is open; another clip selected, or the clip gone, closes it. Called with every
    /// refresh of the editor.
    pub(crate) fn refresh_cutout(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let cutouts = cutouts(ui);
        cutouts.request_all(&ui.ctx.jobs, &project);
        for clip in project.layers.iter().flat_map(|l| &l.clips) {
            if clip.cutout.as_ref().is_none_or(|c| c.key.is_some()) {
                continue;
            }
            if let Some(asset) = asset_of(&project, clip)
                && !ui.ctx.cache.cutout(&asset.id).exists()
                && cutouts.failure(&asset.id).is_none()
            {
                self.cutout.searching.insert(asset.id.clone());
            }
        }

        let Some(id) = self.cutout.clip.clone() else {
            return;
        };
        let clip = self.cutout_clip().filter(takes_cutout);
        let Some(clip) = clip.filter(|_| self.selected().as_deref() == Some(id.as_str())) else {
            self.close_cutout(ui);
            return;
        };
        let cutout = self.shown_cutout(&clip);
        let search = self.search_of(ui, &project, &clip);
        let layer = project
            .layers
            .iter()
            .position(|l| l.clips.iter().any(|c| c.id == clip.id))
            .unwrap_or(0);
        let name = asset_of(&project, &clip).map_or(String::new(), |a| a.display_name.clone());
        let key = cutout.key.unwrap_or_default();
        let (note, note_warn) = person_note(search);
        let state = ui.window.global::<CutoutState>();
        if cutout.key.is_none() {
            state.set_picking(false);
        }
        state.set_panel(CutoutPanelView {
            subtitle: subtitle(&name, layer, cutout.key.is_some()).into(),
            chroma: cutout.key.is_some(),
            search: search_text(cutout.key.is_none().then_some(search)).into(),
            search_dim: cutout.key.is_none()
                && matches!(
                    search,
                    PersonSearch::NotFound | PersonSearch::Unavailable | PersonSearch::Failed
                ),
            behind: BEHIND.iter().position(|&b| b == cutout.behind).unwrap_or(0) as i32,
            swatch: SWATCHES
                .iter()
                .position(|&c| c == cutout.color)
                .map_or(-1, |i| i as i32),
            edge: cutout.edge_refine,
            hair: cutout.hair_detail,
            note: note.into(),
            note_warn,
            key_color: color(key.color),
            key_hex: format!("#{:06X}", key.color & 0xFF_FFFF).into(),
            similarity: key.similarity,
            smoothness: key.smoothness,
            spill: key.spill,
        });
    }

    /// Shows the person cutout once its masks are there, and how far the search is.
    fn cutout_tick(&mut self, ui: &Rc<Ui>) {
        if self.cutout.searching.is_empty() {
            return;
        }
        let cutouts = cutouts(ui);
        let working = cutouts.progress();
        let done: Vec<String> = self
            .cutout
            .searching
            .iter()
            .filter(|id| !working.contains_key(*id))
            .filter(|id| ui.ctx.cache.cutout(id).exists() || cutouts.failure(id).is_some())
            .cloned()
            .collect();
        for id in &done {
            self.cutout.searching.remove(id);
        }
        if !done.is_empty() {
            // The render timeline opens the masks again.
            self.changed(ui);
        } else if self.cutout.clip.is_some() {
            self.refresh_cutout(ui);
        }
    }

    // Edits.

    /// Commits `cutout`: a slider let go, or an option picked (mobile `set`).
    fn set_cutout(&mut self, ui: &Rc<Ui>, cutout: Cutout) {
        let Some(clip) = self.cutout_clip() else {
            return;
        };
        if clip.cutout.as_ref() != Some(&cutout) {
            self.edit(ui, SetCutout::new(clip.id, Some(cutout)));
        }
        self.refresh_cutout(ui);
    }

    /// Switches between the person cutout and a chroma key (#51); the key starts from the
    /// strongest colour round the picture's edges, or a studio green (mobile `setChroma`).
    fn set_chroma(&mut self, ui: &Rc<Ui>, on: bool) {
        let Some(clip) = self.cutout_clip() else {
            return;
        };
        let cutout = self.shown_cutout(&clip);
        if on == cutout.key.is_some() {
            return;
        }
        let project = self.project();
        let change = search_change(&project, &clip, on);
        let asset = asset_of(&project, &clip).cloned();
        if on {
            let guess = self
                .cutout
                .original
                .as_ref()
                .and_then(|(_, picture)| picture.guess_key());
            let key = ChromaKey {
                color: guess.unwrap_or(ChromaKey::DEFAULT_COLOR),
                ..ChromaKey::default()
            };
            self.set_cutout(
                ui,
                Cutout {
                    key: Some(key),
                    ..cutout
                },
            );
        } else {
            self.set_cutout(
                ui,
                Cutout {
                    key: None,
                    ..cutout
                },
            );
        }
        if let Some(asset) = asset {
            match change {
                SearchChange::Start => self.request_masks(ui, &asset),
                SearchChange::Stop => {
                    cutouts(ui).cancel(&asset.id);
                    self.cutout.searching.remove(&asset.id);
                }
                SearchChange::Keep => {}
            }
        }
        self.refresh_cutout(ui);
    }

    fn cutout_behind_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let (Some(clip), Some(&behind)) = (
            self.cutout_clip(),
            usize::try_from(index).ok().and_then(|i| BEHIND.get(i)),
        ) else {
            return;
        };
        let cutout = self.shown_cutout(&clip);
        self.set_cutout(ui, Cutout { behind, ..cutout });
    }

    fn cutout_swatch_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let (Some(clip), Some(&color)) = (
            self.cutout_clip(),
            usize::try_from(index).ok().and_then(|i| SWATCHES.get(i)),
        ) else {
            return;
        };
        let cutout = self.shown_cutout(&clip);
        self.set_cutout(ui, Cutout { color, ..cutout });
    }

    /// `cutout` with `slider` at `value`.
    fn slid(cutout: Cutout, slider: CutoutSlider, value: f32) -> Cutout {
        let key = cutout.key.unwrap_or_default();
        match slider {
            CutoutSlider::Edge => Cutout {
                edge_refine: value,
                ..cutout
            },
            CutoutSlider::Hair => Cutout {
                hair_detail: value,
                ..cutout
            },
            CutoutSlider::Similarity => Cutout {
                key: Some(ChromaKey {
                    similarity: value,
                    ..key
                }),
                ..cutout
            },
            CutoutSlider::Smoothness => Cutout {
                key: Some(ChromaKey {
                    smoothness: value,
                    ..key
                }),
                ..cutout
            },
            CutoutSlider::Spill => Cutout {
                key: Some(ChromaKey {
                    spill: value,
                    ..key
                }),
                ..cutout
            },
        }
    }

    /// A slider moving: shown at once on the preview, not yet an edit.
    fn cutout_slider_moved(&mut self, slider: CutoutSlider, value: f32) {
        let Some(clip) = self.cutout_clip() else {
            return;
        };
        let cutout = Self::slid(self.shown_cutout(&clip), slider, value);
        self.cutout.live = Some(cutout.clone());
        self.set_live(|l| l.set_cutout(&clip.id, Some(cutout)));
    }

    fn cutout_slider_released(&mut self, ui: &Rc<Ui>, slider: CutoutSlider, value: f32) {
        let Some(clip) = self.cutout_clip() else {
            return;
        };
        let base = self
            .cutout
            .live
            .take()
            .or_else(|| clip.cutout.clone())
            .unwrap_or_default();
        self.clear_live();
        self.set_cutout(ui, Self::slid(base, slider, value.clamp(0.0, 1.0)));
    }

    /// The eyedropper: the colour at (`x`, `y`) of the clip's Original becomes the key.
    fn cutout_picked(&mut self, ui: &Rc<Ui>, x: f32, y: f32) {
        let Some(clip) = self.cutout_clip() else {
            return;
        };
        let Some(color) = self
            .cutout
            .original
            .as_ref()
            .and_then(|(_, picture)| picture.pick(x, y))
        else {
            return;
        };
        let cutout = self.shown_cutout(&clip);
        let Some(key) = cutout.key else {
            return;
        };
        self.set_cutout(
            ui,
            Cutout {
                key: Some(ChromaKey { color, ..key }),
                ..cutout
            },
        );
    }

    /// Takes the cutout away, leaving the whole picture, and closes the panel (mobile
    /// `remove`).
    fn remove_cutout(&mut self, ui: &Rc<Ui>) {
        if let Some(clip) = self.cutout_clip()
            && clip.cutout.is_some()
        {
            self.close_cutout(ui);
            self.edit(ui, SetCutout::new(clip.id, None));
        } else {
            self.close_cutout(ui);
        }
        self.refresh(ui);
    }
}

/// Connects the panel's callbacks.
pub(crate) fn bind(ui: &Rc<Ui>) {
    let s = ui.window.global::<CutoutState>();
    s.on_open_requested(|| with_editor(|e, ui| e.open_cutout(ui)));
    s.on_done(|| {
        with_editor(|e, ui| {
            e.close_cutout(ui);
            e.refresh(ui);
        })
    });
    s.on_mode_picked(|i| with_editor(|e, ui| e.set_chroma(ui, i == 1)));
    s.on_behind_picked(|i| with_editor(|e, ui| e.cutout_behind_picked(ui, i)));
    s.on_swatch_picked(|i| with_editor(|e, ui| e.cutout_swatch_picked(ui, i)));
    s.on_slider_moved(|slider, v| with_editor(|e, _| e.cutout_slider_moved(slider, v)));
    s.on_slider_released(|slider, v| with_editor(|e, ui| e.cutout_slider_released(ui, slider, v)));
    s.on_picked(|x, y| with_editor(|e, ui| e.cutout_picked(ui, x, y)));
    s.on_remove(|| with_editor(|e, ui| e.remove_cutout(ui)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{ClipType, Layer, MediaRef, shared};

    /// The issue's 12 s green-screen take (mobile `CutoutViewModelTest`).
    fn take(id: &str, start_us: i64, cutout: Option<Cutout>) -> Clip {
        let mut clip = Clip::new(id, ClipType::Video, start_us, 12_000_000);
        clip.source = Some(MediaRef::new("studio", 0, 12_000_000));
        clip.cutout = cutout;
        clip
    }

    fn green(clips: Vec<Clip>) -> Project {
        let mut project = Project::new("green", "Green screen");
        let mut studio = MediaAsset::new("studio", "content://media/studio", MediaKind::Video);
        studio.display_name = "studio.mp4".into();
        studio.duration_us = 12_000_000;
        studio.width = 1920;
        studio.height = 1080;
        project.media = vec![studio];
        let mut layer = Layer::new("L1");
        layer.clips = shared(clips);
        project.layers = vec![layer];
        project
    }

    #[test]
    fn chroma_key_stops_the_search_and_remove_background_starts_it_again() {
        let project = green(vec![take("take", 0, Some(Cutout::default()))]);
        let clip = project.layers[0].clips[0].clone();
        assert_eq!(SearchChange::Stop, search_change(&project, &clip, true));
        assert_eq!(SearchChange::Start, search_change(&project, &clip, false));
    }

    #[test]
    fn the_search_goes_on_while_another_clip_of_the_media_cuts_out_its_people() {
        let project = green(vec![
            take("take", 0, Some(Cutout::default())),
            take("take-2", 12_000_000, Some(Cutout::default())),
        ]);
        let clip = project.layers[0].clips[0].clone();
        assert_eq!(SearchChange::Keep, search_change(&project, &clip, true));
    }

    #[test]
    fn another_clip_of_the_media_keyed_needs_no_search() {
        let keyed = Cutout {
            key: Some(ChromaKey::default()),
            ..Cutout::default()
        };
        let project = green(vec![
            take("take", 0, Some(Cutout::default())),
            take("take-2", 12_000_000, Some(keyed)),
        ]);
        let clip = project.layers[0].clips[0].clone();
        assert_eq!(SearchChange::Stop, search_change(&project, &clip, true));
    }

    /// Mobile `CutoutScreenTest`: the chip over the preview and the subtitle.
    #[test]
    fn the_search_shows_over_the_preview() {
        assert_eq!("Person found", search_text(Some(PersonSearch::Found)));
        assert_eq!(
            "Finding people 40%",
            search_text(Some(PersonSearch::Finding(0.4)))
        );
        assert_eq!("No person found", search_text(Some(PersonSearch::NotFound)));
        assert_eq!("Keyed", search_text(None));
        assert_eq!(
            "sunset.mp4 · L3 · AI person cutout",
            subtitle("sunset.mp4", 2, false)
        );
        assert_eq!(
            "sunset.mp4 · L3 · chroma key",
            subtitle("sunset.mp4", 2, true)
        );
    }

    /// Without ONNX Runtime the search says so instead of running for ever.
    #[test]
    fn where_the_search_stands() {
        assert_eq!(
            PersonSearch::NotFound,
            person_search(false, Some(0.5), None, None)
        );
        assert_eq!(
            PersonSearch::Finding(0.5),
            person_search(true, Some(0.5), None, None)
        );
        assert_eq!(
            PersonSearch::Found,
            person_search(true, None, Some(true), None)
        );
        assert_eq!(
            PersonSearch::NotFound,
            person_search(true, None, Some(false), None)
        );
        assert_eq!(
            PersonSearch::Unavailable,
            person_search(true, None, None, Some(CutoutFailure::Unavailable))
        );
        assert_eq!(
            PersonSearch::Failed,
            person_search(true, None, None, Some(CutoutFailure::Failed))
        );
        assert_eq!(
            PersonSearch::Finding(0.0),
            person_search(true, None, None, None)
        );
        let (note, warn) = person_note(PersonSearch::Unavailable);
        assert!(warn && note.contains("ONNX Runtime"), "{note}");
        assert!(!person_note(PersonSearch::Found).1);
        assert_eq!(
            "AI cutout unavailable",
            search_text(Some(PersonSearch::Unavailable))
        );
    }

    /// A studio take: a green screen with a person-coloured block in the middle (mobile
    /// `CutoutScreenTest.studio`).
    fn studio() -> Original {
        let (width, height) = (90u32, 160u32);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let person = (30..60).contains(&x) && y >= 50;
                rgba.extend_from_slice(if person {
                    &[200, 140, 105, 255]
                } else {
                    &[59, 179, 74, 255]
                });
            }
        }
        Original {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn the_eyedropper_picks_from_the_original() {
        let picture = studio();
        // The middle is the person; the corner the screen.
        assert_eq!(Some(0xFFC88C69), picture.pick(0.5, 0.5));
        assert_eq!(Some(0xFF3BB34A), picture.pick(0.0, 0.0));
        // Half on the person, half on the screen: the average.
        let edge = picture.pick(30.0 / 90.0, 0.8).unwrap();
        assert_eq!(0xFF, edge >> 24);
        assert!((edge >> 16 & 0xFF) > 59 && (edge >> 16 & 0xFF) < 200);
        // The key starts from the screen round the edges.
        assert_eq!(Some(0xFF3BB34A), picture.guess_key());
    }

    #[test]
    fn a_slider_changes_its_own_value() {
        let cutout = Cutout::default();
        assert_eq!(
            0.2,
            EditorVm::slid(cutout.clone(), CutoutSlider::Edge, 0.2).edge_refine
        );
        let keyed = EditorVm::slid(cutout, CutoutSlider::Spill, 0.3);
        assert_eq!(0.3, keyed.key.unwrap().spill);
        assert_eq!(ChromaKey::DEFAULT_SIMILARITY, keyed.key.unwrap().similarity);
    }

    #[test]
    fn swatches_and_behind_options_follow_the_board() {
        assert_eq!(TextColors::GREEN, SWATCHES[0]);
        assert_eq!(TextColors::RED, SWATCHES[5]);
        assert_eq!(Behind::Clear, BEHIND[2]);
    }
}
