//! The Text library and the Text inspector (#31 to #34, spec section 10; mobile
//! `TextLibraryPanel`, `TextInspectorPanel`, `TextViewModel`, `TemplateGrid` and `EffectGrid`):
//! Add text and the templates add text at the playhead; with a text clip selected, a template
//! gives it its look, the effects change it, and the inspector edits its words, font,
//! alignment, colours, size, weight and animations.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use clipra_engine::tiles::{Tile, text_tile};
use clipra_model::animations::Animations;
use clipra_model::{
    AddText, Animation, ApplyTextTemplate, Background, Clip, ClipType, SetAnimation, SetText,
    TextAlign, TextColors, TextEffects, TextFonts, TextSpec, TextTemplate, TextTemplates,
    random_id,
};
use slint::{Color, ComponentHandle, SharedString};

use super::tenths;
use crate::app::Ui;
use crate::editor::{EditorVm, animation_lengths, update_rows, with_animation_length, with_editor};
use crate::tr::{locale, tr, trf};
use crate::{LibraryState, TemplateView, TextClipView, TileView};

/// Typing is committed this long after it stops (mobile `TYPING_PAUSE_MS`).
const TYPING_PAUSE: Duration = Duration::from_millis(600);
/// Template tiles are 46 px high and three across the library, drawn at twice that (mobile
/// `TILE_HEIGHT`); the words keep their sizes relative to each other, within what fits.
const TEMPLATE_TILE: (u32, u32) = (172, 92);
const TILE_SCALE: f32 = 3.6;
const TILE_TEXT_MIN: f32 = 0.18;
const TILE_TEXT_MAX: f32 = 0.36;
/// Effect tiles are 42 px high and four across, drawn at twice that, "Aa" half their height
/// (mobile `TILE_TEXT`).
const EFFECT_TILE: (u32, u32) = (124, 84);
const EFFECT_TEXT: f32 = 0.46;
/// Regular, Medium, Bold and Heavy.
const WEIGHTS: [i32; 4] = [400, 500, 700, 800];

/// The words being typed into a text clip (mobile `rememberWords`): committed a moment after
/// typing stops, and to the clip they were typed into when the selection moves on. Words changed
/// from outside (undo, redo, a template) replace the draft, so the old ones aren't written back
/// over them.
#[derive(Debug, Default)]
pub(crate) struct Words {
    clip: Option<String>,
    /// The clip's words as the draft last matched them.
    known: String,
    draft: String,
    /// Typed and not committed yet.
    pending: bool,
    /// Changes whenever the field must take the words (another clip, a change from outside).
    revision: i32,
}

impl Words {
    /// The selected text clip is now `clip` (its id and words). Returns the words still owed to
    /// the clip left, typed but not committed.
    pub(crate) fn follow(&mut self, clip: Option<(&str, &str)>) -> Option<(String, String)> {
        let id = clip.map(|(id, _)| id);
        if id != self.clip.as_deref() {
            let owed = self
                .clip
                .take()
                .filter(|_| self.pending)
                .map(|id| (id, self.draft.clone()));
            let words = clip.map_or("", |(_, words)| words);
            self.clip = id.map(str::to_string);
            self.reset(words);
            return owed;
        }
        if let Some((_, words)) = clip
            && words != self.known
        {
            self.reset(words);
        }
        None
    }

    fn reset(&mut self, words: &str) {
        self.known = words.to_string();
        self.draft = words.to_string();
        self.pending = false;
        self.revision += 1;
    }

    /// Words typed into the field.
    pub(crate) fn typed(&mut self, words: &str) {
        self.draft = words.to_string();
        self.pending = true;
    }

    /// Typing stopped: the clip and the words to commit, if any.
    pub(crate) fn commit(&mut self) -> Option<(String, String)> {
        if !self.pending {
            return None;
        }
        self.pending = false;
        self.known = self.draft.clone();
        self.clip.clone().map(|id| (id, self.draft.clone()))
    }

