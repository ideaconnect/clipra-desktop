//! Snapshot tests of the Mask and Cutout panels (src/masks, src/cutout, ui/masks, ui/cutout):
//! the editor with each panel open in the inspector's place and its marks on the preview,
//! rendered with sample data at the boards' 1280 × 800 through Slint's software renderer, and
//! compared with the reference PNGs in `tests/snapshots/` within a small tolerance (as
//! `tests/snapshots.rs`). They port the mobile `MasksScreenTest` and `CutoutScreenTest`
//! screenshots: the oval over the face, the inverted rectangle in Polish, the person found, the
//! chroma key with its Original, the eyedropper, and Polish with no ONNX Runtime.
//!
//! `UPDATE_SNAPSHOTS=1 cargo test -p clipra-ui --test tool_snapshots` rewrites the references.
//! The preview's picture is drawn by the test (a person in front of a sunset, or a green
//! screen), standing in for the GPU's frame.

use std::cell::Cell;
use std::f32::consts::PI;
use std::path::PathBuf;
use std::rc::Rc;

use clipra_ui::{
    AppWindow, ClipKind, CutoutPanelView, CutoutState, EditorState, EditorTool, LayerView,
    MaskOverlayView, MaskPanelView, MaskState, OverlayPoint, Screen, TimelineClipView,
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

/// Whether (`x`, `y`) of a 16:9 picture is the person: a head over shoulders, in the middle.
fn person(x: f32, y: f32) -> Option<Rgb> {
    let (dx, dy) = ((x - 0.5) * 16.0 / 9.0, y - 0.42);
    if dx.hypot(dy * 0.8) < 0.09 {
        return Some(if dy < -0.06 {
            hex(0x2B1E1A)
        } else {
            hex(0xC98B6B)
        });
    }
    let (sx, sy) = ((x - 0.5) * 16.0 / 9.0, y - 1.0);
    (sx.hypot(sy * 0.9) < 0.3).then(|| hex(0x2F4A7A))
}

/// The preview: the person in front of the board's sunset.
fn sunset() -> Image {
    image(320, 180, |x, y| {
        person(x, y).unwrap_or_else(|| {
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * y) as u8;
            [mix(0x23, 0xF3), mix(0x30, 0xB0), mix(0x5C, 0x64)]
        })
    })
}

/// The chroma key's Original: the person in front of a green screen.
fn studio() -> Image {
    image(160, 90, |x, y| person(x, y).unwrap_or(hex(0x3BB34A)))
}

/// The editor around the panel: the TabletEditor board's header, preview and L3, with
/// sunset.mp4 selected.
fn editor(app: &AppWindow, polish: bool) {
    slint::select_bundled_translation(if polish { "pl" } else { "en" })
        .expect("bundled translations");
    let e = app.global::<EditorState>();
    e.set_project_name("Lisbon weekend".into());
    e.set_format_line("16:9 · 3840×2160 · 30 fps · proxies · auto-saved".into());
    e.set_format_label("16:9 · 4K".into());
    e.set_frame(sunset());
    e.set_frame_aspect(16.0 / 9.0);
    e.set_timecode("00:07.12".into());
    e.set_duration("00:42.00".into());
    e.set_zoom_label("Fit · 14%".into());
    e.set_tool(EditorTool::Effects);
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
        clip(0.0, 9.2, 2, ClipKind::Video, "sunset.mp4", true),
        clip(9.2, 1.8, 2, ClipKind::Video, "tram.mp4", false),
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
    e.set_playhead(7.12 * pps);
}

/// Where the preview's frame is, once the overlay reported it: x, y, width, height.
type Frame = Rc<Cell<(f32, f32, f32, f32)>>;

