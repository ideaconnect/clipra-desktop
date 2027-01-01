//! Video stabilization's analysis (#54) on a handheld-looking test clip (the mobile
//! `StabilizerTest`): a picture shaken and slowly panned by keyframes, at 1080 x 1920. The camera
//! path found matches the shake that was put in, and steadied, the clip keeps its pan; the GPU
//! and the CPU find the same path; the result is kept in the cache in the mobile format. An
//! export made before the analysis ran is steadied too (#156).

mod shaky;
// Only some of its copies are made here.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
mod wrong_time;

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use clipra_engine::FrameImporter;
use clipra_engine::cache::MediaCache;
use clipra_engine::export::{ExportControl, ExportError, ExportServices, export_project};
use clipra_engine::import::{file_uri, inspect};
use clipra_engine::jobs::Jobs;
use clipra_engine::render::CameraMotion;
use clipra_engine::sound_analysis::SoundAnalyzer;
use clipra_engine::stabilize::{Device, Stabilizer, analyse, read};
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use clipra_model::export::ExportSettings;
use clipra_model::stabilizing::Stabilizing;
use clipra_model::{
    Clip, ClipType, Format, FrameRate, Layer, MediaAsset, MediaKind, MediaRef, Project, Resolution,
    Stabilization,
};
use wrong_time::{unfinished, written};

/// The share of the shake an export of the stabilized clip may keep (mobile `STEADIED`; on the
/// Pixel 9 emulator it kept 18 %, and all of it when the export didn't analyse the clip first).
const STEADIED: f64 = 0.5;

const WIDTH: u32 = 1080;
const HEIGHT: u32 = 1920;

struct Setup {
    gpu: Arc<SharedDevice>,
    hw: Option<Arc<HwDevice>>,
    clip: PathBuf,
}

/// The GPU and the shaky clip, made once for all the tests here.
fn setup() -> Option<&'static Setup> {
    static SETUP: OnceLock<Option<Setup>> = OnceLock::new();
    SETUP
        .get_or_init(|| {
            let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
                Ok(gpu) => Arc::new(gpu),
                Err(e) => {
                    eprintln!("no GPU to test on: {e}");
                    return None;
                }
            };
            let hw = HwDevice::vulkan(gpu.clone()).ok().map(Arc::new);
            let dir = std::env::temp_dir().join(format!(
                "clipra-stabilize-{}",
                clipra_engine::library::new_id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let clip = dir.join("shaky.mp4");
            let started = Instant::now();
            let encoder = shaky::write_clip(
                &gpu,
                hw.as_deref(),
                &shaky::shaken_photo(),
                WIDTH,
                HEIGHT,
                &clip,
            );
            eprintln!(
                "{}: shaky clip made with {encoder} in {:.1} s",
                gpu.caps.adapter_name,
                started.elapsed().as_secs_f64()
            );
            Some(Setup { gpu, hw, clip })
        })
        .as_ref()
}

/// The mobile test's checks on `motion` found in the shaky clip.
fn check_shake_found_and_steadied(motion: &CameraMotion, what: &str) {
    assert!(
        (motion.aspect - 1080.0 / 1920.0).abs() < 0.01,
        "{}",
        motion.aspect
    );
    assert_eq!(motion.steps.len(), 90);

    // The camera path found against the picture's own movement, in fractions of the width.
    let photo = shaky::shaken_photo();
    let (mut x, mut y, mut worst) = (0.0f32, 0.0f32, 0.0f32);
    let start = photo.transform_at(0);
    for (i, step) in motion.steps.iter().enumerate() {
        if i == 0 || step.time_us >= 3_000_000 {
            continue;
        }
        x += step.dx;
        y += step.dy;
        let truth = photo.transform_at(step.time_us);
        let dx = x - (truth.x - start.x);
        let dy = y - (truth.y - start.y) * 1920.0 / 1080.0;
        worst = worst.max(dx.abs()).max(dy.abs());
    }
    // In pixels of a 720-wide proxy.
    eprintln!("{what}: worst path error {} px", worst * 720.0);
    assert!(worst * 720.0 < 2.0, "{what}: worst {} px", worst * 720.0);

    // Steadied at the default strength: the shake goes, the pan stays, no edge shows.
    let steps: Vec<_> = motion
        .steps
        .iter()
        .copied()
        .filter(|s| s.time_us < 3_000_000)
        .collect();
    let steadied = Stabilizing::stabilize(&steps, 50, motion.aspect);
    let path: Vec<f32> = steps
        .iter()
        .scan(0.0f32, |sum, s| {
            *sum += s.dx;
            Some(*sum)
        })
        .collect();
    let after: Vec<f32> = path
        .iter()
        .enumerate()
        .map(|(i, p)| p + steadied.corrections[i].dx)
        .collect();
    let jitter = |xs: &[f32]| {
        xs.windows(2)
            .map(|w| f64::from((w[1] - w[0]).abs()))
            .sum::<f64>()
            / (xs.len() - 1) as f64
    };
    eprintln!(
        "{what}: jitter {} -> {}, zoom {}",
        jitter(&path),
        jitter(&after),
        steadied.zoom
    );
    assert!(jitter(&after) < jitter(&path) * 0.4);
    assert!(
        after[75] - after[15] > 0.025,
        "pan {}",
        after[75] - after[15]
    );
}