    /// The words the field shows for clip `id`, if they are its.
    fn draft_of(&self, id: &str) -> Option<&str> {
        (self.clip.as_deref() == Some(id)).then_some(self.draft.as_str())
    }
}

pub(super) struct TextPanel {
    /// The user's saved templates, newest first, kept in `file` for every project.
    saved: Vec<TextTemplate>,
    file: PathBuf,
    words: Words,
    typing: slint::Timer,
}

impl TextPanel {
    pub(super) fn new(ui: &Rc<Ui>) -> Self {
        let file = ui.ctx.dirs.templates_file();
        let saved = TextTemplates::decode(std::fs::read_to_string(&file).ok().as_deref());
        Self {
            saved,
            file,
            words: Words::default(),
            typing: slint::Timer::default(),
        }
    }

    /// The built-in templates in a project with `background` (the Text card in its colour,
    /// #93), then the ones the user saved, newest first.
    fn templates(&self, background: Background) -> Vec<TextTemplate> {
        TextTemplates::built_in_on(background)
            .into_iter()
            .chain(self.saved.iter().cloned())
            .collect()
    }

    fn store(&self) {
        if let Some(folder) = self.file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let tmp = self.file.with_extension("json.tmp");
        let written = std::fs::write(&tmp, TextTemplates::encode(&self.saved))
            .and_then(|_| std::fs::rename(&tmp, &self.file));
        if let Err(e) = written {
            log::warn!("can't save the text templates: {e}");
        }
    }
}

/// A built-in template's name, in the user's language.
fn template_name(id: &str) -> Option<String> {
    Some(match id {
        "card" => tr("Text card"),
        "title" => tr("Title"),
        "lower_third" => tr("Lower third"),
        "subtitle" => tr("Subtitle"),
        "callout" => tr("Callout"),
        "end_credits" => tr("End credits"),
        _ => return None,
    })
}

/// The words a built-in template's tile shows, and new text from it says, in the user's
/// language (mobile `TemplateSample`).
fn template_sample(id: &str) -> Option<String> {
    Some(match id {
        "card" => tr("DAY TWO"),
        "title" => tr("TITLE"),
        "lower_third" => tr("Lisbon, PT"),
        "subtitle" => tr("Hello there"),
        "callout" => tr("Look!"),
        "end_credits" => tr("The end"),
        _ => return None,
    })
}

/// What a template's tile is called: its name, or a saved one's first line.
fn tile_name(template: &TextTemplate) -> String {
    template_name(&template.id)
        .unwrap_or_else(|| template.spec.text.lines().next().unwrap_or("").to_string())
}

/// The words a template's tile shows.
fn sample(template: &TextTemplate) -> String {
    template_sample(&template.id).unwrap_or_else(|| template.spec.text.clone())
}

/// Whether `spec` has the look of `template`, whatever its words, card colour and effect: the
/// effect is picked on its own, and the template stays outlined (TabletText board).
pub(crate) fn same_look(template: &TextSpec, spec: &TextSpec) -> bool {
    template.font == spec.font
        && template.weight == spec.weight
        && template.size == spec.size
        && template.color == spec.color
        && template.align == spec.align
}

/// A template's tile: its look on a card, with its sample words.
fn template_tile_look(template: &TextTemplate, words: String) -> TextSpec {
    let look = &template.spec;
    TextSpec {
        text: words,
        size: (look.size * TILE_SCALE).clamp(TILE_TEXT_MIN, TILE_TEXT_MAX),
        background: Some(look.background.unwrap_or(TextColors::BLACK)),
        ..look.clone()
    }
}

/// An effect's tile: "Aa" in the clip's font, colours and card, with the effect.
fn effect_tile_look(spec: &TextSpec, effect: Option<&str>) -> TextSpec {
    TextSpec {
        text: "Aa".into(),
        size: EFFECT_TEXT,
        align: TextAlign::Center,
        background: Some(spec.background.unwrap_or(TextColors::BLACK)),
        effect: effect.map(str::to_string),
        ..spec.clone()
    }
}

