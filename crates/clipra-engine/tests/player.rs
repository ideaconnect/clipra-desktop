//! The player moves the playhead, decodes what is on screen and draws it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clipra_engine::player::Player;
use clipra_engine::read_rgba;
use clipra_engine::render::timeline::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::{FrameImporter, TimelineCompositor};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}

#[test]
fn plays_seeks_and_draws() {
    let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
        Ok(g) => Arc::new(g),
        Err(e) => return eprintln!("no GPU to test on: {e}"),
    };
    let hw = gpu
        .caps
        .has_video_decode()
        .then(|| Arc::new(HwDevice::vulkan(gpu.clone()).unwrap()));
    let importer = Arc::new(FrameImporter::new(gpu.clone()).unwrap());
    // One second of video from 0.2 s; nothing before it.
    let clip = RenderClip::new(
        "v",
        200_000,
        1_000_000,
        RenderSource::video(media("small-h264.mp4"), 0),
    );
    let timeline = Arc::new(RenderTimeline {
        width: 320,
        height: 240,
        frame_rate: 30,
        duration_us: 1_200_000,
        background: 0xFF000000,
        blurred_fill: false,
        layers: vec![RenderLayer::new(vec![clip])],
    });
    // Silent, on wall time, so the timing below does not depend on a sound card's latency.
    let mut player = Player::new(gpu.clone(), hw, importer, timeline, false);
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 320,
            height: 240,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut compositor = TimelineCompositor::new(640);
    // The mean of the colour channels (alpha left out).
    let brightness = |pixels: &[u8]| {
        let rgb: Vec<u64> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .map(u64::from)
            .collect();
        rgb.iter().sum::<u64>() / rgb.len() as u64
    };

    // Before the clip: black.
    player.render(&mut compositor, &view, (320, 240));
    assert!(brightness(&read_rgba(&gpu, &target)) < 5);

    // Seek into the clip, paused: the frame shows once decoded.
    player.seek(700_000);
    assert_eq!(player.position_us(), 700_000);
    let mut drawn = false;
    for _ in 0..100 {
        player.render(&mut compositor, &view, (320, 240));
        if brightness(&read_rgba(&gpu, &target)) > 20 {
            drawn = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(drawn, "the frame at 0.7 s never showed");

    // Play: the playhead moves with the clock.
    player.play();
    std::thread::sleep(Duration::from_millis(300));
    let at = player.position_us();
    assert!((850_000..1_200_001).contains(&at), "playhead at {at}");
    player.pause();
    let paused = player.position_us();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(player.position_us(), paused);
}
