//! The Text library and the Text inspector (#31 to #34, spec section 10; mobile
//! `TextLibraryPanel`, `TextInspectorPanel`, `TextViewModel`, `TemplateGrid` and `EffectGrid`):
//! Add text and the templates add text at the playhead; with a text clip selected, a template
//! gives it its look, the effects change it, and the inspector edits its words, font,
//! alignment, colours, size, weight and animations.
//!
//! With several clips selected (#314) a template, an effect or a change of look in the inspector
//! goes to every selected text (`EditorVm::text_targets`) as one undo step, and In and Out go as
//! in the Animate tab. The words and Save as template stay with the text shown.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use clipra_engine::tiles::{Tile, text_tile};
use clipra_model::animations::Animations;
use clipra_model::{
    AddText, ApplyTextTemplate, Background, Clip, ClipType, EditCommand, SetText, TextAlign,
    TextColors, TextEffects, TextFonts, TextSpec, TextTemplate, TextTemplates, random_id,
};
use slint::{Color, ComponentHandle, SharedString};

use super::tenths;
use crate::app::Ui;
use crate::editor::{EditorVm, animation_lengths, command, update_rows, with_editor};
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

/// The commands that change the look of `targets` (the text shown first), each keeping its other
/// values (#314). `draft`, the words being typed, goes into the text shown only. None for a text
/// the change leaves as it is.
fn look_commands(
    targets: &[Clip],
    draft: Option<&str>,
    change: impl Fn(&Clip, &mut TextSpec),
) -> Vec<Box<dyn EditCommand>> {
    targets
        .iter()
        .enumerate()
        .filter_map(|(i, clip)| {
            let old = clip.text.as_ref()?;
            let mut spec = old.clone();
            if let Some(words) = draft.filter(|_| i == 0) {
                spec.text = words.to_string();
            }
            change(clip, &mut spec);
            if spec == *old {
                return None;
            }
            command(SetText::new(clip.id.clone(), spec))
        })
        .collect()
}

/// The next alignment of the text shown, for all of them.
fn align_commands(targets: &[Clip], draft: Option<&str>) -> Vec<Box<dyn EditCommand>> {
    let Some(shown) = targets.first().and_then(|c| c.text.as_ref()) else {
        return Vec::new();
    };
    let align = match shown.align {
        TextAlign::Start => TextAlign::Center,
        TextAlign::Center => TextAlign::End,
        TextAlign::End => TextAlign::Start,
    };
    look_commands(targets, draft, |_, s| s.align = align)
}

/// A card colour makes a title a card (`SetText`), so one picked on a card goes to the cards
/// only; picked on a title it makes cards of them all. No card goes to all.
fn card_color_commands(
    targets: &[Clip],
    draft: Option<&str>,
    color: Option<i64>,
) -> Vec<Box<dyn EditCommand>> {
    let title_shown = targets.first().is_some_and(|c| c.r#type == ClipType::Text);
    look_commands(targets, draft, |clip, s| {
        if color.is_none() || title_shown || clip.r#type == ClipType::TextCard {
            s.background = color;
        }
    })
}

/// `changes`, after the words being typed have gone into the text shown, so that both are one
/// undo step.
fn with_words(
    targets: &[Clip],
    draft: Option<&str>,
    changes: Vec<Box<dyn EditCommand>>,
) -> Vec<Box<dyn EditCommand>> {
    let mut commands = look_commands(targets, draft, |_, _| {});
    commands.extend(changes);
    commands
}