/// A text effect's name; `None` is None.
fn effect_name(effect: Option<&str>) -> String {
    match effect {
        Some("outline") => tr("Outline"),
        Some("shadow") => tr("Shadow"),
        Some("glow") => tr("Glow"),
        Some("neon") => tr("Neon"),
        Some("box") => tr("Box"),
        Some("gradient") => tr("Gradient"),
        Some("extrude") => tr("Extrude"),
        Some("glitch") => tr("Glitch"),
        Some("hollow") => tr("Hollow"),
        Some("retro") => tr("Retro"),
        Some("marker") => tr("Marker"),
        _ => tr("None"),
    }
}

/// The new clip saying `words` at `at_us` for three seconds, in `template`'s look: a card when
/// it has a card colour, otherwise over the video where the template puts it (mobile
/// `TextViewModel.addText`).
pub(crate) fn new_text(words: &str, template: &TextTemplate, at_us: i64) -> Clip {
    template.new_clip(random_id(), words, at_us)
}

/// Android's `Color.HSVToColor` (Skia's `SkHSVToColor`): an opaque ARGB colour.
pub(crate) fn hsv_to_argb(hue: f32, saturation: f32, value: f32) -> i64 {
    let s = saturation.clamp(0.0, 1.0);
    let v = value.clamp(0.0, 1.0);
    let byte = |x: f32| (x * 255.0).round() as i64;
    let v_byte = byte(v);
    let argb = |r: i64, g: i64, b: i64| 0xFF00_0000 | (r << 16) | (g << 8) | b;
    if s.abs() < 1.0 / 4096.0 {
        return argb(v_byte, v_byte, v_byte);
    }
    let hx = if !(0.0..360.0).contains(&hue) {
        0.0
    } else {
        hue / 60.0
    };
    let w = hx.floor();
    let f = hx - w;
    let p = byte((1.0 - s) * v);
    let q = byte((1.0 - s * f) * v);
    let t = byte((1.0 - s * (1.0 - f)) * v);
    match w as u32 {
        0 => argb(v_byte, t, p),
        1 => argb(q, v_byte, p),
        2 => argb(p, v_byte, t),
        3 => argb(p, q, v_byte),
        4 => argb(t, p, v_byte),
        _ => argb(v_byte, p, q),
    }
}

/// Android's `Color.colorToHSV` (Skia's `SkRGBToHSV`): hue 0 to 360, saturation and value.
pub(crate) fn argb_to_hsv(argb: i64) -> (f32, f32, f32) {
    let (r, g, b) = (
        ((argb >> 16) & 0xFF) as i32,
        ((argb >> 8) & 0xFF) as i32,
        (argb & 0xFF) as i32,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let v = max as f32 / 255.0;
    if delta == 0 {
        return (0.0, 0.0, v);
    }
    let s = delta as f32 / max as f32;
    let d = delta as f32;
    let mut h = if r == max {
        (g - b) as f32 / d
    } else if g == max {
        2.0 + (b - r) as f32 / d
    } else {
        4.0 + (r - g) as f32 / d
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, v)
}

fn color_of(argb: i64) -> Color {
    Color::from_argb_encoded(argb as u32)
}

/// Where a colour is among the swatches: its place in the palette, or 6 (custom).
fn swatch(color: i64) -> i32 {
    TextColors::PALETTE
        .iter()
        .position(|&c| c == color)
        .map_or(6, |i| i as i32)
}

/// A hash of what a set of tiles shows, as the key they are kept under.
fn key_of(kind: &str, value: impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{kind} {:016x}", hasher.finish())
}

/// What makes a text look, for hashing (a spec has floats).
fn look_key(
    spec: &TextSpec,
) -> (
    String,
    String,
    i32,
    u32,
    i64,
    Option<i64>,
    String,
    Option<String>,
) {
    (
        spec.text.clone(),
        spec.font.clone(),
        spec.weight,
        spec.size.to_bits(),
        spec.color,
        spec.background,
        format!("{:?}", spec.align),
        spec.effect.clone(),
    )
}

/// Draws `looks` as text tiles of `size`, in the background.
fn text_tiles(
    ui: &Rc<Ui>,
    looks: Vec<TextSpec>,
    size: (u32, u32),
) -> impl FnOnce() -> Option<Vec<Tile>> + Send + 'static {
    let gpu = ui.ctx.gpu.clone();
    move || {
        Some(
            looks
                .iter()
                .map(|look| {
                    text_tile(&gpu, look, size.0, size.1).unwrap_or(Tile {
                        width: 0,
                        height: 0,
                        rgba: Vec::new(),
                    })
                })
                .collect(),
        )
    }
}

