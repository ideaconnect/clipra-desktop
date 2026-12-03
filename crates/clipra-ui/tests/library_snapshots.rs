//! Snapshot tests of the library panels (src/library, ui/library): the editor with the Text,
//! Effects, Transitions and Audio tools open and the voiceover recording, rendered with sample
//! data at the boards' 1280 × 800 through Slint's software renderer, and compared with the
//! reference PNGs in `tests/snapshots/` within a small tolerance (as `tests/snapshots.rs`).
//!
//! `UPDATE_SNAPSHOTS=1 cargo test -p clipra-ui --test library_snapshots` rewrites the
//! references. The sample data follows the TabletText, TabletEffects,
//! TabletEffects--transitions and TabletAudio boards; the pictures the view model draws on the
//! GPU (filter, transition and text tiles) stand in as plain gradients.

use std::path::PathBuf;
use std::rc::Rc;

use clipra_ui::{
    AppWindow, ClipKind, CutView, EditorState, EditorTool, EffectView, LayerView, LibraryInspector,
    LibraryState, Screen, SoundView, TemplateView, TextClipView, TileView, TimelineClipView,
    VoiceoverStage,
};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{Color, ComponentHandle, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;
const CHANNEL_TOLERANCE: u8 = 24;
const MAX_DIFFERENT_PIXELS: f64 = 0.002;

struct TestPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

fn software_window() -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform {
        window: window.clone(),
    }))
    .expect("one platform per test thread");
    window
}

fn render(window: &MinimalSoftwareWindow) -> Vec<u8> {
    window.set_size(slint::PhysicalSize::new(WIDTH, HEIGHT));
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    let mut pixels = vec![PremultipliedRgbaColor::default(); (WIDTH * HEIGHT) as usize];
    let drawn = window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, WIDTH as usize);
    });
    assert!(drawn, "the window drew nothing");
    pixels
        .iter()
        .flat_map(|p| [p.red, p.green, p.blue])
        .collect()
}

fn write_png(path: &PathBuf, rgb: &[u8]) {
    let file = std::fs::File::create(path).expect("create the PNG");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(rgb))
        .expect("write the PNG");
}

fn read_png(path: &PathBuf) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if (info.width, info.height) != (WIDTH, HEIGHT) {
        return None;
    }
    let channels = info.color_type.samples();
    Some(
        buf[..info.buffer_size()]
            .chunks(channels)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
    )
}

fn check_snapshot(name: &str, rgb: &[u8]) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    std::fs::create_dir_all(&dir).unwrap();
    let reference = dir.join(format!("{name}.png"));
    let actual = dir.join(format!("{name}.actual.png"));
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some_and(|v| v != "0") {
        write_png(&reference, rgb);
        let _ = std::fs::remove_file(&actual);
        return;
    }
    let Some(expected) = read_png(&reference) else {
        write_png(&actual, rgb);
        panic!(
            "no reference {}: the render is in {}; run with UPDATE_SNAPSHOTS=1 to accept it",
            reference.display(),
            actual.display()
        );
    };
    let different = rgb
        .chunks(3)
        .zip(expected.chunks(3))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .any(|(x, y)| x.abs_diff(*y) > CHANNEL_TOLERANCE)
        })
        .count();
    let share = different as f64 / (WIDTH * HEIGHT) as f64;
    if share > MAX_DIFFERENT_PIXELS {
        write_png(&actual, rgb);
        panic!(
            "{name}: {different} pixels ({:.2}%) differ from {}; the render is in {}",
            share * 100.0,
            reference.display(),
            actual.display()
        );
    }
    let _ = std::fs::remove_file(&actual);
}

// Sample pictures.

type Rgb = [u8; 3];

fn hex(v: u32) -> Rgb {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

fn image(width: u32, height: u32, pixel: impl Fn(f32, f32) -> Rgb) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    let bytes = buffer.make_mut_bytes();
    for y in 0..height {
        for x in 0..width {
            let c = pixel(x as f32 / width as f32, y as f32 / height as f32);
            let i = ((y * width + x) * 3) as usize;
            bytes[i..i + 3].copy_from_slice(&c);
        }
    }
    Image::from_rgb8(buffer)
}

/// The board's sunset, tinted for tile `i` (a filter or a transition).
fn sunset(i: usize) -> Image {
    let tint = (i as f32 * 0.37).sin().abs();
    image(86, 50, move |x, y| {
        let sky = |t: f32| {
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
            [mix(0x2C, 0xE0), mix(0x35, 0x8A), mix(0x66, 0x5C)]
        };
        let c = if y > 0.72 {
            hex(0x22192E)
        } else {
            sky(y / 0.72)
        };
        let split = x > 1.0 - tint * 0.5;
        if split { [c[2], c[1], c[0]] } else { c }
    })
}

