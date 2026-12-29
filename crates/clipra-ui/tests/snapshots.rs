//! Snapshot tests of the screens: Home and the editor rendered with sample data at the
//! boards' 1280 × 800 through Slint's software renderer (no window system, so they run in CI),
//! compared with the reference PNGs in `tests/snapshots/` within a small tolerance.
//!
//! `UPDATE_SNAPSHOTS=1 cargo test -p clipra-ui --test snapshots` rewrites the references. A
//! failing comparison leaves the render next to the reference as `<name>.actual.png`.
//!
//! The sample data follows the TabletEditor and TabletHome boards
//! (`design/canvas/TabletEditor.dc.html`, `TabletHome.dc.html`).

use std::path::PathBuf;
use std::rc::Rc;

use clipra_ui::{
    AnimateTabView, AppWindow, AudioTabView, ChoiceView, ClipInspectorView, ClipKind, ColorTabView,
    CompareSideView, EditorState, HomeState, HueRangeView, InspectorState, InspectorTab, LayerView,
    MediaItemView, OverlayBox, OverlayPoint, ProjectCardView, Screen, SegmentItem, SpeedTabView,
    SplitLabelView, SplitView, TimelineClipView, TransformOverlayView, TransitionView,
};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{
    ComponentHandle, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;

/// A channel may differ by this much before the pixel counts as different (anti-aliasing and
/// rounding differ slightly between machines).
const CHANNEL_TOLERANCE: u8 = 24;
/// At most this share of the pixels may differ.
const MAX_DIFFERENT_PIXELS: f64 = 0.002;

struct TestPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

/// Installs the software platform for this test's thread and returns its window.
fn software_window() -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform {
        window: window.clone(),
    }))
    .expect("one platform per test thread");
    window
}

/// Renders the window at 1280 × 800 into RGB bytes.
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

fn snapshot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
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

/// Compares the render with `tests/snapshots/<name>.png`, or rewrites it with
/// `UPDATE_SNAPSHOTS=1`.
fn check_snapshot(name: &str, rgb: &[u8]) {
    let dir = snapshot_dir();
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

// Sample images: gradients standing in for frames and thumbnails, as on the boards.

type Rgb = [u8; 3];

fn hex(v: u32) -> Rgb {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

/// The colour at `t` (0..1) of a gradient given as (position, colour) stops. Two stops at
/// the same position make a hard edge.
fn stops_at(stops: &[(f32, u32)], t: f32) -> Rgb {
    let mut prev = stops[0];
    for &stop in stops {
        if t < stop.0 {
            let span = stop.0 - prev.0;
            let f = if span > 0.0 { (t - prev.0) / span } else { 1.0 };
            return mix(hex(prev.1), hex(stop.1), f.clamp(0.0, 1.0));
        }
        prev = stop;
    }
    hex(prev.1)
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

fn vertical(width: u32, height: u32, stops: &'static [(f32, u32)]) -> Image {
    image(width, height, move |_, y| stops_at(stops, y))
}

/// One filmstrip frame: the gradient with a dark frame line on the left.
fn frame_tile(height: u32, stops: &'static [(f32, u32)]) -> Image {
    let width = 54;
    image(width, height, move |x, y| {
        let c = stops_at(stops, y);
        if x * (width as f32) < 1.0 {
            mix(c, hex(0x0D0D0F), 0.55)
        } else {
            c
        }
    })
}

const SUNSET: &[(f32, u32)] = &[
    (0.0, 0x2C3566),
    (0.42, 0x8A5878),
    (0.72, 0xE08A5C),
    (0.73, 0x3A2645),
    (1.0, 0x22192E),
];
const TRAM: &[(f32, u32)] = &[
    (0.0, 0x16324F),
    (0.46, 0x2F6FA8),
    (0.46, 0xF2B705),
    (0.74, 0xF2B705),
    (0.74, 0x1A1A1A),
    (1.0, 0x1A1A1A),
];
const SINTRA: &[(f32, u32)] = &[
    (0.0, 0x7FB0D8),
    (0.4, 0xB9D3E6),
    (0.4, 0xE8C46A),
    (0.58, 0xD9A441),
    (0.58, 0x3E6A36),
    (1.0, 0x2C4F27),
];
const BEACH: &[(f32, u32)] = &[
    (0.0, 0x8FC9E8),
    (0.45, 0xCFE6F2),
    (0.45, 0x3E8FB0),
    (0.62, 0x2F7393),
    (0.62, 0xE8D8B0),
    (1.0, 0xD9C08F),
];
const ALFAMA: &[(f32, u32)] = &[
    (0.0, 0x8DB9DA),
    (0.34, 0x8DB9DA),
    (0.34, 0xC4643C),
    (0.44, 0xC4643C),
    (0.44, 0xF3E9D8),
    (0.6, 0xF3E9D8),
    (0.6, 0xE9B98C),
    (0.76, 0xE9B98C),
    (0.76, 0xD9A07A),
    (1.0, 0xD9A07A),
];
const NIGHT: &[(f32, u32)] = &[
    (0.0, 0x0B1020),
    (0.52, 0x1B2648),
    (0.52, 0xF2B705),
    (0.7, 0xF2B705),
    (0.7, 0x0B0B0B),
    (1.0, 0x0B0B0B),
];
const ALFAMA_THUMB: &[(f32, u32)] = &[
    (0.0, 0xF2D7B6),
    (0.4, 0xE8A87C),
    (0.4, 0xC4643C),
    (0.7, 0x8C3F28),
    (0.7, 0x4A2A20),
    (1.0, 0x4A2A20),
];
const PREVIEW_SKY: &[(f32, u32)] = &[
    (0.0, 0x23305C),
    (0.36, 0x6B4D7A),
    (0.66, 0xD9785A),
    (1.0, 0xF3B064),
];

/// The preview frame: the board's sunset scene, simplified.
fn preview_frame() -> Image {
    image(960, 540, |x, y| {
        let inside = |cx: f32, cy: f32, rx: f32, ry: f32| {
            let dx = (x - cx) / rx;
            let dy = (y - cy) / ry;
            dx * dx + dy * dy <= 1.0
        };
        if inside(0.75, 0.25, 0.05, 0.089) {
            hex(0xFFE6A8)
        } else if inside(0.5, 1.0, 0.12, 0.3) {
            hex(0x2F4A7A)
        } else if inside(0.5, 0.51, 0.046, 0.1) {
            hex(0xC98B6B)
        } else if inside(0.7, 1.1, 0.6, 0.4) {
            hex(0x22192E)
        } else if inside(0.25, 1.0, 0.5, 0.4) {
            hex(0x4A3355)
        } else {
            stops_at(PREVIEW_SKY, y)
        }
    })
}

/// Peaks with the board's waveform formula.
fn wave(bars: usize, seed: f32, gaps: bool) -> ModelRc<f32> {
    let peaks: Vec<f32> = (0..bars)
        .map(|i| {
            let i = i as f32;
            if gaps && (i * 0.21).sin() < -0.7 {
                return 0.0;
            }
            ((i + seed * 7.0) * 0.37).sin() * (i * 0.113).cos() + 0.35 * (i * 1.7 + seed).sin()
        })
        .map(|v: f32| v.abs().min(1.0))
        .collect();
    ModelRc::new(VecModel::from(peaks))
}

/// The audio strip of a video clip, as on the board.
fn strip(bars: usize, t1: f32) -> ModelRc<f32> {
    let peaks: Vec<f32> = (0..bars)
        .map(|i| {
            let i = i as f32;
            ((i * 0.41 + t1).sin() * (i * 0.13).cos()).abs()
        })
        .collect();
    ModelRc::new(VecModel::from(peaks))
}

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        items
            .iter()
            .map(|s| SharedString::from(*s))
            .collect::<Vec<_>>(),
    ))
}

