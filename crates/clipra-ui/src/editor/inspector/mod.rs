//! The inspector (spec sections 4, 5, 9 and 11; mobile tablet `Inspector.kt` with the Speed,
//! Animate and Layers boards it reuses): the selected clip's tabs, and its handles on the
//! preview (`overlay`).
//!
//! Each change is one undo step. Gestures (a slider dragged, a handle dragged, the mouse wheel
//! on a slider) show on the preview through the player's live edits while they go, and become
//! one edit when they end.
//!
//! With several clips selected (#261) the inspector shows the first, and a change goes to every
//! selected clip with the tab shown (`inspector_targets`, `edit_each`), each from its own values:
//! a volume dragged sets every clip's volume, and leaves their fades as they are. The preview's
//! handles, Crop, the keyframes, the mosaic cell, Auto, Paste to other clips, the before and
//! after split and an imported LUT change the clip shown only.
//!
//! The Text inspector (`library::text`, #314) sends a change of look to every selected text
//! (`texts_of`), and its In and Out to every selected clip with the Animate tab, as that tab does.

mod animate_tab;
mod audio_compare;
mod audio_tab;
mod clip_tab;
mod color_tab;
mod format;
mod overlay;
mod speed_tab;

pub(crate) use animate_tab::lengths as animation_lengths;
pub(crate) use format::parse_number;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use clipra_engine::render::live_edits::LiveEdits;
use clipra_model::{
    AllOf, BlendMode, Clip, ClipType, EditCommand, Effect, HueRange, Point, Project,
};
use slint::{ComponentHandle, SharedString, VecModel};

use super::{EditorVm, find_then, later, with_editor};
use crate::app::{Ui, with_ui};
use crate::lists::keep;
use crate::tr::tr;
use crate::{
    ChoiceView, EditorState, EditorTool, HueRangeView, InspectorSlider, InspectorState,
    InspectorTab, KeyframeMarkView, SegmentItem, TransformOverlayView,
};

use overlay::Viewport;

/// The lists of controls the inspector sends on every refresh, one model each for the
/// inspector's life: a refresh writes its rows into them in place (`keep`), so Slint keeps the
/// controls, and the keyboard stays on the chip or the tab that has it (#212).
#[derive(Default)]
pub(super) struct Lists {
    tabs: Rc<VecModel<SegmentItem>>,
    blends: Rc<VecModel<SharedString>>,
    effects: Rc<VecModel<SharedString>>,
    keyframes: Rc<VecModel<KeyframeMarkView>>,
    hues: Rc<VecModel<HueRangeView>>,
    luts: Rc<VecModel<ChoiceView>>,
    targets: Rc<VecModel<SegmentItem>>,
    constants: Rc<VecModel<SegmentItem>>,
    ramps: Rc<VecModel<ChoiceView>>,
    enter: Rc<VecModel<ChoiceView>>,
    exit: Rc<VecModel<ChoiceView>>,
    r#loop: Rc<VecModel<ChoiceView>>,
}

/// What the inspector keeps between refreshes.
pub(super) struct InspectorVm {
    /// The tab picked last; a clip without it shows its first tab instead (mobile).
    chosen: InspectorTab,
    /// The clip shown; another one ends cropping.
    shown: Option<String>,
    /// The preview's handles crop the picture.
    cropping: bool,
    /// The values of the gesture under way, drawn instead of the clip's own until it lands.
    live: Option<LiveEdits>,
    /// A slider being dragged and its value: refreshes keep showing it.
    slider: Option<(InspectorSlider, f32)>,
    /// Where the preview's overlay and frame are, once Slint laid them out.
    viewport: Option<Viewport>,
    /// A drag of the handles under way.
    gesture: Option<overlay::Gesture>,
    /// What Mute remembers of each clip it was pressed on, for Unmute to go back to.
    unmuted: HashMap<String, audio_tab::BeforeMute>,
    /// Clips whose loudness is being measured, for Normalize or the compare card (one job per
    /// clip at a time; mobile has one flag for both).
    measuring: HashSet<String>,
    /// Normalized clips whose stored measurement is to be checked against a new one of what
    /// they play (`remeasure_selected`), once that is in.
    stale_check: HashSet<String>,
    /// The Audio tab's compare card: its measurements and waveforms (`audio_compare`).
    audio_compare: audio_compare::CompareVm,
    /// The loudness target each clip had when Normalize was turned off: turned on again, it
    /// goes back to it (mobile `lastTarget`).
    targets: HashMap<String, i32>,
    /// Auto is looking at a frame.
    auto_busy: bool,
    /// The hue range the Color tab's HSL changes.
    hue_range: HueRange,
    /// The Color tab's before and after split (#15): the clip and where its divider is, 0..1
    /// across its source. A live edit of its own, which gestures leave alone; it ends when its
    /// Color tab leaves the screen (`color_tab::split_stays`).
    split: Option<(String, f32)>,
    /// The divider is being dragged.
    dividing: bool,
    /// Hold-to-compare (#17): the clip and its effects with its filter left out, while the
    /// compare button or `\` is held. A live edit of its own, apart from gestures and the split
    /// (`color_tab::split_stays` and the slider and handle gestures all end it otherwise): the
    /// compare outlives them, and they must not end it either.
    compare: Option<(String, Vec<Effect>)>,
    /// The imported LUTs: id and name.
    luts: Vec<(String, String)>,
    /// Counts refreshes, so controls a gesture moved go back to the project's values.
    revision: i32,
    /// The playhead and whether it played, when the inspector was last filled.
    filled_at: Option<(i64, bool)>,
    /// The lists of controls, kept between refreshes.
    lists: Lists,
}