impl EditorVm {
    /// The selected clip if it is text (a text card or text over the video).
    fn text_clip(&self) -> Option<Clip> {
        self.library_clip().filter(|c| c.text.is_some())
    }

    /// The draft follows the selected text clip; words typed into the clip left are committed
    /// to it.
    pub(super) fn follow_text_words(&mut self, _ui: &Rc<Ui>, clip: Option<&Clip>) {
        let selected = clip.and_then(|c| c.text.as_ref().map(|t| (c.id.as_str(), t.text.as_str())));
        if let Some((id, words)) = self.library.text.words.follow(selected) {
            // After this refresh: an edit refreshes the editor again.
            slint::Timer::single_shot(Duration::ZERO, move || {
                with_editor(|e, ui| e.set_words(ui, &id, &words));
            });
        }
    }

    pub(super) fn refresh_text_library(&mut self, ui: &Rc<Ui>, clip: Option<&Clip>) {
        let state = ui.window.global::<LibraryState>();
        let spec = clip.and_then(|c| c.text.clone());
        state.set_has_text(spec.is_some());

        let templates = self
            .library
            .text
            .templates(self.project().format.background);
        let looks: Vec<TextSpec> = templates
            .iter()
            .map(|t| template_tile_look(t, sample(t)))
            .collect();
        let key = key_of(
            "templates",
            (locale(), looks.iter().map(look_key).collect::<Vec<_>>()),
        );
        let make = text_tiles(ui, looks, TEMPLATE_TILE);
        let tiles = self.library.tiles(ui, &key, make).unwrap_or_default();
        let rows: Vec<TemplateView> = templates
            .iter()
            .enumerate()
            .map(|(i, t)| TemplateView {
                name: tile_name(t).into(),
                tile: tiles.get(i).cloned().unwrap_or_default(),
                selected: spec.as_ref().is_some_and(|s| same_look(&t.spec, s)),
                saved: t.id.starts_with(TextTemplates::SAVED),
            })
            .collect();
        update_rows(&self.library.models.templates, rows);

        let Some(spec) = spec else {
            update_rows(&self.library.models.text_effects, Vec::new());
            return;
        };
        let effects: Vec<Option<&str>> = std::iter::once(None)
            .chain(TextEffects::ALL.iter().copied().map(Some))
            .collect();
        let looks: Vec<TextSpec> = effects
            .iter()
            .map(|e| effect_tile_look(&spec, *e))
            .collect();
        let key = key_of(
            "text effects",
            (&spec.font, spec.weight, spec.color, spec.background),
        );
        let make = text_tiles(ui, looks, EFFECT_TILE);
        let tiles = self.library.tiles(ui, &key, make).unwrap_or_default();
        let rows: Vec<TileView> = effects
            .iter()
            .enumerate()
            .map(|(i, e)| TileView {
                name: effect_name(*e).into(),
                tile: tiles.get(i).cloned().unwrap_or_default(),
                selected: spec.effect.as_deref() == *e,
            })
            .collect();
        update_rows(&self.library.models.text_effects, rows);
    }

