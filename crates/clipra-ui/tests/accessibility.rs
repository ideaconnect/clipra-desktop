//! Keyboard and screen reader tests (spec 3.1 and 23), on Slint's headless testing backend.
//!
//! - Every control on every screen and dialog has a role and a name, as AccessKit hands them to
//!   Orca; decorative pictures are hidden from it. The audit also runs with the window 3000 px
//!   tall, so a control a screen's own scrolling hides at 1280 × 800 (a tab, a radio or a switch
//!   row below the fold) is checked too: the testing backend's element search skips anything
//!   clipped away.
//! - Tab reaches the controls of each screen in reading order, each one shows a focus ring, and
//!   Tab comes back round to the shortcuts.
//! - Dialogs keep the keyboard while they are open, Esc closes them, and the keyboard goes back
//!   to where it was, so Space plays again.
//! - Text fields keep their keys from the editor shortcuts, and the reverse.
//!
//! Left out on purpose: the developer-only windows (`SpikeWindow`, `TimelineSpikeWindow`,
//! `TimelineTestWindow` in `app.slint`), which never ship.
//!
//! The focused control is read the way the AccessKit adapter reads it: the focus item, then the
//! nearest accessible element up from it. Finding elements needs the UI's debug info, which
//! builds with debug assertions keep (build.rs).
#![cfg(debug_assertions)]

use std::cell::RefCell;
use std::rc::Rc;

use clipra_model::export::ExportSettings;
use clipra_ui::app::keep_keyboard;
use clipra_ui::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};
use i_slint_core::accessibility::{AccessibleStringProperty, nearest_accessible_item};
use i_slint_core::window::{WindowInner, WindowKind};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

const WIDTH: f32 = 1280.0;
const HEIGHT: f32 = 800.0;

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    model(items.iter().map(|s| SharedString::from(*s)).collect())
}

/// A small picture, so image elements have something to show.
fn picture() -> Image {
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(8, 8);
    pixels
        .make_mut_slice()
        .fill(slint::Rgb8Pixel::new(90, 120, 150));
    Image::from_rgb8(pixels)
}

/// Runs the timers and change handlers after a change, and makes the elements that change
/// shows (as the next frame would).
fn settle(app: &AppWindow) {
    slint::platform::update_timers_and_animations();
    WindowInner::from_pub(app.window()).ensure_tree_instantiated();
}

/// The app window at the boards' 1280 × 800, on the testing backend, in English, with the keys
/// the shortcuts get recorded in `keys`.
fn window() -> (AppWindow, Rc<RefCell<Vec<String>>>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = AppWindow::new().unwrap();
    slint::select_bundled_translation("").unwrap();
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
    app.show().unwrap();
    app::bind_keyboard(&app);
    let keys = Rc::new(RefCell::new(Vec::new()));
    let log = keys.clone();
    app.on_key_pressed(move |text, control, shift, _| {
        let mut name = String::new();
        if control {
            name.push_str("Ctrl+");
        }
        if shift {
            name.push_str("Shift+");
        }
        name.push_str(&text);
        log.borrow_mut().push(name);
        // As the editor does: the letters and Space are shortcuts.
        true
    });
    settle(&app);
    (app, keys)
}

fn press(app: &AppWindow, text: impl Into<SharedString>) {
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    // A control that takes the focus out of view scrolls in, smoothly.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(400));
    settle(app);
}

/// `text` with a modifier held (`Key::Shift`, `Key::Control`).
fn press_with(app: &AppWindow, modifier: Key, text: impl Into<SharedString>) {
    let modifier = SharedString::from(modifier);
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: modifier.clone(),
    });
    press(app, text);
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: modifier });
    settle(app);
}

/// The element Orca hears about when the focus moves: its role, name and place.
#[derive(Clone, Debug, PartialEq)]
struct Focus {
    role: AccessibleRole,
    label: String,
    rect: (f32, f32, f32, f32),
}

impl Focus {
    /// The app's own focus scope, which takes the keys no control takes (the shortcuts).
    fn is_shortcuts(&self) -> bool {
        self.role == AccessibleRole::None && self.rect == (0.0, 0.0, WIDTH, HEIGHT)
    }
}

fn focus(app: &AppWindow) -> Option<Focus> {
    let inner = WindowInner::from_pub(app.window());
    let item = inner.focus_item.borrow().upgrade()?;
    let shown = nearest_accessible_item(item);
    let geometry = shown.geometry();
    let origin = shown.map_to_window(geometry.origin);
    Some(Focus {
        role: shown.accessible_role(),
        label: shown
            .accessible_string_property(AccessibleStringProperty::Label)
            .unwrap_or_default()
            .to_string(),
        rect: (
            origin.x,
            origin.y,
            geometry.size.width,
            geometry.size.height,
        ),
    })
}

fn focused_label(app: &AppWindow) -> String {
    focus(app).map(|f| f.label).unwrap_or_default()
}

/// Whether a focus ring is drawn on the focused control (text fields show their focus with an
/// accent border and the caret instead).
fn ring_shown(app: &AppWindow, f: &Focus) -> bool {
    if f.role == AccessibleRole::TextInput {
        return true;
    }
    let (x, y, w, h) = f.rect;
    ElementHandle::find_by_element_type_name(app, "FocusRing").any(|ring| {
        let p = ring.absolute_position();
        let s = ring.size();
        p.x < x + w && x < p.x + s.width && p.y < y + h && y < p.y + s.height
    })
}

/// The controls Tab stops at, from the shortcuts round to the shortcuts again, and whether each
/// showed a focus ring.
fn tab_stops(app: &AppWindow) -> Vec<(Focus, bool)> {
    app.invoke_focus_shortcuts();
    settle(app);
    let mut stops: Vec<(Focus, bool)> = Vec::new();
    for _ in 0..400 {
        press(app, Key::Tab);
        let Some(f) = focus(app) else {
            panic!("Tab left nothing focused after {stops:#?}");
        };
        if f.is_shortcuts() || stops.first().is_some_and(|(first, _)| *first == f) {
            return stops;
        }
        let ring = ring_shown(app, &f);
        stops.push((f, ring));
    }
    panic!("Tab never came back round: {stops:#?}");
}

/// Checks that every Tab stop is a named control with a ring, and returns their names.
fn check_tab_stops(app: &AppWindow, screen: &str, problems: &mut Vec<String>) -> Vec<String> {
    let stops = tab_stops(app);
    for (f, ring) in &stops {
        if f.label.trim().is_empty() {
            problems.push(format!("{screen}: a Tab stop has no name: {f:?}"));
        }
        if f.role == AccessibleRole::None || f.role == AccessibleRole::Text {
            problems.push(format!("{screen}: a Tab stop has no control role: {f:?}"));
        }
        if !ring {
            problems.push(format!("{screen}: no focus ring on {f:?}"));
        }
    }
    stops.into_iter().map(|(f, _)| f.label).collect()
}

/// The roles of things a screen reader user acts on.
fn is_control(role: AccessibleRole) -> bool {
    matches!(
        role,
        AccessibleRole::Button
            | AccessibleRole::Checkbox
            | AccessibleRole::Combobox
            | AccessibleRole::Slider
            | AccessibleRole::Spinbox
            | AccessibleRole::Tab
            | AccessibleRole::TextInput
            | AccessibleRole::Switch
            | AccessibleRole::ListItem
            | AccessibleRole::RadioButton
    )
}

/// Every control on screen has a name, and pictures either say what they show or are hidden
/// from screen readers, at the window's current height and again at 3000 px tall (so a control
/// a screen's own scrolling hides is checked too; the testing backend's element search skips
/// anything clipped away). The window goes back to the height it had before, read before the
/// change rather than reset to `WIDTH, HEIGHT`, so a caller that picked its own size keeps it.
fn audit(app: &AppWindow, screen: &str, problems: &mut Vec<String>) {
    audit_shown(app, screen, problems);
    let size = app.window().size();
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, 3000.0));
    settle(app);
    audit_shown(app, &format!("{screen} (3000 px tall)"), problems);
    app.window().set_size(size);
    settle(app);
}

/// `audit`'s checks, at whatever size the window currently is.
fn audit_shown(app: &AppWindow, screen: &str, problems: &mut Vec<String>) {
    settle(app);
    for e in app.root_element().query_descendants().find_all() {
        let Some(role) = e.accessible_role() else {
            continue;
        };
        let label = e.accessible_label().unwrap_or_default();
        let what = || {
            format!(
                "{} {}",
                e.type_name().unwrap_or_default(),
                e.id().unwrap_or_default()
            )
        };
        if is_control(role) && label.trim().is_empty() {
            problems.push(format!("{screen}: {role:?} without a name: {}", what()));
        }
        if role == AccessibleRole::Image && label.trim().is_empty() {
            problems.push(format!(
                "{screen}: a picture without a name (decorative ones take accessible-role: none): {}",
                what()
            ));
        }
        if label.contains('—') {
            problems.push(format!("{screen}: an em dash in {label:?}"));
        }
        // A pointer target is at least 24 x 24 (WCAG 2.5.8); hidden ones are 0 x 0.
        let size = e.size();
        if is_control(role)
            && size.width > 0.0
            && size.height > 0.0
            && (size.width < 24.0 || size.height < 24.0)
        {
            problems.push(format!(
                "{screen}: {role:?} {label:?} is {} x {}, under 24 x 24: {}",
                size.width,
                size.height,
                what()
            ));
        }
    }
    audit_trim_handles(app, screen, problems);
}

/// The selected clips' trim handles take the pointer on at least 24 x 24 px (WCAG 2.5.8, spec
/// 23), the part inside the clip and the part past its edge together. Neither part is a control
/// of its own, so the check above does not see them. The parts come in clip order, one of each
/// per selected clip.
fn audit_trim_handles(app: &AppWindow, screen: &str, problems: &mut Vec<String>) {
    let parts = |id: &str| -> Vec<Rect> {
        ElementHandle::find_by_element_id(app, &format!("Timeline::{id}"))
            .map(|e| rect(&e))
            .collect()
    };
    // Each handle's parts, left to right.
    for (side, lefts, rights) in [
        (
            "left",
            parts("trim-start-outside"),
            parts("trim-start-inside"),
        ),
        ("right", parts("trim-end-inside"), parts("trim-end-outside")),
    ] {
        if lefts.len() != rights.len() {
            problems.push(format!(
                "{screen}: {} and {} parts of {side} trim handles",
                lefts.len(),
                rights.len()
            ));
            continue;
        }
        for (l, r) in lefts.iter().zip(&rights) {
            let joined = (l.2 - r.0).abs() < 0.5 && l.1 == r.1 && l.3 == r.3;
            let (width, height) = (r.2 - l.0, l.3 - l.1);
            if !joined || width < 24.0 || height < 24.0 {
                problems.push(format!(
                    "{screen}: a {side} trim handle takes the pointer on {width} x {height} \
                     ({l:?} and {r:?}), under 24 x 24 or in two pieces"
                ));
            }
        }
    }
}

// The sample data: enough for every list on every screen to show a few rows.

/// The before and after split at `at` across a picture on the preview.
fn split_sample(at: f32, reversed: bool) -> SplitView {
    let label = |x, end| SplitLabelView {
        x,
        y: 60.0,
        end,
        below: false,
    };
    SplitView {
        visible: true,
        line: OverlayBox {
            x: 300.0,
            y: 180.0,
            width: 2.0,
            height: 240.0,
        },
        rotation: 0.0,
        before: label(100.0, false),
        after: label(500.0, true),
        at,
        step: 0.05,
        reversed,
    }
}

fn home_sample(app: &AppWindow) {
    let h = app.global::<HomeState>();
    h.set_projects(model(vec![
        ProjectCardView {
            name: "Lisbon weekend".into(),
            format: "16:9 · 4K".into(),
            duration: "0:42".into(),
            edited: "Edited 2 h ago".into(),
            thumbnail: picture(),
            aspect: 16.0 / 9.0,
        },
        ProjectCardView {
            name: "Morning run".into(),
            format: "9:16 · FHD".into(),
            duration: "0:18".into(),
            edited: "Edited yesterday".into(),
            thumbnail: picture(),
            aspect: 9.0 / 16.0,
        },
    ]));
    h.set_ai_ready(true);
    h.set_ai_models_summary("Whisper Small".into());
    h.set_sort_label("Last edited".into());
    h.set_output_size("3840 × 2160".into());
}

fn editor_sample(app: &AppWindow) {
    app.set_screen(Screen::Editor);
    let e = app.global::<EditorState>();
    e.set_project_name("Lisbon weekend".into());
    e.set_format_line("16:9 · 3840×2160 · 30 fps".into());
    e.set_format_label("16:9 · 4K".into());
    e.set_can_undo(true);
    e.set_can_redo(true);
    e.set_media(model(vec![
        MediaItemView {
            name: "sunset.mp4".into(),
            duration: "0:09".into(),
            kind: ClipKind::Video,
            thumbnail: picture(),
            used: true,
        },
        MediaItemView {
            name: "stamp.png".into(),
            duration: "".into(),
            kind: ClipKind::Photo,
            thumbnail: picture(),
            used: false,
        },
        MediaItemView {
            name: "guitar.mp3".into(),
            duration: "0:42".into(),
            kind: ClipKind::Audio,
            thumbnail: Image::default(),
            used: false,
        },
    ]));
    e.set_frame(picture());
    e.set_timecode("00:07.12".into());
    e.set_duration("00:42.00".into());
    e.set_zoom_label("Fit · 14%".into());
    e.set_clip_tools_enabled(true);
    e.set_can_detach_audio(true);
    let clip = |x: f32, width: f32, lane: i32, kind, label: &str, selected| TimelineClipView {
        x,
        width,
        lane,
        kind,
        label: label.into(),
        selected,
        duration: "9.2 seconds".into(),
        linked: false,
        partner: false,
        filmstrip: picture(),
        frames: ModelRc::default(),
        frame_width: 0.0,
        wave: ModelRc::default(),
        beats: ModelRc::default(),
        missing: false,
        keyframes: model(vec![30.0, 120.0]),
        effect_count: 0,
        tools: ModelRc::default(),
    };
    e.set_clips(model(vec![
        clip(0.0, 440.0, 2, ClipKind::Video, "sunset.mp4", true),
        TimelineClipView {
            missing: true,
            ..clip(442.0, 90.0, 2, ClipKind::Video, "tram.mp4", false)
        },
        clip(0.0, 600.0, 0, ClipKind::Audio, "guitar.mp3", false),
        clip(100.0, 120.0, 5, ClipKind::Caption, "We made it", false),
    ]));
    e.set_layers(model(vec![LayerView::default(); 6]));
    e.set_transitions(model(vec![TransitionView {
        x: 441.0,
        lane: 2,
        name: "Whip pan".into(),
    }]));
    e.set_current_layer(2);
    e.set_playhead(200.0);

    let i = app.global::<InspectorState>();
    i.set_has_selection(true);
    i.set_clip(ClipInspectorView {
        name: "sunset.mp4".into(),
        kind: ClipKind::Video,
        layer: 2,
        length: "9.2 s".into(),
        ..Default::default()
    });
    i.set_blends(strings(&["Normal", "Multiply", "Screen", "Overlay"]));
    i.set_color(ColorTabView {
        hues: model(vec![
            HueRangeView {
                name: "Reds".into(),
                swatch: slint::Color::from_rgb_u8(226, 54, 54),
                selected: false,
            },
            HueRangeView {
                name: "Oranges".into(),
                swatch: slint::Color::from_rgb_u8(226, 140, 54),
                selected: true,
            },
        ]),
        hsl_hint: "Adjusting oranges only, for example skin tones or sky".into(),
        luts: model(vec![
            ChoiceView {
                label: "None".into(),
                selected: true,
            },
            ChoiceView {
                label: "Cinematic".into(),
                selected: false,
            },
        ]),
        can_split: true,
        split: true,
        ..Default::default()
    });
    // The before and after split on, its handle on the preview.
    i.set_split(split_sample(0.5, false));

    let l = app.global::<LibraryState>();
    let tile = |name: &str, selected| TileView {
        name: name.into(),
        tile: picture(),
        selected,
    };
    l.set_templates(model(vec![TemplateView {
        name: "Title".into(),
        tile: picture(),
        selected: true,
        saved: false,
    }]));
    l.set_text_effects(model(vec![tile("Shadow", true), tile("Neon", false)]));
    l.set_fonts(strings(&["Geist", "Geist Mono", "Bricolage Grotesque"]));
    l.set_filters(model(vec![tile("None", true), tile("Cinematic", false)]));
    l.set_effects(model(vec![EffectView {
        name: "Cinematic".into(),
        enabled: true,
        strength: 0.8,
        ..Default::default()
    }]));
    l.set_addable_looks(strings(&["Vivid", "Fade"]));
    l.set_addable_stylized(strings(&["Mosaic", "Glitch"]));
    l.set_transitions(model(vec![tile("None", false), tile("Dissolve", true)]));
    l.set_sounds(model(vec![SoundView {
        name: "guitar.mp3".into(),
        details: "0:42 · music".into(),
        kind: ClipKind::Audio,
        selected: true,
        cleaned: false,
    }]));
    l.set_input_devices(strings(&["Built-in microphone"]));

    let c = app.global::<CaptionsState>();
    c.set_captions(model(vec![CaptionRowView {
        time: "00:06.0".into(),
        active: true,
        // A one-letter word: the narrowest a word gets, still a 24 x 24 target (#94).
        words: model(vec![
            CaptionWordView {
                text: "We".into(),
                ..Default::default()
            },
            CaptionWordView {
                text: "made".into(),
                unsure: true,
                ..Default::default()
            },
            CaptionWordView {
                text: "I".into(),
                ..Default::default()
            },
        ]),
    }]));
    c.set_languages(model(vec![CaptionLanguageView {
        label: "English".into(),
        selected: true,
    }]));
    c.set_language_names(strings(&["Detect", "English", "Polish"]));
    c.set_models(model(vec![WhisperModelView {
        name: "Whisper Small".into(),
        size: "488 MB".into(),
        note: "Balanced".into(),
        recommended: true,
        state: WhisperModelState::Installed,
        percent: 0,
    }]));
    c.set_generate_text("Generate captions".into());
    c.set_translate_sources(strings(&["English", "Polish"]));
    c.set_translate_targets(model(vec![TranslateTargetView {
        name: "Polish".into(),
        detail: "Ready".into(),
        busy: false,
    }]));
    c.set_sources(model(vec![TranscriptSourceView {
        time: "00:00".into(),
        title: "sunset.mp4".into(),
        // A one-letter word, as in the captions above (#94).
        tokens: model(vec![
            TranscriptTokenView {
                text: "Hello".into(),
                ..Default::default()
            },
            TranscriptTokenView {
                text: "I".into(),
                ..Default::default()
            },
        ]),
    }]));

    let m = app.global::<MaskState>();
    m.set_effects(strings(&["Mosaic"]));
}

fn export_sample(app: &AppWindow) {
    app.set_screen(Screen::Export);
    let x = app.global::<ExportState>();
    x.set_resolutions(model(vec![
        SegmentItem {
            label: "1080p".into(),
            detail: "".into(),
        },
        SegmentItem {
            label: "4K".into(),
            detail: "".into(),
        },
    ]));
    x.set_codecs(model(vec![
        ExportCodecView {
            name: "H.264".into(),
            note: "Plays everywhere".into(),
            available: true,
        },
        ExportCodecView {
            name: "AV1".into(),
            note: "No AV1 encoder on this GPU".into(),
            available: false,
        },
    ]));
    x.set_extras(model(vec![ExportExtraView {
        label: "Burn in captions".into(),
        checked: true,
        fixed: false,
    }]));
    x.set_strip(model(vec![picture(), picture()]));
    x.set_saved_lines(strings(&["1080p · 30 fps"]));
    x.set_saved_extras(strings(&["Captions burned in"]));
}

/// The Export pages of a project that is only sound (#326), over [`export_sample`]'s video, with
/// the texts the view model gives in English or in Polish.
fn sound_export_sample(app: &AppWindow, polish: bool) {
    export_sample(app);
    let either = |english: &str, in_polish: &str| -> SharedString {
        if polish { in_polish } else { english }.into()
    };
    let rate = |label: SharedString| SegmentItem {
        label,
        detail: "".into(),
    };
    let x = app.global::<ExportState>();
    x.set_sound_only(true);
    x.set_project_name("Lisbon weekend".into());
    x.set_project_line(either("0:42 · 2 layers", "0:42 · 2 warstwy"));
    x.set_sound_formats(model(vec![ExportCodecView {
        name: "WAV".into(),
        note: either("Lossless", "Bezstratny"),
        available: true,
    }]));
    x.set_sound_rates(model(vec![
        rate(either("44.1 kHz", "44,1 kHz")),
        rate("48 kHz".into()),
    ]));
    x.set_sound_rate(1);
    x.set_sound_label("WAV · 48 kHz · stereo".into());
    x.set_extras(model(vec![ExportExtraView {
        label: either("Project .otio", "Projekt .otio"),
        checked: true,
        fixed: false,
    }]));
    x.set_cover_aspect(1.0);
    x.set_file_name("lisbon-weekend.wav".into());
    x.set_folder("Exports".into());
    x.set_estimate(either("~8.1 MB", "~8,1 MB"));
    x.set_rate(either("1.5 Mbps · WAV", "1,5 Mb/s · WAV"));
    x.set_can_export(true);
    x.set_progress(0.62);
    x.set_percent("62%".into());
    x.set_frames_line(either("0:26 of 0:42", "0:26 z 0:42"));
    x.set_left_line(either("About 40 s left", "Zostało około 40 s"));
    x.set_settings_line(either(
        "WAV · 48 kHz · stereo · from originals",
        "WAV · 48 kHz · stereo · z oryginałów",
    ));
    x.set_failure(either(
        "There is not enough space to save the sound. Free some space and try again.",
        "Brakuje miejsca na dźwięk. Zwolnij trochę miejsca i spróbuj ponownie.",
    ));
    x.set_saved_lines(strings(&[
        &either("0:42 · 8.1 MB", "0:42 · 8,1 MB"),
        "WAV · 48 kHz · stereo",
    ]));
    x.set_saved_extras(strings(&[&either(
        "lisbon-weekend.otio · project",
        "lisbon-weekend.otio · projekt",
    )]));
}

/// The texts drawn on screen. One that has less room than it asks for goes into `problems`: its
/// end is cut off, by the "…" too, or its last line is.
fn drawn_texts(app: &AppWindow, screen: &str, problems: &mut Vec<String>) -> Vec<String> {
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::items::{ComplexText, Orientation, SimpleText, TextWrap};

    settle(app);
    let inner = WindowInner::from_pub(app.window());
    let adapter = inner.window_adapter();
    let mut texts = Vec::new();
    let mut next = vec![ItemRc::new_root(inner.component())];
    while let Some(item) = next.pop() {
        next.extend(item.next_sibling());
        next.extend(item.first_child());
        let (text, wrap) = if let Some(t) = item.downcast::<ComplexText>() {
            (t.as_pin_ref().text(), t.as_pin_ref().wrap())
        } else if let Some(t) = item.downcast::<SimpleText>() {
            (t.as_pin_ref().text(), TextWrap::NoWrap)
        } else {
            continue;
        };
        if text.is_empty() || !item.is_visible() {
            continue;
        }
        let has = item.geometry().size;
        let asks = |orientation, width| {
            let item_ref = item.borrow();
            item_ref
                .as_ref()
                .layout_info(orientation, width, &adapter, &item)
        };
        let width = asks(Orientation::Horizontal, -1.0);
        // A text that wraps needs its longest word's width, and then its lines' height.
        let wide = if wrap == TextWrap::NoWrap {
            width.preferred
        } else {
            width.min
        };
        let high = asks(Orientation::Vertical, has.width).preferred;
        if wide > has.width + 1.0 || high > has.height + 1.0 {
            problems.push(format!(
                "{screen}: {text:?} is cut: {wide} x {high} px in {} x {}",
                has.width, has.height
            ));
        }
        texts.push(text.to_string());
    }
    texts
}

/// Settings' export defaults: the codecs as Export offers them, HEVC off on this GPU.
fn export_defaults_sample(app: &AppWindow) {
    let codec = |name: &str, note: &str, available| ExportCodecView {
        name: name.into(),
        note: note.into(),
        available,
    };
    app.global::<SettingsState>().set_export_codecs(model(vec![
        codec("H.264", "Plays everywhere", true),
        codec("HEVC", "Not on this GPU", false),
        codec("AV1", "Smallest files", true),
    ]));
}

/// The states of OpenH264 the screens show: status, the switch, and a name for the report.
const OPENH264_STATES: [(OpenH264Status, bool, &str); 5] = [
    (OpenH264Status::Missing, true, "not downloaded"),
    (OpenH264Status::Downloading, true, "downloading"),
    (OpenH264Status::Failed, true, "failed"),
    (OpenH264Status::Downloaded, true, "downloaded"),
    (OpenH264Status::Downloaded, false, "turned off"),
];

fn openh264_sample(app: &AppWindow, status: OpenH264Status, enabled: bool) {
    let o = app.global::<OpenH264State>();
    o.set_status(status);
    o.set_enabled(enabled);
    let size = if status == OpenH264Status::Downloaded {
        "1.7 MB"
    } else {
        "629 kB"
    };
    o.set_size(size.into());
    o.set_detail(
        match status {
            OpenH264Status::Downloading => "42% of 629 kB",
            OpenH264Status::Failed => "Download failed its check",
            _ => "H.264 exports need it on this computer.",
        }
        .into(),
    );
    o.set_progress(0.42);
    o.set_metered_size("629 kB".into());
    settle(app);
}

fn models_sample(app: &AppWindow) {
    app.set_screen(Screen::Models);
    let m = app.global::<ModelsState>();
    m.set_groups(model(vec![ModelGroupView {
        title: "Captions".into(),
        models: model(vec![
            ModelRowView {
                id: "whisper-small".into(),
                name: "Whisper Small".into(),
                detail: "488 MB · on this computer".into(),
                action: ModelAction::Installed,
                ..Default::default()
            },
            ModelRowView {
                id: "whisper-medium".into(),
                name: "Whisper Medium".into(),
                detail: "1.5 GB".into(),
                action: ModelAction::Get,
                ..Default::default()
            },
        ]),
    }]));
}

