//! A video source seeks and hands out the frame due at a time.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::FrameImporter;
use clipra_engine::source::VideoSource;
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

#[test]
fn seeks_and_steps_through_frames() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = gpu
        .caps
        .has_video_decode()
        .then(|| Arc::new(HwDevice::vulkan(gpu.clone()).unwrap()));
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // 30 fps, one second: frames at 0, 33 333, 66 667 ... us.
    let source =
        VideoSource::open(media("small-h264.mp4"), 500_000, gpu.clone(), hw, importer).unwrap();
    assert!(
        source.wait_ready(Duration::from_secs(5)),
        "{:?}",
        source.error()
    );
    let at = |t| source.frame_at(t).map(|f| f.pts_us.unwrap());
    // The frame at 0.5 s is the one that started at or before it.
    let first = at(500_000).unwrap();
    assert!((466_000..=500_000).contains(&first), "{first}");
    // Later times step forward.
    std::thread::sleep(Duration::from_millis(200));
    let later = at(600_000).unwrap();
    assert!((566_000..=600_000).contains(&later), "{later}");
    // A seek back goes to the start.
    source.seek(0);
    assert!(source.wait_ready(Duration::from_secs(5)));
    assert_eq!(at(0), Some(0));
}