/// A text look's tile: its card with a light bar for the words.
fn card(fill: u32, words: u32) -> Image {
    image(86, 46, move |x, y| {
        if (0.25..0.75).contains(&x) && (0.38..0.62).contains(&y) {
            hex(words)
        } else {
            hex(fill)
        }
    })
}

fn tiles(names: &[&str], selected: usize) -> ModelRc<TileView> {
    ModelRc::new(slint::VecModel::from(
        names
            .iter()
            .enumerate()
            .map(|(i, n)| TileView {
                name: (*n).into(),
                tile: sunset(i),
                selected: i == selected,
            })
            .collect::<Vec<_>>(),
    ))
}

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(slint::VecModel::from(
        items
            .iter()
            .map(|s| SharedString::from(*s))
            .collect::<Vec<_>>(),
    ))
}

/// The editor around the panels: the TabletEditor board's header, preview and L3.
fn editor(app: &AppWindow, tool: EditorTool) {
    slint::select_bundled_translation("en").expect("bundled translations");
    let e = app.global::<EditorState>();
    e.set_project_name("Lisbon weekend".into());
    e.set_format_line("16:9 · 3840×2160 · 30 fps · proxies · auto-saved".into());
    e.set_format_label("16:9 · 4K".into());
    e.set_frame(image(320, 180, |_, y| {
        let t = y;
        [
            (0x23 as f32 + 190.0 * t) as u8,
            (0x30 as f32 + 120.0 * t) as u8,
            (0x5C as f32 + 8.0 * t) as u8,
        ]
    }));
    e.set_frame_aspect(16.0 / 9.0);
    e.set_timecode("00:12.04".into());
    e.set_duration("00:42.00".into());
    e.set_zoom_label("Fit · 14%".into());
    e.set_tool(tool);
    app.global::<clipra_ui::InspectorState>()
        .set_has_selection(false);
    let pps = 48.0;
    let clip =
        |x: f32, w: f32, lane: i32, kind: ClipKind, label: &str, selected: bool| TimelineClipView {
            x: x * pps,
            width: w * pps,
            lane,
            kind,
            label: label.into(),
            selected,
            duration: "".into(),
            linked: false,
            partner: false,
            filmstrip: Image::default(),
            frames: ModelRc::default(),
            frame_width: 0.0,
            wave: ModelRc::default(),
            beats: ModelRc::default(),
            missing: false,
            keyframes: ModelRc::default(),
            effect_count: 0,
            tools: ModelRc::default(),
        };
    e.set_clips(ModelRc::new(slint::VecModel::from(vec![
        clip(0.0, 9.2, 2, ClipKind::Video, "sunset.mp4", false),
        clip(9.2, 1.8, 2, ClipKind::Video, "tram.mp4", false),
        clip(
            11.0,
            3.0,
            2,
            ClipKind::TextCard,
            "Day two",
            tool == EditorTool::Text,
        ),
        clip(14.0, 7.5, 2, ClipKind::Video, "sintra.mp4", false),
        clip(12.0, 9.0, 1, ClipKind::Voice, "voiceover.m4a", false),
        clip(0.0, 42.0, 0, ClipKind::Audio, "lisbon-guitar.mp3", false),
    ])));
    e.set_layers(ModelRc::new(slint::VecModel::from(vec![
        LayerView::default(
        );
        6
    ])));
    e.set_current_layer(2);
    e.set_playhead(12.0 * pps);
}