/// Every screen and dialog, one after the other, each audited.
#[test]
fn every_control_has_a_role_and_a_name() {
    let (app, _) = window();
    let mut problems = Vec::new();

    home_sample(&app);
    audit(&app, "Home", &mut problems);
    let h = app.global::<HomeState>();
    h.set_dialog(HomeDialog::Rename);
    h.set_dialog_name("Lisbon weekend".into());
    audit(&app, "Rename project", &mut problems);
    h.set_dialog(HomeDialog::Delete);
    h.set_dialog_title("Delete Lisbon weekend?".into());
    audit(&app, "Delete project", &mut problems);
    h.set_dialog(HomeDialog::None);
    h.set_message(HomeMessage::OpenElsewhere);
    audit(&app, "Home toast", &mut problems);
    h.set_message(HomeMessage::ImportFailed);
    audit(&app, "Home import-failed toast", &mut problems);
    h.set_message(HomeMessage::None);

    // The end of the first run: "Free software runs on coffee" (#101). Home's own support bar
    // shares two of the question's button names, so "Not now" (unique to the question) is the
    // one to check for.
    let support = app.global::<SupportState>();
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Not now").count(),
        0
    );
    support.set_asking(true);
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Not now").count(),
        1
    );
    audit(&app, "Support question", &mut problems);
    support.set_asking(false);
    settle(&app);

    editor_sample(&app);
    let e = app.global::<EditorState>();
    let i = app.global::<InspectorState>();
    for (tool, name) in [
        (EditorTool::Media, "Media"),
        (EditorTool::Audio, "Audio"),
        (EditorTool::Text, "Text"),
        (EditorTool::Effects, "Effects"),
        (EditorTool::Transitions, "Transitions"),
        (EditorTool::Captions, "Captions"),
    ] {
        e.set_tool(tool);
        audit(&app, &format!("Editor, {name}"), &mut problems);
    }
    e.set_tool(EditorTool::Media);
    for (tab, name) in [
        (InspectorTab::Clip, "Clip"),
        (InspectorTab::Color, "Color"),
        (InspectorTab::Audio, "Audio"),
        (InspectorTab::Speed, "Speed"),
        (InspectorTab::Animate, "Animate"),
    ] {
        i.set_tab(tab);
        audit(&app, &format!("Inspector, {name}"), &mut problems);
    }
    i.set_tab(InspectorTab::Clip);
    let l = app.global::<LibraryState>();
    for (inspector, name) in [
        (LibraryInspector::Text, "Text inspector"),
        (LibraryInspector::EffectStack, "Effect stack"),
        (LibraryInspector::Transition, "Transition inspector"),
    ] {
        l.set_inspector(inspector);
        audit(&app, name, &mut problems);
    }
    l.set_inspector(LibraryInspector::None);
    for (stage, name) in [
        (VoiceoverStage::Ready, "Voiceover, ready"),
        (VoiceoverStage::Recording, "Voiceover, recording"),
        (VoiceoverStage::Saving, "Voiceover, saving"),
    ] {
        l.set_voiceover(stage);
        audit(&app, name, &mut problems);
    }
    l.set_voiceover(VoiceoverStage::Closed);

    let mask = app.global::<MaskState>();
    mask.set_open(true);
    audit(&app, "Mask", &mut problems);
    mask.set_open(false);
    let cutout = app.global::<CutoutState>();
    cutout.set_open(true);
    audit(&app, "Cutout", &mut problems);
    cutout.set_open(false);
    let stabilize = app.global::<StabilizeState>();
    stabilize.set_shown(true);
    audit(&app, "Stabilize", &mut problems);
    stabilize.set_shown(false);

    // Rename project from the header (#260): the dialog Home uses, over the editor.
    e.set_rename_name("Lisbon weekend".into());
    e.set_rename_shown(true);
    audit(&app, "Rename project, editor", &mut problems);
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Rename project")
            .any(|el| el.accessible_role() == Some(AccessibleRole::Groupbox)),
        "the dialog shows over the editor"
    );
    e.set_rename_shown(false);

    let c = app.global::<CaptionsState>();
    e.set_tool(EditorTool::Captions);
    c.set_edit_by_text(true);
    audit(&app, "Edit by text", &mut problems);
    // With a transcript, its words are controls too (#94).
    c.set_has_transcript(true);
    audit(&app, "Edit by text, transcribed", &mut problems);
    c.set_has_transcript(false);
    c.set_edit_by_text(false);
    c.set_setup_open(true);
    audit(&app, "Auto captions", &mut problems);
    c.set_setup_open(false);
    c.set_translate_open(true);
    audit(&app, "Translate captions", &mut problems);
    c.set_translate_open(false);
    c.set_ask_import(true);
    audit(&app, "Replace the captions", &mut problems);
    c.set_ask_import(false);

    // Editing a word (#101): "Split caption here" is unique to the word bar (the toolbar's own
    // button is named "Split caption", not "... here"); "Merge with next" is not checked here,
    // since the captions toolbar has one of its own and is on screen too.
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Split caption here").count(),
        0
    );
    c.set_picked_word("made".into());
    c.set_can_split(true);
    c.set_can_merge(true);
    c.set_picking(true);
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Split caption here").count(),
        1
    );
    audit(&app, "Edit word", &mut problems);
    c.set_picking(false);
    settle(&app);

    // Search and replace (#101).
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Close search").count(),
        0
    );
    c.set_searching(true);
    c.set_matches("3 matches".into());
    c.set_has_matches(true);
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Close search").count(),
        1
    );
    audit(&app, "Search and replace", &mut problems);
    c.set_searching(false);
    settle(&app);

    // The captions inspector's Transcribe tab (#101); the audit above only ever saw Style.
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Generate captions").count(),
        0
    );
    c.set_tab(CaptionsTab::Transcribe);
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Generate captions").count(),
        1
    );
    audit(&app, "Captions, Transcribe", &mut problems);
    c.set_tab(CaptionsTab::Style);
    settle(&app);

    e.set_tool(EditorTool::Media);

    e.set_missing_files(model(vec![MissingFileView {
        name: "tram.mp4".into(),
        kind: ClipKind::Video,
        details: "Video · 0:06".into(),
        usage: "1 clip".into(),
    }]));
    e.set_missing_shown(true);
    audit(&app, "Missing media", &mut problems);
    e.set_missing_shown(false);
    e.set_relink_body("It is shorter than the missing file.".into());
    e.set_relink_shown(true);
    audit(&app, "Not the same file", &mut problems);
    e.set_relink_shown(false);
    e.set_message(EditorMessage::LayerLocked);
    audit(&app, "Toast", &mut problems);
    e.set_message(EditorMessage::None);

    export_sample(&app);
    let x = app.global::<ExportState>();
    for (page, name) in [
        (ExportPage::Settings, "Export settings"),
        (ExportPage::Progress, "Export progress"),
        (ExportPage::Saved, "Export saved"),
    ] {
        x.set_page(page);
        audit(&app, name, &mut problems);
    }
    x.set_page(ExportPage::Settings);
    x.set_left_out(model(vec![LeftOutView {
        title: "Video · tram.mp4".into(),
        file: "/home/me/tram.mp4".into(),
    }]));
    audit(&app, "Some media is missing", &mut problems);
    x.set_left_out(ModelRc::default());
    x.set_question(ExportQuestion::Quit);
    audit(&app, "Quit and cancel export", &mut problems);
    x.set_question(ExportQuestion::None);
    x.set_codec_needs_openh264(true);
    for (status, enabled, name) in OPENH264_STATES {
        openh264_sample(&app, status, enabled);
        audit(&app, &format!("Export, OpenH264 {name}"), &mut problems);
    }
    x.set_codec_needs_openh264(false);

    models_sample(&app);
    audit(&app, "AI models", &mut problems);
    app.global::<ModelsState>().set_metered_prompt(true);
    audit(&app, "Metered prompt", &mut problems);
    app.global::<ModelsState>().set_metered_prompt(false);

    // Removing an installed model (#101): `removing-id` is private to `ModelsScreen`, so open
    // the question through the row's own button instead.
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Remove").count(),
        0
    );
    ElementHandle::find_by_accessible_label(&app, "Remove Whisper Small")
        .next()
        .expect("the Remove Whisper Small button")
        .invoke_accessible_default_action();
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Remove").count(),
        1
    );
    audit(&app, "Remove model", &mut problems);
    press(&app, Key::Escape);

    app.set_screen(Screen::Settings);
    app.global::<SettingsState>()
        .set_folders(model(vec![FolderView {
            name: "Projects".into(),
            path: "/home/me/Videos/Clipra".into(),
        }]));
    export_defaults_sample(&app);
    audit(&app, "Settings", &mut problems);

    // "Clear proxies and caches?" (#101): `confirm-clear` is private to `SettingsScreen`, so
    // open it through the button it answers for, as `settings_clear_says_what_it_clears` does.
    app.global::<SettingsState>()
        .set_cache_size("1.2 GB".into());
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Clear").count(),
        0
    );
    ElementHandle::find_by_accessible_label(&app, "Clear proxies and caches")
        .next()
        .expect("the Clear proxies and caches button")
        .invoke_accessible_default_action();
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Clear").count(),
        1
    );
    audit(&app, "Clear proxies and caches", &mut problems);
    press(&app, Key::Escape);

    for (status, enabled, name) in OPENH264_STATES {
        openh264_sample(&app, status, enabled);
        audit(&app, &format!("Settings, OpenH264 {name}"), &mut problems);
    }
    app.global::<OpenH264State>().set_metered_prompt(true);
    audit(&app, "OpenH264 metered prompt", &mut problems);
    app.global::<OpenH264State>().set_metered_prompt(false);
    app.set_screen(Screen::Licenses);
    app.global::<LicensesState>().set_rows(model(vec![
        LicenseRow {
            title: "Components".into(),
            license: "".into(),
            heading: true,
        },
        LicenseRow {
            title: "Slint".into(),
            license: "Royalty-free 2.0".into(),
            heading: false,
        },
    ]));
    audit(&app, "Licenses", &mut problems);
    app.set_screen(Screen::Onboarding);
    let o = app.global::<OnboardingState>();
    o.set_choices(model(vec![ModelChoice {
        title: "Whisper Small".into(),
        detail: "Balanced".into(),
        size: "488 MB".into(),
        selected: true,
        installed: false,
    }]));
    o.set_notices(model(vec![FirstRunNotice {
        title: "No hardware H.264 decoding".into(),
        body: "Clipra decodes H.264 on the CPU.".into(),
    }]));
    audit(&app, "Onboarding", &mut problems);
    app.set_screen(Screen::Reframe);
    app.global::<ReframeState>().set_ratios(model(vec![
        SegmentItem {
            label: "9:16".into(),
            detail: "".into(),
        },
        SegmentItem {
            label: "1:1".into(),
            detail: "".into(),
        },
    ]));
    let r = app.global::<ReframeState>();
    r.set_source_description("Source frame with a 9:16 crop window".into());
    r.set_result_description("Reframed 9:16 result".into());
    r.set_create_label("Create 9:16 copy".into());
    audit(&app, "Auto-reframe", &mut problems);

    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The trim handles take the pointer on at least 24 x 24 px at any clip width (#100): a clip
/// under 72 px leaves its handles less than 24 px inside it, and they make up the rest past
/// its edges. From 16 px (a third of a second at the default zoom) to 440 px, and on L6, the
/// shortest lane.
#[test]
fn trim_handles_take_24_px_at_any_clip_width() {
    let (app, _) = window();
    editor_sample(&app);
    let clip = |x: f32, width: f32, lane: i32| TimelineClipView {
        x,
        width,
        lane,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        duration: "1 second".into(),
        selected: true,
        ..Default::default()
    };
    let e = app.global::<EditorState>();
    e.set_clips(model(vec![
        clip(20.0, 16.0, 0),
        clip(60.0, 40.0, 0),
        clip(120.0, 60.0, 0),
        clip(200.0, 72.0, 0),
        clip(300.0, 440.0, 0),
        clip(20.0, 16.0, 5),
    ]));
    settle(&app);
    // Only the handles: a clip narrower than 24 px is itself a smaller target than the audit
    // allows, its width being its duration.
    let mut problems = Vec::new();
    audit_trim_handles(&app, "Editor, selected clips", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    // Every handle was measured.
    for id in [
        "trim-start-outside",
        "trim-start-inside",
        "trim-end-inside",
        "trim-end-outside",
    ] {
        let found = ElementHandle::find_by_element_id(&app, &format!("Timeline::{id}")).count();
        assert_eq!(found, 6, "{id}");
    }
}

/// The number in a "Keyframe N" button's label (the new per-keyframe buttons inside a selected
/// clip's list item, #188), never the inspector's own un-numbered "Keyframe" marks
/// (`inspector/clip-tab.slint:61`, shown only when the inspector's clip has keyframes, which the
/// samples below leave empty).
fn keyframe_button_number(el: &ElementHandle) -> Option<u32> {
    if el.accessible_role() != Some(AccessibleRole::Button) {
        return None;
    }
    el.accessible_label()?
        .strip_prefix("Keyframe ")?
        .parse()
        .ok()
}

/// A selected clip's keyframes are buttons inside its own list item (#188): #187 moved the
/// markers that take the pointer into a loop of their own, after the trim handles' reach and
/// outside every clip, which also took their accessible buttons out of the clip
/// (`accessible_descendents`, i-slint-core's AccessKit tree follows the element tree, not what
/// is drawn on top). A quiet button per keyframe, inside the clip, at the marker's own place,
/// puts them back.
#[test]
fn a_selected_clips_keyframes_are_buttons_inside_it() {
    let (app, _) = window();
    editor_sample(&app);
    let e = app.global::<EditorState>();

    let keyframe_clicks = Rc::new(RefCell::new(Vec::new()));
    let log = keyframe_clicks.clone();
    e.on_timeline_keyframe_clicked(move |i, k| log.borrow_mut().push((i, k)));
    let clip_clicks = Rc::new(RefCell::new(Vec::new()));
    let log = clip_clicks.clone();
    e.on_clip_clicked(move |i| log.borrow_mut().push(i));

    let clip = |x: f32, width: f32, lane: i32, label: &str, keyframes: &[f32]| TimelineClipView {
        x,
        width,
        lane,
        kind: ClipKind::Video,
        label: label.into(),
        duration: "9.2 seconds".into(),
        selected: true,
        keyframes: model(keyframes.to_vec()),
        ..Default::default()
    };

    struct Case {
        name: &'static str,
        clips: Vec<TimelineClipView>,
        scroll: f32,
        // Each clip's own keyframe count, for the "inside" check's expected labels.
        keyframes: Vec<usize>,
    }
    let cases = [
        Case {
            name: "one clip, both edges",
            clips: vec![clip(0.0, 200.0, 0, "a.mp4", &[0.0, 100.0, 200.0])],
            scroll: 0.0,
            keyframes: vec![3],
        },
        Case {
            name: "two clips",
            clips: vec![
                clip(0.0, 200.0, 0, "a.mp4", &[40.0, 160.0]),
                clip(300.0, 150.0, 1, "b.mp4", &[70.0]),
            ],
            scroll: 0.0,
            keyframes: vec![2, 1],
        },
        Case {
            name: "two clips, scrolled",
            clips: vec![
                clip(0.0, 200.0, 0, "a.mp4", &[40.0, 160.0]),
                clip(300.0, 150.0, 1, "b.mp4", &[70.0]),
            ],
            scroll: 40.0,
            keyframes: vec![2, 1],
        },
    ];

    let mut problems = Vec::new();
    for Case {
        name,
        clips,
        scroll,
        keyframes,
    } in cases
    {
        e.set_clips(model(clips));
        e.set_timeline_scroll(scroll);
        settle(&app);
        keyframe_clicks.borrow_mut().clear();
        clip_clicks.borrow_mut().clear();

        let clip_handles: Vec<_> =
            ElementHandle::find_by_element_id(&app, "Timeline::clip").collect();
        assert_eq!(clip_handles.len(), keyframes.len(), "{name}: clip elements");

        // Inside: each clip's list item holds its own buttons, "Keyframe 1" to "Keyframe n", in
        // order, and nothing else named "Keyframe N".
        let mut inside_buttons = Vec::new();
        for (ci, clip_el) in clip_handles.iter().enumerate() {
            let found: Vec<ElementHandle> = clip_el
                .query_descendants()
                .match_predicate(|el| keyframe_button_number(el).is_some())
                .find_all()
                .into_iter()
                .collect();
            let labels: Vec<String> = found
                .iter()
                .map(|el| el.accessible_label().unwrap().to_string())
                .collect();
            let want: Vec<String> = (1..=keyframes[ci])
                .map(|n| format!("Keyframe {n}"))
                .collect();
            if labels != want {
                problems.push(format!(
                    "{name}: inside: clip {ci} holds {labels:?}, wants {want:?}"
                ));
            }
            inside_buttons.extend(found);
        }
        let window_total = app
            .root_element()
            .query_descendants()
            .match_predicate(|el| keyframe_button_number(el).is_some())
            .find_all()
            .len();
        if window_total != inside_buttons.len() {
            problems.push(format!(
                "{name}: only: {window_total} \"Keyframe N\" buttons in the window, {} inside a clip",
                inside_buttons.len()
            ));
        }

        // Place: each button sits at its marker's rectangle, 24 x 24, in the same order the
        // markers' own loop draws them (both loops run over the same clips and keyframes).
        let markers: Vec<Rect> = ElementHandle::find_by_element_id(&app, "Timeline::marker")
            .map(|e| rect(&e))
            .collect();
        if markers.len() != inside_buttons.len() {
            problems.push(format!(
                "{name}: place: {} markers, {} buttons",
                markers.len(),
                inside_buttons.len()
            ));
        } else {
            for (el, marker) in inside_buttons.iter().zip(&markers) {
                let r = rect(el);
                let size = el.size();
                let close = (r.0 - marker.0).abs() < 0.5
                    && (r.1 - marker.1).abs() < 0.5
                    && (r.2 - marker.2).abs() < 0.5
                    && (r.3 - marker.3).abs() < 0.5;
                if !close || size.width != 24.0 || size.height != 24.0 {
                    problems.push(format!(
                        "{name}: place: {:?} is {} x {} at {r:?}, wants 24 x 24 at {marker:?}",
                        el.accessible_label().unwrap_or_default(),
                        size.width,
                        size.height
                    ));
                }
            }
        }

        // Action: the last clip's "Keyframe 1" calls timeline-keyframe-clicked once, with that
        // clip's own index and keyframe 0, and never clip-clicked. Any clip but the first: on
        // clip 0 a swapped (keyframe, clip) call would pass unnoticed, both being 0.
        let last = clip_handles.len() - 1;
        let Some(kf1) = clip_handles[last]
            .query_descendants()
            .match_predicate(|el| {
                el.accessible_label()
                    .is_some_and(|label| label == "Keyframe 1")
            })
            .find_all()
            .into_iter()
            .next()
        else {
            problems.push(format!(
                "{name}: action: no \"Keyframe 1\" inside the last clip"
            ));
            continue;
        };
        kf1.invoke_accessible_default_action();
        settle(&app);
        let got = keyframe_clicks.borrow().clone();
        if got != [(last as i32, 0)] || !clip_clicks.borrow().is_empty() {
            problems.push(format!(
                "{name}: action: timeline-keyframe-clicked {got:?}, clip-clicked {:?}, wants [({last}, 0)] and none",
                clip_clicks.borrow()
            ));
        }
        keyframe_clicks.borrow_mut().clear();
        clip_clicks.borrow_mut().clear();
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Tab goes through Home in reading order: header, quick actions, the AI status, the projects,
/// then New project; every stop shows a ring; Space and Enter press the focused control.
#[test]
fn tab_goes_through_home_in_order() {
    let (app, keys) = window();
    home_sample(&app);
    let mut problems = Vec::new();
    let stops = check_tab_stops(&app, "Home", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let at = |label: &str| {
        stops
            .iter()
            .position(|s| s == label)
            .unwrap_or_else(|| panic!("Tab never reaches {label:?}: {stops:?}"))
    };
    let order = [
        "Search projects",
        "AI models",
        "Settings",
        "Auto captions",
        "Text card",
        "Mosaic layout",
        "Import media",
        "Manage AI models",
        "Import project",
        "Sort by Last edited",
        "Lisbon weekend, 16:9 · 4K, 0:42, Edited 2 h ago",
        "Morning run, 9:16 · FHD, 0:18, Edited yesterday",
        "9:16 Reels",
        "16:9 YouTube",
        "Single",
        "HD",
        "24",
        "Black background",
        "Create project",
    ];
    let positions: Vec<usize> = order.iter().map(|l| at(l)).collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "out of order: {stops:#?}"
    );

    // Enter on a project opens it; Space on a quick action presses it.
    let opened = Rc::new(RefCell::new(Vec::new()));
    let log = opened.clone();
    let h = app.global::<HomeState>();
    h.on_open_project(move |i| log.borrow_mut().push(i));
    let captions = Rc::new(RefCell::new(0));
    let count = captions.clone();
    h.on_auto_captions(move || *count.borrow_mut() += 1);
    app.invoke_focus_shortcuts();
    while focused_label(&app) != "Morning run, 9:16 · FHD, 0:18, Edited yesterday" {
        press(&app, Key::Tab);
    }
    press(&app, Key::Return);
    assert_eq!(*opened.borrow(), [1]);
    while focused_label(&app) != "Auto captions" {
        press(&app, Key::Tab);
    }
    press(&app, " ");
    assert_eq!(*captions.borrow(), 1);
    // The keys a control takes don't reach the shortcuts.
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());

    // The Menu key on a project opens its menu, as a right click does.
    while focused_label(&app) != "Morning run, 9:16 · FHD, 0:18, Edited yesterday" {
        press(&app, Key::Tab);
    }
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Rename").count(),
        0
    );
    press(&app, Key::Menu);
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Rename").count() > 0,
        "the project menu opened"
    );
    press(&app, Key::Escape);
    while focused_label(&app) != "Auto captions" {
        press(&app, Key::Tab);
    }

    // Shift+Tab goes back.
    press_with(&app, Key::Shift, Key::Tab);
    assert_eq!(focused_label(&app), "Settings");
}

/// Tab goes through the editor: header, tool rail, library, preview, inspector, timeline toolbar,
/// the layers' toggles and the clips, each with a ring.
#[test]
fn tab_goes_through_the_editor_in_order() {
    let (app, keys) = window();
    editor_sample(&app);
    app.global::<EditorState>().set_compare_available(true);
    // The name is still read out inside the button that renames the project (#260).
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Lisbon weekend").count(),
        1
    );
    let mut problems = Vec::new();
    let stops = check_tab_stops(&app, "Editor", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let at = |label: &str| {
        stops
            .iter()
            .position(|s| s.starts_with(label))
            .unwrap_or_else(|| panic!("Tab never reaches {label:?}: {stops:#?}"))
    };
    let order = [
        "Close project",
        "Rename project",
        "Undo",
        "Redo",
        "Format 16:9 · 4K",
        "Export",
        "Media",
        "Captions",
        "Import media",
        "This project",
        "sunset.mp4, 0:09",
        "Previous frame",
        "Play",
        "Next frame",
        "Hold to compare with the original",
        "Full screen preview",
        "Clip",
        "Split",
        "Snap",
        "Ripple",
        "Timeline zoom",
        "Hide layer L1",
        "Lock layer L6",
        "Video sunset.mp4",
        "Video tram.mp4",
        "Missing media",
        "Transition Whip pan",
    ];
    let positions: Vec<usize> = order.iter().map(|l| at(l)).collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "out of order: {stops:#?}"
    );
    // Rename project comes right after Close project, right before Undo (#260).
    let close = at("Close project");
    assert_eq!(
        stops[close + 1..close + 3],
        ["Rename project", "Undo"],
        "{stops:#?}"
    );
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());

    // Enter or Space on the name asks for a new one (#260), and neither reaches the shortcuts.
    let asked = Rc::new(RefCell::new(0));
    let count = asked.clone();
    app.global::<EditorState>()
        .on_rename_clicked(move || *count.borrow_mut() += 1);
    app.invoke_focus_shortcuts();
    while focused_label(&app) != "Rename project" {
        press(&app, Key::Tab);
    }
    press(&app, Key::Return);
    press(&app, " ");
    assert_eq!(*asked.borrow(), 2);
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());

    // Enter on a clip selects it; the Menu key on it is taken (it opens the clip menu).
    let clicked = Rc::new(RefCell::new(Vec::new()));
    let log = clicked.clone();
    app.global::<EditorState>()
        .on_clip_clicked(move |i| log.borrow_mut().push(i));
    app.invoke_focus_shortcuts();
    while !focused_label(&app).starts_with("Audio guitar.mp3") {
        press(&app, Key::Tab);
    }
    press(&app, Key::Return);
    assert_eq!(*clicked.borrow(), [2]);

    // With Ctrl or Shift, Enter or Space adds it to the selection or takes it out (#261).
    let toggled = Rc::new(RefCell::new(Vec::new()));
    let log = toggled.clone();
    app.global::<EditorState>()
        .on_clip_toggled(move |i| log.borrow_mut().push(i));
    press_with(&app, Key::Control, Key::Space);
    press_with(&app, Key::Shift, Key::Return);
    assert_eq!(*toggled.borrow(), [2, 2]);
    assert_eq!(*clicked.borrow(), [2], "a toggle is no plain click");
}

/// The before and after divider's handle is a slider the keyboard moves (#15): Left and Right
/// ask for a step each way, swapped on a flipped clip (whose source runs right to left on
/// screen); a screen reader's increment is always a step up; it reads the divider's place in
/// percent of the picture.
#[test]
fn the_before_and_after_divider_moves_with_the_arrows() {
    let (app, keys) = window();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Color);
    settle(&app);
    let steps = Rc::new(RefCell::new(Vec::new()));
    let log = steps.clone();
    let weak = app.as_weak();
    // As the view model does: the divider moves a step per step asked, kept on the picture.
    i.on_split_stepped(move |n| {
        log.borrow_mut().push(n);
        let app = weak.unwrap();
        let state = app.global::<InspectorState>();
        let split = state.get_split();
        state.set_split(SplitView {
            at: (split.at + n as f32 * split.step).clamp(0.0, 1.0),
            ..split
        });
    });
    let handle = || {
        ElementHandle::find_by_accessible_label(&app, "Before and after divider")
            .next()
            .expect("the divider's handle")
    };
    let value = || handle().accessible_value().unwrap_or_default().to_string();
    assert_eq!(handle().accessible_role(), Some(AccessibleRole::Slider));
    assert_eq!(
        (
            handle().accessible_value_minimum(),
            handle().accessible_value_maximum(),
            handle().accessible_value_step()
        ),
        (Some(0.0), Some(100.0), Some(5.0))
    );
    let switch = ElementHandle::find_by_accessible_label(&app, "Before and after")
        .next()
        .expect("the switch");
    assert_eq!(switch.accessible_role(), Some(AccessibleRole::Switch));
    assert_eq!(switch.accessible_checked(), Some(true));

    app.invoke_focus_shortcuts();
    for _ in 0..100 {
        if focused_label(&app) == "Before and after divider" {
            break;
        }
        press(&app, Key::Tab);
    }
    assert_eq!(focused_label(&app), "Before and after divider");
    assert_eq!(value(), "50");
    press(&app, Key::RightArrow);
    assert_eq!(value(), "55");
    press(&app, Key::LeftArrow);
    press(&app, Key::LeftArrow);
    assert_eq!(value(), "45");
    assert_eq!(*steps.borrow(), [1, -1, -1]);

    // Flipped, Right moves the divider right on screen: towards the source's left.
    i.set_split(split_sample(0.45, true));
    settle(&app);
    press(&app, Key::RightArrow);
    assert_eq!(value(), "40");
    press(&app, Key::LeftArrow);
    assert_eq!(value(), "45");
    handle().invoke_accessible_increment_action();
    settle(&app);
    assert_eq!(value(), "50");
    handle().invoke_accessible_decrement_action();
    settle(&app);
    assert_eq!(value(), "45");
    assert_eq!(*steps.borrow(), [1, -1, -1, -1, 1, 1, -1]);
    // The arrows never reached the shortcuts.
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());
}

/// Space plays from the shortcuts; on a focused button it presses the button; Esc gives the
/// keyboard back to the shortcuts, and so does a click on the timeline.
#[test]
fn esc_and_clicks_give_the_keyboard_back_to_the_shortcuts() {
    let (app, keys) = window();
    editor_sample(&app);
    app.invoke_focus_shortcuts();
    press(&app, " ");
    assert_eq!(*keys.borrow(), [" "]);

    let undone = Rc::new(RefCell::new(0));
    let count = undone.clone();
    app.global::<EditorState>()
        .on_undo(move || *count.borrow_mut() += 1);
    while focused_label(&app) != "Undo" {
        press(&app, Key::Tab);
    }
    press(&app, " ");
    assert_eq!(*undone.borrow(), 1);
    assert_eq!(keys.borrow().len(), 1);

    press(&app, Key::Escape);
    assert!(focus(&app).unwrap().is_shortcuts());
    assert_eq!(
        keys.borrow().len(),
        1,
        "the first Esc only leaves the button"
    );
    press(&app, " ");
    assert_eq!(keys.borrow().last().unwrap(), " ");

    // A click on a clip, while a field has the keyboard, gives it back to the shortcuts.
    while focused_label(&app) != "Undo" {
        press(&app, Key::Tab);
    }
    let clip =
        ElementHandle::find_by_accessible_label(&app, "Audio guitar.mp3, 9.2 seconds, layer L1")
            .next()
            .expect("the guitar clip");
    clip.mock_single_click(PointerEventButton::Left);
    settle(&app);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
}