impl InspectorVm {
    /// The inspector of a newly opened project, on the Clip tab.
    pub(super) fn new(ui: &Rc<Ui>) -> Self {
        let state = ui.window.global::<InspectorState>();
        state.set_tab(InspectorTab::Clip);
        state.set_tab_index(0);
        state.set_overlay(TransformOverlayView::default());
        Self {
            chosen: InspectorTab::Clip,
            shown: None,
            cropping: false,
            live: None,
            slider: None,
            viewport: None,
            gesture: None,
            unmuted: HashMap::new(),
            measuring: HashSet::new(),
            stale_check: HashSet::new(),
            audio_compare: audio_compare::CompareVm::default(),
            targets: HashMap::new(),
            auto_busy: false,
            hue_range: color_tab::FIRST_HUE_RANGE,
            split: None,
            dividing: false,
            compare: None,
            luts: imported_luts(&ui.ctx.dirs.luts()),
            revision: 0,
            filled_at: None,
            lists: Lists::default(),
        }
    }
}

/// The imported `.cube` files in the LUT library (`<hash>.cube` with its `<hash>.name`), by
/// name.
fn imported_luts(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut luts: Vec<(String, String)> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "cube"))
        .filter_map(|p| {
            let hash = p.file_stem()?.to_str()?.to_string();
            let name = std::fs::read_to_string(p.with_extension("name"))
                .ok()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| hash.clone());
            Some((
                format!("{}{hash}", clipra_model::cube_lut::Luts::IMPORTED),
                name,
            ))
        })
        .collect();
    luts.sort_by_key(|(_, name)| name.to_lowercase());
    luts
}

/// The tabs `clip` has something for (mobile `tabsFor`): no Clip tab for a sound, Color for
/// pictures, Audio for sounds and videos with sound, Speed for media that plays, Animate for
/// everything but sounds and captions.
pub(super) fn tabs_for(project: &Project, clip: &Clip) -> Vec<InspectorTab> {
    let sound = clip.r#type == ClipType::Audio
        || (clip.r#type == ClipType::Video
            && clip
                .source
                .as_ref()
                .and_then(|s| project.asset(&s.media_id))
                .is_some_and(|a| a.has_audio));
    let mut tabs = Vec::new();
    if clip.r#type != ClipType::Audio {
        tabs.push(InspectorTab::Clip);
    }
    if clip.takes_filters() {
        tabs.push(InspectorTab::Color);
    }
    if sound {
        tabs.push(InspectorTab::Audio);
    }
    if matches!(clip.r#type, ClipType::Video | ClipType::Audio) && clip.source.is_some() {
        tabs.push(InspectorTab::Speed);
    }
    if !matches!(clip.r#type, ClipType::Audio | ClipType::Caption) {
        tabs.push(InspectorTab::Animate);
    }
    if tabs.is_empty() {
        tabs.push(InspectorTab::Clip);
    }
    tabs
}

fn tab_label(tab: InspectorTab) -> String {
    match tab {
        InspectorTab::Clip => tr("Clip"),
        InspectorTab::Color => tr("Color"),
        InspectorTab::Audio => tr("Audio"),
        InspectorTab::Speed => tr("Speed"),
        InspectorTab::Animate => tr("Animate"),
    }
}

/// Mobile `normalizeDegrees`: -180 (excluded) to 180.
pub(super) fn normalize_degrees(degrees: f32) -> f32 {
    let mut value = degrees % 360.0;
    if value > 180.0 {
        value -= 360.0;
    }
    if value <= -180.0 {
        value += 360.0;
    }
    value
}