    pub(super) fn refresh_text_inspector(&mut self, ui: &Rc<Ui>, clip: &Clip) {
        let Some(spec) = &clip.text else { return };
        let project = self.project();
        let state = ui.window.global::<LibraryState>();
        let layer = project
            .layers
            .iter()
            .position(|l| l.clips.iter().any(|c| c.id == clip.id))
            .unwrap_or(0);
        let animation = clip.animation.clone().unwrap_or_default();
        let place = |list: &[&str], id: &Option<String>| {
            id.as_deref()
                .and_then(|id| list.iter().position(|a| *a == id))
                .map_or(0, |i| i as i32 + 1)
        };
        let card = spec.background.unwrap_or(TextColors::YELLOW);
        let (card_hue, _, card_shade) = argb_to_hsv(card);
        let (text_hue, _, text_shade) = argb_to_hsv(spec.color);
        let words = &self.library.text.words;
        let (enter_length, exit_length) = animation_lengths(clip);
        state.set_text(TextClipView {
            card: clip.r#type == ClipType::TextCard,
            place: trf(
                "L{} · {} s",
                &[&(layer + 1), &tenths(clip.duration_us as f64 / 1e6)],
            )
            .into(),
            words: words.draft_of(&clip.id).unwrap_or(&spec.text).into(),
            revision: words.revision,
            font: TextFonts::ALL
                .iter()
                .position(|f| *f == spec.font)
                // Another font shows as Geist, as the renderer draws it.
                .unwrap_or(1) as i32,
            align: match spec.align {
                TextAlign::Start => 0,
                TextAlign::Center => 1,
                TextAlign::End => 2,
            },
            size: spec.size,
            weight: WEIGHTS.iter().position(|w| *w == spec.weight).unwrap_or(0) as i32,
            card_color: spec.background.map_or(-1, swatch),
            custom_card: color_of(card),
            card_hue,
            card_shade: card_shade.max(0.2),
            text_color: swatch(spec.color),
            custom_text: color_of(spec.color),
            text_hue,
            text_shade: text_shade.max(0.2),
            enter: place(&Animations::TEXT_IN, &animation.enter),
            exit: place(&Animations::TEXT_OUT, &animation.exit),
            enter_length: enter_length.into(),
            exit_length: exit_length.into(),
        });
        state.set_output_height(project.format.output_size().height);
        let fonts: Vec<SharedString> = TextFonts::ALL.iter().map(|f| (*f).into()).collect();
        update_rows(&self.library.models.fonts, fonts);
    }

    // Edits.

    /// Commits `words` as the words of `clip_id`, whichever clip is selected now: what was typed
    /// into a clip lands in it (mobile `setWords`).
    fn set_words(&mut self, ui: &Rc<Ui>, clip_id: &str, words: &str) {
        let project = self.project();
        let Some(spec) = project.find_clip(clip_id).and_then(|(_, c)| c.text.clone()) else {
            return;
        };
        if spec.text != words {
            self.edit(
                ui,
                SetText::new(
                    clip_id,
                    TextSpec {
                        text: words.to_string(),
                        ..spec
                    },
                ),
            );
        }
    }

    fn words_edited(&mut self, words: &str) {
        self.library.text.words.typed(words);
        self.library
            .text
            .typing
            .start(slint::TimerMode::SingleShot, TYPING_PAUSE, || {
                with_editor(|e, ui| e.commit_words(ui));
            });
    }

    pub(super) fn commit_words(&mut self, ui: &Rc<Ui>) {
        self.library.text.typing.stop();
        if let Some((id, words)) = self.library.text.words.commit() {
            self.set_words(ui, &id, &words);
        }
    }

    /// Changes the selected text's look, with the words typed into it (mobile `setSpec`).
    fn set_spec(&mut self, ui: &Rc<Ui>, change: impl FnOnce(&mut TextSpec)) {
        let Some(clip) = self.text_clip() else { return };
        let Some(old) = clip.text.clone() else { return };
        let mut spec = old.clone();
        if let Some(draft) = self.library.text.words.draft_of(&clip.id) {
            spec.text = draft.to_string();
        }
        self.library.text.words.commit();
        change(&mut spec);
        if spec != old {
            self.edit(ui, SetText::new(clip.id, spec));
        }
    }

    fn set_text_animation(&mut self, ui: &Rc<Ui>, change: impl FnOnce(&mut Animation)) {
        let Some(clip) = self.text_clip() else { return };
        let mut animation = clip.animation.clone().unwrap_or_default();
        change(&mut animation);
        if clip.animation.clone().unwrap_or_default() != animation {
            let animation = (!animation.is_empty()).then_some(animation);
            self.edit(ui, SetAnimation::new(clip.id, animation));
        }
    }