/// Lanes of the board: 0 = L1 .. 5 = L6, with their heights.
const LANE_HEIGHT: [u32; 6] = [32, 32, 56, 34, 28, 24];

fn editor_sample(app: &AppWindow) {
    let pps = 48.0_f32;
    let e = app.global::<EditorState>();
    e.set_project_name("Lisbon weekend".into());
    e.set_format_line("16:9 · 3840×2160 · 30 fps · proxies · auto-saved".into());
    e.set_format_label("16:9 · 4K".into());
    e.set_can_undo(false);
    e.set_can_redo(false);

    let media = [
        ("sunset.mp4", "0:09", ClipKind::Video, SUNSET),
        ("tram.mp4", "0:06", ClipKind::Video, TRAM),
        ("sintra.mp4", "0:12", ClipKind::Video, SINTRA),
        ("beach.mp4", "0:15", ClipKind::Video, BEACH),
        ("stamp.png", "", ClipKind::Photo, BEACH),
        ("alfama.mp4", "0:21", ClipKind::Video, ALFAMA_THUMB),
        ("night-tram.mp4", "0:08", ClipKind::Video, NIGHT),
        ("voiceover.m4a", "0:09", ClipKind::Voice, NIGHT),
        ("lisbon-guitar.mp3", "0:42", ClipKind::Audio, NIGHT),
    ]
    .into_iter()
    .map(|(name, duration, kind, stops)| MediaItemView {
        name: name.into(),
        duration: duration.into(),
        kind,
        thumbnail: if name == "stamp.png" {
            image(96, 54, |x, y| {
                let (cx, cy) = ((x * 96.0 / 14.0).fract(), (y * 54.0 / 14.0).fract());
                if (cx - 0.5).hypot(cy - 0.5) < 0.27 {
                    hex(0x2B59A6)
                } else {
                    hex(0xEEF1F6)
                }
            })
        } else {
            vertical(96, 54, stops)
        },
        used: true,
    })
    .collect::<Vec<_>>();
    e.set_media(ModelRc::new(VecModel::from(media)));

    e.set_frame(preview_frame());
    e.set_frame_aspect(16.0 / 9.0);
    e.set_timecode("00:07.12".into());
    e.set_duration("00:42.00".into());
    e.set_playing(false);
    e.set_zoom_label("Fit · 14%".into());

    inspector_sample(app);

    e.set_clip_tools_enabled(true);
    e.set_can_detach_audio(true);
    e.set_linked(true);
    e.set_snap(true);
    e.set_ripple(true);
    e.set_timeline_zoom(0.45);

    struct C {
        lane: usize,
        t1: f32,
        t2: f32,
        label: &'static str,
        kind: ClipKind,
        frames: Option<&'static [(f32, u32)]>,
        linked: bool,
        audio: Option<(f32, bool)>,
    }
    let c = |lane, t1, t2, label, kind| C {
        lane,
        t1,
        t2,
        label,
        kind,
        frames: None,
        linked: false,
        audio: None,
    };
    let video = |lane, t1, t2, label, frames, linked| C {
        frames: Some(frames),
        linked,
        ..c(lane, t1, t2, label, ClipKind::Video)
    };
    let caption = |t1, t2, label| C {
        linked: true,
        ..c(5, t1, t2, label, ClipKind::Caption)
    };
    let clips = [
        c(4, 1.5, 5.5, "Warm look", ClipKind::Adjustment),
        c(4, 6.0, 9.0, "Day one", ClipKind::Text),
        c(4, 14.5, 17.0, "SINTRA", ClipKind::Text),
        c(3, 1.0, 4.6, "stamp.png", ClipKind::Photo),
        video(3, 5.0, 8.6, "alfama.mp4", ALFAMA, false),
        video(3, 15.5, 20.0, "night-tram.mp4", NIGHT, false),
        C {
            audio: Some((5.0, false)),
            ..c(4, 9.0, 9.8, "whoosh.wav", ClipKind::Audio)
        },
        video(2, 0.0, 9.2, "sunset.mp4", SUNSET, true),
        video(2, 9.2, 11.0, "tram.mp4", TRAM, true),
        c(2, 11.0, 14.0, "Day two", ClipKind::TextCard),
        video(2, 14.0, 21.5, "sintra.mp4", SINTRA, false),
        video(2, 21.5, 30.0, "beach.mp4", BEACH, false),
        C {
            linked: true,
            audio: Some((3.0, true)),
            ..c(1, 12.0, 21.0, "voiceover.m4a", ClipKind::Voice)
        },
        C {
            audio: Some((1.0, false)),
            ..c(0, 0.0, 42.0, "lisbon-guitar.mp3", ClipKind::Audio)
        },
        caption(6.0, 8.8, "We finally made it to Lisbon"),
        caption(9.4, 11.6, "The light here is unreal"),
        caption(12.1, 15.0, "Tomorrow we’re taking the tram up to Alfama"),
        caption(15.6, 18.2, "and then the train out to Sintra"),
        caption(18.9, 21.0, "if the weather holds"),
    ]
    .into_iter()
    .map(|c| {
        let width = (c.t2 - c.t1) * pps;
        let selected = c.label == "sunset.mp4";
        let wave = match (c.audio, c.frames) {
            (Some((seed, gaps)), _) => wave((width / 4.0) as usize, seed, gaps),
            (None, Some(_)) => strip((width / 3.0) as usize, c.t1),
            _ => ModelRc::default(),
        };
        let beats = if c.label == "lisbon-guitar.mp3" {
            ModelRc::new(VecModel::from(
                (0..(width / 30.0) as usize)
                    .map(|i| i as f32 * 30.0)
                    .collect::<Vec<_>>(),
            ))
        } else {
            ModelRc::default()
        };
        TimelineClipView {
            x: c.t1 * pps,
            width,
            lane: c.lane as i32,
            kind: c.kind,
            label: c.label.into(),
            selected,
            duration: format!("{:.1} seconds", c.t2 - c.t1).into(),
            linked: c.linked,
            // The first caption shares the selected clip's link group.
            partner: c.label == "We finally made it to Lisbon",
            filmstrip: c
                .frames
                .map(|f| frame_tile(LANE_HEIGHT[c.lane], f))
                .unwrap_or_default(),
            frames: ModelRc::default(),
            frame_width: 0.0,
            wave,
            beats,
            missing: false,
            keyframes: ModelRc::default(),
            // sunset.mp4 carries the same two effects the inspector fixture shows for it.
            effect_count: if selected { 2 } else { 0 },
            tools: ModelRc::default(),
        }
    })
    .collect::<Vec<_>>();
    e.set_clips(ModelRc::new(VecModel::from(clips)));
    e.set_layers(ModelRc::new(VecModel::from(vec![LayerView::default(); 6])));
    e.set_transitions(ModelRc::new(VecModel::from(vec![
        TransitionView {
            x: 9.2 * pps,
            lane: 2,
            name: "Whip pan".into(),
        },
        TransitionView {
            x: 14.0 * pps,
            lane: 2,
            name: "Dissolve".into(),
        },
    ])));
    e.set_current_layer(2);
    e.set_timeline_scroll(0.0);
    e.set_playhead(7.4 * pps);
}

