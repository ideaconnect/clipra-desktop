//! The library panels beside the media library (spec sections 6, 7, 10 and 11; mobile
//! `TabletPanels`): Text, Effects, Transitions and Audio on the tool rail, the voiceover, and the
//! inspectors they bring for what they edit (the Text inspector, the effect stack, a cut's
//! transition).
//!
//! The panels work on the editor's project, selection and playhead through `EditorVm`; each
//! submodule adds an `impl EditorVm` block for its panel.

mod audio;
mod effects;
mod text;
mod transitions;

pub(crate) use effects::filter_name;

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use clipra_engine::tiles::Tile;
use clipra_model::{Clip, ClipType, MediaAsset, Project};
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use crate::app::{Ui, with_ui};
use crate::editor::{EditorVm, with_editor};
use crate::tr::{locale, tr};
use crate::{
    EditorTool, EffectView, LibraryInspector, LibraryState, SoundView, TemplateView, TileView,
};

/// Sets of tiles kept in memory, the most recently made last (a set of filter tiles is about
/// 1.7 MB).
const TILE_SETS: usize = 16;

/// How often the panels look at what moves on its own: the voiceover's meter, the cut at the
/// playhead (mobile `METER_INTERVAL_MS`).
const TICK: Duration = Duration::from_millis(50);

/// The panels' lists on screen, kept so a refresh updates rows in place.
struct Models {
    templates: Rc<VecModel<TemplateView>>,
    text_effects: Rc<VecModel<TileView>>,
    fonts: Rc<VecModel<SharedString>>,
    filters: Rc<VecModel<TileView>>,
    effects: Rc<VecModel<EffectView>>,
    addable_looks: Rc<VecModel<SharedString>>,
    addable_stylized: Rc<VecModel<SharedString>>,
    transitions: Rc<VecModel<TileView>>,
    sounds: Rc<VecModel<SoundView>>,
    input_devices: Rc<VecModel<SharedString>>,
    levels: Rc<VecModel<f32>>,
}

impl Models {
    fn bind(state: &LibraryState<'_>) -> Self {
        fn list<T: Clone + 'static>() -> Rc<VecModel<T>> {
            Rc::new(VecModel::default())
        }
        let models = Self {
            templates: list(),
            text_effects: list(),
            fonts: list(),
            filters: list(),
            effects: list(),
            addable_looks: list(),
            addable_stylized: list(),
            transitions: list(),
            sounds: list(),
            input_devices: list(),
            levels: list(),
        };
        state.set_templates(ModelRc::from(models.templates.clone()));
        state.set_text_effects(ModelRc::from(models.text_effects.clone()));
        state.set_fonts(ModelRc::from(models.fonts.clone()));
        state.set_filters(ModelRc::from(models.filters.clone()));
        state.set_effects(ModelRc::from(models.effects.clone()));
        state.set_addable_looks(ModelRc::from(models.addable_looks.clone()));
        state.set_addable_stylized(ModelRc::from(models.addable_stylized.clone()));
        state.set_transitions(ModelRc::from(models.transitions.clone()));
        state.set_sounds(ModelRc::from(models.sounds.clone()));
        state.set_input_devices(ModelRc::from(models.input_devices.clone()));
        state.set_levels(ModelRc::from(models.levels.clone()));
        models
    }
}

/// The library panels' state while a project is open.
pub(crate) struct Library {
    models: Models,
    text: text::TextPanel,
    effects: effects::EffectsPanel,
    transitions: transitions::TransitionsPanel,
    audio: audio::AudioPanel,
    /// Pictures made in the background (picker tiles), by what they show, and the order they
    /// were made in.
    tiles: HashMap<String, Vec<Image>>,
    made: std::collections::VecDeque<String>,
    /// Tiles being made.
    making: std::collections::HashSet<String>,
    _tick: slint::Timer,
}

