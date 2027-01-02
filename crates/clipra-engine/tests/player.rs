//! The player moves the playhead, decodes what is on screen and draws it.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipra_engine::player::{Compositor, FrameRequest, Player};
use clipra_engine::read_rgba;
use clipra_engine::render::timeline::{
    RenderClip, RenderLayer, RenderSource, RenderTimeline, RenderTransition,
};
use clipra_engine::source::GpuFrameRef;
use clipra_engine::{FrameImporter, TimelineCompositor};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use clipra_model::Speed;
use common::{Gpu, gpu, timeline};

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

/// Draws nothing, and keeps when the picture of each clip was taken, and whether it is one from
/// before the last jump (#392).
#[derive(Default)]
struct Shown(Vec<(String, i64, bool)>);

impl Shown {
    /// The pictures of the new place, due or on the way there.
    fn arrived(&self) -> Vec<(String, i64, bool)> {
        let arrived = self.0.iter().filter(|(_, _, kept)| !kept);
        arrived.cloned().collect()
    }
}

impl Compositor for Shown {
    fn draw(&mut self, _: &FrameRequest<'_>, frames: &mut [(&RenderClip, GpuFrameRef<'_>)]) {
        self.0 = frames
            .iter()
            .map(|(clip, frame)| {
                let pts_us = frame.pts_us.expect("a time");
                (clip.id.clone(), pts_us, frame.is_kept())
            })
            .collect();
    }
}

/// A paused player, and which pictures its last frame showed (#364).
struct Paused {
    player: Player,
    shown: Shown,
    view: wgpu::TextureView,
}

impl Paused {
    fn new(gpu: &Gpu, timeline: RenderTimeline) -> Self {
        let target = gpu.shared.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            player: Player::new(
                gpu.shared.clone(),
                gpu.hw.clone(),
                gpu.importer.clone(),
                Arc::new(timeline),
                false,
            ),
            shown: Shown::default(),
            view: target.create_view(&Default::default()),
        }
    }

    fn draw(&mut self) -> bool {
        self.player.render(&mut self.shown, &self.view, (1, 1))
    }

    /// Jumps to `time_us` and draws until the player says that the frame is complete. Whether
    /// other pictures of the new place than its own showed before it.
    fn jump(&mut self, time_us: i64) -> bool {
        self.player.seek(time_us);
        self.settle()
    }

    /// Draws until the player says that the frame is complete, without a pause: what the last
    /// frame shows then depends on no clock. The time limit only ends a run that never would.
    fn settle(&mut self) -> bool {
        let mut first = Vec::new();
        self.settle_seeing(|shown| {
            if first.is_empty() {
                first = shown.arrived();
            }
        });
        !first.is_empty() && first != self.shown.0
    }

    /// The same, and `see` gets what each frame that is not complete shows.
    fn settle_seeing(&mut self, mut see: impl FnMut(&Shown)) {
        let started = Instant::now();
        while !self.draw() {
            see(&self.shown);
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "never complete at {} us: {:?}",
                self.player.position_us(),
                self.shown.0
            );
        }
    }

    /// The number of the picture each clip shows, of a file with `fps` pictures a second.
    fn numbers(&self, fps: i64) -> Vec<i64> {
        self.shown
            .0
            .iter()
            .map(|(_, pts, _)| (pts * fps + 500_000) / 1_000_000)
            .collect()
    }
}

/// 180 pictures, 3 a second, with a key frame every 60.
fn slow() -> RenderSource {
    RenderSource::video(media("frame-numbers-slow.mp4"), 0)
}
const SLOW_US: i64 = 60_000_000;

fn alone(gpu: &Gpu, clip: RenderClip) -> Paused {
    let duration_us = clip.end_us();
    Paused::new(
        gpu,
        timeline(160, 96, duration_us, vec![RenderLayer::new(vec![clip])]),
    )
}

/// #364: the pictures on the way to a jump's show, and none of them counts as its own.
#[test]
fn a_jump_is_complete_with_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let mut preview = alone(gpu, RenderClip::new("v", 0, SLOW_US, slow()));
    let mut on_the_way = 0;
    for round in 0..5 {
        // The last pictures before a key frame, and the file's first.
        for (time_us, due) in [(19_900_000, 59), (100_000, 0), (39_500_000, 118)] {
            let before = preview.player.decoded_frames();
            on_the_way += usize::from(preview.jump(time_us));
            assert_eq!(preview.numbers(3), [due], "round {round}, at {time_us} us");
            assert_ne!(preview.player.decoded_frames(), before);
        }
    }
    assert!(on_the_way > 0, "no picture showed on the way");
}