/// A dialog keeps the keyboard: its first control takes the focus, Tab and Shift+Tab go round
/// its controls only, keys don't reach the shortcuts behind it, Esc closes it, and the keyboard
/// goes back to where it was.
#[test]
fn dialogs_keep_the_keyboard() {
    let (app, keys) = window();
    home_sample(&app);
    let h = app.global::<HomeState>();
    let cancelled = Rc::new(RefCell::new(0));
    let count = cancelled.clone();
    let weak = app.as_weak();
    h.on_dialog_cancelled(move || {
        *count.borrow_mut() += 1;
        let app = weak.unwrap();
        app.global::<HomeState>().set_dialog(HomeDialog::None);
    });
    app.invoke_focus_shortcuts();
    h.set_dialog_title("Delete Lisbon weekend?".into());
    h.set_dialog(HomeDialog::Delete);
    settle(&app);
    assert_eq!(
        focused_label(&app),
        "Cancel",
        "the safe answer takes the focus"
    );
    let f = focus(&app).unwrap();
    assert!(ring_shown(&app, &f));
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Delete");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Cancel", "Tab goes round the dialog");
    press_with(&app, Key::Shift, Key::Tab);
    assert_eq!(focused_label(&app), "Delete", "and so does Shift+Tab");
    press(&app, "s");
    press(&app, Key::Delete);
    assert!(
        keys.borrow().is_empty(),
        "keys reached the shortcuts: {:?}",
        keys.borrow()
    );
    press(&app, Key::Escape);
    assert_eq!(*cancelled.borrow(), 1);
    assert_eq!(h.get_dialog(), HomeDialog::None);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
    press(&app, " ");
    assert_eq!(*keys.borrow(), [" "]);

    // Rename: the name takes the focus with its text selected; typing stays in the field.
    h.set_dialog_name("Lisbon weekend".into());
    h.set_dialog(HomeDialog::Rename);
    settle(&app);
    assert_eq!(focus(&app).unwrap().role, AccessibleRole::TextInput);
    assert_eq!(focused_label(&app), "Name");
    press(&app, "x");
    assert_eq!(h.get_dialog_name(), "x");
    press_with(&app, Key::Control, "b");
    press(&app, Key::Backspace);
    assert_eq!(h.get_dialog_name(), "");
    assert_eq!(keys.borrow().len(), 1, "{:?}", keys.borrow());
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Cancel");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Save");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Name");
    press(&app, Key::Escape);
    assert_eq!(*cancelled.borrow(), 2);

    // The end of the first run: "Free software runs on coffee" (#101), over Home. Its three
    // buttons share two names with Home's own support bar behind it, so Tab is checked by
    // staying inside the card's rectangle, not by name (`dialog_stops`'s `behind` would not
    // catch a Tab that left the card for the bar). Which button takes the focus first is not
    // asserted (out of scope, #101): the stops are compared as a cycle instead.
    let support = app.global::<SupportState>();
    let closed = Rc::new(RefCell::new(0));
    let count = closed.clone();
    let weak = app.as_weak();
    support.on_closed(move || {
        *count.borrow_mut() += 1;
        let app = weak.unwrap();
        app.global::<SupportState>().set_asking(false);
        app.invoke_focus_shortcuts();
    });
    app.invoke_focus_shortcuts();
    support.set_asking(true);
    settle(&app);
    let card = ElementHandle::find_by_accessible_label(&app, "Free software runs on coffee")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
        .expect("the support card");
    let card_rect = rect(&card);
    let stops = dialog_stops(&app, &[]);
    assert_eq!(stops.len(), 3, "{stops:#?}");
    for (f, _) in &stops {
        let (x, y, w, h) = f.rect;
        assert!(
            card_rect.0 <= x && x + w <= card_rect.2 && card_rect.1 <= y && y + h <= card_rect.3,
            "{f:?} is outside the card {card_rect:?}"
        );
    }
    let mut problems = Vec::new();
    check_stops(&stops, "Support question", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    press_with(&app, Key::Shift, Key::Tab);
    assert_eq!(
        focus(&app).unwrap(),
        stops.last().unwrap().0,
        "Shift+Tab should go the other way round the cycle: {stops:#?}"
    );
    let before = keys.borrow().len();
    press(&app, "s");
    press(&app, Key::Delete);
    assert_eq!(
        keys.borrow().len(),
        before,
        "keys reached the shortcuts: {:?}",
        keys.borrow()
    );
    press(&app, Key::Escape);
    assert_eq!(*closed.borrow(), 1);
    assert!(!support.get_asking());
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
    press(&app, " ");
    assert_eq!(
        keys.borrow().len(),
        before + 1,
        "Space should reach the shortcuts after Esc"
    );

    // A dialog over the editor: the Missing media sheet.
    editor_sample(&app);
    let e = app.global::<EditorState>();
    e.set_missing_files(model(vec![MissingFileView {
        name: "tram.mp4".into(),
        kind: ClipKind::Video,
        details: "Video · 0:06".into(),
        usage: "1 clip".into(),
    }]));
    app.invoke_focus_shortcuts();
    e.set_missing_shown(true);
    settle(&app);
    assert_eq!(focused_label(&app), "Close");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Find file");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Close");
    press(&app, Key::Escape);
    assert!(!e.get_missing_shown());
    settle(&app);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));

    // Rename project over the editor (#260), as on Home: the name takes the focus with its text
    // selected, typing stays in the field, Tab goes round the dialog, Esc cancels and Space
    // plays again; Enter saves.
    let answers = Rc::new(RefCell::new(Vec::new()));
    for (answer, confirmed) in [("cancelled", false), ("confirmed", true)] {
        let log = answers.clone();
        let weak = app.as_weak();
        let close = move || {
            log.borrow_mut().push(answer);
            weak.unwrap()
                .global::<EditorState>()
                .set_rename_shown(false);
        };
        if confirmed {
            e.on_rename_confirmed(close);
        } else {
            e.on_rename_cancelled(close);
        }
    }
    app.invoke_focus_shortcuts();
    e.set_rename_name("Lisbon weekend".into());
    e.set_rename_shown(true);
    settle(&app);
    assert_eq!(focus(&app).unwrap().role, AccessibleRole::TextInput);
    assert_eq!(focused_label(&app), "Name");
    let before = keys.borrow().len();
    press(&app, "x");
    assert_eq!(e.get_rename_name(), "x", "the name was selected");
    press_with(&app, Key::Control, "b");
    press(&app, Key::Backspace);
    press(&app, " ");
    assert_eq!(e.get_rename_name(), " ");
    assert_eq!(
        keys.borrow().len(),
        before,
        "keys reached the shortcuts: {:?}",
        keys.borrow()
    );
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Cancel");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Save");
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Name");
    press(&app, Key::Escape);
    assert_eq!(*answers.borrow(), ["cancelled"]);
    assert!(!e.get_rename_shown());
    settle(&app);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
    press(&app, " ");
    assert_eq!(
        keys.borrow().len(),
        before + 1,
        "Space should reach the shortcuts"
    );

    e.set_rename_name("Lisbon weekend".into());
    e.set_rename_shown(true);
    settle(&app);
    press(&app, "L");
    press(&app, Key::Return);
    assert_eq!(*answers.borrow(), ["cancelled", "confirmed"]);
    assert_eq!(e.get_rename_name(), "L");
    settle(&app);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
}

/// Rename project opened from the keyboard (#260): when it closes, either way, the keyboard goes
/// to the shortcuts as the view model asks, not back to the name's button, so Space plays again
/// instead of asking for a name once more.
#[test]
fn renaming_from_the_keyboard_gives_the_keyboard_to_the_shortcuts() {
    let (app, keys) = window();
    editor_sample(&app);
    let e = app.global::<EditorState>();
    let asked = Rc::new(RefCell::new(0));
    let count = asked.clone();
    let weak = app.as_weak();
    e.on_rename_clicked(move || {
        *count.borrow_mut() += 1;
        let app = weak.unwrap();
        let e = app.global::<EditorState>();
        e.set_rename_name("Lisbon weekend".into());
        e.set_rename_shown(true);
    });
    // As the view model answers: the dialog goes, and the shortcuts take the keyboard.
    for confirmed in [false, true] {
        let weak = app.as_weak();
        let answered = move || {
            let app = weak.unwrap();
            app.global::<EditorState>().set_rename_shown(false);
            app.invoke_focus_shortcuts();
        };
        if confirmed {
            e.on_rename_confirmed(answered);
        } else {
            e.on_rename_cancelled(answered);
        }
    }
    for (how, close) in [("Esc", Key::Escape), ("Enter", Key::Return)] {
        app.invoke_focus_shortcuts();
        while focused_label(&app) != "Rename project" {
            press(&app, Key::Tab);
        }
        press(&app, Key::Return);
        assert!(e.get_rename_shown(), "{how}");
        assert_eq!(focused_label(&app), "Name", "{how}");
        press(&app, close);
        assert!(!e.get_rename_shown(), "{how}");
        settle(&app);
        assert!(
            focus(&app).unwrap().is_shortcuts(),
            "{how}: {:?}",
            focus(&app)
        );
        let before = keys.borrow().len();
        press(&app, " ");
        assert_eq!(
            keys.borrow().len(),
            before + 1,
            "{how}: Space should reach the shortcuts"
        );
    }
    assert_eq!(*asked.borrow(), 2);
}

/// A text field keeps the keys it uses and the ones it refuses: typing in the inspector's
/// numbers never plays, splits or deletes; Tab moves on; Esc gives the keyboard back.
#[test]
fn text_fields_keep_their_keys() {
    let (app, keys) = window();
    editor_sample(&app);
    app.invoke_focus_shortcuts();
    while focus(&app).unwrap().role != AccessibleRole::TextInput {
        press(&app, Key::Tab);
    }
    let field = focused_label(&app);
    for k in ["s", " ", "n", "j", "1", "\\"] {
        press(&app, k);
    }
    press(&app, Key::Backspace);
    press(&app, Key::LeftArrow);
    press(&app, Key::Home);
    press_with(&app, Key::Control, "b");
    press_with(&app, Key::Control, "d");
    press_with(&app, Key::Control, "y");
    assert!(
        keys.borrow().is_empty(),
        "keys typed in {field:?} reached the shortcuts: {:?}",
        keys.borrow()
    );
    // Export, Import media and Settings still work from a field.
    press_with(&app, Key::Control, "e");
    assert_eq!(*keys.borrow(), ["Ctrl+e"]);
    press(&app, Key::Escape);
    assert!(focus(&app).unwrap().is_shortcuts());
    press(&app, "s");
    assert_eq!(keys.borrow().last().unwrap(), "s");
}

/// Hold-to-compare (#17): the button shows only while the selected clip has a filter, a pointer
/// press and release on it turn it on then off, and `\` reaches the shortcuts' press and release
/// callbacks the same way (typed into a field instead: `text_fields_keep_their_keys`). Also
/// checks that a release carries `control` set when Ctrl was pressed during the hold and `\` let
/// go first (finding 2 of PR #76's review); `key_released` itself is not reached here, since no
/// test here builds an `EditorVm`.
#[test]
fn hold_to_compare_shows_with_a_filter_and_follows_the_press() {
    let (app, keys) = window();
    editor_sample(&app);
    let e = app.global::<EditorState>();
    let held = Rc::new(RefCell::new(Vec::new()));
    let log = held.clone();
    e.on_compare_held(move |on| log.borrow_mut().push(on));
    let label = "Hold to compare with the original";

    e.set_compare_available(false);
    settle(&app);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, label).count(),
        0
    );

    e.set_compare_available(true);
    settle(&app);
    let button = || {
        ElementHandle::find_by_accessible_label(&app, label)
            .next()
            .expect("the compare button")
    };
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, label).count(),
        1
    );
    assert_eq!(button().accessible_role(), Some(AccessibleRole::Button));

    let p = button().absolute_position();
    let s = button().size();
    let at = slint::LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: at });
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: at,
        button: PointerEventButton::Left,
    });
    settle(&app);
    assert_eq!(*held.borrow(), [true]);
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: at,
        button: PointerEventButton::Left,
    });
    settle(&app);
    assert_eq!(*held.borrow(), [true, false]);

    // `\` reaches the shortcuts' press and release callbacks the same way.
    let released = Rc::new(RefCell::new(Vec::new()));
    let log = released.clone();
    app.on_key_released(move |text, control, _, _| {
        log.borrow_mut().push((text.to_string(), control));
        true
    });
    app.invoke_focus_shortcuts();
    press(&app, "\\");
    assert_eq!(*keys.borrow(), ["\\"]);
    assert_eq!(*released.borrow(), [("\\".to_string(), false)]);

    // Ctrl pressed while `\` is held, `\` let go first: Slint carries the modifiers held at
    // release time (finding 2 of PR #76's review), so the release still gets `control` set.
    // `key_released` must not take that as a sign the hold never started a compare.
    released.borrow_mut().clear();
    let ctrl = SharedString::from(Key::Control);
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "\\".into() });
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "\\".into() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
    settle(&app);
    // Ctrl's own release reaches the callback too (a different text); only the backslash one matters here.
    let backslash: Vec<_> = released
        .borrow()
        .iter()
        .filter(|(text, _)| text == "\\")
        .cloned()
        .collect();
    assert_eq!(backslash, [("\\".to_string(), true)]);
}

/// A rectangle on screen: left, top, right, bottom.
type Rect = (f32, f32, f32, f32);

fn rect(el: &ElementHandle) -> Rect {
    let p = el.absolute_position();
    let s = el.size();
    (p.x, p.y, p.x + s.width, p.y + s.height)
}

/// The transport under the preview, and what it shows, by accessible label, with each one's
/// rectangle.
fn transport_controls(app: &AppWindow) -> (Rect, Vec<(String, Rect)>) {
    let transport = ElementHandle::find_by_element_id(app, "PreviewPane::transport")
        .next()
        .expect("the preview's transport");
    let controls = transport
        .query_descendants()
        .match_predicate(|el| {
            el.accessible_role()
                .is_some_and(|role| role != AccessibleRole::None)
                && el.accessible_label().is_some_and(|label| !label.is_empty())
        })
        .find_all()
        .into_iter()
        .map(|el| (el.accessible_label().unwrap().to_string(), rect(&el)))
        .collect();
    (rect(&transport), controls)
}

/// No control of the transport overlaps another, at every width of the preview pane from the
/// narrowest (the inspector dragged until the preview keeps 400 px: a 352 px transport) to the
/// boards' (540 px), at 1280 × 800 and at the minimum window, in English and in Polish, with the
/// compare button shown and the widest zoom label (finding 1 of PR #76's review, #77). An HD
/// project shows 100% (the preview is drawn at 1280 × 720), and `Dopasuj · 100%` is the widest.
/// The middle group stays centred; the sides give way in steps: the duration goes, the zoom chip
/// shows only its percentage, then it goes.
#[test]
fn the_narrow_transport_keeps_its_groups_apart() {
    let (app, _) = window();
    editor_sample(&app);
    let e = app.global::<EditorState>();
    let panes = app.global::<EditorPanes>();
    e.set_compare_available(true);
    e.set_frame_aspect(16.0 / 9.0);
    e.set_zoom_short_label("100%".into());
    let disjoint = |a: Rect, b: Rect| a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1;
    let languages = [
        (
            "pl",
            "Dopasuj · 100%",
            "z 00:42.00",
            ["Poprzednia klatka", "Odtwórz", "Następna klatka"],
            [
                "Przytrzymaj, aby porównać z oryginałem",
                "Podgląd na pełnym ekranie",
            ],
        ),
        (
            "",
            "Fit · 100%",
            "of 00:42.00",
            ["Previous frame", "Play", "Next frame"],
            ["Hold to compare with the original", "Full screen preview"],
        ),
    ];
    for height in [HEIGHT, 720.0] {
        app.window()
            .set_size(slint::LogicalSize::new(WIDTH, height));
        for (language, zoom, of_duration, middle, right) in languages {
            slint::select_bundled_translation(language).unwrap();
            e.set_zoom_label(zoom.into());
            for inspector in (320..=640).step_by(4) {
                panes.set_inspector_width(inspector as f32);
                settle(&app);
                let (transport, controls) = transport_controls(&app);
                let case = format!("{language:?}, inspector {inspector} px, {height} px high");
                let shown = |label: &str| controls.iter().any(|(l, _)| l == label);
                // The playback controls, compare and full screen always show; so does the
                // timecode, which says the duration when the duration is not on screen.
                for label in middle.iter().chain(&right) {
                    assert!(shown(label), "{case}: {label} not shown in {controls:?}");
                }
                let timecode = if shown(of_duration) {
                    "00:07.12".to_string()
                } else {
                    format!("00:07.12 {of_duration}")
                };
                assert!(
                    shown(&timecode),
                    "{case}: {timecode} not shown in {controls:?}"
                );
                for (i, (a, ra)) in controls.iter().enumerate() {
                    assert!(
                        transport.0 <= ra.0 && ra.2 <= transport.2,
                        "{case}: {a} {ra:?} is outside the transport {transport:?}"
                    );
                    for (b, rb) in &controls[i + 1..] {
                        assert!(disjoint(*ra, *rb), "{case}: {a} {ra:?} overlaps {b} {rb:?}");
                    }
                }
            }
        }
    }
    slint::select_bundled_translation("").unwrap();
    // At the boards' size in English everything shows in full: the duration, and the zoom chip
    // as wide as its whole label (as wide as when the short label is the whole one too).
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
    panes.set_inspector_width(320.0);
    e.set_zoom_label("Fit · 14%".into());
    e.set_zoom_short_label("14%".into());
    settle(&app);
    let width = |label: &str| {
        let (_, controls) = transport_controls(&app);
        let (_, r) = controls
            .iter()
            .find(|(l, _)| l == label)
            .unwrap_or_else(|| panic!("{label} not shown in {controls:?}"));
        r.2 - r.0
    };
    width("of 00:42.00");
    let chip = width("Preview zoom Fit · 14%");
    e.set_zoom_short_label("Fit · 14%".into());
    settle(&app);
    assert_eq!(chip, width("Preview zoom Fit · 14%"));
    // In the narrowest pane the zoom chip shows its percentage, and makes way for compare.
    panes.set_inspector_width(640.0);
    e.set_zoom_label("Fit · 100%".into());
    e.set_zoom_short_label("100%".into());
    let zoom_shown = || {
        settle(&app);
        transport_controls(&app)
            .1
            .iter()
            .any(|(l, _)| l == "Preview zoom Fit · 100%")
    };
    assert!(!zoom_shown());
    e.set_compare_available(false);
    assert!(zoom_shown());
    assert!(width("Preview zoom Fit · 100%") < chip);
}

/// The zoom chip going while it has the keyboard (in the narrowest pane a clip with a filter
/// brings compare, and the chip makes way) gives the keyboard back to the shortcuts, so Space
/// still plays.
#[test]
fn the_zoom_chip_going_gives_the_keyboard_back() {
    let (app, keys) = window();
    editor_sample(&app);
    let e = app.global::<EditorState>();
    app.global::<EditorPanes>().set_inspector_width(640.0);
    e.set_zoom_label("Fit · 100%".into());
    e.set_zoom_short_label("100%".into());
    settle(&app);
    app.invoke_focus_shortcuts();
    settle(&app);
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == "Preview zoom Fit · 100%" {
            break;
        }
    }
    assert_eq!(focused_label(&app), "Preview zoom Fit · 100%");
    e.set_compare_available(true);
    settle(&app);
    assert!(
        focus(&app).is_some_and(|f| f.is_shortcuts()),
        "{:?}",
        focus(&app)
    );
    keys.borrow_mut().clear();
    press(&app, " ");
    assert_eq!(*keys.borrow(), [" "]);
}

/// Detach audio ends its own condition: once pressed, the video has no sound left to take
/// (#349). The button stays and turns off, so the keyboard stays on it and Ctrl+Z still reaches
/// the shortcuts, while Enter and Space do nothing (#367). `editor_sample` with `label` pressed
/// from the keyboard; the callbacks change the state inside the click, as the editor does.
fn detach_audio_from_the_keyboard(label: &str) {
    let (app, keys) = window();
    editor_sample(&app);
    let audio = |can_detach| AudioTabView {
        detach_shown: true,
        can_detach,
        ..Default::default()
    };
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Audio);
    i.set_audio(audio(true));
    let pressed = Rc::new(RefCell::new(0));
    let (weak, count) = (app.as_weak(), pressed.clone());
    app.global::<EditorState>().on_timeline_tool(move |tool| {
        assert_eq!(tool, TimelineTool::DetachAudio);
        *count.borrow_mut() += 1;
        let app = weak.unwrap();
        app.global::<EditorState>().set_can_detach_audio(false);
    });
    let (weak, count) = (app.as_weak(), pressed.clone());
    i.on_detach_audio(move || {
        *count.borrow_mut() += 1;
        weak.unwrap()
            .global::<InspectorState>()
            .set_audio(audio(false));
    });
    settle(&app);

    app.invoke_focus_shortcuts();
    settle(&app);
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == label {
            break;
        }
    }
    assert_eq!(focused_label(&app), label);
    press(&app, Key::Return);
    assert_eq!(*pressed.borrow(), 1, "{label}");

    let button = |name: &str| {
        controls_named(&app, name, AccessibleRole::Button)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no button {name}"))
    };
    assert_eq!(button(label).accessible_enabled(), Some(false), "{label}");
    assert!(
        has_keyboard(&app, &button(label)),
        "{label}: {:?}",
        focus(&app)
    );
    // Off, it takes Enter and Space: no press, and neither reaches the shortcuts.
    keys.borrow_mut().clear();
    press(&app, Key::Return);
    press(&app, " ");
    assert_eq!(*pressed.borrow(), 1, "{label}");
    assert!(keys.borrow().is_empty(), "{label}: {:?}", keys.borrow());
    assert!(
        has_keyboard(&app, &button(label)),
        "{label}: {:?}",
        focus(&app)
    );
    press_with(&app, Key::Control, "z");
    // The Control key itself comes through first.
    assert_eq!(
        keys.borrow().last().map(String::as_str),
        Some("Ctrl+z"),
        "{label}"
    );
    assert_eq!(button("Freeze").accessible_enabled(), Some(true), "{label}");

    // On again (the toolbar's button and the tab's), Space presses it.
    app.global::<EditorState>().set_can_detach_audio(true);
    i.set_audio(audio(true));
    settle(&app);
    press(&app, " ");
    assert_eq!(*pressed.borrow(), 2, "{label}");
}

#[test]
fn the_toolbars_detach_audio_turns_off_and_keeps_the_keyboard() {
    detach_audio_from_the_keyboard("Detach audio");
}

#[test]
fn the_audio_tabs_detach_audio_turns_off_and_keeps_the_keyboard() {
    detach_audio_from_the_keyboard("Detach audio to a free layer");
}

/// A slider that is off keeps the keyboard, and its keys do nothing on it (#367): the report
/// that follows a step is not sent either, also when the slider turns off before it is due.
/// Strength in the Stabilize panel, which the switch turns off.
#[test]
fn a_slider_that_is_off_reports_no_step() {
    let (app, keys) = window();
    editor_sample(&app);
    let s = app.global::<StabilizeState>();
    s.set_shown(true);
    s.set_on(true);
    s.set_strength(50.0);
    let released = Rc::new(RefCell::new(Vec::new()));
    let log = released.clone();
    s.on_strength_released(move |strength| log.borrow_mut().push(strength));
    settle(&app);
    let strength =
        |app: &AppWindow| controls_named(app, "Strength", AccessibleRole::Slider).remove(0);

    tab_to(&app, strength);
    press(&app, Key::RightArrow);
    assert_eq!(*released.borrow(), [51.0]);

    // Off within the 400 ms after a step (`press` would wait them out): no report.
    let right = SharedString::from(Key::RightArrow);
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: right.clone(),
    });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: right });
    assert_eq!(s.get_strength(), 52.0);
    s.set_on(false);
    settle(&app);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(400));
    settle(&app);
    assert_eq!(*released.borrow(), [51.0]);

    // Off, the keys that step it stop here.
    keys.borrow_mut().clear();
    for key in [Key::RightArrow, Key::LeftArrow, Key::Home, Key::End] {
        press(&app, key);
    }
    assert_eq!(*released.borrow(), [51.0]);
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());
    assert_eq!(s.get_strength(), 52.0);
    assert!(has_keyboard(&app, &strength(&app)), "{:?}", focus(&app));
}

/// Whether the switch named `label` shows on.
fn switch_on(app: &AppWindow, label: &str) -> Option<bool> {
    controls_named(app, label, AccessibleRole::Switch)
        .first()
        .unwrap_or_else(|| panic!("no switch named {label}"))
        .accessible_checked()
}

/// Snap, Ripple, Stabilize, Max 2 lines and OpenH264 only report a click (#379): after one,
/// each still shows its state when that changes from outside (Ctrl+Z, the N key, Download), and
/// a click that changes nothing leaves it as it is.
#[test]
fn a_clicked_switch_still_follows_its_state() {
    const CISCO: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";
    let (app, _keys) = window();
    // Tall enough that no scroll view hides a switch from the element search.
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, 3000.0));
    let follows = |label: &str, set: &dyn Fn(bool)| {
        click_nth(&app, label, AccessibleRole::Switch, 0);
        for on in [false, true, false] {
            set(on);
            settle(&app);
            assert_eq!(switch_on(&app, label), Some(on), "{label}");
        }
    };

    editor_sample(&app);
    settle(&app);
    let e = app.global::<EditorState>();
    follows("Snap", &|on| e.set_snap(on));
    follows("Ripple", &|on| e.set_ripple(on));

    let s = app.global::<StabilizeState>();
    s.set_shown(true);
    let reported = Rc::new(RefCell::new(Vec::new()));
    let log = reported.clone();
    s.on_toggled(move |on| log.borrow_mut().push(on));
    settle(&app);
    // As on a locked layer: the click is reported and the state stays.
    click_nth(&app, "Stabilize", AccessibleRole::Switch, 0);
    assert_eq!(*reported.borrow(), [true]);
    assert_eq!(switch_on(&app, "Stabilize"), Some(false));
    follows("Stabilize", &|on| s.set_on(on));
    s.set_shown(false);

    e.set_tool(EditorTool::Captions);
    let c = app.global::<CaptionsState>();
    c.set_has_look(true);
    settle(&app);
    follows("Max 2 lines per caption", &|on| c.set_max_two_lines(on));

    app.set_screen(Screen::Settings);
    openh264_sample(&app, OpenH264Status::Downloaded, true);
    let o = app.global::<OpenH264State>();
    follows(CISCO, &|on| o.set_enabled(on));
}

/// The switches whose Rust side only stores what they report write their state themselves, so
/// each click still moves them (#379): the two AI settings, in Settings and in Models, and Keep
/// titles inside in Auto-reframe.
#[test]
fn a_switch_that_writes_its_state_moves_with_each_click() {
    const METERED: &str = "Ask before downloading on a metered connection";
    const GPU: &str = "Use the GPU";
    let (app, _keys) = window();
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, 3000.0));
    for (screen, label) in [
        (Screen::Settings, METERED),
        (Screen::Settings, GPU),
        (Screen::Models, METERED),
        (Screen::Models, GPU),
        (Screen::Reframe, "Keep titles and captions inside the frame"),
    ] {
        app.set_screen(screen);
        settle(&app);
        let before = switch_on(&app, label).unwrap();
        for on in [!before, before] {
            click_nth(&app, label, AccessibleRole::Switch, 0);
            assert_eq!(switch_on(&app, label), Some(on), "{screen:?}: {label}");
        }
    }
}

/// The compare button going while it has the keyboard (Ctrl+Z undoing the filter, Delete
/// removing the clip, another clip selected, an agent's edit) gives the keyboard back to the
/// shortcuts, so Space still plays (#90).
#[test]
fn the_compare_button_going_gives_the_keyboard_back() {
    let (app, keys) = window();
    editor_sample(&app);
    let e = app.global::<EditorState>();
    e.set_compare_available(true);
    settle(&app);
    app.invoke_focus_shortcuts();
    settle(&app);
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == "Hold to compare with the original" {
            break;
        }
    }
    assert_eq!(focused_label(&app), "Hold to compare with the original");
    e.set_compare_available(false);
    settle(&app);
    assert!(
        focus(&app).is_some_and(|f| f.is_shortcuts()),
        "{:?}",
        focus(&app)
    );
    keys.borrow_mut().clear();
    press(&app, " ");
    assert_eq!(*keys.borrow(), [" "]);

    // Back again, the button does not take the keyboard by itself, and leaving it by Tab before
    // it goes leaves the keyboard where Tab put it.
    e.set_compare_available(true);
    settle(&app);
    assert!(focus(&app).is_some_and(|f| f.is_shortcuts()));
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == "Hold to compare with the original" {
            break;
        }
    }
    press(&app, Key::Tab);
    let next = focused_label(&app);
    assert_ne!(next, "Hold to compare with the original");
    e.set_compare_available(false);
    settle(&app);
    assert_eq!(focused_label(&app), next);
}

/// The controls named `label` with role `role`, top to bottom, then left to right: the In row's
/// before the Out row's.
fn controls_named(app: &AppWindow, label: &str, role: AccessibleRole) -> Vec<ElementHandle> {
    let mut found: Vec<ElementHandle> = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role))
        .collect();
    found.sort_by(|a, b| {
        let (a, b) = (a.absolute_position(), b.absolute_position());
        a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
    });
    found
}

/// Clicks the `n`th control named `label` with role `role` (`controls_named`), as the pointer
/// would.
fn click_nth(app: &AppWindow, label: &str, role: AccessibleRole, n: usize) {
    let found = controls_named(app, label, role);
    found
        .get(n)
        .unwrap_or_else(|| panic!("no {role:?} {n} named {label}: {} of them", found.len()))
        .mock_single_click(PointerEventButton::Left);
    settle(app);
}