pub(super) fn blend_name(blend: BlendMode) -> String {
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
pub(super) fn effect_name(id: &str) -> String {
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

/// The tab the inspector shows of a clip with `tabs`: the one picked last, else its first.
fn shown_tab(tabs: &[InspectorTab], chosen: InspectorTab) -> InspectorTab {
    if tabs.contains(&chosen) {
        chosen
    } else {
        tabs[0]
    }
}

/// What the player draws over the clips' own values: the gesture's live edits, the before and
/// after split of a clip at `split`, and the hold-to-compare effects of a clip at `compare`
/// (mobile `PreviewPlayer`, which keeps the splits apart and puts them into every new
/// `LiveEdits`). A gesture that ends leaves the split and the compare on; the compare's effects
/// win over a gesture's own.
pub(super) fn player_live(
    gesture: Option<&LiveEdits>,
    split: Option<(&str, f32)>,
    compare: Option<(&str, &[Effect])>,
) -> Option<LiveEdits> {
    if gesture.is_none() && split.is_none() && compare.is_none() {
        return None;
    }
    let mut live = gesture.cloned().unwrap_or_default();
    if let Some((clip_id, at)) = split {
        live.set_split(clip_id, Some(at));
    }
    if let Some((clip_id, effects)) = compare {
        live.set_effects(clip_id, Some(effects.to_vec()));
    }
    Some(live)
}

/// `clip`'s effects with its filter left out, the rest kept in order (mobile
/// `clip.effects.filterNot { it == filter }`): what hold-to-compare shows. A clip whose only
/// effect is a filter gives an empty list; a clip without a filter keeps every effect.
pub(super) fn without_filter(clip: &Clip) -> Vec<Effect> {
    match clip.filter() {
        Some(filter) => clip
            .effects
            .iter()
            .filter(|e| *e != filter)
            .cloned()
            .collect(),
        None => clip.effects.clone(),
    }
}

/// `command`, boxed for [`EditorVm::edit_each`] and [`EditorVm::edit_all`].
pub(crate) fn command(command: impl EditCommand + 'static) -> Option<Box<dyn EditCommand>> {
    Some(Box::new(command))
}

/// `shown`, then each other clip of `selection`, in its order, that `has` the setting.
fn selected_with(
    project: &Project,
    shown: Clip,
    selection: &[String],
    has: impl Fn(&Clip) -> bool,
) -> Vec<Clip> {
    let mut targets = vec![shown];
    for id in selection {
        if targets.iter().any(|c| c.id == *id) {
            continue;
        }
        if let Some((_, clip)) = project.find_clip(id)
            && has(clip)
        {
            targets.push(clip.clone());
        }
    }
    targets
}

/// `shown`, then each clip of `selection` after it that has `tab` (#261): the clips a change in
/// the inspector's `tab` goes to.
pub(super) fn targets_of(
    project: &Project,
    shown: Clip,
    selection: &[String],
    tab: InspectorTab,
) -> Vec<Clip> {
    selected_with(project, shown, selection, |clip| {
        tabs_for(project, clip).contains(&tab)
    })
}

/// `shown`, a text, then each other selected text and text card, in the selection's order: the
/// clips a change of look in the Text inspector goes to (#314).
pub(crate) fn texts_of(project: &Project, shown: Clip, selection: &[String]) -> Vec<Clip> {
    selected_with(project, shown, selection, |clip| {
        matches!(clip.r#type, ClipType::Text | ClipType::TextCard)
    })
}

impl EditorVm {
    /// The clips a change in the inspector goes to (#261): the one shown, then every other
    /// selected clip with the tab shown, in the selection's order. Empty without a selection.
    pub(super) fn inspector_targets(&self) -> Vec<Clip> {
        let Some((_, shown)) = self.selected_clip() else {
            return Vec::new();
        };
        let project = self.project();
        let tab = shown_tab(&tabs_for(&project, &shown), self.inspector.chosen);
        targets_of(&project, shown, &self.selection, tab)
    }

    /// The clips a change of look in the Text inspector goes to (`texts_of`). Empty unless a text
    /// is shown.
    pub(crate) fn text_targets(&self) -> Vec<Clip> {
        let Some((_, shown)) = self.selected_clip().filter(|(_, c)| c.text.is_some()) else {
            return Vec::new();
        };
        texts_of(&self.project(), shown, &self.selection)
    }

    /// Applies `commands` as one undo step, refused whole when one of them is (a clip on a
    /// locked layer); nothing for none. Whether the project changed.
    pub(crate) fn edit_all(&mut self, ui: &Rc<Ui>, commands: Vec<Box<dyn EditCommand>>) -> bool {
        let mut commands = commands;
        match commands.len() {
            0 => false,
            1 => self.edit(ui, commands.remove(0)),
            _ => self.edit(ui, AllOf::new(commands)),
        }
    }

    /// Edits each clip a change goes to (`inspector_targets`) with the command `edit` makes of
    /// it, as one undo step (#261). A clip it makes none for (`None`: it has the value already,
    /// or not the setting) stays as it is. Whether the project changed.
    pub(super) fn edit_each(
        &mut self,
        ui: &Rc<Ui>,
        mut edit: impl FnMut(&Project, &Clip) -> Option<Box<dyn EditCommand>>,
    ) -> bool {
        let project = self.project();
        let commands = self
            .inspector_targets()
            .iter()
            .filter_map(|clip| edit(&project, clip))
            .collect();
        self.edit_all(ui, commands)
    }

    /// The selected clip, with its layer's place (0 = L1).
    pub(super) fn selected_clip(&self) -> Option<(usize, Clip)> {
        let id = self.selected()?;
        self.project().layers.iter().enumerate().find_map(|(i, l)| {
            l.clips
                .iter()
                .find(|c| c.id == id)
                .map(|c| (i, Clip::clone(c)))
        })
    }

    /// Fills the inspector and the handles from the project, at the playhead.
    pub(super) fn refresh_inspector(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let state = ui.window.global::<InspectorState>();
        let current = self.selected_clip();
        let id = current.as_ref().map(|(_, c)| c.id.clone());
        if self.inspector.shown != id {
            self.inspector.shown = id;
            self.inspector.cropping = false;
            self.inspector.slider = None;
            self.inspector.gesture = None;
            self.clear_live();
            self.end_compare();
        }
        self.keep_split_in_place(ui);
        self.inspector.revision = self.inspector.revision.wrapping_add(1);
        self.inspector.filled_at = Some((self.playhead(), self.player.is_playing()));
        state.set_revision(self.inspector.revision);
        state.set_clip_id(self.inspector.shown.clone().unwrap_or_default().into());
        state.set_has_selection(current.is_some());
        state.set_selected_count(self.selection.len() as i32);
        ui.window
            .global::<EditorState>()
            .set_compare_available(current.as_ref().is_some_and(|(_, c)| c.filter().is_some()));
        if let Some((lane, clip)) = current {
            let tabs = tabs_for(&project, &clip);
            let shown = shown_tab(&tabs, self.inspector.chosen);
            state.set_tabs(keep(
                &self.inspector.lists.tabs,
                tabs.iter()
                    .map(|&t| SegmentItem {
                        label: tab_label(t).into(),
                        detail: SharedString::new(),
                    })
                    .collect(),
            ));
            state.set_tab(shown);
            state.set_tab_index(tabs.iter().position(|&t| t == shown).unwrap_or(0) as i32);
            state.set_blends(keep(
                &self.inspector.lists.blends,
                BlendMode::ALL.map(|b| blend_name(b).into()).to_vec(),
            ));
            state.set_clip(self.clip_view(&project, lane, &clip));
            match shown {
                InspectorTab::Clip => {}
                InspectorTab::Color => state.set_color(self.color_view(&project, &clip)),
                InspectorTab::Audio => {
                    self.prepare_compare(ui, &clip);
                    state.set_audio(self.audio_view(ui, &clip));
                }
                InspectorTab::Speed => state.set_speed(self.speed_view(&clip)),
                InspectorTab::Animate => state.set_animate(self.animate_view(&clip)),
            }
        }
        self.refresh_overlay(ui);
    }

    /// Follows the playhead: while paused, the inspector and the handles show the values where
    /// it is; while playing, the handles hide. Called every tick.
    pub(in crate::editor) fn inspector_tick(&mut self, ui: &Rc<Ui>) {
        // A panel or a tool that takes the inspector's place ends the split without a refresh.
        if self.keep_split_in_place(ui) {
            if self.inspector_idle() {
                self.refresh_inspector(ui);
            } else {
                self.refresh_overlay(ui);
            }
        }
        let now = (self.playhead(), self.player.is_playing());
        if self.inspector.filled_at == Some(now) {
            return;
        }
        let was_playing = self.inspector.filled_at.is_some_and(|(_, p)| p);
        self.inspector.filled_at = Some(now);
        if now.1 {
            if !was_playing {
                self.refresh_overlay(ui);
            }
            return;
        }
        if self.inspector.gesture.is_none() && self.inspector.slider.is_none() {
            self.refresh_inspector(ui);
        }
    }

    /// Whether no gesture or slider is going: the inspector can be filled from the project.
    pub(in crate::editor) fn inspector_idle(&self) -> bool {
        self.inspector.gesture.is_none() && self.inspector.slider.is_none()
    }

    /// Shows `tab`, as when it is picked (the toolbar's Speed opens the Speed tab).
    pub(in crate::editor) fn show_tab(&mut self, ui: &Rc<Ui>, tab: InspectorTab) {
        self.inspector.chosen = tab;
        self.refresh_inspector(ui);
    }

    fn tab_picked(&mut self, ui: &Rc<Ui>, index: i32) {
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        let tabs = tabs_for(&self.project(), &clip);
        if let Some(&tab) = usize::try_from(index).ok().and_then(|i| tabs.get(i)) {
            self.show_tab(ui, tab);
        }
    }

    // Live edits.

    /// Draws `edit`'s values instead of the clips' own until the gesture lands.
    pub(crate) fn set_live(&mut self, edit: impl FnOnce(&mut LiveEdits)) {
        let mut live = self.inspector.live.take().unwrap_or_default();
        edit(&mut live);
        self.inspector.live = Some(live);
        self.show_live();
    }

    /// The gesture landed or was given up: the clips draw their own values again.
    pub(crate) fn clear_live(&mut self) {
        if self.inspector.live.take().is_some() {
            self.show_live();
        }
    }

    /// Whether the compare button or `\` would do anything: the selected clip has a filter.
    pub(super) fn compare_available(&self) -> bool {
        self.selected_clip()
            .is_some_and(|(_, clip)| clip.filter().is_some())
    }

    /// Starts hold-to-compare (#17) on the selected clip, if it has a filter; a held key or
    /// button repeating its press while it is already on changes nothing.
    pub(crate) fn start_compare(&mut self) {
        if self.inspector.compare.is_some() {
            return;
        }
        let Some((_, clip)) = self.selected_clip() else {
            return;
        };
        if clip.filter().is_none() {
            return;
        }
        let effects = without_filter(&clip);
        self.inspector.compare = Some((clip.id, effects));
        self.show_live();
    }

    /// Ends hold-to-compare: the clip's own filter shows again. Ending a compare that is not on
    /// (the key released without ever reaching the shortcuts) changes nothing.
    pub(crate) fn end_compare(&mut self) {
        if self.inspector.compare.take().is_some() {
            self.show_live();
        }
    }

    /// Hands the player the gesture's live edits with the before and after split and the
    /// hold-to-compare effects.
    fn show_live(&mut self) {
        let split = self
            .inspector
            .split
            .as_ref()
            .map(|(id, at)| (id.as_str(), *at));
        let compare = self
            .inspector
            .compare
            .as_ref()
            .map(|(id, effects)| (id.as_str(), effects.as_slice()));
        let live = player_live(self.inspector.live.as_ref(), split, compare);
        self.player.set_live_edits(live.map(Arc::new));
        self.settle();
    }

    // Sliders.

    fn slider_moved(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        self.inspector.slider = Some((slider, value));
        match slider {
            InspectorSlider::Opacity => self.opacity_moved(ui, value),
            InspectorSlider::Exposure
            | InspectorSlider::Contrast
            | InspectorSlider::Saturation
            | InspectorSlider::Temperature
            | InspectorSlider::Tint
            | InspectorSlider::Vignette
            | InspectorSlider::HslHue
            | InspectorSlider::HslSaturation
            | InspectorSlider::HslLuminance
            | InspectorSlider::LutStrength => self.grade_moved(ui),
            InspectorSlider::Volume
            | InspectorSlider::CleanupStrength
            | InspectorSlider::NoiseStrength
            | InspectorSlider::DuckDepth => self.audio_slider_moved(ui),
            InspectorSlider::RampStart | InspectorSlider::RampMiddle | InspectorSlider::RampEnd => {
                self.ramp_moved(ui)
            }
        }
    }

    fn slider_released(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        self.inspector.slider = None;
        self.clear_live();
        self.commit_slider(ui, slider, value);
    }

    fn slider_typed(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, text: &str) {
        self.inspector.slider = None;
        self.clear_live();
        let Some(number) = format::parse_number(text) else {
            self.refresh_inspector(ui);
            return;
        };
        let value = match slider {
            // Typed in percent.
            InspectorSlider::Opacity
            | InspectorSlider::LutStrength
            | InspectorSlider::CleanupStrength
            | InspectorSlider::NoiseStrength => number / 100.0,
            // Typed in dB.
            InspectorSlider::Volume => format::volume_of_decibels(number),
            // Shown as "-12 dB": typed with or without the sign.
            InspectorSlider::DuckDepth => number.abs(),
            _ => number,
        };
        self.commit_slider(ui, slider, value);
    }

    fn commit_slider(&mut self, ui: &Rc<Ui>, slider: InspectorSlider, value: f32) {
        match slider {
            InspectorSlider::Opacity => self.commit_opacity(ui, value),
            InspectorSlider::Exposure
            | InspectorSlider::Contrast
            | InspectorSlider::Saturation
            | InspectorSlider::Temperature
            | InspectorSlider::Tint
            | InspectorSlider::Vignette
            | InspectorSlider::HslHue
            | InspectorSlider::HslSaturation
            | InspectorSlider::HslLuminance
            | InspectorSlider::LutStrength => self.commit_grade(ui, slider, value),
            InspectorSlider::Volume
            | InspectorSlider::CleanupStrength
            | InspectorSlider::NoiseStrength
            | InspectorSlider::DuckDepth => self.commit_audio_slider(ui, slider, value),
            InspectorSlider::RampStart | InspectorSlider::RampMiddle | InspectorSlider::RampEnd => {
                self.commit_ramp(ui, slider, value)
            }
        }
        // A refused or unchanged edit leaves the project as it was: show it again.
        self.refresh_inspector(ui);
    }

    /// The value a slider shows: the one being dragged, else the project's.
    pub(super) fn slider_value(&self, slider: InspectorSlider, project_value: f32) -> f32 {
        match self.inspector.slider {
            Some((s, v)) if s == slider => v,
            _ => project_value,
        }
    }
}

/// The clip's effects open in Effects (mobile: the Effects tool).
fn open_effects() {
    with_ui(|ui| {
        ui.window
            .global::<EditorState>()
            .set_tool(EditorTool::Effects)
    });
}

/// Connects the inspector's and the handles' callbacks.
pub(super) fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<InspectorState>();
    state.on_tab_picked(|i| later(move |e, ui| e.tab_picked(ui, i)));
    state.on_slider_moved(|s, v| with_editor(|e, ui| e.slider_moved(ui, s, v)));
    state.on_slider_released(|s, v| with_editor(|e, ui| e.slider_released(ui, s, v)));
    state.on_slider_typed(|s, t| with_editor(|e, ui| e.slider_typed(ui, s, &t)));

    // Clip.
    state.on_transform_edited(|f, t| with_editor(|e, ui| e.transform_edited(ui, f, &t)));
    state.on_blend_picked(|i| with_editor(|e, ui| e.blend_picked(ui, i)));
    state.on_cell_picked(|i| with_editor(|e, ui| e.cell_picked(ui, i)));
    state.on_crop(|| with_editor(|e, ui| e.crop_toggled(ui)));
    state.on_flip(|| with_editor(|e, ui| e.flip(ui)));
    state.on_fit_to_frame(|| with_editor(|e, ui| e.fit_to_frame(ui)));
    state.on_reset_transform(|| with_editor(|e, ui| e.reset_transform(ui)));
    state.on_toggle_keyframe(|| with_editor(|e, ui| e.toggle_keyframe(ui)));
    state.on_previous_keyframe(|| with_editor(|e, ui| e.jump_to_keyframe(ui, false)));
    state.on_next_keyframe(|| with_editor(|e, ui| e.jump_to_keyframe(ui, true)));
    state.on_keyframe_clicked(|i| {
        find_then(
            |e| e.marker(i),
            |e, ui, (clip, time)| e.keyframe_clicked(ui, &clip, time),
        );
    });
    state.on_keyframe_moved(|i, at| {
        find_then(
            |e| e.marker(i),
            |e, ui, (clip, from)| e.keyframe_moved(ui, &clip, from, at),
        );
    });
    state.on_easing_picked(|i| with_editor(|e, ui| e.easing_picked(ui, i)));
    state.on_effect_clicked(|_| open_effects());
    state.on_add_effect(open_effects);

    // Color.
    state.on_auto_color(|| with_editor(|e, ui| e.auto_color(ui)));
    state.on_reset_color(|| with_editor(|e, ui| e.reset_color(ui)));
    state.on_hue_range_picked(|i| with_editor(|e, ui| e.hue_range_picked(ui, i)));
    state.on_lut_picked(|i| with_editor(|e, ui| e.lut_picked(ui, i)));
    state.on_import_lut(|| with_editor(|e, ui| e.import_lut(ui)));
    state.on_paste_color(|| with_editor(|e, ui| e.paste_color(ui)));
    state.on_split_toggled(|on| with_editor(|e, ui| e.split_toggled(ui, on)));
    state.on_split_stepped(|steps| with_editor(|e, ui| e.split_keyed(ui, steps)));

    // Audio.
    // Deferred: the card reports its width as it is laid out, which can happen while the editor
    // is busy filling the inspector.
    state.on_compare_resized(|width| {
        crate::app::post(move |_| with_editor(|e, ui| e.compare_resized(ui, width)))
    });
    state.on_mute_toggled(|| with_editor(|e, ui| e.mute_toggled(ui)));
    state.on_fade_edited(|out, t| with_editor(|e, ui| e.fade_edited(ui, out, &t)));
    state.on_normalize_toggled(|on| with_editor(|e, ui| e.normalize_toggled(ui, on)));
    state.on_cleanup_toggled(|on| with_editor(|e, ui| e.cleanup_toggled(ui, on)));
    state.on_noise_toggled(|on| with_editor(|e, ui| e.noise_toggled(ui, on)));
    state.on_ducking_toggled(|on| with_editor(|e, ui| e.ducking_toggled(ui, on)));
    state.on_beats_toggled(|on| with_editor(|e, ui| e.beats_toggled(ui, on)));
    state.on_target_picked(|i| with_editor(|e, ui| e.target_picked(ui, i)));
    state.on_engine_picked(|i| with_editor(|e, ui| e.engine_picked(ui, i)));
    state.on_cleanup_to_all(|| with_editor(|e, ui| e.cleanup_to_all(ui)));
    state.on_detach_audio(|| with_editor(|e, ui| e.detach_audio(ui)));

    // Speed.
    state.on_constant_picked(|i| with_editor(|e, ui| e.constant_picked(ui, i)));
    state.on_ramp_picked(|i| with_editor(|e, ui| e.ramp_picked(ui, i)));
    state.on_reverse_toggled(|on| with_editor(|e, ui| e.reverse_toggled(ui, on)));

    // Animate.
    state.on_animation_picked(|row, i| with_editor(|e, ui| e.animation_picked(ui, row, i)));
    state.on_animation_length_edited(|row, text| {
        with_editor(|e, ui| e.animation_length_edited(ui, row, &text))
    });

    // The handles.
    state.on_overlay_resized(
        |width, height, frame_x, frame_y, frame_width, frame_height| {
            let viewport = Viewport {
                width,
                height,
                frame_x,
                frame_y,
                frame_width,
                frame_height,
            };
            with_editor(|e, ui| e.overlay_resized(ui, viewport));
        },
    );
    // All three `later`, so that they stay in order.
    state.on_overlay_pressed(|x, y| later(move |e, ui| e.overlay_pressed(ui, Point::new(x, y))));
    state.on_overlay_moved(|x, y| later(move |e, ui| e.overlay_moved(ui, Point::new(x, y))));
    state.on_overlay_released(|x, y| later(move |e, ui| e.overlay_released(ui, Point::new(x, y))));
    state.on_overlay_hovered(|x, y| with_editor(|e, ui| e.overlay_hovered(ui, Point::new(x, y))));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{Layer, MediaAsset, MediaKind, MediaRef, TextSpec};

    /// The tablet test's Lisbon weekend (mobile `TabletEditorScreenTest`), cut down.
    fn lisbon() -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        let media = |id: &str, kind: MediaKind| {
            let mut m = MediaAsset::new(id, format!("file:///{id}"), kind);
            m.has_audio = kind != MediaKind::Photo;
            m
        };
        let mut silent = media("silent", MediaKind::Video);
        silent.has_audio = false;
        project.media = vec![
            media("sunset", MediaKind::Video),
            media("stamp", MediaKind::Photo),
            media("guitar", MediaKind::Audio),
            silent,
        ];
        let clip = |id: &str, r#type: ClipType, media: Option<&str>| {
            let mut c = Clip::new(id, r#type, 0, 1_000_000);
            c.source = media.map(|m| MediaRef::new(m, 0, 1_000_000));
            c
        };
        let mut layer = Layer::new("L1");
        layer.clips = vec![
            Arc::new(clip("sunset", ClipType::Video, Some("sunset"))),
            Arc::new(clip("stamp", ClipType::Photo, Some("stamp"))),
            Arc::new(clip("guitar", ClipType::Audio, Some("guitar"))),
            Arc::new(clip("silent", ClipType::Video, Some("silent"))),
            {
                let mut c = clip("day-one", ClipType::Text, None);
                c.text = Some(TextSpec::new("Day one"));
                Arc::new(c)
            },
            Arc::new(clip("cap", ClipType::Caption, None)),
            Arc::new(clip("warm", ClipType::Adjustment, None)),
        ];
        project.layers = vec![layer];
        project
    }

    fn tabs(id: &str) -> Vec<InspectorTab> {
        let project = lisbon();
        let (_, clip) = project.find_clip(id).unwrap();
        tabs_for(&project, clip)
    }

    /// #261: a change in a tab goes to the clip shown, then to each other selected clip that has
    /// the tab, in the selection's order: Audio reaches the guitar and the sunset's sound, not
    /// the silent video or the photo; Speed leaves out the photo and the text.
    #[test]
    fn a_change_goes_to_each_selected_clip_with_the_tab() {
        let project = lisbon();
        let targets = |shown: &str, selection: &[&str], tab| {
            let shown = project.find_clip(shown).unwrap().1.clone();
            let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
            targets_of(&project, shown, &selection, tab)
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        };
        let all = ["sunset", "stamp", "guitar", "silent", "day-one"];
        assert_eq!(
            targets("guitar", &all, InspectorTab::Audio),
            ["guitar", "sunset"]
        );
        assert_eq!(
            targets("sunset", &all, InspectorTab::Speed),
            ["sunset", "guitar", "silent"]
        );
        assert_eq!(
            targets("stamp", &all, InspectorTab::Clip),
            ["stamp", "sunset", "silent", "day-one"]
        );
        assert_eq!(targets("sunset", &[], InspectorTab::Color), ["sunset"]);
    }

    /// #314: a change in the Text inspector goes to the text shown, then to each other selected
    /// text and card in the selection's order, not to the photo, the caption or the sound.
    #[test]
    fn a_text_change_goes_to_each_selected_text() {
        let mut project = lisbon();
        let mut card = Clip::new("day-two", ClipType::TextCard, 2_000_000, 1_000_000);
        card.text = Some(TextSpec::new("Day two"));
        let mut end = Clip::new("end", ClipType::Text, 4_000_000, 1_000_000);
        end.text = Some(TextSpec::new("The end"));
        project.layers[0].clips.push(Arc::new(card));
        project.layers[0].clips.push(Arc::new(end));
        let shown = project.find_clip("day-one").unwrap().1.clone();
        let selection: Vec<String> = ["day-one", "stamp", "day-two", "cap", "guitar", "end"]
            .map(String::from)
            .to_vec();
        let ids: Vec<String> = texts_of(&project, shown, &selection)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["day-one", "day-two", "end"]);
    }

    #[test]
    fn each_clip_has_the_tabs_it_has_something_for() {
        use InspectorTab::*;
        assert_eq!(tabs("sunset"), [Clip, Color, Audio, Speed, Animate]);
        assert_eq!(tabs("silent"), [Clip, Color, Speed, Animate]);
        assert_eq!(tabs("stamp"), [Clip, Color, Animate]);
        assert_eq!(tabs("guitar"), [Audio, Speed]);
        assert_eq!(tabs("day-one"), [Clip, Animate]);
        assert_eq!(tabs("cap"), [Clip]);
        assert_eq!(tabs("warm"), [Clip, Color, Animate]);
    }

    #[test]
    fn names_and_degrees() {
        assert_eq!(effect_name("vivid"), "Vivid");
        assert_eq!(effect_name("rgb_split"), "Rgb split");
        assert_eq!(blend_name(BlendMode::SoftLight), "Soft light");
        assert_eq!(normalize_degrees(190.0), -170.0);
        assert_eq!(normalize_degrees(-180.0), 180.0);
        assert_eq!(normalize_degrees(45.0), 45.0);
    }

    #[test]
    fn imported_luts_are_listed_by_name() {
        let dir = std::env::temp_dir().join(format!("clipra-luts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b1.cube"), "LUT_3D_SIZE 2").unwrap();
        std::fs::write(dir.join("b1.name"), "Teal punch").unwrap();
        std::fs::write(dir.join("a2.cube"), "LUT_3D_SIZE 2").unwrap();
        std::fs::write(dir.join("a2.name"), "amber").unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let luts = imported_luts(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            luts,
            [
                ("imported:a2".to_string(), "amber".to_string()),
                ("imported:b1".to_string(), "Teal punch".to_string()),
            ]
        );
        assert!(imported_luts(Path::new("/nonexistent/clipra")).is_empty());
    }

    #[test]
    fn the_split_outlives_the_gestures() {
        let mut gesture = LiveEdits::default();
        gesture.set_opacity("a", 0.4);
        // A gesture without the split, then the gesture ended: the clips' own values again.
        let live = player_live(Some(&gesture), None, None).unwrap();
        assert_eq!((live.opacity("a"), live.split("a")), (Some(0.4), None));
        assert!(player_live(None, None, None).is_none());
        // With the split on: both while the gesture goes, the split alone once it ended.
        let both = player_live(Some(&gesture), Some(("a", 0.3)), None).unwrap();
        assert_eq!((both.opacity("a"), both.split("a")), (Some(0.4), Some(0.3)));
        let after = player_live(None, Some(("a", 0.3)), None).unwrap();
        assert_eq!((after.opacity("a"), after.split("a")), (None, Some(0.3)));
        assert_eq!(after.split("b"), None);
    }

    #[test]
    fn without_filter_drops_only_the_first_filter() {
        let clip = |effects: Vec<Effect>| Clip {
            effects,
            ..Clip::new("a", ClipType::Video, 0, 1_000_000)
        };
        let stack = vec![
            Effect::new("vivid", 0.8),
            Effect::new("noir", 0.8),
            Effect::new("mosaic", 0.8),
        ];
        let kept: Vec<String> = without_filter(&clip(stack))
            .into_iter()
            .map(|e| e.r#type)
            .collect();
        assert_eq!(kept, ["noir", "mosaic"]);
        assert!(without_filter(&clip(vec![Effect::new("vivid", 0.8)])).is_empty());
        let no_filter = clip(vec![Effect::new("not-a-filter", 0.8)]);
        assert_eq!(without_filter(&no_filter), no_filter.effects);
    }

    #[test]
    fn the_compare_wins_over_the_gestures_effects_but_leaves_the_rest() {
        let mut gesture = LiveEdits::default();
        gesture.set_opacity("a", 0.4);
        gesture.set_effects("a", Some(vec![Effect::new("vivid", 0.5)]));
        let compare = vec![Effect::new("noir", 0.8)];
        // The compare's list wins; the opacity and the split stay; another clip gets nothing.
        let live = player_live(Some(&gesture), Some(("a", 0.3)), Some(("a", &compare))).unwrap();
        assert_eq!(live.opacity("a"), Some(0.4));
        assert_eq!(live.split("a"), Some(0.3));
        assert_eq!(live.effects("a"), Some(compare.as_slice()));
        assert_eq!(live.effects("b"), None);
        // The compare ends: the gesture's own effects come back, and the split stays.
        let after = player_live(Some(&gesture), Some(("a", 0.3)), None).unwrap();
        assert_eq!(
            after.effects("a"),
            Some([Effect::new("vivid", 0.5)].as_slice())
        );
        assert_eq!(after.split("a"), Some(0.3));
        // The compare alone is `Some`; nothing at all stays `None`.
        assert!(player_live(None, None, Some(("a", &compare))).is_some());
        assert!(player_live(None, None, None).is_none());
    }

    #[test]
    fn the_tab_shown_is_the_one_picked_when_the_clip_has_it() {
        use InspectorTab::*;
        assert_eq!(shown_tab(&tabs("sunset"), Color), Color);
        assert_eq!(shown_tab(&tabs("guitar"), Color), Audio);
    }
}