/// One side of the Audio tab's compare card (#18): 54 bars (a 320 px inspector's card) of
/// speech in bursts at `scale`, and its readout.
fn compare_side(scale: f32, lufs: &str, peak: &str) -> CompareSideView {
    const BURST: [f32; 11] = [
        0.02, 0.3, 0.62, 0.81, 0.55, 1.0, 0.47, 0.7, 0.36, 0.06, 0.02,
    ];
    let bars: Vec<f32> = (0..54).map(|i| BURST[i % BURST.len()] * scale).collect();
    CompareSideView {
        quiet: scale * 0.1,
        bars: ModelRc::new(VecModel::from(bars)),
        lufs: lufs.into(),
        peak: peak.into(),
        note: SharedString::new(),
    }
}

/// The inspector on sunset.mp4 (TabletEditor board and its tab states), and its handles on the
/// preview: the whole frame, which is 540 × 303.75 at (24, 12) of the preview at 1280 × 800.
fn inspector_sample(app: &AppWindow) {
    let i = app.global::<InspectorState>();
    i.set_has_selection(true);
    i.set_clip(ClipInspectorView {
        name: "sunset.mp4".into(),
        kind: ClipKind::Video,
        layer: 2,
        length: "9.2 s".into(),
        x: "0".into(),
        y: "0".into(),
        scale: "100".into(),
        rotation: "0".into(),
        opacity: 1.0,
        opacity_text: "100%".into(),
        blend: "Normal".into(),
        effects: strings(&["Cinematic", "Mosaic + mask"]),
        takes_effects: true,
        can_key: true,
        playhead: 7.12 / 9.2,
        ..Default::default()
    });
    i.set_blends(strings(&["Normal", "Multiply"]));
    let point = |x, y| OverlayPoint { x, y };
    i.set_overlay(TransformOverlayView {
        visible: true,
        cropping: false,
        rotation: 0.0,
        outline: OverlayBox {
            x: 294.0,
            y: 163.875,
            width: 548.0,
            height: 311.75,
        },
        whole: OverlayBox::default(),
        corners: ModelRc::new(VecModel::from(vec![
            point(20.0, 8.0),
            point(568.0, 8.0),
            point(20.0, 319.75),
            point(568.0, 319.75),
        ])),
        show_knob: true,
        knob: point(294.0, 41.0),
        stem: OverlayBox {
            x: 294.0,
            y: 27.0,
            width: 1.5,
            height: 18.0,
        },
    });
    i.set_color(ColorTabView {
        exposure: 10.0,
        exposure_text: "+10".into(),
        contrast: 18.0,
        contrast_text: "+18".into(),
        saturation: 12.0,
        saturation_text: "+12".into(),
        temperature: 30.0,
        temperature_text: "+30".into(),
        tint: -10.0,
        tint_text: "-10".into(),
        vignette: 20.0,
        vignette_text: "+20".into(),
        // The Color--hsl board: the oranges picked, -8, +12 and +5.
        hues: hues(1),
        hsl_hint: "Adjusting oranges only, for example skin tones or sky".into(),
        hsl_hue: -8.0,
        hsl_hue_text: "-8".into(),
        hsl_saturation: 12.0,
        hsl_saturation_text: "+12".into(),
        hsl_luminance: 5.0,
        hsl_luminance_text: "+5".into(),
        luts: choices(
            &[
                "None",
                "Teal and orange",
                "Warm film",
                "Cool night",
                "Silver mono",
                "Faded",
            ],
            0,
        ),
        lut_strength: 1.0,
        lut_strength_text: "100%".into(),
        paste: "Paste grade to 4 clips".into(),
        can_split: true,
        ..Default::default()
    });
    i.set_audio(AudioTabView {
        // The compare card (#18), on After: the TabletAudio board's speech in bursts, normalized
        // to -14 LUFS; Before is the same speech quieter, as recorded.
        before: compare_side(0.42, "-22.8 LUFS", "peak -3.1 dBTP"),
        after: compare_side(0.89, "-14.0 LUFS", "peak -1.0 dBTP"),
        volume: 1.0,
        volume_text: "0.0 dB".into(),
        fade_in: "0.5".into(),
        fade_out: "1.0".into(),
        normalize: true,
        target: "-16 LUFS".into(),
        targets: ModelRc::new(VecModel::from(
            [
                ("-14 LUFS", "Social, YouTube"),
                ("-16 LUFS", "Podcast, voice"),
                ("-23 LUFS", "Broadcast R128"),
            ]
            .map(|(label, detail)| SegmentItem {
                label: label.into(),
                detail: detail.into(),
            })
            .to_vec(),
        )),
        target_index: 1,
        cleanup_strength: 0.7,
        cleanup_strength_text: "70".into(),
        noise_strength: 0.4,
        noise_strength_text: "40".into(),
        duck_depth: 12.0,
        duck_depth_text: "-12 dB".into(),
        duck_detail: "Other clips drop 12 dB while it speaks".into(),
        beats_detail: "Marks the beat; cuts snap to it".into(),
        detach_shown: true,
        can_detach: true,
        ..Default::default()
    });
    i.set_speed(SpeedTabView {
        constants: ModelRc::new(VecModel::from(
            ["0.25×", "0.5×", "1×", "1.5×", "2×", "4×"]
                .map(|label| SegmentItem {
                    label: label.into(),
                    detail: SharedString::new(),
                })
                .to_vec(),
        )),
        constant: 2,
        ramps: choices(
            &[
                "Montage",
                "Hero",
                "Bullet",
                "Flash in",
                "Flash out",
                "Custom",
            ],
            -1,
        ),
        ramp_start: 1.0,
        ramp_middle: 0.5,
        ramp_end: 1.0,
        ..Default::default()
    });
    i.set_animate(AnimateTabView {
        enter: choices(&["None", "Fade", "Zoom in", "Slide up", "Spin"], 1),
        exit: choices(&["None", "Fade", "Zoom out", "Slide down"], 1),
        r#loop: choices(&["None", "Ken Burns", "Shake", "Pulse"], 0),
        text: false,
        enter_length: "0.6".into(),
        exit_length: "0.6".into(),
    });
}