#[test]
fn the_shake_is_found_and_steadied_on_the_gpu_and_the_cpu() {
    let Some(setup) = setup() else { return };
    let mut reports = 0;
    let started = Instant::now();
    let gpu = analyse(
        &setup.clip,
        0,
        Device::Gpu {
            gpu: &setup.gpu,
            hw: setup.hw.as_deref(),
        },
        &mut |p| {
            assert!((0.0..=1.0).contains(&p));
            reports += 1;
        },
        &|| false,
    )
    .unwrap()
    .unwrap();
    let gpu_seconds = started.elapsed().as_secs_f64();
    assert!(gpu.on_gpu);
    assert!(reports >= 90 / 12, "{reports} progress reports");
    eprintln!(
        "GPU: {} frames analysed in {gpu_seconds:.2} s, {} decoded on the GPU",
        gpu.motion.steps.len(),
        gpu.gpu_decoded
    );
    check_shake_found_and_steadied(&gpu.motion, "GPU");

    let started = Instant::now();
    let cpu = analyse(&setup.clip, 0, Device::Cpu, &mut |_| {}, &|| false)
        .unwrap()
        .unwrap();
    eprintln!(
        "CPU: {} frames analysed in {:.2} s",
        cpu.motion.steps.len(),
        started.elapsed().as_secs_f64()
    );
    assert!(!cpu.on_gpu);
    check_shake_found_and_steadied(&cpu.motion, "CPU");

    // The same frames at the same times, and the same steps within a twentieth of a pixel of
    // the analysed picture (their grey pictures are scaled by different filters).
    for (g, c) in gpu.motion.steps.iter().zip(&cpu.motion.steps) {
        assert_eq!(g.time_us, c.time_us);
        assert!((g.dx - c.dx).abs() * 320.0 < 0.05, "{g:?} {c:?}");
        assert!((g.dy - c.dy).abs() * 320.0 < 0.05, "{g:?} {c:?}");
    }
}

#[test]
fn the_analysis_is_kept_in_the_cache_and_can_be_stopped() {
    let Some(setup) = setup() else { return };
    let root = std::env::temp_dir().join(format!(
        "clipra-stabilize-cache-{}",
        clipra_engine::library::new_id()
    ));
    let cache = MediaCache::new(&root);
    let stabilizer = Arc::new(Stabilizer::new(
        cache.clone(),
        Some(setup.gpu.clone()),
        setup.hw.clone(),
    ));
    let mut asset = MediaAsset::new("shaky", file_uri(&setup.clip), MediaKind::Video);

    // Stopped after the first batch: nothing is kept, and it doesn't count as failed.
    let asks = AtomicUsize::new(0);
    assert!(!stabilizer.prepare(&asset, &|| asks.fetch_add(1, Ordering::Relaxed) >= 1));
    assert!(!cache.stabilize("shaky").exists());
    assert!(stabilizer.failed().is_empty());
    assert!(stabilizer.motion("shaky").is_none());

    // In the background, once per media.
    let jobs = Jobs::new(2);
    assert!(stabilizer.request(&jobs, &asset));
    jobs.wait_idle();
    assert!(stabilizer.progress().is_empty());
    let motion = stabilizer.motion("shaky").expect("the camera motion");
    assert_eq!(read(&cache.stabilize("shaky")).as_ref(), Some(&*motion));
    assert_eq!(motion.steps.len(), 90);
    assert!(!stabilizer.request(&jobs, &asset), "done already");
    assert!(stabilizer.prepare(&asset, &|| false));

    // A missing file fails, and says so.
    asset.id = "gone".into();
    asset.uri = "file:///nowhere/gone.mp4".into();
    assert!(!stabilizer.prepare(&asset, &|| false));
    assert!(stabilizer.failed().contains("gone"));
    std::fs::remove_dir_all(root).ok();
}

/// A panic in an analysis poisons its media's lock; the media can still be analysed afterwards
/// (#388). On the CPU, so it needs no GPU.
#[test]
fn a_media_whose_analysis_panicked_can_be_analysed_again() {
    let root = std::env::temp_dir().join(format!(
        "clipra-stabilize-panic-{}",
        clipra_engine::library::new_id()
    ));
    let cache = MediaCache::new(&root);
    let stabilizer = Stabilizer::new(cache.clone(), None, None);
    let clip = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/small-h264.mp4");
    let asset = MediaAsset::new("small", file_uri(&clip), MediaKind::Video);

    let asks = AtomicUsize::new(0);
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        stabilizer.prepare(&asset, &|| {
            assert!(
                asks.fetch_add(1, Ordering::Relaxed) < 2,
                "asked a third time"
            );
            false
        })
    }));
    assert!(panicked.is_err());
    assert_eq!(asks.load(Ordering::Relaxed), 3);

    assert!(stabilizer.prepare(&asset, &|| false));
    assert!(cache.stabilize("small").exists());
    std::fs::remove_dir_all(root).ok();
}