/// Clicks the `n`th `Length` field, selects what it shows and types 1.2, without Enter.
fn type_length(app: &AppWindow, n: usize) {
    click_nth(app, "Length", AccessibleRole::TextInput, n);
    assert_eq!(focused_label(app), "Length");
    press_with(app, Key::Control, "a");
    for c in "1.2".chars() {
        press(app, c.to_string());
    }
}

/// Shows the Animate tab with choice `picked[row]` of In, Out and Loop picked, written into
/// `rows` (`lists::keep`), as `animate_view` does: In and Out last 0.6 s, and have no length at
/// None.
fn show_animate(app: &AppWindow, rows: &[Rc<VecModel<ChoiceView>>; 3], picked: [i32; 3]) {
    let row = |r: usize, labels: &[&str]| {
        clipra_ui::lists::keep(
            &rows[r],
            labels
                .iter()
                .zip(0..)
                .map(|(label, i)| ChoiceView {
                    label: (*label).into(),
                    selected: i == picked[r],
                })
                .collect(),
        )
    };
    let length = |picked: i32| SharedString::from(if picked == 0 { "" } else { "0.6" });
    app.global::<InspectorState>().set_animate(AnimateTabView {
        enter: row(0, &["None", "Fade", "Zoom in", "Slide up", "Spin"]),
        exit: row(1, &["None", "Fade", "Zoom out", "Slide down"]),
        r#loop: row(2, &["None", "Ken Burns", "Shake", "Pulse"]),
        text: false,
        enter_length: length(picked[0]),
        exit_length: length(picked[1]),
    });
}

/// The editor's Animate tab with Fade in and out, with a stand-in for the view model's
/// `animation-picked`. It picks and shows the tab again inside itself, with no settle, as
/// `animation_picked` and `animate_view` do: None takes the row's length away, another animation
/// shows 0.6 s, and a Loop leaves the lengths as they are. A test that set the state after the
/// click would run another order than the app.
fn animate_sample(app: &AppWindow) {
    editor_sample(app);
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Animate);
    let picked = Rc::new(RefCell::new([1, 1, 0]));
    let rows: Rc<[Rc<VecModel<ChoiceView>>; 3]> = Rc::default();
    show_animate(app, &rows, *picked.borrow());
    let weak = app.as_weak();
    i.on_animation_picked(move |row, index| {
        picked.borrow_mut()[row as usize] = index;
        show_animate(&weak.unwrap(), &rows, *picked.borrow());
    });
    settle(app);
    assert_eq!(
        controls_named(app, "None", AccessibleRole::RadioButton).len(),
        3
    );
}

/// The Text inspector of a text with Typewriter in and Fade out, with stand-ins for the view
/// model's `enter-picked` and `exit-picked`. Each one picks and shows the text again inside
/// itself, with no settle, as the Text inspector's view model does: None takes the row's length
/// away, another animation shows 0.6 s.
fn text_animation_sample(app: &AppWindow) {
    editor_sample(app);
    let l = app.global::<LibraryState>();
    let text = Rc::new(RefCell::new(TextClipView {
        place: "L3 · 3.0 s".into(),
        words: "Day two".into(),
        revision: 1,
        size: 0.09,
        enter: 1,
        exit: 1,
        enter_length: "0.6".into(),
        exit_length: "0.6".into(),
        ..Default::default()
    }));
    l.set_text(text.borrow().clone());
    let length = |picked: i32| SharedString::from(if picked == 0 { "" } else { "0.6" });
    let (weak, held) = (app.as_weak(), text.clone());
    l.on_enter_picked(move |i| {
        let mut text = held.borrow_mut();
        text.enter = i;
        text.enter_length = length(i);
        weak.unwrap()
            .global::<LibraryState>()
            .set_text(text.clone());
    });
    let (weak, held) = (app.as_weak(), text);
    l.on_exit_picked(move |i| {
        let mut text = held.borrow_mut();
        text.exit = i;
        text.exit_length = length(i);
        weak.unwrap()
            .global::<LibraryState>()
            .set_text(text.clone());
    });
    l.set_inspector(LibraryInspector::Text);
    settle(app);
    // The animation rows are at the end of the inspector, under the fold at 1280 × 800: the
    // wheel over the In row's title scrolls down to them.
    let title = ElementHandle::find_by_accessible_label(app, "Animation in")
        .next()
        .expect("the Animation in row");
    let at = title.absolute_position();
    let at = slint::LogicalPosition::new(at.x + 4.0, at.y + 4.0);
    let w = app.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: at });
    w.dispatch_event(WindowEvent::PointerScrolled {
        position: at,
        delta_x: 0.0,
        delta_y: -2000.0,
    });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(400));
    settle(app);
    assert_eq!(
        controls_named(app, "None", AccessibleRole::RadioButton).len(),
        2
    );
}

/// The shortcuts have the keyboard: Space reaches them.
fn assert_shortcuts(app: &AppWindow, keys: &RefCell<Vec<String>>, step: &str) {
    assert!(
        focus(app).is_some_and(|f| f.is_shortcuts()),
        "{step}: {:?}",
        focus(app)
    );
    keys.borrow_mut().clear();
    press(app, " ");
    assert_eq!(*keys.borrow(), [" "], "{step}");
}

/// None clicked while the In or Out `Length` field has the keyboard takes the field away; the
/// shortcuts then have the keyboard, so Space plays (#211). Slint drops the focus with the field,
/// and no control would get keys. Again after another animation brings the field back, and with no
/// click, as when an agent takes the animation away: a click gives the keyboard back by itself
/// (#361), and only the fallback does it then.
#[test]
fn none_taking_an_animation_length_away_gives_the_keyboard_to_the_shortcuts() {
    let (app, keys) = window();
    animate_sample(&app);
    // The In row's controls come first, then the Out row's.
    for (row, name) in [(0, "In"), (1, "Out")] {
        for pass in ["first", "again", "no click"] {
            type_length(&app, row);
            if pass == "no click" {
                let i = app.global::<InspectorState>();
                i.invoke_animation_picked(row as i32, 0);
                settle(&app);
            } else {
                click_nth(&app, "None", AccessibleRole::RadioButton, row);
            }
            assert_eq!(
                controls_named(&app, "Length", AccessibleRole::TextInput).len(),
                1,
                "{name}, {pass}"
            );
            assert_shortcuts(&app, &keys, &format!("{name}, {pass}"));
            click_nth(&app, "Fade", AccessibleRole::RadioButton, row);
        }
    }
}

/// The same in the Text inspector's Animation in and Animation out rows (#211).
#[test]
fn none_taking_a_text_animation_length_away_gives_the_keyboard_to_the_shortcuts() {
    let (app, keys) = window();
    text_animation_sample(&app);
    for (row, name, back) in [(0, "in", "Typewriter"), (1, "out", "Fade")] {
        for pass in ["first", "again", "no click"] {
            type_length(&app, row);
            if pass == "no click" {
                let l = app.global::<LibraryState>();
                if row == 0 {
                    l.invoke_enter_picked(0);
                } else {
                    l.invoke_exit_picked(0);
                }
                settle(&app);
            } else {
                click_nth(&app, "None", AccessibleRole::RadioButton, row);
            }
            assert_eq!(
                controls_named(&app, "Length", AccessibleRole::TextInput).len(),
                1,
                "{name}, {pass}"
            );
            assert_shortcuts(&app, &keys, &format!("Animation {name}, {pass}"));
            click_on(&app, back, AccessibleRole::RadioButton);
        }
    }
}

/// None leaves a keyboard elsewhere where it is (#211): only the field's own keyboard goes to
/// the shortcuts, not a chip's of the other row, reached with Tab.
#[test]
fn none_leaves_the_other_rows_chip_its_keyboard() {
    let (app, keys) = window();
    animate_sample(&app);
    tab_to(&app, |app| {
        controls_named(app, "Spin", AccessibleRole::RadioButton).remove(0)
    });
    let chip = focus(&app).unwrap();
    // Out's None takes a `Length` away, a Loop and another animation in leave it: the chip stays,
    // and keeps the keyboard.
    click_nth(&app, "None", AccessibleRole::RadioButton, 1);
    assert_eq!(
        controls_named(&app, "Length", AccessibleRole::TextInput).len(),
        1
    );
    click_on(&app, "Pulse", AccessibleRole::RadioButton);
    click_on(&app, "Slide up", AccessibleRole::RadioButton);
    assert_eq!(focus(&app).as_ref(), Some(&chip));
    keys.borrow_mut().clear();
    press(&app, " ");
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());
}

/// The Text inspector's chips are always there: a chip with the keyboard keeps it when None
/// takes the row's `Length` field away (#211).
#[test]
fn none_in_the_text_inspector_leaves_a_chip_its_keyboard() {
    let (app, _keys) = window();
    text_animation_sample(&app);
    app.invoke_focus_shortcuts();
    settle(&app);
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == "Typewriter" {
            break;
        }
    }
    assert_eq!(focused_label(&app), "Typewriter");
    click_nth(&app, "None", AccessibleRole::RadioButton, 0);
    assert_eq!(app.global::<LibraryState>().get_text().enter, 0);
    assert_eq!(focused_label(&app), "Typewriter");
}

/// `press` as the app's window takes a key: `keep_keyboard` before the press and before the
/// release (`file_drop::bind`).
fn press_in_app(app: &AppWindow, text: impl Into<SharedString>) {
    let text = text.into();
    keep_keyboard(app);
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    keep_keyboard(app);
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(400));
    settle(app);
}

/// The next Space, as the app takes it, reaches the shortcuts.
fn assert_space_plays(app: &AppWindow, keys: &RefCell<Vec<String>>, step: &str) {
    keys.borrow_mut().clear();
    press_in_app(app, " ");
    assert_eq!(*keys.borrow(), [" "], "{step}: {:?}", focus(app));
    assert!(
        focus(app).is_some_and(|f| f.is_shortcuts()),
        "{step}: {:?}",
        focus(app)
    );
}

/// Tab until the control named `label` with `role` has the keyboard.
fn tab_to_named(app: &AppWindow, label: &str, role: AccessibleRole) {
    tab_to(app, |app| controls_named(app, label, role).remove(0));
}

/// A control that goes while it has the keyboard takes the keyboard with it. `keep_keyboard`
/// gives it to the shortcuts before the next key, whatever took the control away (#380).
#[test]
fn the_shortcuts_take_the_keyboard_of_a_control_that_goes() {
    let (app, keys) = window();
    editor_sample(&app);
    let stabilize = app.global::<StabilizeState>();
    let mask = app.global::<MaskState>();
    let cutout = app.global::<CutoutState>();
    let weak = app.as_weak();
    stabilize.on_done(move || weak.unwrap().global::<StabilizeState>().set_shown(false));
    let weak = app.as_weak();
    mask.on_done(move || weak.unwrap().global::<MaskState>().set_open(false));
    let weak = app.as_weak();
    cutout.on_done(move || weak.unwrap().global::<CutoutState>().set_open(false));

    // Done with Enter in each panel, which goes inside the callback.
    stabilize.set_shown(true);
    settle(&app);
    tab_to_named(&app, "Done", AccessibleRole::Button);
    press_in_app(&app, Key::Return);
    assert!(!stabilize.get_shown());
    assert_space_plays(&app, &keys, "Stabilize, Done");
    mask.set_open(true);
    settle(&app);
    tab_to_named(&app, "Done", AccessibleRole::Button);
    press_in_app(&app, Key::Return);
    assert!(!mask.get_open());
    assert_space_plays(&app, &keys, "Mask, Done");
    cutout.set_open(true);
    settle(&app);
    tab_to_named(&app, "Done", AccessibleRole::Button);
    press_in_app(&app, Key::Return);
    assert!(!cutout.get_open());
    assert_space_plays(&app, &keys, "Cutout, Done");

    // Stabilize closed from outside, as when an agent deletes the clip: with a frame drawn
    // before the next key, and with the key coming first.
    stabilize.set_on(true);
    for drawn in [true, false] {
        stabilize.set_shown(true);
        settle(&app);
        tab_to_named(&app, "Strength", AccessibleRole::Slider);
        stabilize.set_shown(false);
        if drawn {
            settle(&app);
            assert_eq!(focus(&app), None, "Strength took the keyboard with it");
        }
        assert_space_plays(&app, &keys, &format!("closed from outside, drawn: {drawn}"));
    }

    // Cancel goes when the analysis ends.
    stabilize.set_shown(true);
    stabilize.set_analysis(StabilizeAnalysis::Working);
    settle(&app);
    tab_to_named(&app, "Cancel", AccessibleRole::Button);
    stabilize.set_analysis(StabilizeAnalysis::Ready);
    settle(&app);
    assert_eq!(focus(&app), None, "Cancel took the keyboard with it");
    assert_space_plays(&app, &keys, "the analysis ended");
    stabilize.set_shown(false);
    settle(&app);

    // Mask opens in the inspector's place while Opacity has the keyboard.
    tab_to_named(&app, "Opacity", AccessibleRole::Slider);
    mask.set_open(true);
    settle(&app);
    assert_eq!(focus(&app), None, "Opacity took the keyboard with it");
    assert_space_plays(&app, &keys, "Mask opened over Opacity");
    mask.set_open(false);

    // A library inspector: Remove transition, and the cut's inspector goes.
    let library = app.global::<LibraryState>();
    library.set_cut(CutView {
        has_transition: true,
        ..Default::default()
    });
    library.set_inspector(LibraryInspector::Transition);
    let weak = app.as_weak();
    library.on_remove_transition(move || {
        weak.unwrap()
            .global::<LibraryState>()
            .set_inspector(LibraryInspector::None);
    });
    settle(&app);
    tab_to_named(&app, "Remove transition", AccessibleRole::Button);
    press_in_app(&app, Key::Return);
    assert_eq!(library.get_inspector(), LibraryInspector::None);
    assert_space_plays(&app, &keys, "Remove transition");

    // A captions panel: Edit by text takes the Captions panels away.
    app.global::<EditorState>().set_tool(EditorTool::Captions);
    let captions = app.global::<CaptionsState>();
    let weak = app.as_weak();
    captions.on_open_edit_by_text(move || {
        weak.unwrap()
            .global::<CaptionsState>()
            .set_edit_by_text(true);
    });
    settle(&app);
    tab_to_named(&app, "Edit by text", AccessibleRole::Button);
    press_in_app(&app, Key::Return);
    assert!(captions.get_edit_by_text());
    assert_space_plays(&app, &keys, "Edit by text");
}

/// `keep_keyboard` takes nothing from a control that stays, or from an open dropdown, also
/// once its focused entry is gone. A tooltip is a popup too, but takes no key (#380).
#[test]
fn a_control_and_an_open_dropdown_keep_their_keyboard() {
    let (app, keys) = window();
    editor_sample(&app);

    // Split, outside the panel, keeps the keyboard while Stabilize opens and closes.
    let stabilize = app.global::<StabilizeState>();
    tab_to_named(&app, "Split", AccessibleRole::Button);
    for shown in [true, false] {
        stabilize.set_shown(shown);
        settle(&app);
        keep_keyboard(&app);
        assert_eq!(focused_label(&app), "Split", "Stabilize shown: {shown}");
    }
    keys.borrow_mut().clear();
    press_in_app(&app, " ");
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());

    // An open dropdown keeps the keys, and Esc closes it after its entries were built again.
    tab_to_named(&app, "Blend", AccessibleRole::Combobox);
    press_in_app(&app, Key::Return);
    assert_eq!(focused_label(&app), "Normal");
    press_in_app(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Multiply");
    app.global::<InspectorState>()
        .set_blends(strings(&["Normal", "Multiply", "Screen", "Overlay"]));
    settle(&app);
    assert_eq!(focus(&app), None, "the focused entry was built again");
    press_in_app(&app, Key::Escape);
    assert_eq!(focused_label(&app), "Blend");
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());

    // A panel closed while a tooltip shows.
    app.global::<MaskState>().set_open(true);
    settle(&app);
    tab_to_named(&app, "Done", AccessibleRole::Button);
    let close = controls_named(&app, "Close project", AccessibleRole::Button).remove(0);
    let (at, size) = (close.absolute_position(), close.size());
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0),
    });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    settle(&app);
    let tooltip_shows = || {
        WindowInner::from_pub(app.window())
            .active_popups()
            .iter()
            .any(|p| matches!(p.window_kind, WindowKind::ToolTip))
    };
    assert!(tooltip_shows(), "no tooltip");
    app.global::<MaskState>().set_open(false);
    settle(&app);
    assert!(tooltip_shows(), "the tooltip went with the panel");
    assert_space_plays(&app, &keys, "a tooltip shows");
}

/// With several clips selected, the tabbed inspector and the Text inspector each say how many,
/// once, and say nothing of it with one (#261, #314).
#[test]
fn both_inspectors_say_how_many_clips_are_selected() {
    let (app, _) = window();
    editor_sample(&app);
    let notes = |count: &str| {
        let note =
            format!("{count} selected. A change here goes to each of them that has the setting.");
        ElementHandle::find_by_accessible_label(&app, &note).count()
    };
    for (inspector, name) in [
        (LibraryInspector::None, "Inspector"),
        (LibraryInspector::Text, "Text"),
    ] {
        app.global::<LibraryState>().set_inspector(inspector);
        app.global::<InspectorState>().set_selected_count(1);
        settle(&app);
        assert!(
            ElementHandle::find_by_accessible_label(&app, name)
                .any(|e| e.accessible_role() == Some(AccessibleRole::Groupbox)),
            "{name} is shown"
        );
        assert_eq!(notes("1 clip"), 0, "{name}");
        app.global::<InspectorState>().set_selected_count(5);
        settle(&app);
        assert_eq!(notes("5 clips"), 1, "{name}");
    }
}

/// What a screen reader says about the controls whose state matters: toggles say whether they
/// are on, tabs and choices which one is selected, sliders their value, clips their details.
#[test]
fn controls_tell_their_state() {
    let (app, _) = window();
    editor_sample(&app);
    settle(&app);
    let one = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .next()
            .unwrap_or_else(|| panic!("no element named {label:?}"))
    };
    let snap = one("Snap");
    assert_eq!(snap.accessible_role(), Some(AccessibleRole::Switch));
    assert_eq!(snap.accessible_checked(), Some(true));
    let media = one("Media");
    assert_eq!(media.accessible_role(), Some(AccessibleRole::Tab));
    assert_eq!(media.accessible_item_selected(), Some(true));
    assert_eq!(one("Audio").accessible_item_selected(), Some(false));
    let zoom = one("Timeline zoom");
    assert_eq!(zoom.accessible_role(), Some(AccessibleRole::Slider));
    assert_eq!(zoom.accessible_value_minimum(), Some(0.0));
    assert_eq!(zoom.accessible_value_maximum(), Some(1.0));
    assert!(zoom.accessible_value().is_some());
    // The layer toggles keep their name and say their state.
    let e = app.global::<EditorState>();
    let hide = one("Hide layer L2");
    assert_eq!(hide.accessible_checked(), Some(false));
    e.set_layers(model(vec![
        LayerView::default(),
        LayerView {
            hidden: true,
            ..Default::default()
        },
    ]));
    settle(&app);
    assert_eq!(one("Hide layer L2").accessible_checked(), Some(true));
    // A clip says its kind, name, length, layer and whether it is selected.
    let clip = one("Video sunset.mp4, 9.2 seconds, layer L3, selected");
    assert_eq!(clip.accessible_role(), Some(AccessibleRole::ListItem));
    assert_eq!(clip.accessible_item_selected(), Some(true));
    // Undo is announced as unavailable when there is nothing to undo.
    e.set_can_undo(false);
    settle(&app);
    assert_eq!(one("Undo").accessible_enabled(), Some(false));
    // The toast is a live region, so it is read when it appears.
    e.set_message(EditorMessage::LayerLocked);
    settle(&app);
    let toast = one("That layer is locked");
    assert_eq!(
        toast.accessible_live_region(),
        Some(i_slint_backend_testing::AccessibleLiveness::Polite)
    );
    // Screen readers can press buttons and clips.
    let clicked = Rc::new(RefCell::new(Vec::new()));
    let log = clicked.clone();
    e.on_clip_clicked(move |i| log.borrow_mut().push(i));
    one("Audio guitar.mp3, 9.2 seconds, layer L1").invoke_accessible_default_action();
    assert_eq!(*clicked.borrow(), [2]);
}

/// The clip tools of the clip menu (#7), in the spec's order (section 3), then Cut, Copy and
/// Paste, then Delete. Which tools a clip takes is the view model's (`clip_menu::tests` in
/// src/editor/): the menu shows the ones it is given.
const CLIP_MENU: [(ClipMenu, &str); 20] = [
    (ClipMenu::Split, "Split"),
    (ClipMenu::Speed, "Speed"),
    (ClipMenu::Audio, "Audio"),
    (ClipMenu::Filters, "Filters"),
    (ClipMenu::Mask, "Mask"),
    (ClipMenu::Layer, "Layer"),
    (ClipMenu::Color, "Color"),
    (ClipMenu::Cutout, "Cutout"),
    (ClipMenu::Stabilize, "Stabilize"),
    (ClipMenu::Linked, "Linked"),
    (ClipMenu::Duplicate, "Duplicate"),
    (ClipMenu::Crop, "Crop"),
    (ClipMenu::Freeze, "Freeze"),
    (ClipMenu::Reverse, "Reverse"),
    (ClipMenu::DetachAudio, "Detach audio"),
    (ClipMenu::Replace, "Replace"),
    (ClipMenu::Cut, "Cut"),
    (ClipMenu::Copy, "Copy"),
    (ClipMenu::Paste, "Paste"),
    (ClipMenu::Delete, "Delete"),
];

/// One video clip on L1 whose menu has `tools`, with the inspector empty.
fn one_clip(app: &AppWindow, tools: &[ClipMenu]) {
    app.global::<InspectorState>().set_has_selection(false);
    app.global::<EditorState>()
        .set_clips(model(vec![TimelineClipView {
            width: 300.0,
            kind: ClipKind::Video,
            label: "One".into(),
            duration: "2 seconds".into(),
            tools: model(tools.to_vec()),
            ..Default::default()
        }]));
    settle(app);
}

/// The clip menu lists the clip tools it is given, then Cut, Copy, Paste and Delete, each by
/// its name, and picking one sends it (#7). From the keyboard (Shift+F10 on the clip, the
/// arrows, Enter) every entry is reached in the spec's order, the separators skipped.
#[test]
fn the_clip_menu_has_every_clip_tool_in_the_spec_order() {
    let (app, _) = window();
    editor_sample(&app);
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    app.global::<EditorState>()
        .on_clip_menu(move |index, action| log.borrow_mut().push((index, action)));
    let named = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();
    let tools: Vec<ClipMenu> = CLIP_MENU[..16].iter().map(|&(tool, _)| tool).collect();
    one_clip(&app, &tools);
    let closed: Vec<usize> = CLIP_MENU.iter().map(|&(_, name)| named(name)).collect();

    // A right click: one more of each name on screen.
    let clip = || {
        ElementHandle::find_by_accessible_label(&app, "Video One, 2 seconds, layer L1")
            .next()
            .expect("the clip")
    };
    clip().mock_single_click(PointerEventButton::Right);
    settle(&app);
    for (&(_, name), before) in CLIP_MENU.iter().zip(&closed) {
        assert_eq!(named(name), before + 1, "{name} on the menu");
    }
    // A menu item has no accessible action of its own (Slint's MenuItemBase): it is clicked.
    ElementHandle::find_by_accessible_label(&app, "Layer")
        .next()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    settle(&app);
    assert_eq!(*picked.borrow(), [(0, ClipMenu::Layer)]);
    assert_eq!(named("Paste"), closed[18], "the menu closed");

    // The keyboard: the k-th entry is k steps down.
    for (k, &(tool, name)) in CLIP_MENU.iter().enumerate() {
        picked.borrow_mut().clear();
        app.invoke_focus_shortcuts();
        while !focused_label(&app).starts_with("Video One") {
            press(&app, Key::Tab);
        }
        press_with(&app, Key::Shift, Key::F10);
        assert_eq!(named("Paste"), closed[18] + 1, "Shift+F10 opened the menu");
        for _ in 0..=k {
            press(&app, Key::DownArrow);
        }
        press(&app, Key::Return);
        assert_eq!(*picked.borrow(), [(0, tool)], "{name}, {} down", k + 1);
        assert_eq!(named("Paste"), closed[18], "the menu closed");
    }

    // In Polish, as the toolbar and the inspector's tabs say them (the clip's own name is in
    // Polish too, so it is found first).
    let clip = clip();
    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    let polish = [
        "Prędkość",
        "Dźwięk",
        "Filtry",
        "Warstwa",
        "Kolor",
        "Kadruj",
        "Odwróć",
    ];
    let closed: Vec<usize> = polish.iter().map(|&name| named(name)).collect();
    clip.mock_single_click(PointerEventButton::Right);
    settle(&app);
    for (&name, before) in polish.iter().zip(&closed) {
        assert_eq!(named(name), before + 1, "{name} on the menu");
    }
    press(&app, Key::Escape);
    slint::select_bundled_translation("").unwrap();
}

/// A clip whose kind takes fewer tools (text: Split, Linked and Duplicate) has only those
/// before Cut, Copy, Paste and Delete; the keyboard goes from Duplicate to Cut.
#[test]
fn the_clip_menu_leaves_out_the_tools_a_clip_does_not_take() {
    let (app, _) = window();
    editor_sample(&app);
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    app.global::<EditorState>()
        .on_clip_menu(move |index, action| log.borrow_mut().push((index, action)));
    let named = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();
    let text = [ClipMenu::Split, ClipMenu::Linked, ClipMenu::Duplicate];
    one_clip(&app, &text);
    let closed: Vec<usize> = CLIP_MENU.iter().map(|&(_, name)| named(name)).collect();
    app.invoke_focus_shortcuts();
    while !focused_label(&app).starts_with("Video One") {
        press(&app, Key::Tab);
    }
    press_with(&app, Key::Shift, Key::F10);
    for (&(tool, name), before) in CLIP_MENU.iter().zip(&closed) {
        let shown = text.contains(&tool) || CLIP_MENU[16..].iter().any(|&(t, _)| t == tool);
        assert_eq!(named(name), before + usize::from(shown), "{name}");
    }
    for _ in 0..4 {
        press(&app, Key::DownArrow);
    }
    press(&app, Key::Return);
    assert_eq!(*picked.borrow(), [(0, ClipMenu::Cut)]);

    // No tools at all: Cut is the first entry.
    picked.borrow_mut().clear();
    one_clip(&app, &[]);
    while !focused_label(&app).starts_with("Video One") {
        press(&app, Key::Tab);
    }
    press_with(&app, Key::Shift, Key::F10);
    press(&app, Key::DownArrow);
    press(&app, Key::Return);
    assert_eq!(*picked.borrow(), [(0, ClipMenu::Cut)]);
}

/// The clip menu's Layer (#7) opens the Clip tab with the keyboard on Opacity, above Blend:
/// asked for while the tab shows, or as it opens in place of another; the ask is used once.
#[test]
fn layer_puts_the_keyboard_on_opacity() {
    let (app, _) = window();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_has_selection(true);
    i.set_clip(ClipInspectorView {
        name: "One".into(),
        kind: ClipKind::Video,
        opacity: 1.0,
        opacity_text: "100%".into(),
        blend: "Normal".into(),
        ..Default::default()
    });
    for from in [InspectorTab::Clip, InspectorTab::Color] {
        i.set_tab(from);
        settle(&app);
        app.invoke_focus_shortcuts();
        settle(&app);
        assert_ne!(focused_label(&app), "Opacity");
        i.set_tab(InspectorTab::Clip);
        i.set_focus_opacity(true);
        settle(&app);
        let f = focus(&app).expect("a focused control");
        assert_eq!(
            (f.role, f.label.as_str()),
            (AccessibleRole::Slider, "Opacity"),
            "from the {from:?} tab"
        );
        assert!(!i.get_focus_opacity(), "the ask is used");
    }
}