/// Chips or options, `selected` picked (-1: none).
/// The eight hue ranges of HSL, as the Color tab shows them (mobile's swatches: each range's
/// centre hue, saturation 0.75, lightness 0.55), the one at `selected` picked.
fn hues(selected: usize) -> ModelRc<HueRangeView> {
    use clipra_model::HueRange;
    use clipra_model::color_math::ColorMath;
    let names = [
        "Reds", "Oranges", "Yellows", "Greens", "Aquas", "Blues", "Purples", "Magentas",
    ];
    ModelRc::new(VecModel::from(
        HueRange::ALL
            .iter()
            .zip(names)
            .enumerate()
            .map(|(i, (range, name))| {
                let [r, g, b] = ColorMath::hsl_to_rgb(range.degrees(), 0.75, 0.55)
                    .map(|c| (c * 255.0).round() as u8);
                HueRangeView {
                    name: name.into(),
                    swatch: slint::Color::from_rgb_u8(r, g, b),
                    selected: i == selected,
                }
            })
            .collect::<Vec<_>>(),
    ))
}

fn choices(labels: &[&str], selected: i32) -> ModelRc<ChoiceView> {
    ModelRc::new(VecModel::from(
        labels
            .iter()
            .enumerate()
            .map(|(i, label)| ChoiceView {
                label: (*label).into(),
                selected: i as i32 == selected,
            })
            .collect::<Vec<_>>(),
    ))
}