impl Library {
    pub(crate) fn new(ui: &Rc<Ui>) -> Self {
        let tick = slint::Timer::default();
        tick.start(slint::TimerMode::Repeated, TICK, || {
            with_editor(|e, ui| e.library_tick(ui));
        });
        let state = ui.window.global::<LibraryState>();
        state.set_inspector(LibraryInspector::None);
        state.set_voiceover(crate::VoiceoverStage::Closed);
        state.set_filter_category(0);
        state.set_transition_category(0);
        Self {
            models: Models::bind(&state),
            text: text::TextPanel::new(ui),
            effects: effects::EffectsPanel::default(),
            transitions: transitions::TransitionsPanel::default(),
            audio: audio::AudioPanel::new(ui),
            tiles: HashMap::new(),
            made: Default::default(),
            making: Default::default(),
            _tick: tick,
        }
    }

    /// The tiles made for `key`, or `None` while they are made: asks for them with `make` once.
    fn tiles(
        &mut self,
        ui: &Rc<Ui>,
        key: &str,
        make: impl FnOnce() -> Option<Vec<Tile>> + Send + 'static,
    ) -> Option<Vec<Image>> {
        if let Some(tiles) = self.tiles.get(key) {
            return Some(tiles.clone());
        }
        if self.making.insert(key.to_string()) {
            let job_key = key.to_string();
            ui.ctx.jobs.add(
                format!("tiles {key}"),
                clipra_engine::jobs::Priority::Visible,
                move || {
                    let tiles = make();
                    crate::app::post(move |_| {
                        with_editor(|e, ui| {
                            e.library.making.remove(&job_key);
                            let images = tiles
                                .map(|t| t.iter().map(image_of).collect())
                                .unwrap_or_default();
                            e.library.keep_tiles(job_key, images);
                            e.refresh_library(ui);
                        })
                    });
                },
            );
        }
        None
    }
}

impl Library {
    /// Keeps a set of tiles, letting the oldest go past [`TILE_SETS`].
    fn keep_tiles(&mut self, key: String, images: Vec<Image>) {
        self.made.retain(|k| *k != key);
        self.made.push_back(key.clone());
        self.tiles.insert(key, images);
        while self.made.len() > TILE_SETS {
            if let Some(old) = self.made.pop_front() {
                self.tiles.remove(&old);
            }
        }
    }
}

/// A tile as a picture Slint shows.
fn image_of(tile: &Tile) -> Image {
    if tile.rgba.len() != (tile.width * tile.height * 4) as usize {
        return Image::default();
    }
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &tile.rgba,
        tile.width,
        tile.height,
    ))
}

/// `value` with one decimal, in the interface's language ("3.0", Polish "3,0").
fn tenths(value: f64) -> String {
    let text = format!("{value:.1}");
    if locale() == "pl" {
        text.replace('.', ",")
    } else {
        text
    }
}

/// What a panel calls a clip: its media's file name, "Adjustment clip" for one with no media of
/// its own, or its words (mobile `clipLabel` and the transition's `name`).
pub(crate) fn clip_name(project: &Project, clip: &Clip) -> String {
    if clip.r#type == ClipType::Adjustment {
        return tr("Adjustment clip");
    }
    let asset = clip
        .source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id))
        .filter(|a| !a.display_name.is_empty());
    match (asset, &clip.text) {
        (Some(asset), _) => asset.display_name.clone(),
        (None, Some(text)) => text.text.clone(),
        (None, None) => String::new(),
    }
}

/// The media asset a clip plays, if any.
fn asset_of<'p>(project: &'p Project, clip: &Clip) -> Option<&'p MediaAsset> {
    clip.source
        .as_ref()
        .and_then(|s| project.asset(&s.media_id))
}

impl EditorVm {
    /// The selected clip, if it is in the project.
    fn library_clip(&self) -> Option<Clip> {
        let id = self.selected()?;
        self.project().find_clip(&id).map(|(_, c)| c.clone())
    }