    /// A length typed for the animation in, or out (`out`); a typo puts the length back.
    fn text_animation_length(&mut self, ui: &Rc<Ui>, out: bool, text: &str) {
        let Some(clip) = self.text_clip() else { return };
        match with_animation_length(&clip, out, text) {
            Some(animation) if Some(&animation) != clip.animation.as_ref() => {
                self.edit(ui, SetAnimation::new(clip.id, Some(animation)));
            }
            _ => self.refresh_library(ui),
        }
    }

    /// Adds `words` in `template`'s look at the playhead and selects it.
    fn add_text_as(&mut self, ui: &Rc<Ui>, words: &str, template: &TextTemplate) {
        let clip = new_text(words, template, self.playhead());
        let id = clip.id.clone();
        if self.edit(ui, AddText::new(clip)) {
            self.select(ui, id);
        }
    }

    /// "+ Add text": "Your text" in the Title look.
    fn add_new_text(&mut self, ui: &Rc<Ui>) {
        let Some(title) = TextTemplates::built_in().iter().find(|t| t.id == "title") else {
            return;
        };
        self.add_text_as(ui, &tr("Your text"), title);
    }

    /// A template: given to the selected text, keeping its words, or new text in its look.
    fn template_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        let templates = self
            .library
            .text
            .templates(self.project().format.background);
        let Some(template) = usize::try_from(index).ok().and_then(|i| templates.get(i)) else {
            return;
        };
        match self.text_clip() {
            Some(clip) => {
                self.edit(ui, ApplyTextTemplate::new(clip.id, template.clone()));
            }
            None => self.add_text_as(ui, &sample(template), template),
        }
    }

    /// Keeps the selected text's look as a template for every project (mobile `saveTemplate`).
    fn save_template(&mut self, ui: &Rc<Ui>) {
        self.commit_words(ui);
        let Some(clip) = self.text_clip() else { return };
        let Some(template) = TextTemplates::of(&clip, &random_id()) else {
            return;
        };
        self.library.text.saved.insert(0, template);
        self.library.text.store();
        self.refresh_library(ui);
    }

    fn delete_template(&mut self, ui: &Rc<Ui>, index: i32) {
        let templates = self
            .library
            .text
            .templates(self.project().format.background);
        let Some(id) = usize::try_from(index)
            .ok()
            .and_then(|i| templates.get(i))
            .map(|t| t.id.clone())
        else {
            return;
        };
        let before = self.library.text.saved.len();
        self.library.text.saved.retain(|t| t.id != id);
        if self.library.text.saved.len() != before {
            self.library.text.store();
            self.refresh_library(ui);
        }
    }

    fn text_effect_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        let effect = match usize::try_from(index) {
            Ok(0) | Err(_) => None,
            Ok(i) => TextEffects::ALL.get(i - 1).map(|e| e.to_string()),
        };
        self.set_spec(ui, |s| s.effect = effect);
    }

    fn custom_color(&mut self, ui: &Rc<Ui>, card: bool, hue: f32, shade: f32) {
        let color = hsv_to_argb(hue, 0.85, shade);
        self.set_spec(ui, |s| {
            if card {
                s.background = Some(color);
            } else {
                s.color = color;
            }
        });
    }
}

/// The animation picked in a row of None and `choices`.
fn animation_at(choices: &[&str], index: i32) -> Option<String> {
    usize::try_from(index)
        .ok()
        .filter(|&i| i > 0)
        .and_then(|i| choices.get(i - 1))
        .map(|a| a.to_string())
}