fn home_sample(app: &AppWindow) {
    let h = app.global::<HomeState>();
    h.set_ai_ready(true);
    h.set_ai_models_summary("Whisper Small, DeepFilterNet 3, RNNoise".into());
    h.set_sort_label("Last edited".into());
    h.set_output_size("3840 × 2160".into());

    let sunset: &'static [(f32, u32)] = &[
        (0.0, 0x23305C),
        (0.36, 0x6B4D7A),
        (0.66, 0xD9785A),
        (0.76, 0xF3B064),
        (0.77, 0x4A3355),
        (1.0, 0x22192E),
    ];
    let teaser = image(160, 90, |x, y| {
        let d = ((x - 0.5) * 16.0 / 9.0).hypot(y - 0.55);
        if d < 0.14 {
            hex(0xE8E4DA)
        } else {
            mix(
                hex(0x3A6B73),
                hex(0x0F1E24),
                ((d - 0.15) / 0.57).clamp(0.0, 1.0),
            )
        }
    });
    let mosaic = image(160, 90, |x, y| {
        let pair = |a: u32, b: u32| mix(hex(a), hex(b), (x.fract() + y) / 2.0);
        let gap = (x - 0.5).abs() < 0.007 || (y - 0.5).abs() < 0.012;
        if gap {
            hex(0x0D0D0F)
        } else {
            match (x < 0.5, y < 0.5) {
                (true, true) => pair(0xC8A27A, 0x7A5536),
                (false, true) => pair(0x3E7CB1, 0x16324F),
                (true, false) => pair(0xD9785A, 0x6B4D7A),
                (false, false) => pair(0x8FBF7A, 0x3E6A36),
            }
        }
    });
    let podcast = image(85, 106, |x, y| {
        if (0.36..0.54).contains(&y) && (x * 85.0 / 7.0).fract() < 0.43 {
            hex(0xB9A6FF)
        } else {
            hex(0x2A1F4A)
        }
    });
    let pastel = image(60, 106, |x, y| {
        let d = ((x - 0.5) * 60.0 / 106.0).hypot(y - 0.55);
        if d < 0.125 {
            hex(0xF2C46A)
        } else if d < 0.17 {
            hex(0xC98B3A)
        } else {
            hex(0xEFE6D6)
        }
    });
    let projects = vec![
        (
            "Lisbon weekend",
            "16:9 · 4K",
            "0:42",
            "Edited 2 h ago",
            vertical(160, 90, sunset),
            16.0 / 9.0,
        ),
        (
            "Lisbon weekend · Shorts",
            "9:16 · FHD",
            "0:42",
            "Edited 3 h ago",
            vertical(60, 106, sunset),
            9.0 / 16.0,
        ),
        (
            "Product teaser",
            "16:9 · 4K",
            "1:18",
            "Edited yesterday",
            teaser,
            16.0 / 9.0,
        ),
        (
            "Morning run",
            "1:1 · HD",
            "0:25",
            "Edited 3 days ago",
            vertical(
                106,
                106,
                &[
                    (0.0, 0x9CC9E8),
                    (0.58, 0xE8D8B0),
                    (0.58, 0x5C8A4E),
                    (1.0, 0x3E6A36),
                ],
            ),
            1.0,
        ),
        (
            "Unboxing split-screen",
            "Mosaic 2×2 · 2K",
            "2:05",
            "Edited last week",
            mosaic,
            16.0 / 9.0,
        ),
        (
            "Podcast clip",
            "4:5 · FHD",
            "0:58",
            "Edited last week",
            podcast,
            4.0 / 5.0,
        ),
        (
            "Sintra from above",
            "21:9 · 4K",
            "1:32",
            "Edited 2 weeks ago",
            vertical(
                160,
                69,
                &[
                    (0.0, 0x7FB0D8),
                    (0.4, 0xB9D3E6),
                    (0.4, 0x3E6A36),
                    (1.0, 0x2C4F27),
                ],
            ),
            21.0 / 9.0,
        ),
        (
            "Pastel de nata reel",
            "9:16 · FHD",
            "0:33",
            "Edited 3 weeks ago",
            pastel,
            9.0 / 16.0,
        ),
    ]
    .into_iter()
    .map(
        |(name, format, duration, edited, thumbnail, aspect)| ProjectCardView {
            name: name.into(),
            format: format.into(),
            duration: duration.into(),
            edited: edited.into(),
            thumbnail,
            aspect,
        },
    )
    .collect::<Vec<_>>();
    h.set_projects(ModelRc::new(VecModel::from(projects)));
}

/// The screens in English, whatever the machine's locale.
fn english() {
    slint::select_bundled_translation("en").expect("bundled translations");
}

#[test]
fn editor_matches_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    editor_sample(&app);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("editor", &render(&window));
}

/// The Clip tab of a clip in a 2×2 mosaic (#20, mobile `CellPicker`): under the Transform
/// heading, Cell, Whole frame and the four cells, the clip's third one marked.
#[test]
fn clip_tab_in_a_mosaic_shows_its_cells() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_clip(ClipInspectorView {
        cells: 4,
        cell: 2,
        ..i.get_clip()
    });
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("editor-cells", &render(&window));
}