/// Replace (#6) is in the Clip tab of pictures (sounds have no Clip tab) as a plain button, not
/// a toggle; text, captions and adjustment clips have no media to replace. On the clip menu it
/// follows the same rule (`clip_menu::tests`).
#[test]
fn replace_is_offered_for_media_clips_only() {
    let (app, _) = window();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    let named = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();
    let kinds = [
        (ClipKind::Video, "Video"),
        (ClipKind::Photo, "Photo"),
        (ClipKind::Audio, "Audio"),
        (ClipKind::Voice, "Voiceover"),
        (ClipKind::Text, "Text"),
        (ClipKind::TextCard, "Text card"),
        (ClipKind::Caption, "Caption"),
        (ClipKind::Adjustment, "Adjustment clip"),
    ];

    // The Clip tab, beside Crop, Flip horizontally and Fit to frame.
    i.set_has_selection(true);
    i.set_tab(InspectorTab::Clip);
    for (kind, name) in kinds {
        i.set_clip(ClipInspectorView {
            name: "One".into(),
            kind,
            ..Default::default()
        });
        settle(&app);
        let shown = matches!(kind, ClipKind::Video | ClipKind::Photo);
        assert_eq!(
            named("Replace"),
            usize::from(shown),
            "the Clip tab of a {name} clip"
        );
    }
    i.set_clip(ClipInspectorView {
        name: "One".into(),
        kind: ClipKind::Video,
        ..Default::default()
    });
    settle(&app);
    let replace = ElementHandle::find_by_accessible_label(&app, "Replace")
        .next()
        .unwrap();
    assert_eq!(replace.accessible_role(), Some(AccessibleRole::Button));
    assert_eq!(replace.accessible_checkable(), Some(false));
    let crop = ElementHandle::find_by_accessible_label(&app, "Crop")
        .next()
        .unwrap();
    assert_eq!(crop.accessible_checkable(), Some(true));
    let replaced = Rc::new(RefCell::new(0));
    let count = replaced.clone();
    i.on_replace(move || *count.borrow_mut() += 1);
    replace.invoke_accessible_default_action();
    assert_eq!(*replaced.borrow(), 1);

    // In Polish it is Zamień, as on mobile.
    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    assert_eq!(named("Zamień"), 1);
    slint::select_bundled_translation("").unwrap();
}

/// With all the speech on a locked layer (#313), Edit by text says so and offers no
/// transcription, which would not help. In Polish too.
#[test]
fn edit_by_text_says_that_the_speech_is_locked() {
    let (app, _) = window();
    editor_sample(&app);
    app.global::<EditorState>().set_tool(EditorTool::Captions);
    let c = app.global::<CaptionsState>();
    c.set_edit_by_text(true);
    settle(&app);
    let count = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();
    let buttons = || controls_named(&app, "Auto captions", AccessibleRole::Button).len();
    let locked =
        "The speech is on a locked layer. Unlock the layer, then cut the speech by its words.";
    let untranscribed = "Transcribe the speech first, then cut it by its words.";
    assert_eq!(count(locked), 0);
    assert_eq!(count(untranscribed), 1);
    let offered = buttons();

    c.set_speech_locked(true);
    settle(&app);
    assert_eq!(count(locked), 1);
    assert_eq!(count(untranscribed), 0);
    assert_eq!(buttons(), offered - 1);
    let mut problems = Vec::new();
    audit(&app, "Edit by text, locked", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");

    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    let polish = "Mowa jest na zablokowanej warstwie. Odblokuj warstwę, potem tnij po słowach.";
    assert_eq!(count(polish), 1);
    slint::select_bundled_translation("").unwrap();
}

/// The Audio tab's compare card (#18; mobile `CompareCard`): Before and After are tabs, After
/// picked first, and each readout line is found once by its name; Before shows the media's
/// numbers. Without numbers the note stands alone. In Polish the tabs are Przed and Po.
#[test]
fn the_compare_card_switches_before_and_after() {
    let (app, _) = window();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_has_selection(true);
    i.set_tab(InspectorTab::Audio);
    let side = |lufs: &str, peak: &str, note: &str| CompareSideView {
        bars: model(vec![0.05, 0.6, 0.9, 0.4]),
        quiet: 0.09,
        lufs: lufs.into(),
        peak: peak.into(),
        note: note.into(),
    };
    let audio = |after: CompareSideView| AudioTabView {
        before: side("-22.8 LUFS", "peak -3.1 dBTP", ""),
        after,
        ..Default::default()
    };
    i.set_audio(audio(side("-14.0 LUFS", "peak -1.0 dBTP", "")));
    settle(&app);
    let tab = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap_or_else(|| panic!("no tab {label:?}"))
    };
    let count = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();

    assert_eq!(count("Before and after"), 1);
    assert_eq!(tab("After").accessible_item_selected(), Some(true));
    assert_eq!(tab("Before").accessible_item_selected(), Some(false));
    assert_eq!(count("-14.0 LUFS"), 1);
    assert_eq!(count("peak -1.0 dBTP"), 1);
    assert_eq!(count("-22.8 LUFS"), 0);
    let mut problems = Vec::new();
    audit(&app, "Inspector, Audio, compare", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");

    tab("Before").invoke_accessible_default_action();
    settle(&app);
    assert_eq!(tab("Before").accessible_item_selected(), Some(true));
    assert_eq!(count("-22.8 LUFS"), 1);
    assert_eq!(count("peak -3.1 dBTP"), 1);
    assert_eq!(count("-14.0 LUFS"), 0);
    assert_eq!(count("peak -1.0 dBTP"), 0);

    tab("After").invoke_accessible_default_action();
    i.set_audio(audio(side("", "", "Measuring…")));
    settle(&app);
    assert_eq!(count("Measuring…"), 1);
    assert_eq!(count("-14.0 LUFS"), 0);

    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    assert_eq!(tab("Przed").accessible_item_selected(), Some(false));
    assert_eq!(tab("Po").accessible_item_selected(), Some(true));
    assert_eq!(count("Przed i po"), 1);
    slint::select_bundled_translation("").unwrap();
}

/// Normalize (#19) offers its three loudness targets as a radio group once it is on: each says
/// its level and what it is for, the clip's own is checked, and a pick reaches `target-picked`.
#[test]
fn loudness_targets_are_a_choice_of_one() {
    let (app, _) = window();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_has_selection(true);
    i.set_tab(InspectorTab::Audio);
    let targets = [
        ("-14 LUFS", "Social, YouTube"),
        ("-16 LUFS", "Podcast, voice"),
        ("-23 LUFS", "Broadcast R128"),
    ];
    let audio = |normalize: bool, index: i32| AudioTabView {
        normalize,
        target: targets[index as usize].0.into(),
        targets: model(
            targets
                .map(|(label, detail)| SegmentItem {
                    label: label.into(),
                    detail: detail.into(),
                })
                .to_vec(),
        ),
        target_index: index,
        ..Default::default()
    };
    let named = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
            .collect::<Vec<_>>()
    };
    let target = |label: &str| {
        named(label)
            .into_iter()
            .find(|e| e.accessible_role() == Some(AccessibleRole::RadioButton))
            .unwrap_or_else(|| panic!("no target {label:?}"))
    };

    // Off, the tab says where it would go and offers no targets.
    i.set_audio(audio(false, 0));
    settle(&app);
    assert!(named("Loudness target").is_empty());

    i.set_audio(audio(true, 1));
    settle(&app);
    let group = named("Loudness target");
    assert_eq!(group.len(), 1);
    assert_eq!(group[0].accessible_role(), Some(AccessibleRole::RadioGroup));
    for (index, (label, detail)) in targets.iter().enumerate() {
        let segment = target(label);
        assert_eq!(segment.accessible_description().as_deref(), Some(*detail));
        assert_eq!(segment.accessible_checked(), Some(index == 1), "{label}");
    }
    let mut problems = Vec::new();
    audit(&app, "Inspector, Audio, normalized", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");

    // A pick asks for the target; the clip's own stays checked until the view says otherwise.
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    i.on_target_picked(move |index| log.borrow_mut().push(index));
    target("-23 LUFS").invoke_accessible_default_action();
    settle(&app);
    assert_eq!(*picked.borrow(), [2]);
    assert_eq!(target("-16 LUFS").accessible_checked(), Some(true));
    i.set_audio(audio(true, 2));
    settle(&app);
    assert_eq!(target("-23 LUFS").accessible_checked(), Some(true));
    assert_eq!(target("-16 LUFS").accessible_checked(), Some(false));

    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    assert_eq!(named("Docelowa głośność").len(), 1);
    slint::select_bundled_translation("").unwrap();
}

/// The Clip tab's cell picker (#20, mobile `CellPicker`): only in a mosaic project, a radio
/// group under the Transform heading with Whole frame and a choice per cell, each named for the
/// screen reader ("Cell 2") and reached by Tab in order; the clip's own is checked, and a pick,
/// by click or key, reaches `cell-picked`.
#[test]
fn the_cell_picker_names_each_cell() {
    let (app, _) = window();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_has_selection(true);
    i.set_tab(InspectorTab::Clip);
    i.set_tab_index(0);
    let clip = |cells: i32, cell: i32| ClipInspectorView {
        name: "sunset.mp4".into(),
        kind: ClipKind::Video,
        layer: 2,
        length: "9.2 s".into(),
        cells,
        cell,
        ..Default::default()
    };
    let named = |label: &str, role: AccessibleRole| {
        ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| e.accessible_role() == Some(role))
            .collect::<Vec<_>>()
    };
    let choice = |label: &str| {
        named(label, AccessibleRole::RadioButton)
            .pop()
            .unwrap_or_else(|| panic!("no choice {label:?}"))
    };
    let checked = || {
        app.root_element()
            .query_descendants()
            .find_all()
            .into_iter()
            .filter(|e| {
                e.accessible_role() == Some(AccessibleRole::RadioButton)
                    && e.accessible_checked() == Some(true)
            })
            .filter_map(|e| e.accessible_label().map(|l| l.to_string()))
            .filter(|l| l == "Whole frame" || l.starts_with("Cell "))
            .collect::<Vec<_>>()
    };

    // A Single project has no cells to pick.
    i.set_clip(clip(0, -1));
    settle(&app);
    assert!(named("Cell", AccessibleRole::RadioGroup).is_empty());
    assert!(named("Whole frame", AccessibleRole::RadioButton).is_empty());

    // A 2×2 mosaic, the clip in its third cell.
    i.set_clip(clip(4, 2));
    settle(&app);
    assert_eq!(named("Cell", AccessibleRole::RadioGroup).len(), 1);
    let names = ["Whole frame", "Cell 1", "Cell 2", "Cell 3", "Cell 4"];
    for name in names {
        choice(name);
    }
    assert_eq!(checked(), ["Cell 3"]);
    let mut problems = Vec::new();
    audit(&app, "Inspector, Clip, 2×2 mosaic", &mut problems);
    let stops = check_tab_stops(&app, "Inspector, Clip, 2×2 mosaic", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");
    let at = stops
        .iter()
        .position(|s| s == "Whole frame")
        .unwrap_or_else(|| panic!("Tab never reaches Whole frame: {stops:?}"));
    assert_eq!(stops[at..at + names.len()], names, "{stops:?}");
    // Under the Transform heading, before the number fields.
    let reset = stops.iter().position(|s| s == "Reset transform").unwrap();
    let x = stops.iter().position(|s| s == "X").unwrap();
    assert!(reset < at && at + names.len() <= x, "{stops:?}");

    // Over the whole frame.
    i.set_clip(clip(4, -1));
    settle(&app);
    assert_eq!(checked(), ["Whole frame"]);

    // A pick asks for the cell; the clip's own stays checked until the view says otherwise.
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    i.on_cell_picked(move |cell| log.borrow_mut().push(cell));
    choice("Cell 2").invoke_accessible_default_action();
    settle(&app);
    assert_eq!(*picked.borrow(), [1]);
    assert_eq!(checked(), ["Whole frame"]);
    // By key: Space on Cell 4, then the view the edit gives keeps the keyboard there; Enter on
    // Cell 3.
    app.invoke_focus_shortcuts();
    while focused_label(&app) != "Cell 4" {
        press(&app, Key::Tab);
    }
    assert_eq!(focus(&app).unwrap().role, AccessibleRole::RadioButton);
    press(&app, " ");
    i.set_clip(clip(4, 3));
    settle(&app);
    assert_eq!(focused_label(&app), "Cell 4");
    assert_eq!(checked(), ["Cell 4"]);
    press_with(&app, Key::Shift, Key::Tab);
    assert_eq!(focused_label(&app), "Cell 3");
    press(&app, Key::Return);
    assert_eq!(*picked.borrow(), [1, 3, 2]);

    // A 3×3 mosaic has nine.
    i.set_clip(clip(9, 8));
    settle(&app);
    assert_eq!(checked(), ["Cell 9"]);

    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    assert_eq!(named("Pole", AccessibleRole::RadioGroup).len(), 1);
    choice("Cały kadr");
    choice("Pole 9");
    slint::select_bundled_translation("").unwrap();
}

/// #326: the Export pages of a project that is only sound. The picture's controls are gone and the
/// sound's are there, each named and reached with Tab; and in English and in Polish no text on
/// them, or in their dialogs, is cut or speaks of a video.
#[test]
fn a_sounds_export_pages_have_its_own_controls_and_texts() {
    let (app, _) = window();
    let x = app.global::<ExportState>();
    let count = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();
    let of_the_picture = [
        "Resolution",
        "Frame rate",
        "Codec",
        "Quality",
        "Captions",
        "The project's frames: click one to make it the cover",
    ];
    let of_the_sound = ["Format", "WAV, Lossless", "Sample rate", "44.1 kHz"];

    // A video's page has the first and none of the second.
    export_sample(&app);
    x.set_page(ExportPage::Settings);
    settle(&app);
    for label in of_the_picture {
        assert_ne!(count(label), 0, "a video without {label}");
    }
    for label in of_the_sound {
        assert_eq!(count(label), 0, "a video with {label}");
    }

    sound_export_sample(&app, false);
    settle(&app);
    for label in of_the_picture {
        assert_eq!(count(label), 0, "a sound with {label}");
    }
    for label in of_the_sound {
        assert_ne!(count(label), 0, "a sound without {label}");
    }
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    x.on_sound_rate_changed(move |i| log.borrow_mut().push(i));
    ElementHandle::find_by_accessible_label(&app, "44.1 kHz")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    assert_eq!(*picked.borrow(), [0]);

    let mut problems = Vec::new();
    for (language, words) in [("", ["video", "frame"]), ("pl", ["film", "klatk"])] {
        slint::select_bundled_translation(language).unwrap();
        sound_export_sample(&app, language == "pl");
        let mut check = |name: &str| {
            let screen = format!("{name} {language:?}");
            let mut texts = drawn_texts(&app, &screen, &mut problems);
            audit(&app, &screen, &mut problems);
            let all = app.root_element().query_descendants().find_all();
            texts.extend(
                all.iter()
                    .filter_map(|e| e.accessible_label())
                    .map(String::from),
            );
            for text in &texts {
                let text = text.to_lowercase();
                if words.iter().any(|word| text.contains(word)) {
                    problems.push(format!("{screen}: {text:?}"));
                }
            }
            texts
        };
        let has = |texts: &[String], text: &str| {
            assert!(texts.iter().any(|t| t == text), "no {text:?} in {texts:#?}");
        };
        let polish = language == "pl";
        x.set_page(ExportPage::Settings);
        let texts = check("Sound settings");
        has(&texts, if polish { "Bezstratny" } else { "Lossless" });
        x.set_left_out(model(vec![LeftOutView {
            title: "Audio · fado.mp3".into(),
            file: "/home/me/fado.mp3".into(),
        }]));
        check("Sound settings, media missing");
        x.set_left_out(ModelRc::default());
        x.set_page(ExportPage::Progress);
        check("Sound progress");
        x.set_failed(true);
        check("Sound failed");
        x.set_failed(false);
        for question in [ExportQuestion::Quit, ExportQuestion::CloseProject] {
            x.set_question(question);
            check("Sound question");
        }
        x.set_question(ExportQuestion::None);
        x.set_page(ExportPage::Saved);
        let texts = check("Sound saved");
        has(
            &texts,
            if polish {
                "Dźwięk zapisany"
            } else {
                "Sound saved"
            },
        );
        for (page, name) in [
            (ExportPage::Settings, "Sound settings"),
            (ExportPage::Progress, "Sound progress"),
            (ExportPage::Saved, "Sound saved"),
        ] {
            x.set_page(page);
            settle(&app);
            let stops = check_tab_stops(&app, name, &mut problems);
            if page == ExportPage::Settings && !polish {
                assert_eq!(
                    stops,
                    [
                        "Back to editor",
                        "Project .otio",
                        "Choose where to save the sound",
                        "WAV, Lossless",
                        "44.1 kHz",
                        "48 kHz",
                        "Export",
                    ]
                );
            }
        }
    }
    slint::select_bundled_translation("").unwrap();
    assert!(problems.is_empty(), "{problems:#?}");
}

/// #21: a resolution the chosen codec's encoder can't encode stays in the row, announced as
/// unavailable, with the reason under the row; neither a click nor the screen reader's action
/// picks it. The frame rates, which disable nothing, stay as they were.
#[test]
fn resolutions_the_encoder_cant_take_are_disabled_with_the_reason() {
    let (app, _) = window();
    export_sample(&app);
    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    let reason = "This GPU encodes HEVC up to 4096 × 2304.";
    x.set_resolutions_off(model(vec![false, true]));
    x.set_resolution_notice(reason.into());
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    x.on_resolution_changed(move |index| log.borrow_mut().push(index));
    settle(&app);
    let segment = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::RadioButton))
            .unwrap_or_else(|| panic!("no segment {label:?}"))
    };
    assert_eq!(segment("1080p").accessible_enabled(), Some(true));
    assert_eq!(segment("4K").accessible_enabled(), Some(false));
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, reason).count(),
        1
    );
    for fps in ["24", "25", "30", "50", "60"] {
        assert_eq!(segment(fps).accessible_enabled(), Some(true), "{fps} fps");
    }
    let mut problems = Vec::new();
    audit(&app, "Export settings, 4K off", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");

    segment("4K").invoke_accessible_default_action();
    segment("4K").mock_single_click(PointerEventButton::Left);
    settle(&app);
    assert!(picked.borrow().is_empty());

    // On again, it is picked as before.
    x.set_resolutions_off(model(vec![false, false]));
    x.set_resolution_notice("".into());
    settle(&app);
    assert_eq!(segment("4K").accessible_enabled(), Some(true));
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, reason).count(),
        0
    );
    segment("4K").invoke_accessible_default_action();
    settle(&app);
    assert_eq!(*picked.borrow(), [1]);
}

/// From the focus a dialog opened with, the stops Tab goes round, and whether each showed a
/// ring; panics when Tab leaves the dialog for a control behind it (`behind`).
fn dialog_stops(app: &AppWindow, behind: &[&str]) -> Vec<(Focus, bool)> {
    let mut stops: Vec<(Focus, bool)> = Vec::new();
    let first = focus(app).expect("the dialog took the focus");
    stops.push((first.clone(), ring_shown(app, &first)));
    for _ in 0..60 {
        press(app, Key::Tab);
        let f = focus(app).expect("Tab left nothing focused");
        assert!(
            !f.is_shortcuts() && !behind.contains(&f.label.as_str()),
            "Tab left the dialog for {f:?} after {stops:#?}"
        );
        if f == first {
            return stops;
        }
        let ring = ring_shown(app, &f);
        stops.push((f, ring));
    }
    panic!("Tab never came back round the dialog: {stops:#?}");
}

fn check_stops(stops: &[(Focus, bool)], screen: &str, problems: &mut Vec<String>) {
    for (f, ring) in stops {
        if f.label.trim().is_empty() {
            problems.push(format!("{screen}: a Tab stop has no name: {f:?}"));
        }
        if f.role == AccessibleRole::None || f.role == AccessibleRole::Text {
            problems.push(format!("{screen}: a Tab stop has no control role: {f:?}"));
        }
        if !ring {
            problems.push(format!("{screen}: no focus ring on {f:?}"));
        }
    }
}

/// Every screen and panel can be used with the keyboard alone: each Tab stop is a named control
/// with a ring, and every dialog keeps Tab inside it.
#[test]
fn every_screen_works_with_the_keyboard() {
    let (app, keys) = window();
    let mut problems = Vec::new();

    home_sample(&app);
    check_tab_stops(&app, "Home", &mut problems);

    editor_sample(&app);
    let e = app.global::<EditorState>();
    let i = app.global::<InspectorState>();
    for (tool, name) in [
        (EditorTool::Audio, "Audio"),
        (EditorTool::Text, "Text"),
        (EditorTool::Effects, "Effects"),
        (EditorTool::Transitions, "Transitions"),
        (EditorTool::Captions, "Captions"),
    ] {
        e.set_tool(tool);
        check_tab_stops(&app, &format!("Editor, {name}"), &mut problems);
    }
    e.set_tool(EditorTool::Media);
    for (tab, name) in [
        (InspectorTab::Color, "Color"),
        (InspectorTab::Audio, "Audio"),
        (InspectorTab::Speed, "Speed"),
        (InspectorTab::Animate, "Animate"),
    ] {
        i.set_tab(tab);
        let stops = check_tab_stops(&app, &format!("Inspector, {name}"), &mut problems);
        // The before and after switch, and the divider's handle on the preview.
        if tab == InspectorTab::Color {
            for control in ["Before and after", "Before and after divider"] {
                assert!(
                    stops.iter().any(|s| s == control),
                    "Tab never reaches {control:?}: {stops:#?}"
                );
            }
        }
    }
    i.set_tab(InspectorTab::Clip);
    let l = app.global::<LibraryState>();
    for (inspector, name) in [
        (LibraryInspector::Text, "Text inspector"),
        (LibraryInspector::EffectStack, "Effect stack"),
        (LibraryInspector::Transition, "Transition inspector"),
    ] {
        l.set_inspector(inspector);
        check_tab_stops(&app, name, &mut problems);
    }
    l.set_inspector(LibraryInspector::None);
    l.set_voiceover(VoiceoverStage::Ready);
    check_tab_stops(&app, "Voiceover", &mut problems);
    l.set_voiceover(VoiceoverStage::Closed);
    let mask = app.global::<MaskState>();
    mask.set_open(true);
    check_tab_stops(&app, "Mask", &mut problems);
    mask.set_open(false);
    let cutout = app.global::<CutoutState>();
    cutout.set_open(true);
    check_tab_stops(&app, "Cutout", &mut problems);
    cutout.set_open(false);
    let stabilize = app.global::<StabilizeState>();
    stabilize.set_shown(true);
    let stops = check_tab_stops(&app, "Stabilize", &mut problems);
    // The inspector under the panel can't be reached.
    assert!(!stops.iter().any(|s| s == "Reset transform"), "{stops:#?}");
    stabilize.set_shown(false);
    let c = app.global::<CaptionsState>();
    e.set_tool(EditorTool::Captions);
    c.set_edit_by_text(true);
    check_tab_stops(&app, "Edit by text", &mut problems);
    c.set_edit_by_text(false);

    let behind = ["Close project", "Export", "Media", "Split", "Snap"];
    for (open, close, name) in [
        (
            &(|c: &CaptionsState| c.set_setup_open(true)) as &dyn Fn(&CaptionsState),
            &(|c: &CaptionsState| c.set_setup_open(false)) as &dyn Fn(&CaptionsState),
            "Auto captions",
        ),
        (
            &|c: &CaptionsState| c.set_translate_open(true),
            &|c: &CaptionsState| c.set_translate_open(false),
            "Translate captions",
        ),
        (
            &|c: &CaptionsState| c.set_ask_import(true),
            &|c: &CaptionsState| c.set_ask_import(false),
            "Replace the captions",
        ),
    ] {
        app.invoke_focus_shortcuts();
        open(&c);
        settle(&app);
        check_stops(&dialog_stops(&app, &behind), name, &mut problems);
        close(&c);
        settle(&app);
    }
    e.set_tool(EditorTool::Media);
    app.invoke_focus_shortcuts();
    e.set_relink_body("It is shorter than the missing file.".into());
    e.set_relink_shown(true);
    settle(&app);
    check_stops(
        &dialog_stops(&app, &behind),
        "Not the same file",
        &mut problems,
    );
    e.set_relink_shown(false);
    settle(&app);

    export_sample(&app);
    let x = app.global::<ExportState>();
    for (page, name) in [
        (ExportPage::Settings, "Export settings"),
        (ExportPage::Progress, "Export progress"),
        (ExportPage::Saved, "Export saved"),
    ] {
        x.set_page(page);
        check_tab_stops(&app, name, &mut problems);
    }
    x.set_page(ExportPage::Settings);
    app.invoke_focus_shortcuts();
    x.set_left_out(model(vec![LeftOutView {
        title: "Video · tram.mp4".into(),
        file: "/home/me/tram.mp4".into(),
    }]));
    settle(&app);
    check_stops(
        &dialog_stops(&app, &["Back to editor", "Export"]),
        "Some media is missing",
        &mut problems,
    );
    x.set_left_out(ModelRc::default());
    settle(&app);
    app.invoke_focus_shortcuts();
    x.set_question(ExportQuestion::Quit);
    settle(&app);
    check_stops(
        &dialog_stops(&app, &["Back to editor"]),
        "Quit and cancel export",
        &mut problems,
    );
    x.set_question(ExportQuestion::None);
    settle(&app);
    x.set_codec_needs_openh264(true);
    for (status, enabled, name) in OPENH264_STATES {
        openh264_sample(&app, status, enabled);
        check_tab_stops(&app, &format!("Export, OpenH264 {name}"), &mut problems);
    }
    x.set_codec_needs_openh264(false);
    settle(&app);

    models_sample(&app);
    check_tab_stops(&app, "AI models", &mut problems);
    app.invoke_focus_shortcuts();
    app.global::<ModelsState>().set_metered_prompt(true);
    settle(&app);
    check_stops(
        &dialog_stops(&app, &["Back"]),
        "Metered prompt",
        &mut problems,
    );
    app.global::<ModelsState>().set_metered_prompt(false);
    settle(&app);

    app.set_screen(Screen::Settings);
    app.global::<SettingsState>()
        .set_folders(model(vec![FolderView {
            name: "Projects".into(),
            path: "/home/me/Videos/Clipra".into(),
        }]));
    export_defaults_sample(&app);
    check_tab_stops(&app, "Settings", &mut problems);
    for (status, enabled, name) in OPENH264_STATES {
        openh264_sample(&app, status, enabled);
        check_tab_stops(&app, &format!("Settings, OpenH264 {name}"), &mut problems);
    }
    app.invoke_focus_shortcuts();
    app.global::<OpenH264State>().set_metered_prompt(true);
    settle(&app);
    check_stops(
        &dialog_stops(&app, &["Back"]),
        "OpenH264 metered prompt",
        &mut problems,
    );
    app.global::<OpenH264State>().set_metered_prompt(false);
    settle(&app);
    app.set_screen(Screen::Licenses);
    app.global::<LicensesState>()
        .set_rows(model(vec![LicenseRow {
            title: "Slint".into(),
            license: "Royalty-free 2.0".into(),
            heading: false,
        }]));
    check_tab_stops(&app, "Licenses", &mut problems);
    app.set_screen(Screen::Onboarding);
    app.global::<OnboardingState>()
        .set_choices(model(vec![ModelChoice {
            title: "Whisper Small".into(),
            detail: "Balanced".into(),
            size: "488 MB".into(),
            selected: true,
            installed: false,
        }]));
    check_tab_stops(&app, "Onboarding", &mut problems);
    app.set_screen(Screen::Reframe);
    let r = app.global::<ReframeState>();
    r.set_ratios(model(vec![
        SegmentItem {
            label: "9:16".into(),
            detail: "".into(),
        },
        SegmentItem {
            label: "1:1".into(),
            detail: "".into(),
        },
    ]));
    r.set_create_label("Create 9:16 copy".into());
    check_tab_stops(&app, "Auto-reframe", &mut problems);

    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(
        keys.borrow().is_empty(),
        "Tab reached the shortcuts: {:?}",
        keys.borrow()
    );
}

/// A dropdown opens from the keyboard onto its first entry; Tab moves through the entries,
/// Enter picks one and the focus goes back to the dropdown; Esc closes it without a pick.
#[test]
fn dropdowns_work_from_the_keyboard() {
    let (app, keys) = window();
    editor_sample(&app);
    let picked = Rc::new(RefCell::new(Vec::new()));
    let log = picked.clone();
    app.global::<InspectorState>()
        .on_blend_picked(move |i| log.borrow_mut().push(i));
    app.invoke_focus_shortcuts();
    while focused_label(&app) != "Blend" {
        press(&app, Key::Tab);
    }
    assert_eq!(focus(&app).unwrap().role, AccessibleRole::Combobox);
    press(&app, Key::Return);
    assert_eq!(focused_label(&app), "Normal");
    assert_eq!(focus(&app).unwrap().role, AccessibleRole::ListItem);
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Multiply");
    press(&app, Key::Return);
    assert_eq!(*picked.borrow(), [1]);
    assert_eq!(focused_label(&app), "Blend");

    press(&app, " ");
    assert_eq!(focused_label(&app), "Normal");
    press(&app, Key::Escape);
    assert_eq!(focused_label(&app), "Blend");
    assert_eq!(*picked.borrow(), [1]);
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());
}