/// Drawn right after a jump, the clip shows a picture: the one from before it until a nearer one
/// comes, also when more jumps come first (#392). It is not taken for the one due.
#[test]
fn a_jump_leaves_no_frame_without_a_picture() {
    let Some(gpu) = gpu() else { return };
    for reverse in [false, true] {
        for (from_us, to_us) in [(39_500_000, 19_900_000), (19_900_000, 39_500_000)] {
            let clip = RenderClip {
                speed: Speed {
                    reverse,
                    ..Speed::default()
                },
                ..RenderClip::new("v", 0, SLOW_US, slow())
            };
            let mut preview = alone(gpu, clip);
            preview.jump(from_us);
            let jumps = [to_us, to_us - 1_000_000, to_us - 2_000_000];
            for time_us in jumps {
                preview.player.seek(time_us);
                preview.draw();
                assert!(
                    !preview.shown.0.is_empty(),
                    "reversed {reverse}, from {from_us} us: nothing at {time_us} us"
                );
            }
            preview.settle();
            let media_us = if reverse {
                SLOW_US - jumps[2]
            } else {
                jumps[2]
            };
            assert_eq!(
                preview.numbers(3),
                [media_us * 3 / 1_000_000],
                "reversed {reverse}, from {from_us} us"
            );
        }
    }
}

/// On the way from the key frame to a place just before, no frame shows a picture farther from the
/// playhead than the one from before the jump: at each step of a scan back the clip would run
/// forward from the key frame (#392).
#[test]
fn a_short_jump_back_shows_no_picture_farther_away() {
    let Some(gpu) = gpu() else { return };
    let source = RenderSource::video(common::media("frame-numbers.mp4"), 0);
    let mut preview = alone(gpu, RenderClip::new("v", 0, 3_000_000, source));
    for round in 0..5 {
        preview.jump(991_000);
        assert_eq!(preview.numbers(60), [59], "round {round}");
        preview.player.seek(957_000);
        preview.settle_seeing(|shown| {
            for (_, pts_us, _) in &shown.0 {
                let farther = pts_us.abs_diff(957_000) > 983_333 - 957_000;
                assert!(!farther, "round {round}: {pts_us} us shows");
            }
        });
        assert_eq!(preview.numbers(60), [57], "round {round}");
    }
}

/// A frozen frame has one media time, so a scan over it asks for that one at every step. It shows,
/// though the steps come faster than the picture does (#414).
#[test]
fn a_scan_over_a_frozen_frame_shows_it() {
    let Some(gpu) = gpu() else { return };
    let source = RenderSource::video(common::media("frame-numbers.mp4"), 958_000);
    let clip = RenderClip {
        speed: Speed {
            rate: 0.0,
            ..Speed::default()
        },
        ..RenderClip::new("frozen", 0, 3_000_000, source)
    };
    // Back (J), then forwards (L), each with a decoder of its own.
    for (from_us, step_us) in [(2_000_000, -100), (1_000_000, 100)] {
        let mut preview = alone(gpu, clip.clone());
        let mut time_us = from_us;
        let started = Instant::now();
        loop {
            preview.player.seek(time_us);
            if preview.draw() {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "steps of {step_us} us: {:?}",
                preview.shown.0
            );
            std::thread::sleep(Duration::from_micros(300));
            time_us += step_us;
        }
        assert_eq!(preview.numbers(60), [57], "steps of {step_us} us");
    }
}

/// Each side of a transition is waited for, the one going out and the one coming in.
#[test]
fn a_transition_is_complete_with_both_pictures_due() {
    let Some(gpu) = gpu() else { return };
    // Each side's media time in the middle of the transition: 59 pictures after a key frame and
    // on one.
    for (from_us, to_us, due) in [
        (19_900_000, 20_100_000, [59, 60]),
        (20_100_000, 19_900_000, [60, 59]),
    ] {
        let source =
            |in_point_us| RenderSource::video(media("frame-numbers-slow.mp4"), in_point_us);
        // The cut is at 2 s, and the transition 1 s around it.
        let from = RenderClip::new("from", 0, 2_000_000, source(from_us - 2_000_000));
        let to = RenderClip::new("to", 2_000_000, 2_000_000, source(to_us));
        let layer = RenderLayer {
            transitions: vec![RenderTransition::new(
                "from", "to", 1_500_000, 1_000_000, "dissolve",
            )],
            ..RenderLayer::new(vec![from, to])
        };
        let mut preview = Paused::new(gpu, timeline(160, 96, 4_000_000, vec![layer]));
        preview.jump(2_000_000);
        assert_eq!(preview.numbers(3), due, "{from_us} us to {to_us} us");
    }
}

/// A clip that runs on past its file's end holds the last picture.
#[test]
fn a_jump_past_the_files_end_is_complete_with_its_last_picture() {
    let Some(gpu) = gpu() else { return };
    let mut preview = alone(gpu, RenderClip::new("v", 0, SLOW_US + 10_000_000, slow()));
    preview.jump(SLOW_US + 5_000_000);
    assert_eq!(preview.numbers(3), [179]);
}