/// The inspector's other tabs, as the TabletEditor tab states show them.
fn inspector_tab_matches_the_board(tab: InspectorTab, index: i32, name: &str) {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_tab(tab);
    i.set_tab_index(index);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot(name, &render(&window));
}

#[test]
fn color_tab_matches_the_board() {
    inspector_tab_matches_the_board(InspectorTab::Color, 1, "editor-color");
}

/// The Color tab scrolled down to HSL (Color--hsl): the eight ranges with the oranges picked,
/// the hint, and the oranges' Hue, Saturation and Luminance.
#[test]
fn color_tab_hsl_matches_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Color);
    i.set_tab_index(1);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    render(&window);
    // The wheel over the sliders' labels, not a slider, scrolls the panel.
    let at = slint::LogicalPosition::new(1000.0, 250.0);
    let w = app.window();
    w.dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
    w.dispatch_event(slint::platform::WindowEvent::PointerScrolled {
        position: at,
        delta_x: 0.0,
        delta_y: -240.0,
    });
    check_snapshot("editor-color-hsl", &render(&window));
}

/// The Color tab with Before and after on: the divider across the middle of the sample's
/// picture (24..564 × 12..315.75 on the overlay) instead of its handles, Before by its top-left
/// corner and After by its top-right one.
#[test]
fn color_tab_split_shows_on_the_preview() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    editor_sample(&app);
    let i = app.global::<InspectorState>();
    i.set_tab(InspectorTab::Color);
    i.set_tab_index(1);
    i.set_color(ColorTabView {
        split: true,
        ..i.get_color()
    });
    i.set_overlay(TransformOverlayView::default());
    let label = |x, end| SplitLabelView {
        x,
        y: 18.0,
        end,
        below: false,
    };
    i.set_split(SplitView {
        visible: true,
        line: OverlayBox {
            x: 294.0,
            y: 163.875,
            width: 2.0,
            height: 303.75,
        },
        rotation: 0.0,
        before: label(30.0, false),
        after: label(558.0, true),
        at: 0.5,
        step: 0.05,
        reversed: false,
    });
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("editor-color-split", &render(&window));
}

#[test]
fn audio_tab_matches_the_board() {
    inspector_tab_matches_the_board(InspectorTab::Audio, 2, "editor-audio");
}

/// The Audio tab in Polish at the inspector's narrowest (its default 320 px), to see that the
/// compare card's readout fits beside its tabs (#18).
#[test]
fn audio_tab_in_polish_fits() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    editor_sample(&app);
    slint::select_bundled_translation("pl").expect("bundled translations");
    let i = app.global::<InspectorState>();
    let mut audio = i.get_audio();
    audio.before = compare_side(0.42, "-22,8 LUFS", "szczyt -3,1 dBTP");
    audio.after = compare_side(0.89, "-14,0 LUFS", "szczyt -1,0 dBTP");
    i.set_audio(audio);
    i.set_tab(InspectorTab::Audio);
    i.set_tab_index(2);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("editor-audio-pl", &render(&window));
}

#[test]
fn speed_tab_matches_the_board() {
    inspector_tab_matches_the_board(InspectorTab::Speed, 3, "editor-speed");
}

#[test]
fn animate_tab_matches_the_board() {
    inspector_tab_matches_the_board(InspectorTab::Animate, 4, "editor-animate");
}

#[test]
fn home_matches_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    home_sample(&app);
    app.set_screen(Screen::Home);
    app.show().unwrap();
    check_snapshot("home", &render(&window));
}

// Captions (TabletCaptions, TabletCaptions--transcribe-tab, TabletTranscript).

fn caption_row(time: &str, active: bool, words: &[(&str, bool)]) -> clipra_ui::CaptionRowView {
    clipra_ui::CaptionRowView {
        time: time.into(),
        active,
        words: ModelRc::new(VecModel::from(
            words
                .iter()
                .map(|(text, unsure)| clipra_ui::CaptionWordView {
                    text: (*text).into(),
                    unsure: *unsure,
                    found: false,
                    picked: false,
                })
                .collect::<Vec<_>>(),
        )),
    }
}

fn plain(text: &str) -> Vec<(&str, bool)> {
    text.split(' ').map(|w| (w, false)).collect()
}

/// The captions of the TabletCaptions board, the Style tab open.
fn captions_sample(app: &AppWindow) {
    use clipra_ui::{
        CaptionLanguageView, CaptionsPositionKind, CaptionsState, CaptionsStyleKind, CaptionsTab,
        EditorTool, WhisperModelState, WhisperModelView,
    };
    editor_sample(app);
    app.global::<EditorState>().set_tool(EditorTool::Captions);
    let c = app.global::<CaptionsState>();
    let mut tram = plain("Tomorrow we’re taking the tram up to");
    tram.push(("Alfama", true));
    let mut sintra = plain("and then the train out to");
    sintra.push(("Sintra", true));
    c.set_captions(ModelRc::new(VecModel::from(vec![
        caption_row(
            "00:06.0 → 00:08.8",
            true,
            &plain("We finally made it to Lisbon"),
        ),
        caption_row(
            "00:09.4 → 00:11.6",
            false,
            &plain("The light here is unreal"),
        ),
        caption_row("00:12.1 → 00:15.0", false, &tram),
        caption_row("00:15.6 → 00:18.2", false, &sintra),
        caption_row("00:18.9 → 00:21.0", false, &plain("if the weather holds")),
    ])));
    c.set_count("5 captions".into());
    c.set_to_check("2 words to check".into());
    c.set_languages(ModelRc::new(VecModel::from(vec![
        CaptionLanguageView {
            label: "EN · original".into(),
            selected: true,
        },
        CaptionLanguageView {
            label: "PL".into(),
            selected: false,
        },
    ])));
    c.set_tab(CaptionsTab::Style);
    c.set_has_look(true);
    c.set_style(CaptionsStyleKind::BoldPop);
    c.set_position(CaptionsPositionKind::Bottom);
    c.set_scale(1.0);
    c.set_points("22 pt".into());
    c.set_max_two_lines(true);
    c.set_layer_line("L6 · top of the stack".into());
    let model = |name: &str, size: &str, state| WhisperModelView {
        name: name.into(),
        size: size.into(),
        note: "".into(),
        recommended: name == "Base",
        state,
        percent: 0,
    };
    c.set_models(ModelRc::new(VecModel::from(vec![
        model("Tiny", "78 MB", WhisperModelState::Installed),
        model("Base", "148 MB", WhisperModelState::Installed),
        model("Small", "488 MB", WhisperModelState::Installed),
        model("Large v3 Turbo", "574 MB", WhisperModelState::Missing),
    ])));
    c.set_model(1);
    c.set_language("Auto-detect".into());
    c.set_generate_text("Regenerate with Base".into());
    c.set_generate_enabled(true);
    c.set_note("Replaces the 5 captions made from these clips, edits included".into());
}