/// One English word, two Polish ones: the strings with a context get theirs, and screen readers
/// hear the Polish names.
#[test]
fn polish_names_follow_their_context() {
    let (app, _) = window();
    slint::select_bundled_translation("pl").unwrap();
    editor_sample(&app);
    settle(&app);
    let named = |label: &str| ElementHandle::find_by_accessible_label(&app, label).count();
    // The editor's button exports; the screen is the export.
    assert_eq!(named("Eksportuj"), 1);
    // The Speed tool on the timeline and the Speed tab of the inspector.
    assert_eq!(named("Prędkość"), 1);
    assert_eq!(named("Tempo"), 1);
    // A clip whose file is gone says so on its label.
    assert_eq!(named("Brak pliku"), 1);
    export_sample(&app);
    settle(&app);
    assert!(
        app.root_element()
            .query_descendants()
            .find_all()
            .iter()
            .any(|e| e.accessible_label().is_some_and(|l| l == "Eksport")),
        "the Export screen's title"
    );
}

/// Privacy policy, "Visit idct.tech" and "Report a feature/bug" (issue #26, mobile's About and
/// Settings): each opens something outside the app and Tab reaches it by name, with a focus
/// ring, in English and Polish. The company card's name, description and address, and the
/// report address under "Report a feature/bug" (#50), are read too: each is in the accessible
/// tree once, under its text.
#[test]
fn settings_about_buttons_say_what_they_open() {
    let (app, _) = window();
    app.set_screen(Screen::Settings);
    // The testing backend finds only what the page shows (AccessKit hands Orca the rest marked
    // hidden), so the texts are looked for with the page scrolled to its end, the About cards.
    let read_once = |texts: [&str; 4]| {
        ElementHandle::find_by_element_id(&app, "SettingsScreen::scroll")
            .next()
            .expect("the Settings page")
            .scroll(0.0, -10_000.0);
        settle(&app);
        for text in texts {
            let found = ElementHandle::find_by_accessible_label(&app, text).count();
            assert_eq!(found, 1, "the screen reader finds {text:?} {found} times");
        }
    };
    let mut problems = Vec::new();
    let stops = check_tab_stops(&app, "Settings", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    for label in ["Privacy policy", "Visit idct.tech", "Report a feature/bug"] {
        assert!(
            stops.iter().any(|s| s == label),
            "Tab never reaches {label:?}: {stops:?}"
        );
    }
    read_once([
        "IDCT Bartosz Pachołek",
        "AI-first software studio from Szczecin, Poland",
        "ul. Kaszubska 12/8C, 70-403 Szczecin, Poland",
        "clipra@idct.tech",
    ]);

    slint::select_bundled_translation("pl").unwrap();
    let stops = check_tab_stops(&app, "Settings (Polish)", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    for label in [
        "Polityka prywatności",
        "Odwiedź idct.tech",
        "Zgłoś pomysł/błąd",
    ] {
        assert!(
            stops.iter().any(|s| s == label),
            "Tab never reaches {label:?}: {stops:?}"
        );
    }
    read_once([
        "IDCT Bartosz Pachołek",
        "Studio oprogramowania stawiające na AI, ze Szczecina",
        "ul. Kaszubska 12/8C, 70-403 Szczecin",
        "clipra@idct.tech",
    ]);
}

/// Check for updates in a Flatpak (#243): the release's bundle does not update itself, so
/// "Clipra X is available" says how to install the new one, on screen and to a screen reader
/// (the card's description). Not outside a Flatpak, not with another result. English and Polish.
#[test]
fn settings_update_tells_a_flatpak_how_to_update() {
    const EN: &str = "To update, install the new .flatpak file from the release page.";
    const PL: &str = "Aby zaktualizować, zainstaluj nowy plik .flatpak ze strony wydania.";
    let (app, _) = window();
    app.set_screen(Screen::Settings);
    let s = app.global::<SettingsState>();
    let hint = |flatpak: bool, update: UpdateCheck, message: &str| {
        s.set_flatpak(flatpak);
        s.set_update(update);
        s.set_update_message(message.into());
        app.window()
            .set_size(slint::LogicalSize::new(WIDTH, 3000.0));
        settle(&app);
        let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, message).collect();
        app.window()
            .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
        settle(&app);
        assert_eq!(found.len(), 1, "the update card {message:?}");
        assert_eq!(found[0].accessible_role(), Some(AccessibleRole::Text));
        found[0]
            .accessible_description()
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(
        hint(true, UpdateCheck::Available, "Clipra 1.0.1 is available"),
        EN
    );
    assert_eq!(
        hint(false, UpdateCheck::Available, "Clipra 1.0.1 is available"),
        ""
    );
    assert_eq!(
        hint(true, UpdateCheck::UpToDate, "Clipra is up to date"),
        ""
    );
    slint::select_bundled_translation("pl").unwrap();
    assert_eq!(
        hint(true, UpdateCheck::Available, "Dostępna jest Clipra 1.0.1"),
        PL
    );
}

/// Storage's Clear (#35): the button shows mobile's word, and its name says what it clears,
/// because a screen reader going from button to button hears only the name. Enter asks first,
/// and Clear in the question clears. In English and Polish.
#[test]
fn settings_clear_says_what_it_clears() {
    const NAME: &str = "Clear proxies and caches";
    let (app, _) = window();
    let s = app.global::<SettingsState>();
    s.set_cache_size("1.2 GB".into());
    let cleared = Rc::new(RefCell::new(0));
    let count = cleared.clone();
    s.on_clear_cache(move || *count.borrow_mut() += 1);
    app.set_screen(Screen::Settings);
    settle(&app);

    let clear = ElementHandle::find_by_accessible_label(&app, NAME)
        .next()
        .unwrap_or_else(|| panic!("no element named {NAME:?}"));
    assert_eq!(clear.accessible_role(), Some(AccessibleRole::Button));
    assert_eq!(clear.accessible_enabled(), Some(true));
    let mut problems = Vec::new();
    let stops = check_tab_stops(&app, "Settings", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(
        !stops.iter().any(|s| s == "Clear"),
        "a button named only Clear: {stops:?}"
    );
    let at = stops
        .iter()
        .position(|s| s == NAME)
        .unwrap_or_else(|| panic!("Tab never reaches {NAME:?}: {stops:?}"));

    app.invoke_focus_shortcuts();
    for _ in 0..=at {
        press(&app, Key::Tab);
    }
    assert_eq!(focused_label(&app), NAME);
    press(&app, Key::Return);
    assert_eq!(*cleared.borrow(), 0, "Clear asks first");
    assert_eq!(
        focused_label(&app),
        "Cancel",
        "the question takes the focus"
    );
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Clear");
    press(&app, Key::Return);
    assert_eq!(*cleared.borrow(), 1);

    slint::select_bundled_translation("pl").unwrap();
    let stops = check_tab_stops(&app, "Settings (Polish)", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(
        stops
            .iter()
            .any(|s| s == "Wyczyść proxy i pamięć podręczną"),
        "Tab never reaches the Polish name: {stops:?}"
    );
    assert!(
        !stops.iter().any(|s| s == "Wyczyść"),
        "a button named only Wyczyść: {stops:?}"
    );
}

/// Export defaults (#25): the codec cards, as on Export, say what each codec is for, and one this
/// GPU can't encode stays, announced as unavailable with the reason, and can't be picked; the
/// quality and captions rows are named groups of mobile's choices, which pick from the keyboard.
/// In English and Polish.
#[test]
fn settings_export_defaults_say_what_they_are() {
    let (app, _) = window();
    export_defaults_sample(&app);
    let s = app.global::<SettingsState>();
    let picks = Rc::new(RefCell::new(Vec::new()));
    let log = picks.clone();
    s.on_export_codec_changed(move |i| log.borrow_mut().push(("codec", i)));
    let log = picks.clone();
    s.on_export_quality_changed(move |i| log.borrow_mut().push(("quality", i)));
    let log = picks.clone();
    s.on_export_captions_changed(move |i| log.borrow_mut().push(("captions", i)));
    app.set_screen(Screen::Settings);
    settle(&app);

    let radio = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::RadioButton))
            .unwrap_or_else(|| panic!("no choice {label:?}"))
    };
    let group = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| e.accessible_role() == Some(AccessibleRole::RadioGroup))
            .count()
    };
    for name in ["Codec", "Quality", "Captions"] {
        assert_eq!(group(name), 1, "the {name} group");
    }
    assert_eq!(
        radio("H.264, Plays everywhere").accessible_checked(),
        Some(true)
    );
    assert_eq!(
        radio("AV1, Smallest files").accessible_enabled(),
        Some(true)
    );
    let hevc = radio("HEVC, Not on this GPU");
    assert_eq!(hevc.accessible_enabled(), Some(false));
    hevc.invoke_accessible_default_action();
    hevc.mock_single_click(PointerEventButton::Left);
    settle(&app);
    assert!(picks.borrow().is_empty(), "HEVC was picked: {picks:?}");
    for choice in ["Smaller", "High", "Burn in", "Separate .srt"] {
        assert_eq!(radio(choice).accessible_enabled(), Some(true), "{choice}");
    }
    assert_eq!(radio("Recommended").accessible_checked(), Some(true));
    assert_eq!(radio("Burn in").accessible_checked(), Some(true));
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Custom").count(),
        0,
        "Custom is not a default"
    );
    let mut problems = Vec::new();
    audit(&app, "Settings, export defaults", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");

    // Tab reaches each choice, and the keyboard picks.
    let stops = check_tab_stops(&app, "Settings", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let at = |name: &str| {
        stops
            .iter()
            .position(|s| s == name)
            .unwrap_or_else(|| panic!("Tab never reaches {name:?}: {stops:?}"))
    };
    assert!(at("H.264, Plays everywhere") < at("High") && at("High") < at("Separate .srt"));
    assert!(!stops.iter().any(|s| s == "HEVC, Not on this GPU"));
    app.invoke_focus_shortcuts();
    for _ in 0..=at("AV1, Smallest files") {
        press(&app, Key::Tab);
    }
    press(&app, Key::Return);
    radio("High").invoke_accessible_default_action();
    radio("Separate .srt").invoke_accessible_default_action();
    settle(&app);
    assert_eq!(
        *picks.borrow(),
        [("codec", 2), ("quality", 2), ("captions", 1)]
    );

    slint::select_bundled_translation("pl").unwrap();
    settle(&app);
    for name in ["Kodek", "Jakość", "Napisy"] {
        assert_eq!(group(name), 1, "the {name} group");
    }
    for choice in ["Mniejsza", "Zalecana", "Wysoka", "Wtopione", "Osobny .srt"] {
        radio(choice);
    }
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Domyślne ustawienia eksportu").count(),
        1
    );
    slint::select_bundled_translation("").unwrap();
}

/// OpenH264 (ADR 0002): Cisco's text names the switch where the user controls it, in Settings
/// and on Export's offer; the download, its progress, Cancel and Remove are named controls that
/// Tab reaches; the switch says its state and Space flips it; the metered prompt keeps the
/// keyboard and Esc answers Not now.
#[test]
fn openh264_controls_say_what_they_are_and_work_from_the_keyboard() {
    const CISCO: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";
    let (app, keys) = window();
    let o = app.global::<OpenH264State>();
    let toggles = Rc::new(RefCell::new(Vec::new()));
    let log = toggles.clone();
    o.on_enabled_changed(move |on| log.borrow_mut().push(on));
    let downloads = Rc::new(RefCell::new(0));
    let count = downloads.clone();
    o.on_download(move || *count.borrow_mut() += 1);
    let declined = Rc::new(RefCell::new(0));
    let count = declined.clone();
    let weak = app.as_weak();
    o.on_metered_decline(move || {
        *count.borrow_mut() += 1;
        weak.unwrap()
            .global::<OpenH264State>()
            .set_metered_prompt(false);
    });

    // Settings: the switch carries Cisco's text and its state; Download names what it fetches.
    app.set_screen(Screen::Settings);
    openh264_sample(&app, OpenH264Status::Missing, true);
    let mut problems = Vec::new();
    let stops = check_tab_stops(&app, "Settings", &mut problems);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let at = |label: &str| {
        stops
            .iter()
            .position(|s| s == label)
            .unwrap_or_else(|| panic!("Tab never reaches {label:?}: {stops:?}"))
    };
    assert!(at(CISCO) < at("Download OpenH264, 629 kB"));
    // Space on the switch turns it off.
    app.invoke_focus_shortcuts();
    for _ in 0..=at(CISCO) {
        press(&app, Key::Tab);
    }
    assert_eq!(focused_label(&app), CISCO);
    // Looked up once Tab has scrolled it into view: the element search of the testing backend
    // reaches only what Settings' scroll view shows.
    let switch = ElementHandle::find_by_accessible_label(&app, CISCO)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Switch))
        .expect("the OpenH264 switch, named with Cisco's text");
    assert_eq!(switch.accessible_checked(), Some(true));
    press(&app, " ");
    assert_eq!(*toggles.borrow(), [false]);
    press(&app, Key::Tab);
    assert_eq!(focused_label(&app), "Download OpenH264, 629 kB");
    press(&app, Key::Return);
    assert_eq!(*downloads.borrow(), 1);

    // Downloading: Cancel is reachable. (The element search of the testing backend does not
    // reach this far down Settings' scroll view; the offer below shows the same progress.)
    openh264_sample(&app, OpenH264Status::Downloading, true);
    let reaches = |label: &str| tab_stops(&app).iter().any(|(f, _)| f.label == label);
    assert!(reaches("Cancel the OpenH264 download"));
    // Downloaded: Remove.
    openh264_sample(&app, OpenH264Status::Downloaded, true);
    assert!(reaches("Remove OpenH264"));

    // Export, when H.264 needs OpenH264: the offer shows Cisco's text and the download.
    export_sample(&app);
    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    x.set_codec_needs_openh264(true);
    openh264_sample(&app, OpenH264Status::Missing, true);
    assert!(
        ElementHandle::find_by_accessible_label(&app, "H.264 needs OpenH264")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&app, CISCO)
            .next()
            .is_some(),
        "the offer shows Cisco's text"
    );
    assert!(reaches("Download OpenH264, 629 kB"));
    // Downloading: the progress says how far it is, and Cancel stops it.
    openh264_sample(&app, OpenH264Status::Downloading, true);
    let bar = ElementHandle::find_by_accessible_label(&app, "OpenH264 download")
        .next()
        .expect("the download's progress");
    assert_eq!(
        bar.accessible_role(),
        Some(AccessibleRole::ProgressIndicator)
    );
    assert_eq!(bar.accessible_value().as_deref(), Some("42"));
    assert!(reaches("Cancel the OpenH264 download"));
    // Turned off with the file there: the offer turns it back on.
    openh264_sample(&app, OpenH264Status::Downloaded, false);
    assert!(reaches("Turn on OpenH264"));

    // The metered prompt keeps the keyboard; Esc is Not now.
    app.invoke_focus_shortcuts();
    o.set_metered_prompt(true);
    settle(&app);
    let stops = dialog_stops(&app, &["Back to editor", "Export"]);
    let labels: Vec<&str> = stops.iter().map(|(f, _)| f.label.as_str()).collect();
    assert!(labels.contains(&"Download"), "{labels:?}");
    press(&app, Key::Escape);
    assert_eq!(*declined.borrow(), 1);
    settle(&app);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
    assert!(keys.borrow().is_empty(), "{:?}", keys.borrow());
}

/// The OpenH264 offer's Download (or Retry) and Cancel take turns at the keyboard on Export
/// (#165): a press that gives way to the counterpart hands the keyboard on, never to nothing.
#[test]
fn the_openh264_offer_hands_the_keyboard_between_download_and_cancel() {
    const DOWNLOAD: &str = "Download OpenH264, 629 kB";
    const CANCEL: &str = "Cancel the OpenH264 download";
    let (app, _keys) = window();
    export_sample(&app);
    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    x.set_codec_needs_openh264(true);
    openh264_sample(&app, OpenH264Status::Missing, true);
    let o = app.global::<OpenH264State>();
    let weak = app.as_weak();
    o.on_download(move || {
        weak.unwrap()
            .global::<OpenH264State>()
            .set_status(OpenH264Status::Downloading);
    });
    let weak = app.as_weak();
    o.on_cancel(move || {
        weak.unwrap()
            .global::<OpenH264State>()
            .set_status(OpenH264Status::Missing);
    });

    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == DOWNLOAD {
            break;
        }
    }
    assert_eq!(focused_label(&app), DOWNLOAD);

    for expected in [CANCEL, DOWNLOAD, CANCEL, DOWNLOAD] {
        press(&app, " ");
        assert_eq!(focused_label(&app), expected);
    }

    // One more hand-over to Cancel, then the download fails on its own (no press): Retry,
    // named the same way as Download.
    press(&app, " ");
    assert_eq!(focused_label(&app), CANCEL);
    openh264_sample(&app, OpenH264Status::Failed, true);
    assert_eq!(focused_label(&app), DOWNLOAD);
}

/// The OpenH264 offer gives the keyboard to the shortcuts when nothing in it takes the place of
/// the control that had it (#165): Turn on OpenH264 removes the whole offer; the same change
/// with the offer kept removes just its buttons; Cancel sees the download finish and the offer
/// go at the same time.
#[test]
fn the_openh264_offer_gives_the_keyboard_to_the_shortcuts_when_nothing_takes_its_place() {
    const TURN_ON: &str = "Turn on OpenH264";
    const CANCEL: &str = "Cancel the OpenH264 download";
    let (app, keys) = window();
    export_sample(&app);
    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    let o = app.global::<OpenH264State>();

    // Turn on OpenH264: the callback (as the view model's) says the codec no longer needs it,
    // and the offer goes entirely.
    x.set_codec_needs_openh264(true);
    openh264_sample(&app, OpenH264Status::Downloaded, false);
    let weak = app.as_weak();
    o.on_enabled_changed(move |on| {
        let app = weak.unwrap();
        app.global::<OpenH264State>().set_enabled(on);
        app.global::<ExportState>().set_codec_needs_openh264(false);
    });
    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == TURN_ON {
            break;
        }
    }
    assert_eq!(focused_label(&app), TURN_ON);
    press(&app, " ");
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
    keys.borrow_mut().clear();
    press(&app, " ");
    assert_eq!(*keys.borrow(), [" "]);

    // The same, with the offer kept: no button is left once it is enabled, so the shortcuts
    // come from `any-action`, not from the offer going.
    x.set_codec_needs_openh264(true);
    openh264_sample(&app, OpenH264Status::Downloaded, false);
    let weak = app.as_weak();
    o.on_enabled_changed(move |on| {
        let app = weak.unwrap();
        app.global::<OpenH264State>().set_enabled(on);
        app.global::<ExportState>().set_codec_needs_openh264(true);
    });
    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == TURN_ON {
            break;
        }
    }
    assert_eq!(focused_label(&app), TURN_ON);
    press(&app, " ");
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));

    // Cancel has the keyboard; the download finishes and the offer goes at once (neither a
    // press).
    x.set_codec_needs_openh264(true);
    openh264_sample(&app, OpenH264Status::Downloading, true);
    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == CANCEL {
            break;
        }
    }
    assert_eq!(focused_label(&app), CANCEL);
    openh264_sample(&app, OpenH264Status::Downloaded, true);
    x.set_codec_needs_openh264(false);
    settle(&app);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
}

/// Clicks the control named `label` with role `role`, as the pointer would.
fn click_on(app: &AppWindow, label: &str, role: AccessibleRole) {
    ElementHandle::find_by_accessible_label(app, label)
        .find(|e| e.accessible_role() == Some(role))
        .unwrap_or_else(|| panic!("no {role:?} named {label}"))
        .mock_single_click(PointerEventButton::Left);
    settle(app);
}

/// What Export's stand-ins saw: the Quality rows picked, and the bitrate each export started
/// with.
#[derive(Default)]
struct QualityCalls {
    picked: Vec<i32>,
    started: Vec<f64>,
}

/// Shows `settings`' Quality and bitrate, as `show_settings` does.
fn show_quality(app: &AppWindow, settings: &ExportSettings) {
    let x = app.global::<ExportState>();
    x.set_quality(export_vm::quality_row(settings) as i32);
    x.set_custom_mbps(format!("{:.1}", settings.video_mbps()).into());
}

/// Export at Custom 27.0, with stand-ins for the view model's Quality, Bitrate and Export
/// callbacks. Each one changes the settings and shows them inside itself, with no settle, as
/// `export_vm.rs` does: a preset clears Custom (`with_quality`), a typed bitrate is taken when
/// it is a number (`with_custom_mbps`), and Export records the bitrate it starts with, then shows
/// Progress and gives the keyboard to the shortcuts (`begin`, then `show_page`). A test that set
/// the state after the click would run another order than the app.
fn custom_bitrate_sample(app: &AppWindow) -> Rc<RefCell<QualityCalls>> {
    export_sample(app);
    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    x.set_can_export(true);
    let settings = Rc::new(RefCell::new(ExportSettings {
        custom_mbps: Some(27.0),
        ..ExportSettings::default()
    }));
    show_quality(app, &settings.borrow());
    let calls = Rc::new(RefCell::new(QualityCalls::default()));

    let (weak, held, log) = (app.as_weak(), settings.clone(), calls.clone());
    x.on_quality_changed(move |i| {
        log.borrow_mut().picked.push(i);
        let picked = usize::try_from(i)
            .ok()
            .and_then(|i| export_vm::with_quality(&held.borrow(), i));
        if let Some(picked) = picked {
            *held.borrow_mut() = picked;
        }
        show_quality(&weak.unwrap(), &held.borrow());
    });
    let (weak, held) = (app.as_weak(), settings.clone());
    x.on_custom_mbps_edited(move |text| {
        let typed = export_vm::with_custom_mbps(&held.borrow(), &text);
        if let Some(typed) = typed {
            *held.borrow_mut() = typed;
        }
        show_quality(&weak.unwrap(), &held.borrow());
    });
    let (weak, held, log) = (app.as_weak(), settings, calls.clone());
    x.on_start(move || {
        log.borrow_mut().started.push(held.borrow().video_mbps());
        let app = weak.unwrap();
        app.global::<ExportState>().set_page(ExportPage::Progress);
        app.invoke_focus_shortcuts();
    });
    settle(app);
    calls
}

/// Clicks the Bitrate field, selects what it shows and types `typed`, without Enter.
fn type_bitrate(app: &AppWindow, typed: &str) {
    click_on(app, "Bitrate", AccessibleRole::TextInput);
    assert_eq!(focused_label(app), "Bitrate");
    press_with(app, Key::Control, "a");
    for c in typed.chars() {
        press(app, c.to_string());
    }
}

/// A Custom bitrate counts as it is typed (#207): the settings have it, and with them the
/// estimate, before Enter and before the field is left, and Export takes it.
#[test]
fn export_takes_the_bitrate_as_it_is_typed() {
    let (app, _keys) = window();
    let calls = custom_bitrate_sample(&app);
    type_bitrate(&app, "35");
    assert_eq!(app.global::<ExportState>().get_custom_mbps(), "35.0");
    click_on(&app, "Export", AccessibleRole::Button);
    assert_eq!(calls.borrow().started, [35.0]);
}

/// A preset clicked while the Bitrate field has the keyboard takes the field away; the shortcuts
/// then have the keyboard, so Space plays (#207). Slint drops the focus with the field, and no
/// control would get keys, so the click gives it back first (#361).
#[test]
fn a_preset_taking_the_bitrate_away_gives_the_keyboard_to_the_shortcuts() {
    let (app, keys) = window();
    let calls = custom_bitrate_sample(&app);
    let x = app.global::<ExportState>();
    for (preset, row) in [("High", 2), ("Smaller", 0)] {
        if x.get_quality() != 3 {
            click_on(&app, "Custom", AccessibleRole::RadioButton);
        }
        type_bitrate(&app, "35");
        calls.borrow_mut().picked.clear();
        click_on(&app, preset, AccessibleRole::RadioButton);
        assert_eq!(calls.borrow().picked, [row], "{preset}");
        assert_eq!(x.get_quality(), row, "{preset}");
        assert!(
            focus(&app).is_some_and(|f| f.is_shortcuts()),
            "{preset}: {:?}",
            focus(&app)
        );
        keys.borrow_mut().clear();
        press(&app, " ");
        press(&app, "j");
        assert_eq!(*keys.borrow(), [" ", "j"], "{preset}");
    }
}

/// The Bitrate field going leaves a keyboard on another control where it is (#207): only the
/// field's own keyboard goes to the shortcuts.
#[test]
fn a_preset_leaves_a_keyboard_elsewhere_where_it_is() {
    let (app, _keys) = window();
    let _calls = custom_bitrate_sample(&app);
    type_bitrate(&app, "35");
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == "Burn in" {
            break;
        }
    }
    assert_eq!(focused_label(&app), "Burn in");
    click_on(&app, "High", AccessibleRole::RadioButton);
    assert_eq!(app.global::<ExportState>().get_quality(), 2);
    assert_eq!(focused_label(&app), "Burn in");
}

/// Settings' H.264 encoding buttons take turns at the keyboard the same way as the Export
/// offer (#165): Download, Cancel and Remove hand it on, and a status the test sets directly
/// (not a press) still finds the right button to give it to.
#[test]
fn settings_openh264_hands_the_keyboard_between_its_buttons() {
    const DOWNLOAD: &str = "Download OpenH264, 629 kB";
    const CANCEL: &str = "Cancel the OpenH264 download";
    const REMOVE: &str = "Remove OpenH264";
    let (app, _keys) = window();
    app.set_screen(Screen::Settings);
    openh264_sample(&app, OpenH264Status::Missing, true);
    let o = app.global::<OpenH264State>();
    let weak = app.as_weak();
    o.on_download(move || {
        weak.unwrap()
            .global::<OpenH264State>()
            .set_status(OpenH264Status::Downloading);
    });
    let weak = app.as_weak();
    o.on_cancel(move || {
        weak.unwrap()
            .global::<OpenH264State>()
            .set_status(OpenH264Status::Missing);
    });
    let weak = app.as_weak();
    o.on_remove(move || {
        let app = weak.unwrap();
        let o = app.global::<OpenH264State>();
        o.set_status(OpenH264Status::Missing);
        // The file is gone: the size shown is the download's again, not the one on disk.
        o.set_size("629 kB".into());
    });

    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == DOWNLOAD {
            break;
        }
    }
    assert_eq!(focused_label(&app), DOWNLOAD);

    for expected in [CANCEL, DOWNLOAD, CANCEL, DOWNLOAD] {
        press(&app, " ");
        assert_eq!(focused_label(&app), expected);
    }

    // Cancel has the keyboard; the download finishes on its own: Remove.
    press(&app, " ");
    assert_eq!(focused_label(&app), CANCEL);
    openh264_sample(&app, OpenH264Status::Downloaded, true);
    assert_eq!(focused_label(&app), REMOVE);
    press(&app, " ");
    assert_eq!(focused_label(&app), DOWNLOAD);

    // Cancel has the keyboard again; the download fails on its own: Download (Retry).
    press(&app, " ");
    assert_eq!(focused_label(&app), CANCEL);
    openh264_sample(&app, OpenH264Status::Failed, true);
    assert_eq!(focused_label(&app), DOWNLOAD);
}

/// Auto-reframe's Create and Cancel take turns at the keyboard the same way (#165).
#[test]
fn auto_reframe_hands_the_keyboard_between_create_and_cancel() {
    const CREATE: &str = "Create 9:16 copy";
    let (app, _keys) = window();
    app.set_screen(Screen::Reframe);
    let r = app.global::<ReframeState>();
    r.set_create_label(CREATE.into());
    r.set_can_create(true);
    r.set_creating(false);
    r.set_problem("".into());
    let weak = app.as_weak();
    r.on_create(move || {
        weak.unwrap().global::<ReframeState>().set_creating(true);
    });
    let weak = app.as_weak();
    r.on_cancel(move || {
        weak.unwrap().global::<ReframeState>().set_creating(false);
    });

    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == CREATE {
            break;
        }
    }
    assert_eq!(focused_label(&app), CREATE);

    for expected in ["Cancel", CREATE, "Cancel", CREATE] {
        press(&app, " ");
        assert_eq!(focused_label(&app), expected);
    }

    // Cancel has the keyboard; the copy fails on its own (not a press): Create again.
    press(&app, " ");
    assert_eq!(focused_label(&app), "Cancel");
    r.set_problem("Couldn't make the copy".into());
    r.set_creating(false);
    settle(&app);
    assert_eq!(focused_label(&app), CREATE);
}