/// #464: a clip that plays to its file's end, or on past it, shows the file's pictures up to the
/// last one, at every frame of the project.
#[test]
fn a_clip_at_its_files_end_shows_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    // From 2.9 s of a file of 3 s, 60 pictures a second: its last tenth of a second at a quarter
    // of the speed, and two tenths at its own speed, the second one past the end.
    for (rate, duration_us, fps, due) in [
        (
            0.25,
            400_000,
            24,
            &[174, 174, 175, 175, 176, 177, 177, 178, 179, 179][..],
        ),
        (
            0.25,
            400_000,
            30,
            &[174, 174, 175, 175, 176, 176, 177, 177, 178, 178, 179, 179],
        ),
        (1.0, 200_000, 24, &[174, 176, 179, 179, 179]),
        (1.0, 200_000, 30, &[174, 176, 178, 179, 179, 179]),
    ] {
        let source = RenderSource::Video {
            path: common::media("frame-numbers.mp4"),
            in_point_us: 2_900_000,
            duration_us: 3_000_000,
            has_audio: false,
        };
        let mut clip = RenderClip::new("v", 0, duration_us, source);
        clip.speed.rate = rate;
        clip.source_span_us = (duration_us as f64 * rate) as i64;
        let layers = vec![RenderLayer::new(vec![clip])];
        let mut preview = Paused::new(
            gpu,
            RenderTimeline {
                frame_rate: fps,
                ..timeline(160, 96, duration_us, layers)
            },
        );
        let shown: Vec<i64> = (0..due.len())
            .flat_map(|frame| {
                // The frame's time, as the export rounds it.
                preview.jump((frame as f64 * 1e6 / f64::from(fps)).round() as i64);
                preview.numbers(60)
            })
            .collect();
        assert_eq!(shown, due, "{rate}x at {fps} fps");
    }
}

#[test]
fn a_jump_in_a_reversed_clip_is_complete_with_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let clip = RenderClip {
        speed: Speed {
            reverse: true,
            ..Speed::default()
        },
        ..RenderClip::new("reversed", 0, SLOW_US, slow())
    };
    let mut preview = alone(gpu, clip);
    for (time_us, due) in [(100_000, 179), (SLOW_US - 100_000, 0)] {
        let before = preview.player.decoded_frames();
        preview.jump(time_us);
        assert_eq!(preview.numbers(3), [due], "at {time_us} us");
        assert_ne!(preview.player.decoded_frames(), before);
    }
}

/// The picture due can be many of the project's frames old.
#[test]
fn a_picture_that_stands_for_long_is_complete() {
    let Some(gpu) = gpu() else { return };
    let mut preview = alone(gpu, RenderClip::new("v", 0, SLOW_US, slow()));
    preview.jump(5_300_000);
    assert_eq!(preview.numbers(3), [15]);
}

/// A file whose decoder fails gives no picture, however long the preview draws.
#[test]
fn a_file_that_no_decoder_reads_is_complete_without_a_picture() {
    let Some(gpu) = gpu() else { return };
    let mut bytes = std::fs::read(common::media("frame-numbers.mp4")).unwrap();
    // The codec's name, in the stream's description. The first one is in the file's header.
    let name = bytes.windows(4).rposition(|w| w == b"avc1").unwrap();
    bytes[name..name + 4].copy_from_slice(b"evc1");
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("player");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("no-decoder.mp4");
    std::fs::write(&path, bytes).unwrap();

    let source = RenderSource::video(path, 0);
    let mut preview = alone(gpu, RenderClip::new("v", 0, 3_000_000, source));
    for time_us in [1_000_000, 2_000_000] {
        preview.jump(time_us);
        assert_eq!(preview.shown.0, [], "at {time_us} us");
    }
}

/// A missing file's clip is never complete, and no decoder puts out a picture for it: by that the
/// editor stops drawing.
#[test]
fn a_missing_file_is_never_complete() {
    let Some(gpu) = gpu() else { return };
    let source = RenderSource::video(media("no such file.mp4"), 0);
    let mut preview = alone(gpu, RenderClip::new("v", 0, 1_000_000, source));
    for _ in 0..10 {
        assert!(!preview.draw());
        assert_eq!(preview.player.decoded_frames(), 0);
    }
}

/// On the way to a jump's picture those before it that no other refers to are left out. A jump
/// back to one of these goes back for it, also when a picture from before it shows (#364).
#[test]
fn a_jump_back_on_the_way_to_a_later_one_is_complete_with_the_picture_due() {
    let Some(gpu) = gpu() else { return };
    let source = RenderSource::video(common::media("frame-numbers.mp4"), 0);
    let mut preview = alone(gpu, RenderClip::new("v", 0, 3_000_000, source));
    for round in 0..5 {
        for due in [7, 15, 23, 24] {
            preview.player.seek(990_000);
            loop {
                let complete = preview.draw();
                if complete || !preview.shown.arrived().is_empty() {
                    break;
                }
            }
            let showing = preview.numbers(60);
            preview.jump(due * 1_000_000 / 60 + 8_000);
            assert_eq!(
                preview.numbers(60),
                [due],
                "round {round}, from {showing:?}"
            );
        }
    }
}