/// The progress goes from 0 towards 1 with every batch, also over a video that names no length,
/// one that starts late and one whose sound outlasts its picture (#453). On the CPU, so it needs
/// no GPU.
#[test]
fn the_progress_rises_to_the_end_of_the_picture() {
    let root = std::env::temp_dir().join(format!(
        "clipra-stabilize-progress-{}",
        clipra_engine::library::new_id()
    ));
    let stabilizer = Stabilizer::new(MediaCache::new(&root), None, None);
    let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
    let unfinished_file = written(unfinished(&media.join("frame-numbers.mkv")));

    // 0, then one value for each batch of 12 pictures.
    for (path, values) in [
        (unfinished_file.clone(), 16),
        (media.join("late-100s.mkv"), 16),
        (media.join("bursts-gap.mp4"), 4),
    ] {
        let asset = inspect(&path).unwrap();
        let seen = RefCell::new(Vec::new());
        assert!(stabilizer.prepare(&asset, &|| {
            seen.borrow_mut().push(stabilizer.progress()[&asset.id]);
            false
        }));
        let mut seen = seen.into_inner();
        seen.dedup();
        eprintln!("{}: {seen:?}", asset.display_name);
        assert_eq!(seen.len(), values, "{path:?}: {seen:?}");
        assert_eq!(seen[0], 0.0, "{path:?}");
        assert!(seen.windows(2).all(|p| p[0] < p[1]), "{path:?}: {seen:?}");
        assert!(
            (0.9..=1.0).contains(&seen[values - 1]),
            "{path:?}: {seen:?}"
        );
    }
    std::fs::remove_file(unfinished_file).ok();
    std::fs::remove_dir_all(root).ok();
}

/// How far the picture moves across from frame to frame, on average, in widths.
fn shake_of(motion: &CameraMotion) -> f64 {
    let steps = &motion.steps[1..];
    steps.iter().map(|s| f64::from(s.dx.abs())).sum::<f64>() / steps.len() as f64
}

/// Mobile `anExportBeforeTheAnalysisIsSteadied` (#156): a stabilized clip exported with nothing
/// analysed yet is analysed first, and the video comes out steadied.
#[test]
fn an_export_before_the_analysis_is_steadied() {
    let Some(setup) = setup() else { return };
    let root = std::env::temp_dir().join(format!(
        "clipra-stabilize-export-{}",
        clipra_engine::library::new_id()
    ));
    let cache = MediaCache::new(root.join("cache"));
    let shaken = inspect(&setup.clip).unwrap();
    let clip = Clip {
        source: Some(MediaRef::new(&shaken.id, 0, shaken.duration_us)),
        stabilize: Some(Stabilization::default()),
        ..Clip::new("v", ClipType::Video, 0, shaken.duration_us)
    };
    let project = Arc::new(Project {
        format: Format {
            frame_rate: FrameRate::Fps30,
            ..Format::default()
        },
        media: vec![shaken.clone()],
        layers: vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }],
        ..Project::new("stabilizer-export-test", "Stabilizer export test")
    });

    let stabilizer = Stabilizer::new(cache.clone(), Some(setup.gpu.clone()), setup.hw.clone());
    let importer = Arc::new(FrameImporter::new(setup.gpu.clone()).unwrap());
    let voices = VoiceCleaner::new(
        cache.clone(),
        clipra_ml::ModelStore::new(root.join("models")),
    );
    let analyzer = SoundAnalyzer::new(cache.clone());
    let luts = root.join("luts");
    let services = ExportServices {
        gpu: &setup.gpu,
        hw: setup.hw.as_ref(),
        importer: &importer,
        cache: &cache,
        luts: &luts,
        voices: &voices,
        analyzer: &analyzer,
        stabilizer: &stabilizer,
    };
    let settings = ExportSettings {
        resolution: Resolution::Hd,
        ..ExportSettings::for_project(&project.format)
    };
    let out = root.join("steadied.mp4");
    assert!(stabilizer.motion(&shaken.id).is_none());
    match export_project(
        &services,
        &project,
        &settings,
        out.clone(),
        &ExportControl::default(),
        &mut |_| {},
    ) {
        Ok(result) => eprintln!("exported with {}", result.encoder),
        Err(ExportError::Media(e)) => return eprintln!("no H.264 encoder here: {e}"),
        Err(e) => panic!("{e}"),
    }

    // The export analysed the clip first, and kept the analysis.
    let before = shake_of(
        &stabilizer
            .motion(&shaken.id)
            .expect("analysed by the export"),
    );
    let exported = analyse(
        &out,
        0,
        Device::Gpu {
            gpu: &setup.gpu,
            hw: setup.hw.as_deref(),
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap()
    .unwrap();
    let after = shake_of(&exported.motion);
    eprintln!("mean |dx| per frame: shaken {before:.5}, exported {after:.5}");
    assert!(
        after < before * STEADIED,
        "shaken {before}, exported {after}"
    );
    std::fs::remove_dir_all(root).ok();
}