/// The Masks board's oval over the face (mobile `MasksScreenTest.oval`), or the inverted
/// rectangle with round corners: its outline, feather, handles, knob and chip, worked out for
/// the frame as `src/masks/space.rs` does for an upright mask.
fn mask_overlay(frame: (f32, f32, f32, f32), rectangle: bool, chip: &str) -> MaskOverlayView {
    let (fx, fy, fw, fh) = frame;
    let (cx, cy) = (fx + 0.5 * fw, fy + 0.45 * fh);
    let (rx, ry) = (0.11 * fw, 0.27 * fh);
    let feather = 0.04 * fh;
    let ring = |grow: f32| -> Vec<(f32, f32)> {
        if rectangle {
            let (w, h, r) = (rx + grow, ry + grow, 0.05 * fh + grow);
            [
                (w - r, -h + r, -PI / 2.0),
                (w - r, h - r, 0.0),
                (-w + r, h - r, PI / 2.0),
                (-w + r, -h + r, PI),
            ]
            .iter()
            .flat_map(|&(x, y, start)| {
                (0..9).map(move |i| {
                    let t = start + PI / 2.0 * i as f32 / 8.0;
                    (cx + x + r * t.cos(), cy + y + r * t.sin())
                })
            })
            .collect()
        } else {
            (0..64)
                .map(|i| {
                    let t = 2.0 * PI * i as f32 / 64.0;
                    (cx + (rx + grow) * t.cos(), cy + (ry + grow) * t.sin())
                })
                .collect()
        }
    };
    let closed = |points: &[(f32, f32)]| {
        let mut path = String::new();
        for (i, (x, y)) in points.iter().enumerate() {
            path.push_str(&format!(
                "{} {x:.1} {y:.1} ",
                if i == 0 { 'M' } else { 'L' }
            ));
        }
        path + "Z"
    };
    // Every other step of the grown outline: a dashed line.
    let grown = ring(feather);
    let dashed: String = (0..grown.len())
        .step_by(2)
        .map(|i| {
            let (a, b) = (grown[i], grown[(i + 1) % grown.len()]);
            format!("M {:.1} {:.1} L {:.1} {:.1} ", a.0, a.1, b.0, b.1)
        })
        .collect();
    let handles = vec![
        OverlayPoint { x: cx + rx, y: cy },
        OverlayPoint { x: cx - rx, y: cy },
        OverlayPoint { x: cx, y: cy - ry },
        OverlayPoint { x: cx, y: cy + ry },
    ];
    MaskOverlayView {
        visible: true,
        outline: closed(&ring(0.0)).into(),
        feather: dashed.into(),
        stem: format!("M {cx:.1} {:.1} L {cx:.1} {:.1}", cy - ry, cy - ry - 26.0).into(),
        handles: ModelRc::new(slint::VecModel::from(handles)),
        knob: OverlayPoint {
            x: cx,
            y: cy - ry - 26.0,
        },
        chip: chip.into(),
        chip_x: cx,
        chip_y: cy + ry + 12.0,
    }
}

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(slint::VecModel::from(
        items
            .iter()
            .map(|s| SharedString::from(*s))
            .collect::<Vec<_>>(),
    ))
}

/// The Mask panel open on sunset.mp4 with `panel`, its outline drawn where the overlay says
/// the frame is.
fn show_mask(polish: bool, panel: MaskPanelView, rectangle: bool, chip: &str, name: &str) {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, polish);
    let m = app.global::<MaskState>();
    let frame: Frame = Rc::default();
    let reported = frame.clone();
    m.on_overlay_resized(move |_, _, x, y, w, h| reported.set((x, y, w, h)));
    m.set_effects(strings(&[&panel.effect]));
    m.set_panel(panel);
    m.set_open(true);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    render(&window);
    assert!(frame.get().2 > 0.0, "the overlay reports the frame");
    m.set_overlay(mask_overlay(frame.get(), rectangle, chip));
    check_snapshot(name, &render(&window));
}

