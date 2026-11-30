//! Snapshot tests of the AI models screen (Models board, `design/canvas/Models.dc.html`) at the
//! window's 1280 × 800 through Slint's software renderer, filled by the view model from model
//! states as the download manager reports them. Same tolerance and workflow as
//! `tests/snapshots.rs`: `UPDATE_SNAPSHOTS=1 cargo test -p clipra-ui --test models_screen`
//! rewrites the references in `tests/snapshots/`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use clipra_engine::settings::Language;
use clipra_ml::{AiModel, DownloadFailure, ModelCatalog, ModelState, ModelStatus};
use clipra_ui::tr::select;
use clipra_ui::{AppWindow, HomeState, ModelsState, Screen, models_vm};
use slint::ComponentHandle;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};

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

/// Compares the render with `tests/snapshots/<name>.png`, or rewrites it with
/// `UPDATE_SNAPSHOTS=1`.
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

/// Every model with the status `status` gives it.
fn states(status: impl Fn(&AiModel) -> ModelStatus) -> Vec<ModelState<'static>> {
    ModelCatalog::get()
        .all()
        .into_iter()
        .map(|model| ModelState {
            model,
            status: status(model),
        })
        .collect()
}

fn missing() -> ModelStatus {
    ModelStatus::Missing { failure: None }
}

/// As in the design: Base and DeepFilterNet 3 installed with their real sizes on disk,
/// RNNoise built in (mobile `ModelsScreenTest.designState`).
fn design_states() -> Vec<ModelState<'static>> {
    let catalog = ModelCatalog::get();
    states(|model| {
        if model.is_built_in() {
            ModelStatus::BuiltIn
        } else if *model == catalog.whisper_base || *model == catalog.deep_filter_net {
            ModelStatus::Installed {
                bytes: model.installed_bytes(),
            }
        } else {
            missing()
        }
    })
}

/// Downloads under way, waiting and failed; Whisper Small is held for the metered prompt.
fn download_states() -> Vec<ModelState<'static>> {
    let catalog = ModelCatalog::get();
    states(|model| match model {
        m if *m == catalog.whisper_tiny => ModelStatus::Installed {
            bytes: m.installed_bytes(),
        },
        m if *m == catalog.whisper_base => ModelStatus::Downloading {
            bytes: 73_975_732,
            total: 147_951_465,
        },
        m if *m == catalog.whisper_small => ModelStatus::Waiting {
            metered: true,
            bytes: 0,
        },
        m if *m == catalog.whisper_large_turbo => ModelStatus::Missing {
            failure: Some(DownloadFailure::Corrupt),
        },
        m if *m == catalog.deep_filter_net => ModelStatus::Queued { bytes: 0 },
        m if *m == catalog.translate_en_pl => ModelStatus::Waiting {
            metered: false,
            bytes: 0,
        },
        m if *m == catalog.translate_pl_en => ModelStatus::Missing {
            failure: Some(DownloadFailure::Unavailable),
        },
        m if m.is_built_in() => ModelStatus::BuiltIn,
        _ => missing(),
    })
}

/// The screen in English and in Polish (to see that every label fits, mobile #76), and with
/// downloads and the metered prompt. One test, as the language is chosen for the whole process.
#[test]
fn models_match_the_board() {
    let window = software_window();
    let app = AppWindow::new().unwrap();
    app.set_screen(Screen::Models);
    app.show().unwrap();
    let home = app.global::<HomeState>();
    let models = app.global::<ModelsState>();

    select(Language::English);
    models_vm::show_states(&app, &design_states(), &HashSet::new(), "en");
    assert!(home.get_ai_ready());
    assert_eq!(
        "Whisper Base · DeepFilterNet 3",
        home.get_ai_models_summary().as_str()
    );
    assert!(!models.get_metered_prompt());
    check_snapshot("models", &render(&window));

    models_vm::show_states(&app, &download_states(), &HashSet::new(), "en");
    assert!(models.get_metered_prompt());
    assert_eq!("488 MB", models.get_metered_size().as_str());
    check_snapshot("models-downloads", &render(&window));
    // "Not now": the prompt closes and Small keeps waiting.
    let declined = HashSet::from(["whisper-small".to_string()]);
    models_vm::show_states(&app, &download_states(), &declined, "en");
    assert!(!models.get_metered_prompt());

    select(Language::Polish);
    models_vm::show_states(&app, &design_states(), &HashSet::new(), "pl");
    check_snapshot("models-pl", &render(&window));
    select(Language::English);
}