/// `template` for every text in `targets`, each keeping its words and its kind. The words being
/// typed go into the text shown first, so the template keeps them.
fn template_commands(
    targets: &[Clip],
    draft: Option<&str>,
    template: &TextTemplate,
) -> Vec<Box<dyn EditCommand>> {
    let templates = targets
        .iter()
        .filter_map(|c| command(ApplyTextTemplate::new(c.id.clone(), template.clone())))
        .collect();
    with_words(targets, draft, templates)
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

    /// Makes what `commands` gives for the selected texts (the one shown first) and the words
    /// being typed into the one shown, as one undo step. When it is refused (a text on a locked
    /// layer), those words still land in their clip, as they would have a moment later. Whether
    /// the change was made.
    fn edit_texts(
        &mut self,
        ui: &Rc<Ui>,
        commands: impl FnOnce(&[Clip], Option<&str>) -> Vec<Box<dyn EditCommand>>,
    ) -> bool {
        let targets = self.text_targets();
        let Some(shown) = targets.first() else {
            return false;
        };
        let commands = commands(&targets, self.library.text.words.draft_of(&shown.id));
        let typed = self.library.text.words.commit();
        let made = self.edit_all(ui, commands);
        if !made && let Some((id, words)) = typed {
            self.set_words(ui, &id, &words);
        }
        made
    }

    /// Changes the look of every selected text, with the words typed into the one shown (mobile
    /// `setSpec`).
    fn set_spec(&mut self, ui: &Rc<Ui>, change: impl Fn(&mut TextSpec)) {
        self.edit_texts(ui, |targets, draft| {
            look_commands(targets, draft, |_, spec| change(spec))
        });
    }

    fn set_card_color(&mut self, ui: &Rc<Ui>, color: Option<i64>) {
        self.edit_texts(ui, |targets, draft| {
            card_color_commands(targets, draft, color)
        });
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

    /// A template: given to every selected text, each keeping its words, or new text in its
    /// look.
    fn template_clicked(&mut self, ui: &Rc<Ui>, index: i32) {
        let templates = self
            .library
            .text
            .templates(self.project().format.background);
        let Some(template) = usize::try_from(index).ok().and_then(|i| templates.get(i)) else {
            return;
        };
        if self.text_clip().is_some() {
            self.edit_texts(ui, |targets, draft| {
                template_commands(targets, draft, template)
            });
        } else {
            self.add_text_as(ui, &sample(template), template);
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
        self.set_spec(ui, |s| s.effect = effect.clone());
    }

    fn custom_color(&mut self, ui: &Rc<Ui>, card: bool, hue: f32, shade: f32) {
        let color = hsv_to_argb(hue, 0.85, shade);
        if card {
            self.set_card_color(ui, Some(color));
        } else {
            self.set_spec(ui, |s| s.color = color);
        }
    }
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
            e.edit_texts(ui, align_commands);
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
            e.set_card_color(ui, color.copied());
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
    // Rows 0 and 1 of the Animate tab, whose text choices these chips show.
    s.on_enter_picked(|i| {
        with_editor(|e, ui| {
            let picked = e.choice_picked(0, i);
            e.edit_texts(ui, |targets, draft| with_words(targets, draft, picked));
        })
    });
    s.on_exit_picked(|i| {
        with_editor(|e, ui| {
            let picked = e.choice_picked(1, i);
            e.edit_texts(ui, |targets, draft| with_words(targets, draft, picked));
        })
    });
    s.on_animation_length_edited(|out, text| {
        with_editor(|e, ui| {
            let typed = e.length_typed(out, &text);
            // A typo puts the length back.
            if !e.edit_texts(ui, |targets, draft| with_words(targets, draft, typed)) {
                e.refresh_library(ui);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::editor::texts_of;
    use clipra_model::{AllOf, Animation, EditHistory, Layer, Project, Reason, SetAnimation};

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
    }

    fn title(id: &str, words: &str) -> Clip {
        let mut clip = Clip::new(id, ClipType::Text, 0, 3_000_000);
        clip.text = Some(TextSpec::new(words));
        clip
    }

    fn card(id: &str, words: &str) -> Clip {
        let mut clip = title(id, words);
        clip.r#type = ClipType::TextCard;
        clip.text.as_mut().unwrap().background = Some(TextColors::BLACK);
        clip
    }

    /// A project with each of `layers`' clips one after another.
    fn project_of(layers: Vec<Vec<Clip>>) -> Project {
        let mut project = Project::new("p", "Titles");
        project.layers = layers
            .into_iter()
            .enumerate()
            .map(|(l, clips)| {
                let mut layer = Layer::new(format!("L{}", l + 1));
                layer.clips = clips
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut clip)| {
                        clip.start_us = i as i64 * clip.duration_us;
                        Arc::new(clip)
                    })
                    .collect();
                layer
            })
            .collect();
        project
    }

    /// The texts a change goes to with `selection` selected, its first one shown.
    fn targets(project: &Project, selection: &[&str]) -> Vec<Clip> {
        let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
        let shown = project.find_clip(&selection[0]).unwrap().1.clone();
        texts_of(project, shown, &selection)
    }

    fn clip_of<'p>(project: &'p Project, id: &str) -> &'p Clip {
        project.find_clip(id).unwrap().1
    }

    fn spec_of(project: &Project, id: &str) -> TextSpec {
        clip_of(project, id).text.clone().unwrap()
    }

    /// `commands` applied as the editor applies them (`edit_all`), checked to be one undo step:
    /// the edited project.
    fn one_step(project: &Project, commands: Vec<Box<dyn EditCommand>>) -> Project {
        let mut history = EditHistory::new(project.clone());
        history.apply(AllOf::new(commands)).unwrap();
        let edited = Project::clone(history.project());
        history.undo();
        assert_eq!(**history.project(), *project, "undo gives the project back");
        assert!(!history.can_undo(), "one undo step");
        edited
    }

    /// #314: a font picked for two titles changes their font and nothing else.
    #[test]
    fn a_font_goes_to_every_selected_text_and_keeps_the_rest() {
        let mut first = title("a", "Lisbon");
        let spec = first.text.as_mut().unwrap();
        (spec.size, spec.color) = (0.05, TextColors::BLUE);
        let mut second = title("b", "Porto");
        let spec = second.text.as_mut().unwrap();
        (spec.size, spec.color) = (0.12, TextColors::YELLOW);
        let photo = Clip::new("stamp", ClipType::Photo, 0, 3_000_000);
        let project = project_of(vec![vec![first, photo, second]]);
        let targets = targets(&project, &["a", "stamp", "b"]);
        let font = TextFonts::GEIST_MONO;
        let commands = look_commands(&targets, None, |_, s| s.font = font.into());
        let edited = one_step(&project, commands);
        for id in ["a", "b"] {
            let expected = TextSpec {
                font: font.into(),
                ..spec_of(&project, id)
            };
            assert_eq!(spec_of(&edited, id), expected, "{id}");
        }
        assert_eq!(clip_of(&edited, "stamp"), clip_of(&project, "stamp"));
    }

    /// #314: words being typed land in the text shown only, in the same undo step as a colour
    /// for three texts.
    #[test]
    fn typed_words_stay_with_the_text_shown() {
        let project = project_of(vec![vec![
            title("a", "Lisbon"),
            title("b", "Porto"),
            card("c", "Sintra"),
        ]]);
        let mut words = Words::default();
        words.follow(Some(("a", "Lisbon")));
        words.typed("Lisboa");
        let commands = look_commands(
            &targets(&project, &["a", "b", "c"]),
            words.draft_of("a"),
            |_, s| s.color = TextColors::BLUE,
        );
        let edited = one_step(&project, commands);
        for (id, text) in [("a", "Lisboa"), ("b", "Porto"), ("c", "Sintra")] {
            let spec = spec_of(&edited, id);
            assert_eq!((spec.text.as_str(), spec.color), (text, TextColors::BLUE));
        }
    }

    /// #314: words being typed are in the same undo step as an In or Out picked for several.
    #[test]
    fn typed_words_share_the_step_of_another_change() {
        let project = project_of(vec![vec![title("a", "Lisbon"), title("b", "Porto")]]);
        let fade = Animation {
            exit: Some("fade".into()),
            ..Animation::default()
        };
        let picked = ["a", "b"]
            .iter()
            .filter_map(|id| command(SetAnimation::new(*id, Some(fade.clone()))))
            .collect();
        let targets = targets(&project, &["a", "b"]);
        let edited = one_step(&project, with_words(&targets, Some("Lisboa"), picked));
        for (id, words) in [("a", "Lisboa"), ("b", "Porto")] {
            assert_eq!(spec_of(&edited, id).text, words, "{id}");
            assert_eq!(clip_of(&edited, id).animation, Some(fade.clone()), "{id}");
        }
    }

    /// #314: every text takes the next alignment of the one shown, not its own next one.
    #[test]
    fn alignment_follows_the_text_shown() {
        let aligned = |id: &str, align: TextAlign| {
            let mut clip = title(id, id);
            clip.text.as_mut().unwrap().align = align;
            clip
        };
        let project = project_of(vec![vec![
            aligned("a", TextAlign::Center),
            aligned("b", TextAlign::Start),
            aligned("c", TextAlign::End),
        ]]);
        let commands = align_commands(&targets(&project, &["a", "b", "c"]), None);
        let mut history = EditHistory::new(project.clone());
        history.apply(AllOf::new(commands)).unwrap();
        for id in ["a", "b", "c"] {
            assert_eq!(spec_of(history.project(), id).align, TextAlign::End, "{id}");
        }
    }

    /// #314: a card colour is what makes a text a card, so one picked on a card goes to the
    /// cards, one picked on a title makes cards of every text, and No card goes to all.
    #[test]
    fn a_card_colour_picked_on_a_card_leaves_titles_as_they_are() {
        let project = project_of(vec![vec![
            card("card", "Day one"),
            title("title", "Lisbon"),
            card("other", "Day two"),
            title("end", "The end"),
        ]]);
        let kinds = |p: &Project| {
            ["card", "title", "other", "end"].map(|id| {
                let clip = clip_of(p, id);
                (clip.r#type, spec_of(p, id).background)
            })
        };
        let pick = |selection: &[&str], color: Option<i64>| {
            let targets = targets(&project, selection);
            one_step(&project, card_color_commands(&targets, None, color))
        };
        let blue = (ClipType::TextCard, Some(TextColors::BLUE));
        let black = (ClipType::TextCard, Some(TextColors::BLACK));
        let plain = (ClipType::Text, None);
        let on_a_card = pick(&["card", "title", "other", "end"], Some(TextColors::BLUE));
        assert_eq!(kinds(&on_a_card), [blue, plain, blue, plain]);
        let on_a_title = pick(&["title", "card", "other", "end"], Some(TextColors::BLUE));
        assert_eq!(kinds(&on_a_title), [blue, blue, blue, blue]);
        let no_card = pick(&["card", "title", "other", "end"], None);
        assert_eq!(kinds(&no_card), [plain, plain, plain, plain]);
        assert_eq!(kinds(&project), [black, plain, black, plain]);
    }

    /// #314: a text on a locked layer refuses the whole change; one that has the value already
    /// gets no command, as in the tabs.
    #[test]
    fn a_locked_text_refuses_the_whole_change() {
        let mut project = project_of(vec![
            vec![title("a", "Lisbon"), title("b", "Porto")],
            vec![title("locked", "Sintra")],
        ]);
        project.layers[1].locked = true;
        let targets = targets(&project, &["a", "b", "locked"]);
        let colour = look_commands(&targets, None, |_, s| s.color = TextColors::BLUE);
        let mut history = EditHistory::new(project.clone());
        let refused = history.apply(AllOf::new(colour)).unwrap_err();
        assert_eq!(refused.reason, Reason::LayerLocked);
        assert_eq!(**history.project(), project);

        let centred = look_commands(&targets, None, |_, s| s.align = TextAlign::Center);
        assert!(centred.is_empty());
    }

    /// #314: a template goes to every selected text and not to a photo selected with them; each
    /// text keeps its words and its kind, and the words being typed go into the one shown, in the
    /// same undo step.
    #[test]
    fn a_template_goes_to_every_selected_text() {
        let photo = Clip::new("stamp", ClipType::Photo, 0, 3_000_000);
        let project = project_of(vec![vec![
            card("a", "Day one"),
            photo,
            title("b", "Lisbon"),
        ]]);
        let lower = TextTemplates::built_in()
            .iter()
            .find(|t| t.id == "lower_third")
            .unwrap();
        let targets = targets(&project, &["a", "stamp", "b"]);
        for (draft, words) in [(None, "Day one"), (Some("Day 1"), "Day 1")] {
            let edited = one_step(&project, template_commands(&targets, draft, lower));
            for (id, text, kind) in [
                ("a", words, ClipType::TextCard),
                ("b", "Lisbon", ClipType::Text),
            ] {
                let spec = spec_of(&edited, id);
                assert_eq!(clip_of(&edited, id).r#type, kind, "{id}");
                assert_eq!(spec.text, text, "{id}");
                assert_eq!(
                    (spec.font, spec.size, spec.color),
                    (lower.spec.font.clone(), lower.spec.size, lower.spec.color),
                    "{id}"
                );
            }
        }
    }
}
