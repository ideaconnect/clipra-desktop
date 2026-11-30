//! Video stabilization's analysis (#54) on a handheld-looking test clip (the mobile
//! `StabilizerTest`): a picture shaken and slowly panned by keyframes, at 1080 x 1920. The camera
//! path found matches the shake that was put in, and steadied, the clip keeps its pan; the GPU
//! and the CPU find the same path; the result is kept in the cache in the mobile format.

mod shaky;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use clipra_engine::cache::MediaCache;
use clipra_engine::jobs::Jobs;
use clipra_engine::render::CameraMotion;
use clipra_engine::stabilize::{Device, Stabilizer, analyse, read};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use clipra_model::stabilizing::Stabilizing;
use clipra_model::{MediaAsset, MediaKind};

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
    let cpu = analyse(&setup.clip, Device::Cpu, &mut |_| {}, &|| false)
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
    let mut asset = MediaAsset::new(
        "shaky",
        format!("file://{}", setup.clip.display()),
        MediaKind::Video,
    );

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