/// The keyboard stays exactly where it is when one of these buttons' group changes state
/// without the keyboard being on any of its buttons (#165): nothing steals it back.
#[test]
fn a_keyboard_elsewhere_stays_there_while_these_buttons_change() {
    const DOWNLOAD: &str = "Download OpenH264, 629 kB";
    const CREATE: &str = "Create 9:16 copy";
    let (app, _keys) = window();
    export_sample(&app);
    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    x.set_codec_needs_openh264(true);
    openh264_sample(&app, OpenH264Status::Missing, true);

    // Tab one past Download, then downloading starts on its own: the keyboard stays there.
    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == DOWNLOAD {
            break;
        }
    }
    press(&app, Key::Tab);
    let after_download = focused_label(&app);
    assert_ne!(after_download, DOWNLOAD);
    openh264_sample(&app, OpenH264Status::Downloading, true);
    assert_eq!(focused_label(&app), after_download);

    // Esc on Download gives the keyboard to the shortcuts; downloading starting then leaves it
    // there too.
    openh264_sample(&app, OpenH264Status::Missing, true);
    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == DOWNLOAD {
            break;
        }
    }
    press(&app, Key::Escape);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));
    openh264_sample(&app, OpenH264Status::Downloading, true);
    assert!(focus(&app).unwrap().is_shortcuts(), "{:?}", focus(&app));

    // Auto-reframe: Shift+Tab off Create, then creating starts on its own: the keyboard stays
    // where Shift+Tab left it.
    app.set_screen(Screen::Reframe);
    let r = app.global::<ReframeState>();
    r.set_create_label(CREATE.into());
    r.set_can_create(true);
    r.set_creating(false);
    r.set_problem("".into());
    app.invoke_focus_shortcuts();
    for _ in 0..400 {
        press(&app, Key::Tab);
        if focused_label(&app) == CREATE {
            break;
        }
    }
    press_with(&app, Key::Shift, Key::Tab);
    let after_create = focused_label(&app);
    assert_ne!(after_create, CREATE);
    r.set_creating(true);
    settle(&app);
    assert_eq!(focused_label(&app), after_create);
}

/// The inspector's tabs, in the strip's order.
const INSPECTOR_TABS: [(InspectorTab, &str); 5] = [
    (InspectorTab::Clip, "Clip"),
    (InspectorTab::Color, "Color"),
    (InspectorTab::Audio, "Audio"),
    (InspectorTab::Speed, "Speed"),
    (InspectorTab::Animate, "Animate"),
];

/// The Animate tab's chips: In, Out and Loop.
const ANIMATIONS: [&[&str]; 3] = [
    &["None", "Fade", "Slide"],
    &["None", "Fade", "Slide"],
    &["None", "Pulse"],
];

/// What the Animate stand-ins saw, and what they show: the tab, the animation picked in In, Out
/// and Loop, and In's and Out's lengths.
struct AnimateCalls {
    picked: Vec<(i32, i32)>,
    tabs_picked: Vec<i32>,
    tab: usize,
    chosen: [usize; 3],
    lengths: [String; 2],
}

/// The lists the stand-ins send, one model each for the inspector's life, as `InspectorVm`
/// keeps them (#212).
#[derive(Default)]
struct AnimateLists {
    tabs: Rc<VecModel<SegmentItem>>,
    rows: [Rc<VecModel<ChoiceView>>; 3],
}

/// Sends the tab list and the Animate tab again, every list through `lists::keep`, as
/// `refresh_inspector` does at the end of each callback. It does not settle: the view model's
/// refresh runs inside the callback, before Slint runs the change handlers.
fn refresh_animate(app: &AppWindow, lists: &AnimateLists, shown: &AnimateCalls) {
    let i = app.global::<InspectorState>();
    i.set_tabs(clipra_ui::lists::keep(
        &lists.tabs,
        INSPECTOR_TABS
            .iter()
            .map(|(_, name)| SegmentItem {
                label: (*name).into(),
                detail: SharedString::new(),
            })
            .collect(),
    ));
    i.set_tab(INSPECTOR_TABS[shown.tab].0);
    i.set_tab_index(shown.tab as i32);
    let row = |r: usize| {
        clipra_ui::lists::keep(
            &lists.rows[r],
            ANIMATIONS[r]
                .iter()
                .enumerate()
                .map(|(k, name)| ChoiceView {
                    label: (*name).into(),
                    selected: k == shown.chosen[r],
                })
                .collect(),
        )
    };
    let length = |r: usize| {
        if shown.chosen[r] == 0 {
            SharedString::new()
        } else {
            shown.lengths[r].as_str().into()
        }
    };
    i.set_animate(AnimateTabView {
        enter: row(0),
        exit: row(1),
        r#loop: row(2),
        text: false,
        enter_length: length(0),
        exit_length: length(1),
    });
}

/// The editor with a clip's Animate tab shown, In and Out at Fade for 0.6 s and no loop, and
/// stand-ins for a pick, a typed length and a tab picked: each sets the state and ends in a
/// refresh, as the view model does.
fn animate_tabs_sample(app: &AppWindow) -> (Rc<RefCell<AnimateCalls>>, Rc<AnimateLists>) {
    editor_sample(app);
    let calls = Rc::new(RefCell::new(AnimateCalls {
        picked: Vec::new(),
        tabs_picked: Vec::new(),
        tab: 4,
        chosen: [1, 1, 0],
        lengths: ["0.6".into(), "0.6".into()],
    }));
    let lists = Rc::new(AnimateLists::default());
    let i = app.global::<InspectorState>();
    let (weak, c, l) = (app.as_weak(), calls.clone(), lists.clone());
    i.on_animation_picked(move |row, index| {
        let mut c = c.borrow_mut();
        c.picked.push((row, index));
        c.chosen[row as usize] = index as usize;
        refresh_animate(&weak.unwrap(), &l, &c);
    });
    let (weak, c, l) = (app.as_weak(), calls.clone(), lists.clone());
    i.on_animation_length_edited(move |row, text| {
        let mut c = c.borrow_mut();
        c.lengths[row as usize] = text.to_string();
        refresh_animate(&weak.unwrap(), &l, &c);
    });
    let (weak, c, l) = (app.as_weak(), calls.clone(), lists.clone());
    i.on_tab_picked(move |index| {
        let mut c = c.borrow_mut();
        c.tabs_picked.push(index);
        c.tab = index as usize;
        refresh_animate(&weak.unwrap(), &l, &c);
    });
    refresh_animate(app, &lists, &calls.borrow());
    settle(app);
    (calls, lists)
}

/// The control named `label` with `role` inside the group named `group` with `group_role`: a
/// chip of one Animate row, or a tab of the inspector's strip.
fn control_in(
    app: &AppWindow,
    group: &str,
    group_role: AccessibleRole,
    label: &str,
    role: AccessibleRole,
) -> ElementHandle {
    ElementHandle::find_by_accessible_label(app, group)
        .find(|e| e.accessible_role() == Some(group_role))
        .unwrap_or_else(|| panic!("no {group_role:?} named {group}"))
        .query_descendants()
        .match_accessible_label(label)
        .match_accessible_role(role)
        .find_first()
        .unwrap_or_else(|| panic!("no {role:?} named {label} in {group}"))
}

/// The chip named `label` in the Animate row `row` ("In", "Out", "Loop").
fn animation_chip(app: &AppWindow, row: &str, label: &str) -> ElementHandle {
    control_in(
        app,
        row,
        AccessibleRole::RadioGroup,
        label,
        AccessibleRole::RadioButton,
    )
}

/// The inspector's tab named `label`.
fn inspector_tab(app: &AppWindow, label: &str) -> ElementHandle {
    control_in(
        app,
        "Clip settings",
        AccessibleRole::TabList,
        label,
        AccessibleRole::Tab,
    )
}

/// `el` has the keyboard.
fn has_keyboard(app: &AppWindow, el: &ElementHandle) -> bool {
    let p = el.absolute_position();
    let s = el.size();
    focus(app).is_some_and(|f| {
        f.rect == (p.x, p.y, s.width, s.height)
            && el.accessible_label().is_some_and(|l| l == f.label.as_str())
    })
}

/// Tab from the shortcuts until the control `find` finds has the keyboard.
fn tab_to(app: &AppWindow, find: impl Fn(&AppWindow) -> ElementHandle) {
    app.invoke_focus_shortcuts();
    settle(app);
    for _ in 0..400 {
        press(app, Key::Tab);
        if has_keyboard(app, &find(app)) {
            return;
        }
    }
    panic!("Tab never reached {:?}", find(app).accessible_label());
}

/// A pick in the Animate tab leaves the keyboard on the chip that has it (#212): the refresh
/// that follows writes the rows into the models already shown, so Slint keeps the chips. A pick
/// from the keyboard keeps it on the chip picked; a click on another chip leaves it where it is.
#[test]
fn a_pick_in_the_inspector_keeps_the_keyboard_on_its_chip() {
    let (app, _keys) = window();
    let (calls, _lists) = animate_tabs_sample(&app);
    tab_to(&app, |app| animation_chip(app, "In", "Slide"));
    press(&app, " ");
    assert_eq!(calls.borrow().picked, [(0, 2)]);
    assert!(
        has_keyboard(&app, &animation_chip(&app, "In", "Slide")),
        "{:?}",
        focus(&app)
    );
    animation_chip(&app, "In", "None").mock_single_click(PointerEventButton::Left);
    settle(&app);
    assert_eq!(calls.borrow().picked, [(0, 2), (0, 0)]);
    assert!(
        has_keyboard(&app, &animation_chip(&app, "In", "Slide")),
        "{:?}",
        focus(&app)
    );
}

/// A tab of the inspector's strip keeps the keyboard when it is picked from the keyboard, and
/// through a refresh after (#212): the tab list is written into the model already shown.
#[test]
fn the_inspector_tabs_keep_the_keyboard_through_a_refresh() {
    let (app, _keys) = window();
    let (calls, lists) = animate_tabs_sample(&app);
    tab_to(&app, |app| inspector_tab(app, "Clip"));
    press(&app, " ");
    assert_eq!(calls.borrow().tabs_picked, [0]);
    assert!(
        has_keyboard(&app, &inspector_tab(&app, "Clip")),
        "{:?}",
        focus(&app)
    );
    refresh_animate(&app, &lists, &calls.borrow());
    settle(&app);
    assert!(
        has_keyboard(&app, &inspector_tab(&app, "Clip")),
        "{:?}",
        focus(&app)
    );
}

/// A click on another inspector tab, while a control of the tab shown has the keyboard, gives
/// the keyboard to the shortcuts, so Space plays (#212): the control goes with its tab, and Slint
/// would leave the keyboard with no control at all. Checked with a typed `Length` and with a
/// chip.
#[test]
fn another_inspector_tab_clicked_gives_the_keyboard_to_the_shortcuts() {
    let (app, keys) = window();
    let (calls, _lists) = animate_tabs_sample(&app);
    let check = |case: &str| {
        assert_eq!(calls.borrow().tabs_picked.last(), Some(&0), "{case}");
        assert_eq!(app.global::<InspectorState>().get_tab(), InspectorTab::Clip);
        assert!(
            focus(&app).is_some_and(|f| f.is_shortcuts()),
            "{case}: {:?}",
            focus(&app)
        );
        keys.borrow_mut().clear();
        press(&app, " ");
        assert_eq!(*keys.borrow(), [" "], "{case}");
    };

    type_length(&app, 0);
    inspector_tab(&app, "Clip").mock_single_click(PointerEventButton::Left);
    settle(&app);
    check("a typed Length");

    inspector_tab(&app, "Animate").mock_single_click(PointerEventButton::Left);
    settle(&app);
    assert_eq!(calls.borrow().tabs_picked.last(), Some(&4));
    tab_to(&app, |app| animation_chip(app, "In", "Fade"));
    inspector_tab(&app, "Clip").mock_single_click(PointerEventButton::Left);
    settle(&app);
    check("a chip");
}

/// A click on the tab shown leaves the keyboard where it is (#212): nothing goes, so a chip keeps
/// it. A typed `Length` gives it back, as at any click, and counts (#361).
#[test]
fn the_inspector_tab_shown_clicked_takes_the_keyboard_from_a_value_field_only() {
    let (app, keys) = window();
    let (calls, _lists) = animate_tabs_sample(&app);
    let click_animate = || {
        inspector_tab(&app, "Animate").mock_single_click(PointerEventButton::Left);
        settle(&app);
        assert!(calls.borrow().tabs_picked.is_empty());
    };
    let chip = |app: &AppWindow| animation_chip(app, "In", "Slide");
    tab_to(&app, chip);
    click_animate();
    assert!(has_keyboard(&app, &chip(&app)), "{:?}", focus(&app));

    type_length(&app, 0);
    click_animate();
    assert_eq!(calls.borrow().lengths[0], "1.2");
    assert_shortcuts(&app, &keys, "a typed Length");
}

/// With Search and replace open, or a word being edited, the transcript column keeps room for
/// the captions at the default window size and at the minimum (#120): the caption row shows
/// entirely inside the captions list, and every control of the column stays inside it. Checked
/// with the search open (T1), with the search open and a word picked (T2, the worse case: the
/// word bar takes the search bar's place, and the Find and Replace with texts survive it), and
/// with a word picked alone (T3).
#[test]
fn the_captions_list_keeps_room_while_searching_or_editing() {
    let (app, _) = window();
    editor_sample(&app);
    app.global::<EditorState>().set_tool(EditorTool::Captions);
    let c = app.global::<CaptionsState>();

    let check_layout = |case: &str| {
        settle(&app);
        let column = ElementHandle::find_by_accessible_label(&app, "Transcript")
            .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
            .unwrap_or_else(|| panic!("{case}: no Transcript column"));
        let column_rect = rect(&column);
        let list = ElementHandle::find_by_element_id(&app, "CaptionsLibrary::captions-list")
            .next()
            .unwrap_or_else(|| panic!("{case}: no captions list"));
        let list_rect = rect(&list);
        let row = ElementHandle::find_by_accessible_label(&app, "00:06.0")
            .next()
            .unwrap_or_else(|| panic!("{case}: the caption row is clipped away entirely"));
        let row_rect = rect(&row);
        assert!(
            list_rect.0 <= row_rect.0
                && row_rect.2 <= list_rect.2
                && list_rect.1 <= row_rect.1
                && row_rect.3 <= list_rect.3,
            "{case}: the caption row {row_rect:?} is not entirely inside the list {list_rect:?}"
        );
        for control in column.query_descendants().find_all() {
            let Some(role) = control.accessible_role() else {
                continue;
            };
            let size = control.size();
            if !is_control(role) || size.width <= 0.0 || size.height <= 0.0 {
                continue;
            }
            let r = rect(&control);
            assert!(
                column_rect.0 <= r.0
                    && r.2 <= column_rect.2
                    && column_rect.1 <= r.1
                    && r.3 <= column_rect.3,
                "{case}: {role:?} {:?} {r:?} is outside the column {column_rect:?}",
                control.accessible_label()
            );
        }
    };

    let count_label_in_column = |label: &str| -> usize {
        let column = ElementHandle::find_by_accessible_label(&app, "Transcript")
            .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
            .expect("no Transcript column");
        column
            .query_descendants()
            .match_accessible_label(label)
            .find_all()
            .len()
    };

    for height in [HEIGHT, 720.0] {
        app.window()
            .set_size(slint::LogicalSize::new(WIDTH, height));
        settle(&app);
        assert_eq!(
            count_label_in_column("Translate"),
            1,
            "{height}: the language chips show before the search opens"
        );
        assert_eq!(
            count_label_in_column("On-device"),
            1,
            "{height}: the count row shows before the search opens"
        );

        // T1: searching, no word picked.
        c.set_searching(true);
        c.set_has_matches(true);
        c.set_matches("3 matches".into());
        settle(&app);
        assert_eq!(
            focused_label(&app),
            "Find",
            "{height}: Find takes the focus when the bar is made"
        );
        check_layout(&format!("T1 at {height} px"));
        let find_rect = rect(
            &ElementHandle::find_by_accessible_label(&app, "Find")
                .next()
                .expect("the Find field"),
        );
        let close_search_rect = rect(
            &ElementHandle::find_by_accessible_label(&app, "Close search")
                .next()
                .expect("the Close search button"),
        );
        assert!(
            (((find_rect.1 + find_rect.3) / 2.0)
                - ((close_search_rect.1 + close_search_rect.3) / 2.0))
                .abs()
                <= 1.0,
            "{height}: Close search {close_search_rect:?} is not centred on Find {find_rect:?}"
        );

        // T2: searching, with a word picked, the worse case. Find and Replace with get their
        // texts while the search bar still shows, two Tabs apart (past Close search).
        c.set_find("made".into());
        settle(&app);
        press(&app, Key::Tab);
        assert_eq!(focused_label(&app), "Close search", "{height}");
        press(&app, Key::Tab);
        assert_eq!(focused_label(&app), "Replace with", "{height}");
        press(&app, "t");
        press(&app, "h");
        press(&app, "e");
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, "Close search").count(),
            1,
            "{height}: the search bar still shows before a word is picked"
        );

        c.set_picked_word("made".into());
        c.set_can_split(true);
        c.set_can_merge(true);
        c.set_picking(true);
        settle(&app);
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, "Close search").count(),
            0,
            "{height}: picking a word hides the search bar"
        );
        check_layout(&format!("T2 at {height} px"));
        assert_eq!(
            count_label_in_column("Translate"),
            0,
            "{height}: T2: the language chips step aside while picking"
        );
        assert_eq!(
            count_label_in_column("On-device"),
            0,
            "{height}: T2: the count row steps aside while picking"
        );

        c.set_picking(false);
        settle(&app);
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, "Close search").count(),
            1,
            "{height}: the search bar comes back once the word bar closes"
        );
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, "Find")
                .next()
                .expect("the Find field")
                .accessible_value()
                .as_deref(),
            Some("made"),
            "{height}: Find keeps its text"
        );
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, "Replace with")
                .next()
                .expect("the Replace with field")
                .accessible_value()
                .as_deref(),
            Some("the"),
            "{height}: Replace with keeps its text"
        );

        // T3: a word picked, no search.
        c.set_searching(false);
        c.set_picking(true);
        settle(&app);
        check_layout(&format!("T3 at {height} px"));
        assert_eq!(
            count_label_in_column("Translate"),
            0,
            "{height}: T3: the language chips step aside while picking"
        );
        assert_eq!(
            count_label_in_column("On-device"),
            0,
            "{height}: T3: the count row steps aside while picking"
        );

        c.set_picking(false);
        c.set_searching(false);
        settle(&app);
    }
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
}

/// The Clip tab's two kinds of typed field: X is a `NumericField`, Opacity a `ValueField`.
const TYPED_FIELDS: [&str; 2] = ["X", "Opacity"];

/// Two photos on L1, and what the stand-ins for the inspector's callbacks show and were told.
struct TwoPhotos {
    /// The photo shown: 0 is "one", 1 is "two".
    shown: usize,
    /// What each photo's `TYPED_FIELDS` show.
    values: [[String; 2]; 2],
    /// What the fields reported: the photo shown then, which a change goes to, and the text.
    reports: Vec<(usize, String)>,
}

/// Fills the inspector with the photo shown, as `refresh_inspector` does. It does not settle: the
/// view model's refresh runs before Slint runs the change handlers.
fn show_photo(app: &AppWindow, photos: &TwoPhotos) {
    let i = app.global::<InspectorState>();
    let [x, opacity] = &photos.values[photos.shown];
    i.set_revision(i.get_revision() + 1);
    i.set_clip_id(["id-one", "id-two"][photos.shown].into());
    i.set_clip(ClipInspectorView {
        kind: ClipKind::Photo,
        x: x.into(),
        opacity_text: opacity.into(),
        takes_effects: true,
        ..Default::default()
    });
}

/// The editor with two photos and the Clip tab of the first, X 0 and Opacity 100%; the second has
/// X 192 and 50%. A field that reports changes the photo shown, and a click on a photo shows it at
/// once, inside the click. Both photos have been shown before: a field that never showed another
/// value still follows its value by itself, with the keyboard too, which hides #335.
fn two_photos_sample(app: &AppWindow) -> Rc<RefCell<TwoPhotos>> {
    editor_sample(app);
    let photo = |x: f32, label: &str| TimelineClipView {
        x,
        width: 300.0,
        kind: ClipKind::Photo,
        label: label.into(),
        duration: "3 seconds".into(),
        ..Default::default()
    };
    let e = app.global::<EditorState>();
    e.set_clips(model(vec![photo(0.0, "one"), photo(310.0, "two")]));
    let photos = Rc::new(RefCell::new(TwoPhotos {
        shown: 0,
        values: [["0", "100%"], ["192", "50%"]].map(|v| v.map(String::from)),
        reports: Vec::new(),
    }));
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Clip);
    for shown in [0, 1, 0] {
        photos.borrow_mut().shown = shown;
        show_photo(app, &photos.borrow());
        settle(app);
    }

    let report = |field: usize| {
        let (weak, held) = (app.as_weak(), photos.clone());
        move |text: SharedString| {
            let mut p = held.borrow_mut();
            let shown = p.shown;
            p.reports.push((shown, text.to_string()));
            p.values[shown][field] = text.to_string();
            show_photo(&weak.unwrap(), &p);
        }
    };
    let (x, opacity) = (report(0), report(1));
    i.on_transform_edited(move |_, text| x(text));
    i.on_slider_typed(move |_, text| opacity(text));
    let (weak, held) = (app.as_weak(), photos.clone());
    e.on_clip_clicked(move |index| {
        held.borrow_mut().shown = index as usize;
        show_photo(&weak.unwrap(), &held.borrow());
    });
    photos
}

/// Runs `test` for each of `TYPED_FIELDS`, by its place there. Each has a thread of its own:
/// `window` works once per thread.
fn for_each_typed_field(test: fn(usize)) {
    for field in 0..TYPED_FIELDS.len() {
        if let Err(panic) = std::thread::spawn(move || test(field)).join() {
            std::panic::resume_unwind(panic);
        }
    }
}

/// What the `n`th field named `label` shows.
fn field_text(app: &AppWindow, label: &str, n: usize) -> String {
    controls_named(app, label, AccessibleRole::TextInput)[n]
        .accessible_value()
        .unwrap_or_default()
        .to_string()
}

/// Clicks the `n`th field named `label`, selects what it shows and types `text`, without Enter.
fn type_into(app: &AppWindow, label: &str, n: usize, text: &str) {
    click_nth(app, label, AccessibleRole::TextInput, n);
    assert_eq!(focused_label(app), label);
    press_with(app, Key::Control, "a");
    for c in text.chars() {
        press(app, c.to_string());
    }
    assert_eq!(field_text(app, label, n), text);
}

/// Clicks photo `name` on the timeline.
fn click_photo(app: &AppWindow, name: &str) {
    ElementHandle::find_by_accessible_label(app, &format!("Photo {name}, 3 seconds, layer L1"))
        .next()
        .unwrap_or_else(|| panic!("no photo {name}"))
        .mock_single_click(PointerEventButton::Left);
}

/// A field clicked and left untouched reports nothing when another clip is clicked, and shows that
/// clip's value (#335). It used to compare its text with the new clip's value, and gave that clip
/// the value of the one before.
#[test]
fn an_untouched_field_reports_nothing_when_another_clip_is_clicked() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        click_nth(&app, name, AccessibleRole::TextInput, 0);
        assert_eq!(focused_label(&app), name);
        click_photo(&app, "two");
        settle(&app);
        assert_eq!(photos.borrow().reports, [], "{name}");
        assert_eq!(field_text(&app, name, 0), photos.borrow().values[1][field]);
    });
}

/// A value reported with Enter is not reported again, for the clip clicked next (#335).
#[test]
fn a_value_entered_is_not_reported_again_for_the_clip_clicked_next() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        type_into(&app, name, 0, "30");
        press(&app, Key::Return);
        assert_eq!(photos.borrow().reports, [(0, "30".into())], "{name}");
        click_photo(&app, "two");
        settle(&app);
        assert_eq!(photos.borrow().reports, [(0, "30".into())], "{name}");
        assert_eq!(field_text(&app, name, 0), photos.borrow().values[1][field]);
    });
}

/// A field left after its clip's value changed (the playhead moved on a clip with keyframes)
/// reports nothing when nobody typed in it, and shows the new value (#335). The old one used to
/// become a keyframe there. The same once what was typed is reported, with Enter or by leaving.
#[test]
fn an_untouched_field_reports_nothing_after_its_clips_value_changed() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        let leave = || {
            app.invoke_focus_shortcuts();
            settle(&app);
        };
        let change_and_leave = |value: &str| {
            assert_eq!(focused_label(&app), name);
            photos.borrow_mut().values[0][field] = value.into();
            show_photo(&app, &photos.borrow());
            settle(&app);
            leave();
            assert_eq!(field_text(&app, name, 0), value, "{name}");
        };
        click_nth(&app, name, AccessibleRole::TextInput, 0);
        change_and_leave("7");
        assert_eq!(photos.borrow().reports, [], "{name}");

        type_into(&app, name, 0, "30");
        press(&app, Key::Return);
        change_and_leave("8");
        assert_eq!(photos.borrow().reports, [(0, "30".into())], "{name}");

        type_into(&app, name, 0, "31");
        leave();
        click_nth(&app, name, AccessibleRole::TextInput, 0);
        change_and_leave("9");
        let reports = [(0, "30".into()), (0, "31".into())];
        assert_eq!(photos.borrow().reports, reports, "{name}");
    });
}

/// Another clip shown while a field has the keyboard drops the text typed for the one before, and
/// the field shows the new clip's value, also when both clips have the same one (#335).
#[test]
fn another_clip_shown_drops_the_text_typed_for_the_one_before() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        for value in ["55", "0"] {
            photos.borrow_mut().values = [["0".into(), "0".into()], [value.into(), value.into()]];
            photos.borrow_mut().shown = 0;
            show_photo(&app, &photos.borrow());
            settle(&app);
            type_into(&app, name, 0, "30");
            photos.borrow_mut().shown = 1;
            show_photo(&app, &photos.borrow());
            settle(&app);
            assert_eq!(field_text(&app, name, 0), value, "{name}");
            // Nothing is typed for the new clip: its value can change before the field is left.
            photos.borrow_mut().values[1][field] = "7".into();
            show_photo(&app, &photos.borrow());
            settle(&app);
            app.invoke_focus_shortcuts();
            settle(&app);
            assert_eq!(photos.borrow().reports, [], "{name}, {value}");
            assert_eq!(field_text(&app, name, 0), "7", "{name}, {value}");
        }
    });
}

/// The same in every `NumericField` of the inspectors, each told the clip shown where it is used:
/// the Clip, Audio and Animate tabs and the Text inspector (#335).
#[test]
fn every_number_field_drops_its_text_when_another_clip_is_shown() {
    let (app, _keys) = window();
    let i = app.global::<InspectorState>();
    let reports = Rc::new(RefCell::new(Vec::new()));
    let log = |what: &'static str| {
        let reports = reports.clone();
        move |text: SharedString| reports.borrow_mut().push((what, text.to_string()))
    };
    let (transform, fade) = (log("transform"), log("fade"));
    let (length, text_length) = (log("length"), log("text length"));
    i.on_transform_edited(move |_, text| transform(text));
    i.on_fade_edited(move |_, text| fade(text));
    i.on_animation_length_edited(move |_, text| length(text));
    app.global::<LibraryState>()
        .on_animation_length_edited(move |_, text| text_length(text));

    let check = |screen: &str, fields: &[(&str, usize)]| {
        for &(label, n) in fields {
            i.set_clip_id("id-one".into());
            settle(&app);
            let shown = field_text(&app, label, n);
            type_into(&app, label, n, "1.2");
            i.set_clip_id("id-two".into());
            settle(&app);
            assert_eq!(field_text(&app, label, n), shown, "{screen}, {label} {n}");
            app.invoke_focus_shortcuts();
            settle(&app);
            assert_eq!(*reports.borrow(), [], "{screen}, {label} {n}");
        }
    };
    editor_sample(&app);
    i.set_tab(InspectorTab::Clip);
    settle(&app);
    check("Clip", &[("X", 0), ("Y", 0), ("Scale", 0), ("Rotate", 0)]);
    i.set_tab(InspectorTab::Audio);
    settle(&app);
    check("Audio", &[("Fade in", 0), ("Fade out", 0)]);
    animate_sample(&app);
    check("Animate", &[("Length", 0), ("Length", 1)]);
    text_animation_sample(&app);
    check("Text", &[("Length", 0), ("Length", 1)]);
}