fn oval_panel() -> MaskPanelView {
    MaskPanelView {
        subtitle: "Mosaic effect · sunset.mp4".into(),
        shape: 2,
        effect: "Mosaic effect".into(),
        invert: false,
        has_strength: true,
        strength: 1.0,
        has_block_size: true,
        block_size: 0.08,
        feather: 0.04,
        radius: 0.0,
        short_side: 2160.0,
        show_follow: true,
        follow_available: true,
        following: false,
        follow_note: "Tracked on this computer, frame by frame".into(),
        warning: false,
        keyed: false,
        can_key: true,
        keyframe_label: "Add mask keyframe at 00:07.12".into(),
    }
}

#[test]
fn the_oval_over_the_face() {
    show_mask(
        false,
        oval_panel(),
        false,
        "Inside oval · feather 86",
        "mask-oval",
    );
}

/// Every label fits in Polish (#76), with the corner radius a rectangle has.
#[test]
fn the_rectangle_inverted_in_polish() {
    let panel = MaskPanelView {
        subtitle: "Efekt Mozaika · sunset.mp4".into(),
        shape: 1,
        effect: "Efekt Mozaika".into(),
        invert: true,
        radius: 0.05,
        follow_note: "Śledzona na tym komputerze, klatka po klatce".into(),
        keyed: true,
        keyframe_label: "Usuń klatkę kluczową maski w 00:07.12".into(),
        ..oval_panel()
    };
    show_mask(
        true,
        panel,
        true,
        "Poza prostokątem · wtapianie 86",
        "mask-rectangle-pl",
    );
}

/// The Cutout panel open on sunset.mp4 with `panel`.
fn show_cutout(polish: bool, panel: CutoutPanelView, picking: bool, name: &str) {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor(&app, polish);
    let c = app.global::<CutoutState>();
    if panel.chroma {
        app.global::<EditorState>().set_frame(sunset());
        c.set_original(studio());
        c.set_has_original(true);
    }
    c.set_panel(panel);
    c.set_picking(picking);
    c.set_open(true);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot(name, &render(&window));
}

fn person_panel() -> CutoutPanelView {
    CutoutPanelView {
        subtitle: "sunset.mp4 · L3 · AI person cutout".into(),
        chroma: false,
        search: "Person found".into(),
        search_dim: false,
        behind: 0,
        swatch: 0,
        edge: 0.4,
        hair: 0.7,
        note: "Finds people on this computer, frame by frame. No green screen needed.".into(),
        note_warn: false,
        key_color: Color::from_argb_encoded(0xFF3BB34A),
        key_hex: "#3BB34A".into(),
        similarity: 0.42,
        smoothness: 0.18,
        spill: 0.6,
    }
}

fn chroma_panel() -> CutoutPanelView {
    CutoutPanelView {
        subtitle: "sunset.mp4 · L3 · chroma key".into(),
        chroma: true,
        search: "Keyed".into(),
        ..person_panel()
    }
}

#[test]
fn the_person_found() {
    show_cutout(false, person_panel(), false, "cutout-person");
}

#[test]
fn the_chroma_key() {
    show_cutout(false, chroma_panel(), false, "cutout-chroma");
}

#[test]
fn the_eyedropper_picks_from_the_original() {
    show_cutout(false, chroma_panel(), true, "cutout-picking");
}

/// Every label fits in Polish (#76), with a colour behind and no ONNX Runtime to find people.
#[test]
fn no_runtime_in_polish() {
    let panel = CutoutPanelView {
        subtitle: "sunset.mp4 · L3 · AI wycina osoby".into(),
        search: "Wycinanie AI niedostępne".into(),
        search_dim: true,
        behind: 3,
        swatch: 1,
        note: "Szukanie osób wymaga ONNX Runtime, którego ta kopia Clipry nie ma. Kluczowanie koloru działa bez niego.".into(),
        note_warn: true,
        ..person_panel()
    };
    show_cutout(true, panel, false, "cutout-pl");
}