pub(super) fn bind(s: &LibraryState<'_>) {
    s.on_add_text(|| with_editor(|e, ui| e.add_new_text(ui)));
    s.on_template_clicked(|i| with_editor(|e, ui| e.template_clicked(ui, i)));
    s.on_delete_template(|i| with_editor(|e, ui| e.delete_template(ui, i)));
    s.on_save_template(|| with_editor(|e, ui| e.save_template(ui)));
    s.on_text_effect_clicked(|i| with_editor(|e, ui| e.text_effect_clicked(ui, i)));
    s.on_words_edited(|words| with_editor(|e, _| e.words_edited(&words)));
    s.on_font_picked(|i| {
        with_editor(|e, ui| {
            if let Some(font) = usize::try_from(i).ok().and_then(|i| TextFonts::ALL.get(i)) {
                e.set_spec(ui, |s| s.font = font.to_string());
            }
        })
    });
    s.on_align_clicked(|| {
        with_editor(|e, ui| {
            e.set_spec(ui, |s| {
                s.align = match s.align {
                    TextAlign::Start => TextAlign::Center,
                    TextAlign::Center => TextAlign::End,
                    TextAlign::End => TextAlign::Start,
                }
            })
        })
    });
    s.on_weight_picked(|i| {
        with_editor(|e, ui| {
            if let Some(weight) = usize::try_from(i).ok().and_then(|i| WEIGHTS.get(i)) {
                e.set_spec(ui, |s| s.weight = *weight);
            }
        })
    });
    s.on_size_changed(|size| {
        with_editor(|e, ui| e.set_spec(ui, |s| s.size = size.clamp(0.02, 0.2)))
    });
    s.on_card_color_picked(|i| {
        with_editor(|e, ui| {
            let color = usize::try_from(i)
                .ok()
                .and_then(|i| TextColors::PALETTE.get(i));
            e.set_spec(ui, |s| s.background = color.copied());
        })
    });
    s.on_text_color_picked(|i| {
        with_editor(|e, ui| {
            if let Some(color) = usize::try_from(i)
                .ok()
                .and_then(|i| TextColors::PALETTE.get(i))
            {
                e.set_spec(ui, |s| s.color = *color);
            }
        })
    });
    s.on_custom_color_picked(|card, hue, shade| {
        with_editor(|e, ui| e.custom_color(ui, card, hue, shade));
    });
    s.on_enter_picked(|i| {
        with_editor(|e, ui| {
            e.set_text_animation(ui, |a| a.enter = animation_at(&Animations::TEXT_IN, i));
        })
    });
    s.on_exit_picked(|i| {
        with_editor(|e, ui| {
            e.set_text_animation(ui, |a| a.exit = animation_at(&Animations::TEXT_OUT, i));
        })
    });
    s.on_animation_length_edited(|out, text| {
        with_editor(|e, ui| e.text_animation_length(ui, out, &text));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mobile `TextPanelsTest.undoneWordsStayUndone`: typed words are committed once typing
    /// stops; undo puts the old words back, the draft takes them, and leaving keeps the undo.
    #[test]
    fn undone_words_stay_undone() {
        let mut words = Words::default();
        assert_eq!(words.follow(Some(("title", "Clipra"))), None);

        // Typed, and committed once typing stops.
        words.typed("Clipra demo");
        assert_eq!(
            words.commit(),
            Some(("title".to_string(), "Clipra demo".to_string()))
        );
        let revision = words.revision;
        assert_eq!(words.follow(Some(("title", "Clipra demo"))), None);
        assert_eq!(words.revision, revision, "the committed words aren't news");

        // Undo puts the old words back: the draft takes them, and leaving keeps the undo.
        assert_eq!(words.follow(Some(("title", "Clipra"))), None);
        assert_eq!(words.draft, "Clipra");
        assert!(words.revision > revision);
        assert_eq!(words.follow(None), None);
        assert_eq!(words.commit(), None);
    }

    /// What was typed last lands in its clip when the selection moves on.
    #[test]
    fn typing_follows_its_clip() {
        let mut words = Words::default();
        words.follow(Some(("a", "One")));
        words.typed("One two");
        assert_eq!(
            words.follow(Some(("b", "Other"))),
            Some(("a".to_string(), "One two".to_string()))
        );
        assert_eq!(words.draft_of("b"), Some("Other"));
        assert_eq!(words.draft_of("a"), None);
    }

    /// Mobile `TextPanelsTest.tabletText`: the Text card template is outlined for "DAY TWO" on a
    /// black card with Retro, whatever its words, card and effect.
    #[test]
    fn a_card_has_the_text_card_look() {
        let card = TextTemplates::built_in()
            .iter()
            .find(|t| t.id == "card")
            .unwrap();
        let spec = TextSpec {
            text: "DAY TWO".into(),
            effect: Some("retro".into()),
            ..card.spec.clone()
        };
        let looks: Vec<&str> = TextTemplates::built_in()
            .iter()
            .filter(|t| same_look(&t.spec, &spec))
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(looks, ["card"]);
    }

    /// Mobile `TextViewModel.addText`: a template with a card colour adds a card in the frame's
    /// middle, others text over the video where they sit, for three seconds.
    #[test]
    fn templates_add_cards_and_text() {
        let find = |id: &str| {
            TextTemplates::built_in()
                .iter()
                .find(|t| t.id == id)
                .unwrap()
        };
        let card = new_text("Day two", find("card"), 12_000_000);
        assert_eq!(card.r#type, ClipType::TextCard);
        assert_eq!(card.start_us, 12_000_000);
        assert_eq!(card.duration_us, TextTemplate::NEW_TEXT_US);
        assert_eq!(card.transform.value.y, 0.0);
        let lower = new_text("Lisbon", find("lower_third"), -5);
        assert_eq!(lower.r#type, ClipType::Text);
        assert_eq!(lower.start_us, 0);
        assert_eq!(lower.transform.value.y, 0.3);
        assert_eq!(lower.text.unwrap().text, "Lisbon");
    }

    /// #93: in a White project the Text card template adds a white card with black words, and a
    /// card made from it has the Text card look there.
    #[test]
    fn the_text_card_template_takes_the_projects_colour() {
        let templates = TextTemplates::built_in_on(Background::White);
        let card = templates.iter().find(|t| t.id == "card").unwrap();
        let clip = new_text("Day two", card, 0);
        assert_eq!(clip.r#type, ClipType::TextCard);
        let spec = clip.text.unwrap();
        assert_eq!(spec.background, Some(TextColors::WHITE));
        assert_eq!(spec.color, TextColors::BLACK);
        let looks: Vec<&str> = templates
            .iter()
            .filter(|t| same_look(&t.spec, &spec))
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(looks, ["card"]);
        // Its tile shows the white card.
        let tile = template_tile_look(card, sample(card));
        assert_eq!(tile.background, Some(TextColors::WHITE));
    }

    #[test]
    fn colours_go_round_hsv() {
        // Android's HSVToColor(0, 0.85, 1).
        assert_eq!(hsv_to_argb(0.0, 0.85, 1.0), 0xFFFF2626);
        assert_eq!(hsv_to_argb(120.0, 0.0, 0.5), 0xFF808080);
        let (h, s, v) = argb_to_hsv(TextColors::YELLOW);
        assert!((h - 45.94).abs() < 0.01, "{h}");
        assert!((s - 0.753).abs() < 0.01, "{s}");
        assert_eq!(v, 1.0);
        assert_eq!(swatch(TextColors::BLUE), 4);
        assert_eq!(swatch(0xFF123456), 6);
    }

    #[test]
    fn tiles_are_drawn_on_cards() {
        let title = TextTemplates::built_in()
            .iter()
            .find(|t| t.id == "title")
            .unwrap();
        let look = template_tile_look(title, "TITLE".into());
        assert_eq!(look.background, Some(TextColors::BLACK));
        assert!((look.size - TILE_TEXT_MAX).abs() < 1e-6);
        let effect = effect_tile_look(&title.spec, Some("neon"));
        assert_eq!(effect.text, "Aa");
        assert_eq!(effect.effect.as_deref(), Some("neon"));
        assert_eq!(
            animation_at(&Animations::TEXT_IN, 1).as_deref(),
            Some("typewriter")
        );
        assert_eq!(animation_at(&Animations::TEXT_OUT, 0), None);
    }
}