    /// Fills the library panels and picks the inspector (mobile `TabletPanels.inspector`); called
    /// with every refresh of the editor.
    pub(crate) fn refresh_library(&mut self, ui: &Rc<Ui>) {
        let editor = ui.window.global::<crate::EditorState>();
        let state = ui.window.global::<LibraryState>();
        let tool = editor.get_tool();
        let clip = self.library_clip();
        self.follow_text_words(ui, clip.as_ref());
        let cut = (tool == EditorTool::Transitions)
            .then(|| self.target_cut())
            .flatten();
        let inspector = match &clip {
            _ if tool == EditorTool::Captions => LibraryInspector::None,
            _ if cut.is_some() => LibraryInspector::Transition,
            Some(c) if matches!(c.r#type, ClipType::Text | ClipType::TextCard) => {
                LibraryInspector::Text
            }
            Some(c) if tool == EditorTool::Effects && c.takes_filters() => {
                LibraryInspector::EffectStack
            }
            _ => LibraryInspector::None,
        };
        state.set_inspector(inspector);
        match tool {
            EditorTool::Text => self.refresh_text_library(ui, clip.as_ref()),
            EditorTool::Effects => self.refresh_filters(ui, clip.as_ref()),
            EditorTool::Transitions => self.refresh_transitions(ui, cut.as_ref()),
            EditorTool::Audio => self.refresh_sounds(ui),
            _ => {}
        }
        match inspector {
            LibraryInspector::Text => {
                if let Some(c) = &clip {
                    self.refresh_text_inspector(ui, c);
                }
            }
            LibraryInspector::EffectStack => {
                if let Some(c) = &clip {
                    self.refresh_stack(ui, c);
                }
            }
            _ => {}
        }
    }

    /// Every 50 ms: the voiceover's time and meter, and the cut the Transitions panel follows.
    fn library_tick(&mut self, ui: &Rc<Ui>) {
        self.voiceover_tick(ui);
        self.transitions_tick(ui);
    }

    /// A transition on the timeline was clicked: Transitions opens on its cut.
    pub(crate) fn transition_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        self.pin_transition(index);
        ui.window
            .global::<crate::EditorState>()
            .set_tool(EditorTool::Transitions);
        self.refresh_library(ui);
    }
}

/// The editor closes: words still being typed land in their clip, and the voiceover being
/// recorded, if any, is finished and placed (mobile: a voiceover keeps what was recorded when
/// the app goes to the background).
pub(crate) fn closing(editor: &mut EditorVm) {
    with_ui(|ui| {
        editor.commit_words(ui);
        if editor.library.audio.voiceover.is_recording() {
            editor.stop_voiceover(ui, true);
        }
    });
}

/// Connects the library panels' callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let s = ui.window.global::<LibraryState>();
    text::bind(&s);
    effects::bind(&s);
    transitions::bind(&s);
    audio::bind(&s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{Layer, MediaKind, MediaRef};

    #[test]
    fn decimals_follow_the_language() {
        assert_eq!(tenths(3.0), "3.0");
        assert_eq!(tenths(0.6), "0.6");
    }

    #[test]
    fn clips_are_named_by_their_media_or_words() {
        let mut project = Project::new("p", "Lisbon");
        let mut asset = MediaAsset::new("m", "file:///sunset.mp4", MediaKind::Video);
        asset.display_name = "sunset.mp4".into();
        project.media.push(asset);
        let mut video = Clip::new("v", ClipType::Video, 0, 1_000_000);
        video.source = Some(MediaRef::new("m", 0, 1_000_000));
        let mut card = Clip::new("t", ClipType::TextCard, 0, 1_000_000);
        card.text = Some(clipra_model::TextSpec::new("Day two"));
        let adjustment = Clip::new("a", ClipType::Adjustment, 0, 1_000_000);
        project.layers = vec![Layer::new("L1")];
        assert_eq!(clip_name(&project, &video), "sunset.mp4");
        assert_eq!(clip_name(&project, &card), "Day two");
        assert_eq!(clip_name(&project, &adjustment), "Adjustment clip");
    }
}