#[test]
fn captions_match_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    captions_sample(&app);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("captions", &render(&window));
}

#[test]
fn captions_transcribe_tab_matches_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    captions_sample(&app);
    app.global::<clipra_ui::CaptionsState>()
        .set_tab(clipra_ui::CaptionsTab::Transcribe);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("captions-transcribe", &render(&window));
}

/// The TabletTranscript board: the design's speech with fillers and long pauses cut.
#[test]
fn edit_by_text_matches_the_board() {
    use clipra_ui::{
        CaptionsState, CutBandView, TranscriptSourceView, TranscriptTokenKind, TranscriptTokenView,
    };
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    captions_sample(&app);
    let c = app.global::<CaptionsState>();
    c.set_edit_by_text(true);
    c.set_has_transcript(true);
    let token = |text: &str, kind, cut| TranscriptTokenView {
        text: text.into(),
        kind,
        cut,
        spoken: text == "Lisbon.",
    };
    let words = |text: &str| -> Vec<TranscriptTokenView> {
        text.split(' ')
            .map(|w| token(w, TranscriptTokenKind::Word, false))
            .collect()
    };
    let mut first = vec![token("um", TranscriptTokenKind::Filler, true)];
    first.extend(words("We finally made it to Lisbon."));
    first.push(token("pause 0.6 s", TranscriptTokenKind::Pause, true));
    first.extend(words("The light here is,"));
    first.push(token("uh,", TranscriptTokenKind::Filler, true));
    first.push(token("unreal.", TranscriptTokenKind::Word, false));
    first.push(token("pause 0.5 s", TranscriptTokenKind::Pause, false));
    let mut second = words("Tomorrow we’re taking the tram up to Alfama,");
    second.push(token("pause 0.6 s", TranscriptTokenKind::Pause, true));
    second.extend(words("and then"));
    second.push(token("um", TranscriptTokenKind::Filler, true));
    second.extend(words("the train out to Sintra,"));
    second.push(token("pause 0.7 s", TranscriptTokenKind::Pause, true));
    second.extend(words("if the weather holds,"));
    second.push(token("you know.", TranscriptTokenKind::Filler, true));
    c.set_sources(ModelRc::new(VecModel::from(vec![
        TranscriptSourceView {
            time: "00:05.5".into(),
            title: "sunset.mp4 · L3".into(),
            tokens: ModelRc::new(VecModel::from(first)),
        },
        TranscriptSourceView {
            time: "00:12.1".into(),
            title: "voiceover.m4a · L2".into(),
            tokens: ModelRc::new(VecModel::from(second)),
        },
    ])));
    c.set_cut_fillers(true);
    c.set_cut_pauses(true);
    c.set_fillers_count(4);
    c.set_pauses_count(3);
    c.set_threshold(0.5);
    c.set_threshold_text("0.5 s".into());
    c.set_old_length("0:42.0".into());
    c.set_new_length("0:38.6".into());
    c.set_has_cuts(true);
    c.set_cuts_text("7 cuts · 3.4 s shorter".into());
    let pps = 48.0;
    let bands = [
        (5.5, 5.9),
        (8.8, 9.4),
        (10.6, 10.9),
        (15.0, 15.6),
        (16.2, 16.6),
    ]
    .iter()
    .chain(&[(18.2, 18.9), (20.6, 21.0)])
    .map(|(a, b)| CutBandView {
        x: a * pps,
        width: (b - a) * pps,
    })
    .collect::<Vec<_>>();
    c.set_bands(ModelRc::new(VecModel::from(bands)));
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("edit-by-text", &render(&window));
}

/// The Transcribe tab and Edit by text in Polish, to see that every label fits.
#[test]
fn captions_in_polish_fit() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    slint::select_bundled_translation("pl").expect("bundled translations");
    captions_sample(&app);
    app.global::<clipra_ui::CaptionsState>()
        .set_tab(clipra_ui::CaptionsTab::Transcribe);
    app.set_screen(Screen::Editor);
    app.show().unwrap();
    check_snapshot("captions-transcribe-pl", &render(&window));
}

// Export (TabletExport).