#[test]
fn text_panels_match_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, EditorTool::Text);
    let l = app.global::<LibraryState>();
    let templates = [
        ("Text card", 0x000000, 0xFFFFFF, true),
        ("Title", 0x000000, 0xFFFFFF, false),
        ("Lower third", 0x000000, 0xFFD23F, false),
        ("Subtitle", 0x000000, 0xF4F3EF, false),
        ("Callout", 0x000000, 0xE5482E, false),
        ("End credits", 0x000000, 0xB4B3BB, false),
    ];
    l.set_templates(ModelRc::new(slint::VecModel::from(
        templates
            .iter()
            .map(|(name, fill, words, selected)| TemplateView {
                name: (*name).into(),
                tile: card(*fill, *words),
                selected: *selected,
                saved: false,
            })
            .collect::<Vec<_>>(),
    )));
    l.set_has_text(true);
    let effects = [
        "None", "Outline", "Shadow", "Glow", "Neon", "Box", "Gradient", "Extrude", "Glitch",
        "Hollow", "Retro", "Marker",
    ];
    l.set_text_effects(ModelRc::new(slint::VecModel::from(
        effects
            .iter()
            .enumerate()
            .map(|(i, name)| TileView {
                name: (*name).into(),
                tile: card(0x000000, 0xFFFFFF),
                selected: i == 10,
            })
            .collect::<Vec<_>>(),
    )));
    l.set_fonts(strings(&["Bricolage Grotesque", "Geist", "Geist Mono"]));
    l.set_output_height(2160);
    l.set_text(TextClipView {
        card: true,
        place: "L3 · 3.0 s".into(),
        words: "Day two".into(),
        revision: 1,
        font: 0,
        align: 1,
        size: 0.09,
        weight: 3,
        card_color: 0,
        custom_card: Color::from_rgb_u8(0, 0, 0),
        card_hue: 0.0,
        card_shade: 0.2,
        text_color: 1,
        custom_text: Color::from_rgb_u8(255, 255, 255),
        text_hue: 0.0,
        text_shade: 1.0,
        enter: 1,
        exit: 1,
        enter_length: "0.6".into(),
        exit_length: "0.6".into(),
    });
    l.set_inspector(LibraryInspector::Text);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("library-text", &render(&window));
}

#[test]
fn effects_panels_match_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, EditorTool::Effects);
    let l = app.global::<LibraryState>();
    l.set_can_filter(true);
    l.set_filters(tiles(
        &[
            "None",
            "Vivid",
            "Warm",
            "Cool",
            "Cinematic",
            "Matte",
            "Mono",
            "Noir",
            "Sepia",
            "Vintage",
            "Film",
            "Night",
        ],
        4,
    ));
    l.set_stack_clip("sunset.mp4".into());
    l.set_effects(ModelRc::new(slint::VecModel::from(vec![
        EffectView {
            name: "Look: Cinematic".into(),
            enabled: true,
            strength: 0.8,
            masked: false,
            mosaic: false,
            block: 0.08,
        },
        EffectView {
            name: "Mosaic".into(),
            enabled: true,
            strength: 1.0,
            masked: true,
            mosaic: true,
            block: 0.07,
        },
    ])));
    l.set_can_paste(false);
    l.set_inspector(LibraryInspector::EffectStack);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("library-effects", &render(&window));
}

#[test]
fn transitions_panels_match_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, EditorTool::Transitions);
    let l = app.global::<LibraryState>();
    l.set_has_cut(true);
    l.set_transitions(tiles(
        &[
            "None",
            "Dissolve",
            "Fade black",
            "Fade white",
            "Wipe left",
            "Wipe down",
            "Clock",
            "Iris",
            "Split",
            "Slide left",
            "Slide up",
            "Push",
        ],
        99,
    ));
    l.set_cut(CutView {
        route: "sunset.mp4 → tram.mp4 · 00:09.20".into(),
        name: "Whip pan".into(),
        has_transition: true,
        duration: 0.6,
        duration_label: "0.6 s".into(),
        longest: 2.0,
        easing: 1,
        cuts: 4,
    });
    l.set_inspector(LibraryInspector::Transition);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("library-transitions", &render(&window));
}

#[test]
fn audio_library_matches_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, EditorTool::Audio);
    let l = app.global::<LibraryState>();
    let sound = |name: &str, details: &str, kind, selected, cleaned| SoundView {
        name: name.into(),
        details: details.into(),
        kind,
        selected,
        cleaned,
    };
    l.set_sounds(ModelRc::new(slint::VecModel::from(vec![
        sound(
            "voiceover.m4a",
            "Voice · 0:09 · recorded",
            ClipKind::Voice,
            true,
            true,
        ),
        sound(
            "lisbon-guitar.mp3",
            "Music · 0:42",
            ClipKind::Audio,
            false,
            false,
        ),
        sound(
            "sunset.mp4 audio",
            "Clip audio · 0:09",
            ClipKind::Video,
            false,
            false,
        ),
        sound(
            "sintra.mp4 audio",
            "Clip audio · 0:07",
            ClipKind::Video,
            false,
            false,
        ),
    ])));
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("library-audio", &render(&window));
}

#[test]
fn a_voiceover_records() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, EditorTool::Audio);
    let l = app.global::<LibraryState>();
    l.set_voiceover(VoiceoverStage::Recording);
    l.set_recording_time("00:04.12".into());
    l.set_levels(ModelRc::new(slint::VecModel::from(
        (0..40)
            .map(|i| -60.0 + 50.0 * ((i as f32 * 0.7).sin() * (i as f32 * 0.23).cos()).abs())
            .collect::<Vec<f32>>(),
    )));
    l.set_level(-12);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("library-voiceover", &render(&window));
}