/// Text being typed stays when its own clip's value changes, and is reported once when the field
/// is left.
#[test]
fn typed_text_stays_while_its_clips_value_changes() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        type_into(&app, name, 0, "30");
        photos.borrow_mut().values[0][field] = "7".into();
        show_photo(&app, &photos.borrow());
        settle(&app);
        assert_eq!(field_text(&app, name, 0), "30", "{name}");
        app.invoke_focus_shortcuts();
        settle(&app);
        assert_eq!(photos.borrow().reports, [(0, "30".into())], "{name}");
    });
}

/// A value typed without Enter is reported by the time the click on another clip is handled, so a
/// view model that selects the clip after that (`editor::later`) changes the one it was typed for
/// (#335). The view model itself has no test: nothing here has an event loop.
#[test]
fn a_typed_value_is_reported_before_the_click_on_another_clip_ends() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let log = clicked.clone();
        app.global::<EditorState>()
            .on_clip_clicked(move |index| log.borrow_mut().push(index));
        type_into(&app, name, 0, "30");
        click_photo(&app, "two");
        // Not settled: the app has nothing between the click and what it posted.
        assert_eq!(*clicked.borrow(), [1]);
        assert_eq!(photos.borrow().reports, [(0, "30".into())], "{name}");
        photos.borrow_mut().shown = 1;
        show_photo(&app, &photos.borrow());
        settle(&app);
        assert_eq!(photos.borrow().reports.len(), 1, "{name}");
        assert_eq!(field_text(&app, name, 0), photos.borrow().values[1][field]);
    });
}

/// The controls clicked while a value is typed: the name, the role, and what the click asks for
/// (`log_clicks`). Between them they put another panel or screen in the field's place, show
/// another clip, or act on the value.
const CLICKED: [(&str, AccessibleRole, &str); 16] = [
    ("Effects", AccessibleRole::Tab, "tool"),
    ("Transitions", AccessibleRole::Tab, "tool"),
    ("Captions", AccessibleRole::Tab, "tool"),
    ("Speed", AccessibleRole::Button, "timeline tool"),
    ("Stabilize", AccessibleRole::Button, "timeline tool"),
    ("Split", AccessibleRole::Button, "timeline tool"),
    ("Duplicate", AccessibleRole::Button, "timeline tool"),
    ("Mask", AccessibleRole::Button, "mask"),
    ("Cutout", AccessibleRole::Button, "cutout"),
    ("Exporting · 42%", AccessibleRole::Button, "export"),
    ("stamp.png, photo", AccessibleRole::Button, "media"),
    ("Mine", AccessibleRole::RadioButton, "template"),
    ("Next frame", AccessibleRole::Button, "next frame"),
    ("Undo", AccessibleRole::Button, "undo"),
    ("Flip horizontally", AccessibleRole::Button, "flip"),
    ("Speed", AccessibleRole::Tab, "tab"),
];

/// What was asked for, and how many values the fields had reported by then.
type Asked = Rc<RefCell<Vec<(&'static str, usize)>>>;

/// Shows all of `CLICKED` with the first photo of `photos`, and takes their clicks as the view
/// models do: each changes what is shown inside its callback, before Slint runs a change handler.
fn log_clicks(app: &AppWindow, photos: &Rc<RefCell<TwoPhotos>>) -> Asked {
    let asked = Asked::default();
    let log = |what: &'static str| {
        let (asked, photos) = (asked.clone(), photos.clone());
        move || {
            let reports = photos.borrow().reports.len();
            asked.borrow_mut().push((what, reports));
        }
    };
    let show_the_other = || {
        let (weak, photos) = (app.as_weak(), photos.clone());
        move || {
            photos.borrow_mut().shown = 1;
            show_photo(&weak.unwrap(), &photos.borrow());
        }
    };
    let e = app.global::<EditorState>();
    let i = app.global::<InspectorState>();
    let l = app.global::<LibraryState>();
    let x = app.global::<ExportState>();
    i.set_tabs(model(
        INSPECTOR_TABS
            .iter()
            .map(|(_, name)| SegmentItem {
                label: (*name).into(),
                detail: SharedString::new(),
            })
            .collect(),
    ));
    x.set_status(ExportStatus::Running);
    x.set_status_label("Exporting · 42%".into());
    // A saved template has a menu, and with it a touch area of its own.
    l.set_templates(model(vec![TemplateView {
        name: "Mine".into(),
        tile: picture(),
        selected: false,
        saved: true,
    }]));

    let (ask, weak) = (log("tool"), app.as_weak());
    e.on_tool_changed(move |tool| {
        ask();
        // Captions has an inspector of its own: the rail alone puts it in the field's place.
        let inspector = match tool {
            EditorTool::Effects => LibraryInspector::EffectStack,
            EditorTool::Transitions => LibraryInspector::Transition,
            _ => LibraryInspector::None,
        };
        weak.unwrap()
            .global::<LibraryState>()
            .set_inspector(inspector);
    });
    let (ask, weak, show) = (log("timeline tool"), app.as_weak(), show_the_other());
    e.on_timeline_tool(move |tool| {
        ask();
        let app = weak.unwrap();
        match tool {
            TimelineTool::Speed => app.global::<InspectorState>().set_tab(InspectorTab::Speed),
            TimelineTool::Stabilize => app.global::<StabilizeState>().set_shown(true),
            // The new part, or the copy.
            _ => show(),
        }
    });
    let (ask, weak) = (log("tab"), app.as_weak());
    i.on_tab_picked(move |tab| {
        ask();
        weak.unwrap()
            .global::<InspectorState>()
            .set_tab(INSPECTOR_TABS[tab as usize].0);
    });
    let (ask, weak) = (log("mask"), app.as_weak());
    app.global::<MaskState>().on_open_requested(move |_| {
        ask();
        weak.unwrap().global::<MaskState>().set_open(true);
    });
    let (ask, weak) = (log("cutout"), app.as_weak());
    app.global::<CutoutState>().on_open_requested(move || {
        ask();
        weak.unwrap().global::<CutoutState>().set_open(true);
    });
    let (ask, weak) = (log("export"), app.as_weak());
    x.on_status_clicked(move || {
        ask();
        weak.unwrap().set_screen(Screen::Export);
    });
    let (ask, show) = (log("media"), show_the_other());
    e.on_media_activated(move |_| {
        ask();
        show();
    });
    let (ask, show) = (log("media dropped"), show_the_other());
    e.on_media_dropped(move |_| {
        ask();
        show();
    });
    let (ask, weak) = (log("template"), app.as_weak());
    l.on_template_clicked(move |_| {
        ask();
        weak.unwrap()
            .global::<LibraryState>()
            .set_inspector(LibraryInspector::Text);
    });
    // The clip shown has keyframes: another time shows another value.
    let (ask, weak, held) = (log("next frame"), app.as_weak(), photos.clone());
    e.on_next_frame(move || {
        ask();
        held.borrow_mut().values[0] = ["7".into(), "7%".into()];
        show_photo(&weak.unwrap(), &held.borrow());
    });
    e.on_undo(log("undo"));
    i.on_flip(log("flip"));
    settle(app);
    asked
}

/// How a control is clicked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Click {
    Pointer,
    ScreenReader,
}

/// Each of `CLICKED` clicked by `click` while each of `TYPED_FIELDS` has the keyboard, with `30`
/// typed and not entered, or with nothing `typed`: what went wrong. The value goes to the clip it
/// was typed for, once and before the control acts, and the shortcuts have the keyboard after.
fn click_beside_a_field(typed: bool, click: Click) -> Vec<String> {
    let mut problems = Vec::new();
    for field in TYPED_FIELDS {
        for (label, role, what) in CLICKED {
            // A thread of its own: `window` works once per thread.
            let case = std::thread::spawn(move || {
                let (app, keys) = window();
                let photos = two_photos_sample(&app);
                let asked = log_clicks(&app, &photos);
                if what == "template" {
                    app.global::<EditorState>().set_tool(EditorTool::Text);
                    settle(&app);
                }
                if typed {
                    type_into(&app, field, 0, "30");
                } else {
                    click_nth(&app, field, AccessibleRole::TextInput, 0);
                    assert_eq!(focused_label(&app), field);
                }
                let control = controls_named(&app, label, role);
                let control = control
                    .first()
                    .unwrap_or_else(|| panic!("no {role:?} named {label}"));
                match click {
                    Click::Pointer => control.mock_single_click(PointerEventButton::Left),
                    Click::ScreenReader => control.invoke_accessible_default_action(),
                }
                settle(&app);

                let reports = photos.borrow().reports.clone();
                let expected: &[(usize, String)] = if typed { &[(0, "30".into())] } else { &[] };
                let shortcuts = focus(&app).is_some_and(|f| f.is_shortcuts());
                keys.borrow_mut().clear();
                press(&app, " ");
                let right = *asked.borrow() == [(what, expected.len())]
                    && reports == expected
                    && shortcuts
                    && *keys.borrow() == [" "];
                (!right).then(|| {
                    format!(
                        "{field}, {label} ({role:?}): asked for {:?}, reported {reports:?}, \
                         the shortcuts have the keyboard: {shortcuts}, Space {:?}",
                        asked.borrow(),
                        keys.borrow()
                    )
                })
            });
            match case.join() {
                Ok(problem) => problems.extend(problem),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    }
    problems
}

/// A value typed without Enter is reported before a click on a control acts (#361), so it is not
/// lost with the panel, and goes to the clip and the time it was typed for.
#[test]
fn a_typed_value_is_reported_before_a_clicked_control_acts() {
    let problems = click_beside_a_field(true, Click::Pointer);
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The same when a screen reader presses the control, which has no press of the pointer (#361).
#[test]
fn a_typed_value_is_reported_before_a_screen_readers_press_acts() {
    let problems = click_beside_a_field(true, Click::ScreenReader);
    assert!(problems.is_empty(), "{problems:#?}");
}

/// A field left untouched gives the keyboard back at a click too, and reports nothing (#361):
/// kept, it would go with the panel, and no shortcut would work.
#[test]
fn a_click_beside_an_untouched_field_gives_the_keyboard_to_the_shortcuts() {
    let problems = click_beside_a_field(false, Click::Pointer);
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Each of two fields typed in turn reports its value (#361): the second one has the keyboard
/// before the first says that it lost it.
#[test]
fn two_values_typed_in_turn_are_both_reported_before_a_click_acts() {
    let (app, _keys) = window();
    let photos = two_photos_sample(&app);
    let asked = log_clicks(&app, &photos);
    type_into(&app, "X", 0, "30");
    type_into(&app, "Opacity", 0, "40");
    click_on(&app, "Effects", AccessibleRole::Tab);
    assert_eq!(*asked.borrow(), [("tool", 2)]);
    let reports = [(0, "30".into()), (0, "40".into())];
    assert_eq!(photos.borrow().reports, reports);
}

/// A photo dragged out of the library with a value typed: the value is reported before the drop
/// (#361), which shows the photo added.
#[test]
fn a_typed_value_is_reported_before_a_drop_from_the_library() {
    let (app, _keys) = window();
    let photos = two_photos_sample(&app);
    let asked = log_clicks(&app, &photos);
    type_into(&app, "X", 0, "30");
    let tile = &controls_named(&app, "stamp.png, photo", AccessibleRole::Button)[0];
    let from = middle(tile);
    let to = slint::LogicalPosition::new(from.x + 200.0, from.y + 200.0);
    drag(&app, from, to);
    assert_eq!(*asked.borrow(), [("media dropped", 1)]);
    assert_eq!(photos.borrow().reports, [(0, "30".into())]);
}

/// The middle of a control.
fn middle(el: &ElementHandle) -> slint::LogicalPosition {
    let (p, s) = (el.absolute_position(), el.size());
    slint::LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0)
}

/// Drags with the left button from `from` to `to`.
fn drag(app: &AppWindow, from: slint::LogicalPosition, to: slint::LogicalPosition) {
    let button = PointerEventButton::Left;
    let halfway = slint::LogicalPosition::new((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
    let w = app.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: from });
    w.dispatch_event(WindowEvent::PointerPressed {
        position: from,
        button,
    });
    w.dispatch_event(WindowEvent::PointerMoved { position: halfway });
    w.dispatch_event(WindowEvent::PointerMoved { position: to });
    w.dispatch_event(WindowEvent::PointerReleased {
        position: to,
        button,
    });
    settle(app);
}

/// Only a value field gives the keyboard up for a click (#361): a control reached with Tab keeps
/// it, whether it is pressed itself or another one is clicked. So it does after a field went with
/// its panel and no click (an agent opened another one), which leaves the keyboard nowhere.
#[test]
fn a_control_reached_with_tab_keeps_the_keyboard_when_another_is_clicked() {
    let (app, _keys) = window();
    let photos = two_photos_sample(&app);
    let asked = log_clicks(&app, &photos);
    let check = |case: &str| {
        for (other, role) in [
            ("Transitions", AccessibleRole::Tab),
            ("Next frame", AccessibleRole::Button),
            ("Undo", AccessibleRole::Button),
        ] {
            click_on(&app, other, role);
            assert_eq!(focused_label(&app), "Effects", "{case}, {other}");
        }
    };
    type_into(&app, "X", 0, "30");
    tab_to(&app, |app| {
        controls_named(app, "Effects", AccessibleRole::Tab).remove(0)
    });
    press(&app, Key::Return);
    assert_eq!(*asked.borrow(), [("tool", 1)]);
    assert_eq!(focused_label(&app), "Effects", "pressed");
    check("Tab");

    for back in [false, true] {
        app.global::<LibraryState>()
            .set_inspector(LibraryInspector::None);
        app.global::<StabilizeState>().set_shown(false);
        settle(&app);
        type_into(&app, "X", 0, "31");
        app.global::<StabilizeState>().set_shown(true);
        settle(&app);
        assert_eq!(focus(&app), None);
        for step in 0.. {
            assert!(step < 200, "Tab never reached Effects");
            if back {
                press_with(&app, Key::Shift, Key::Backtab);
            } else {
                press(&app, Key::Tab);
            }
            if focused_label(&app) == "Effects" {
                break;
            }
        }
        check(if back { "Shift+Tab" } else { "Tab again" });
    }
}

/// Any other text field keeps the keyboard at a click (#361): the words of a text typed on after
/// it must not reach the shortcuts, where S cuts the clip.
#[test]
fn the_words_of_a_text_keep_the_keyboard_when_a_control_is_clicked() {
    let (app, keys) = window();
    editor_sample(&app);
    let l = app.global::<LibraryState>();
    l.set_text(TextClipView {
        words: "Day two".into(),
        revision: 1,
        ..Default::default()
    });
    l.set_inspector(LibraryInspector::Text);
    settle(&app);
    click_nth(&app, "Text", AccessibleRole::TextInput, 0);
    assert_eq!(focused_label(&app), "Text");
    click_on(&app, "Next frame", AccessibleRole::Button);
    press(&app, "s");
    assert_eq!(*keys.borrow(), [""; 0]);
    assert_eq!(focused_label(&app), "Text");
}

/// What the window asks of its fields before it closes (#361): the value typed is reported by the
/// time it is answered, without an event after it.
#[test]
fn a_typed_value_is_reported_at_once_when_the_window_asks_for_it() {
    for_each_typed_field(|field| {
        let name = TYPED_FIELDS[field];
        let (app, _keys) = window();
        let photos = two_photos_sample(&app);
        type_into(&app, name, 0, "30");
        app.invoke_leave_value_field();
        // Not settled: Slint runs no change handler for a request to close.
        assert_eq!(photos.borrow().reports, [(0, "30".into())], "{name}");
        assert!(focus(&app).is_some_and(|f| f.is_shortcuts()), "{name}");
        app.invoke_leave_value_field();
        assert_eq!(photos.borrow().reports.len(), 1, "{name}");
    });
}

/// A slider pressed beside its own value, typed and not entered: the value is reported before the
/// slider moves (#361). Reported after, it would take the place of the one the slider was left at.
#[test]
fn a_typed_value_is_reported_before_its_slider_moves() {
    let (app, _keys) = window();
    let _photos = two_photos_sample(&app);
    let i = app.global::<InspectorState>();
    let log = Rc::new(RefCell::new(Vec::new()));
    let (weak, seen) = (app.as_weak(), log.clone());
    i.on_slider_typed(move |_, text| {
        seen.borrow_mut().push(format!("typed {text}"));
        let app = weak.unwrap();
        let i = app.global::<InspectorState>();
        let mut clip = i.get_clip();
        clip.opacity = 0.4;
        clip.opacity_text = "40%".into();
        i.set_revision(i.get_revision() + 1);
        i.set_clip(clip);
    });
    let seen = log.clone();
    i.on_slider_moved(move |_, v| seen.borrow_mut().push(format!("moved {v:.1}")));
    let seen = log.clone();
    i.on_slider_released(move |_, v| seen.borrow_mut().push(format!("released {v:.1}")));
    type_into(&app, "Opacity", 0, "40");
    let slider = &controls_named(&app, "Opacity", AccessibleRole::Slider)[0];
    let (left, width) = (slider.absolute_position().x, slider.size().width);
    // The knob is 18 px wide and stays inside the slider.
    let at = slint::LogicalPosition::new(left + 9.0 + 0.8 * (width - 18.0), middle(slider).y);
    drag(&app, at, at);
    assert_eq!(*log.borrow(), ["typed 40", "moved 0.8", "released 0.8"]);
}

/// The same of the library's sliders (#361): a `Length` typed in the Text inspector is reported
/// as Size is pressed, not when it is let go.
#[test]
fn a_typed_length_is_reported_as_a_library_slider_is_pressed() {
    let (app, _keys) = window();
    text_animation_sample(&app);
    let lengths = Rc::new(RefCell::new(Vec::new()));
    let log = lengths.clone();
    app.global::<LibraryState>()
        .on_animation_length_edited(move |out, text| log.borrow_mut().push((out, text)));
    type_length(&app, 0);
    let size = &controls_named(&app, "Size", AccessibleRole::Slider)[0];
    let position = middle(size);
    let w = app.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(*lengths.borrow(), [(false, "1.2".into())]);
    assert!(focus(&app).is_some_and(|f| f.is_shortcuts()));
}

/// A photo with keyframes at the start and at two thirds, the playhead between them or on the
/// first, and what was asked for, in order. A value typed adds a keyframe at the playhead, as the
/// view model does.
struct KeyedPhoto {
    keys: Vec<f32>,
    playhead: f32,
    asked: Vec<String>,
}

/// Fills the Clip tab and the timeline with it.
fn show_keyed(app: &AppWindow, marks: &Rc<VecModel<KeyframeMarkView>>, photo: &KeyedPhoto) {
    let keyed = photo.keys.contains(&photo.playhead);
    let i = app.global::<InspectorState>();
    i.set_revision(i.get_revision() + 1);
    i.set_clip(ClipInspectorView {
        kind: ClipKind::Photo,
        x: "0".into(),
        opacity: 1.0,
        opacity_text: "100%".into(),
        keyed,
        can_key: true,
        keyframes: clipra_ui::lists::keep(
            marks,
            photo
                .keys
                .iter()
                .map(|&at| KeyframeMarkView {
                    at,
                    current: at == photo.playhead,
                })
                .collect(),
        ),
        playhead: photo.playhead,
        ..Default::default()
    });
    app.global::<EditorState>()
        .set_clips(model(vec![TimelineClipView {
            x: 0.0,
            width: 300.0,
            kind: ClipKind::Photo,
            label: "one".into(),
            duration: "3 seconds".into(),
            selected: true,
            keyframes: model(photo.keys.iter().map(|at| at * 300.0).collect()),
            ..Default::default()
        }]));
}

/// The Clip tab of a `KeyedPhoto` with the playhead at `playhead`, 30 typed as its X and not
/// entered, and stand-ins that ask for the value where the view model does: a marker's once it
/// knows which keyframe the number stands for (`editor::find_then`).
fn keyed_photo_sample(app: &AppWindow, playhead: f32) -> Rc<RefCell<KeyedPhoto>> {
    editor_sample(app);
    let photo = Rc::new(RefCell::new(KeyedPhoto {
        keys: vec![0.0, 0.7],
        playhead,
        asked: Vec::new(),
    }));
    let marks = Rc::<VecModel<KeyframeMarkView>>::default();
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Clip);
    show_keyed(app, &marks, &photo.borrow());
    settle(app);

    // Changes the photo and shows it again, inside the callback.
    let change = {
        let (weak, photo) = (app.as_weak(), photo.clone());
        move |what: String, change: &dyn Fn(&mut KeyedPhoto)| {
            let mut photo = photo.borrow_mut();
            photo.asked.push(what);
            change(&mut photo);
            photo.keys.sort_by(f32::total_cmp);
            show_keyed(&weak.unwrap(), &marks, &photo);
        }
    };
    let set = change.clone();
    i.on_transform_edited(move |_, text| {
        set(format!("X {text}"), &|p| {
            if !p.keys.contains(&p.playhead) {
                p.keys.push(p.playhead);
            }
        })
    });
    let toggle = change.clone();
    i.on_toggle_keyframe(move || {
        toggle("toggle".into(), &|p| {
            if p.keys.contains(&p.playhead) {
                p.keys.retain(|k| *k != p.playhead);
            } else {
                p.keys.push(p.playhead);
            }
        })
    });
    let flip = change.clone();
    i.on_flip(move || flip("flip".into(), &|_| {}));
    let find = {
        let (weak, photo) = (app.as_weak(), photo.clone());
        move |k: i32| {
            let time = photo.borrow().keys[k as usize];
            weak.unwrap().invoke_leave_value_field();
            time
        }
    };
    let (go, found) = (change.clone(), find.clone());
    i.on_keyframe_clicked(move |k| go(format!("go to {}", found(k)), &|_| {}));
    let (go, found) = (change.clone(), find.clone());
    i.on_keyframe_moved(move |k, _| go(format!("move {}", found(k)), &|_| {}));
    let e = app.global::<EditorState>();
    let (go, found) = (change.clone(), find.clone());
    e.on_timeline_keyframe_clicked(move |_, k| go(format!("go to {}", found(k)), &|_| {}));
    let (go, found) = (change, find);
    e.on_timeline_keyframe_moved(move |_, k, _| go(format!("move {}", found(k)), &|_| {}));

    type_into(app, "X", 0, "30");
    photo
}

/// The value typed between two keyframes becomes a keyframe there, which shows Easing above the
/// fields: the button clicked moves down, and the click still counts (#361). Reported at the
/// press, the value would move it from under the pointer before the release.
#[test]
fn a_click_counts_when_the_value_it_reports_moves_the_control() {
    let (app, _keys) = window();
    let photo = keyed_photo_sample(&app, 0.3);
    let flip = || controls_named(&app, "Flip horizontally", AccessibleRole::Button).remove(0);
    // The pointer stays where it is, which `mock_single_click` does not do.
    let at = middle(&flip());
    drag(&app, at, at);
    assert_eq!(photo.borrow().asked, ["X 30", "flip"]);
    let moved = middle(&flip()).y - at.y;
    assert!(moved > flip().size().height / 2.0, "{moved}");
}

/// Add keyframe comes before the value typed, which goes into the new keyframe (#361): the other
/// way round the value would add the keyframe, and the click delete it. Delete keyframe comes
/// after the value, which would add the keyframe again.
#[test]
fn a_typed_value_neither_undoes_add_keyframe_nor_delete_keyframe() {
    for (playhead, button, asked, keys) in [
        (
            0.3,
            "Add keyframe",
            ["toggle", "X 30"],
            &[0.0, 0.3, 0.7][..],
        ),
        (0.0, "Delete keyframe", ["X 30", "toggle"], &[0.7][..]),
    ] {
        std::thread::spawn(move || {
            let (app, keys_pressed) = window();
            let photo = keyed_photo_sample(&app, playhead);
            click_on(&app, button, AccessibleRole::Button);
            assert_eq!(photo.borrow().asked, asked, "{button}");
            assert_eq!(photo.borrow().keys, keys, "{button}");
            assert_shortcuts(&app, &keys_pressed, button);
        })
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }
}

/// A keyframe's marker clicked, dragged or pressed by a screen reader with a value typed before
/// it (#361): the value is reported before the playhead or the keyframe moves, and the marker's
/// number still stands for the keyframe pressed, though the value adds one before it. In the Clip
/// tab ("Keyframe") and on the timeline.
#[test]
fn a_typed_value_leaves_a_keyframes_marker_its_keyframe() {
    for (label, action, asked) in [
        ("Keyframe", "click", "go to 0.7"),
        ("Keyframe", "drag", "move 0.7"),
        ("Keyframe", "screen reader", "go to 0.7"),
        ("Keyframe 2", "click", "go to 0.7"),
        ("Keyframe 2", "drag", "move 0.7"),
        ("Keyframe 2", "screen reader", "go to 0.7"),
    ] {
        std::thread::spawn(move || {
            let (app, _keys) = window();
            let photo = keyed_photo_sample(&app, 0.3);
            // The Clip tab's markers share a name; the last is the one at 0.7.
            let markers = controls_named(&app, label, AccessibleRole::Button);
            let marker = markers.last().expect("a marker");
            let at = middle(marker);
            match action {
                "click" => drag(&app, at, at),
                "drag" => drag(&app, at, slint::LogicalPosition::new(at.x + 12.0, at.y)),
                _ => marker.invoke_accessible_default_action(),
            }
            assert_eq!(photo.borrow().asked, ["X 30", asked], "{label}, {action}");
            assert_eq!(photo.borrow().keys, [0.0, 0.3, 0.7], "{label}, {action}");
        })
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }
}

/// A sound of the Audio tab: its volume in dB, and the one Mute last took from it.
struct Sound {
    db: f32,
    before_mute: f32,
}

impl Sound {
    /// The volume Mute gives.
    const MUTED: f32 = f32::NEG_INFINITY;

    /// Whether the button reads Mute: by what is heard, typed or muted.
    fn heard(&self) -> bool {
        self.db > -60.0
    }

    /// Fills the tab with it.
    fn show(&self, app: &AppWindow) {
        let i = app.global::<InspectorState>();
        i.set_revision(i.get_revision() + 1);
        i.set_audio(AudioTabView {
            volume_text: format!("{} dB", self.db).into(),
            muted: !self.heard(),
            ..Default::default()
        });
    }
}

/// Mute and Unmute with a volume typed and not entered (#361): the clip ends as the button said.
/// The volume counts first, and it can mute or unmute the clip by itself: the button, which goes
/// by what is heard, must not turn that round.
#[test]
fn a_typed_volume_does_not_turn_mute_round() {
    let muted = Sound::MUTED;
    // The volume it has, the one typed, the button, and what it ends with: its volume, and the one
    // the next Unmute goes back to.
    for (db, typed, button, ends) in [
        (muted, "-6", "Unmute clip", (-6.0, 0.0)),
        (0.0, "-100", "Mute clip", (-100.0, 0.0)),
        (0.0, "-6", "Mute clip", (muted, -6.0)),
        (muted, "", "Unmute clip", (0.0, 0.0)),
        (0.0, "", "Mute clip", (muted, 0.0)),
    ] {
        for click in [Click::Pointer, Click::ScreenReader] {
            // A thread of its own: `window` works once per thread.
            std::thread::spawn(move || {
                let case = format!("{db} dB, {typed:?} typed, {button}, {click:?}");
                let (app, keys) = window();
                editor_sample(&app);
                let i = app.global::<InspectorState>();
                i.set_tab(InspectorTab::Audio);
                let sound = Rc::new(RefCell::new(Sound {
                    db,
                    before_mute: 0.0,
                }));
                sound.borrow().show(&app);
                settle(&app);
                let (weak, held) = (app.as_weak(), sound.clone());
                i.on_slider_typed(move |_, text| {
                    held.borrow_mut().db = text.parse().unwrap();
                    held.borrow().show(&weak.unwrap());
                });
                let (weak, held) = (app.as_weak(), sound.clone());
                i.on_mute_toggled(move || {
                    let mut sound = held.borrow_mut();
                    if sound.heard() {
                        sound.before_mute = std::mem::replace(&mut sound.db, Sound::MUTED);
                    } else {
                        sound.db = sound.before_mute;
                    }
                    sound.show(&weak.unwrap());
                });

                if !typed.is_empty() {
                    type_into(&app, "Volume", 0, typed);
                }
                let control = &controls_named(&app, button, AccessibleRole::Button)[0];
                match click {
                    Click::Pointer => control.mock_single_click(PointerEventButton::Left),
                    Click::ScreenReader => control.invoke_accessible_default_action(),
                }
                settle(&app);
                let sound = sound.borrow();
                assert_eq!((sound.db, sound.before_mute), ends, "{case}");
                assert_shortcuts(&app, &keys, &case);
            })
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        }
    }
}