/// The Export settings of the TabletExport board on a GPU that encodes HEVC up to 2560 × 1440
/// and no AV1 (#21, #34): 4K and the AV1 card stay, disabled, and say why in
/// `Disabled.reason`, which reads at 4.5:1 or more (tests/contrast.rs).
fn export_sample(app: &AppWindow) {
    use clipra_ui::{ExportCodecView, ExportExtraView, ExportPage, ExportState};

    let x = app.global::<ExportState>();
    x.set_page(ExportPage::Settings);
    x.set_project_name("Lisbon weekend".into());
    x.set_project_line("0:42 · 16:9 · 6 layers".into());
    let resolution = |label: &str, detail: &str| SegmentItem {
        label: label.into(),
        detail: detail.into(),
    };
    x.set_resolutions(ModelRc::new(VecModel::from(vec![
        resolution("720p", "1280×720"),
        resolution("1080p", "1920×1080"),
        resolution("2K", "2560×1440"),
        resolution("4K", "3840×2160"),
    ])));
    x.set_resolution(2);
    x.set_resolutions_off(ModelRc::new(VecModel::from(vec![
        false, false, false, true,
    ])));
    x.set_resolution_notice("This GPU encodes HEVC up to 2560 × 1440.".into());
    x.set_frame_rate(2);
    let codec = |name: &str, note: &str, available| ExportCodecView {
        name: name.into(),
        note: note.into(),
        available,
    };
    x.set_codecs(ModelRc::new(VecModel::from(vec![
        codec("H.264", "Plays everywhere", true),
        codec("HEVC", "Smaller files", true),
        codec("AV1", "Not on this GPU", false),
    ])));
    x.set_codec(1);
    x.set_quality(1);
    x.set_custom_mbps("14.4".into());
    x.set_captions(0);
    let extra = |label: &str, checked| ExportExtraView {
        label: label.into(),
        checked,
        fixed: false,
    };
    x.set_extras(ModelRc::new(VecModel::from(vec![
        extra("Captions .srt", true),
        extra("Audio-only .m4a", false),
        extra("Cover .jpg", true),
        extra("Project .otio", false),
    ])));
    x.set_cover(preview_frame());
    x.set_cover_aspect(16.0 / 9.0);
    x.set_cover_label("2560 × 1440 · 30 fps".into());
    let strip = [SUNSET, TRAM, SINTRA, BEACH, ALFAMA, NIGHT, SUNSET, BEACH];
    x.set_strip(ModelRc::new(VecModel::from(
        strip.map(|stops| frame_tile(40, stops)).to_vec(),
    )));
    x.set_cover_position(7.12 / 42.0);
    x.set_cover_seconds(7.12);
    x.set_duration_seconds(42.0);
    x.set_start_time("00:00.00".into());
    x.set_cover_time("00:07.12".into());
    x.set_end_time("00:42.00".into());
    x.set_file_name("Lisbon weekend.mp4".into());
    x.set_folder("Videos".into());
    x.set_estimate("~77 MB".into());
    x.set_rate("14.4 Mbps · HEVC".into());
    x.set_can_export(true);
}

#[test]
fn export_says_why_an_option_is_off() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    export_sample(&app);
    app.set_screen(Screen::Export);
    app.show().unwrap();
    check_snapshot("export-options-off", &render(&window));
}

/// The Export settings of a project that is only sound (#326), which has no board: an icon where
/// the cover and the filmstrip are, and the sound file's format and sample rate.
#[test]
fn export_of_a_sound() {
    use clipra_ui::{ExportCodecView, ExportExtraView, ExportState};

    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    export_sample(&app);
    let x = app.global::<ExportState>();
    let rate = |label: &str| SegmentItem {
        label: label.into(),
        detail: "".into(),
    };
    x.set_sound_only(true);
    x.set_project_line("0:42 · 2 layers".into());
    x.set_sound_formats(ModelRc::new(VecModel::from(vec![ExportCodecView {
        name: "WAV".into(),
        note: "Lossless".into(),
        available: true,
    }])));
    x.set_sound_rates(ModelRc::new(VecModel::from(vec![
        rate("44.1 kHz"),
        rate("48 kHz"),
    ])));
    x.set_sound_rate(1);
    x.set_sound_label("WAV · 48 kHz · stereo".into());
    x.set_extras(ModelRc::new(VecModel::from(vec![ExportExtraView {
        label: "Project .otio".into(),
        checked: false,
        fixed: false,
    }])));
    x.set_file_name("lisbon-weekend.wav".into());
    x.set_estimate("~8.1 MB".into());
    x.set_rate("1.5 Mbps · WAV".into());
    app.set_screen(Screen::Export);
    app.show().unwrap();
    check_snapshot("export-sound", &render(&window));
}

// Settings.

/// Settings' Export defaults (#25) on a GPU that encodes no HEVC: the HEVC card stays, disabled,
/// and says why, as on Export; AV1, High and Separate .srt are the defaults chosen.
#[test]
fn settings_export_defaults() {
    use clipra_ui::{ExportCodecView, SettingsState};

    let window = software_window();
    let app = AppWindow::new().unwrap();
    english();
    let s = app.global::<SettingsState>();
    let codec = |name: &str, note: &str, available| ExportCodecView {
        name: name.into(),
        note: note.into(),
        available,
    };
    s.set_export_codecs(ModelRc::new(VecModel::from(vec![
        codec("H.264", "Plays everywhere", true),
        codec("HEVC", "Not on this GPU", false),
        codec("AV1", "Smallest files", true),
    ])));
    s.set_export_codec(2);
    s.set_export_quality(2);
    s.set_export_captions(1);
    app.set_screen(Screen::Settings);
    app.show().unwrap();
    check_snapshot("settings-export-defaults", &render(&window));
}
