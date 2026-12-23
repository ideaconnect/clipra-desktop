//! HDR sources (#16): PQ and HLG video is tone-mapped to SDR BT.709 as it is drawn (ADR 0004,
//! point 7; `clipra_gpu::nv12`), in the preview and in the export. These goldens are the
//! desktop's own.
//!
//! `golden/hdr/pq.mp4` and `hlg.mp4` hold one test card, 160x96, 10-bit BT.2020 HEVC encoded
//! losslessly and tagged PQ or HLG: grey steps from 0 to 1000 cd/m², colours inside BT.709 and
//! outside it, dim and bright, and a ramp of the signal. `pq.png` and `hlg.png` are the SDR
//! pictures to draw from them, computed from the clips' code values apart from the shader by
//! `scripts/goldens/hdr_tone_map.py`, which makes all four. Mobile's `ToneMappingTest` checks its
//! port of the maths against numbers from the same script, and so does `clipra-model`'s
//! `tone_mapping.rs`, whose `ToneMapping` maps the pictures no compositor draws: stills,
//! thumbnails, filmstrips and the pickers' pictures (#270). Those are held to the goldens here
//! too, without a GPU.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::cache::{self, MediaCache};
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::render::{RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::{TimelineCompositor, read_rgba, tiles, upload_frame};
use clipra_gpu::nv12::YuvToRgb;
use clipra_media::{Demuxer, MediaError, StreamKind, VideoDecoder};
use clipra_model::export::VideoCodec;
use common::*;

const WIDTH: u32 = 160;
const HEIGHT: u32 = 96;
/// The card's patches are 16 pixels square.
const PATCH: u32 = 16;
const DURATION_US: i64 = 1_000_000;

/// The card filling a `scale` times larger frame.
fn card(name: &str, scale: u32) -> RenderTimeline {
    let clip = RenderClip::new(
        "card",
        0,
        DURATION_US,
        RenderSource::Video {
            path: media(&format!("hdr/{name}.mp4")),
            in_point_us: 0,
            duration_us: DURATION_US,
            has_audio: false,
        },
    );
    timeline(
        (WIDTH * scale) as i32,
        (HEIGHT * scale) as i32,
        DURATION_US,
        vec![RenderLayer::new(vec![clip])],
    )
}

/// The centre of the card's patch in `column` and `row`, in a picture `scale` times its size.
fn patch(image: &Image, column: u32, row: u32, scale: u32) -> [i32; 3] {
    image.rgb(
        (column * PATCH + PATCH / 2) * scale,
        (row * PATCH + PATCH / 2) * scale,
    )
}

/// The card drawn as the preview and the export draw it matches its golden, and its grey steps
/// say what the tone mapping does; the reference white it gives back.
fn drawn_as_golden(name: &str) -> Option<[i32; 3]> {
    let gpu = gpu()?;
    let expected = golden(&format!("hdr/{name}.png")).expect("the golden");
    let actual = render_once(gpu, &card(name, 1), DURATION_US / 2);
    assert_similar(&format!("hdr {name}"), &expected, &actual, 2, 0.99);

    let greys: Vec<[i32; 3]> = (0..10).map(|column| patch(&actual, column, 0, 1)).collect();
    // Black stays black, and each step up to 400 cd/m² is brighter than the one before, where
    // clipped at SDR white everything from 203 cd/m² would be white; the curve flattens at its
    // top, so 700 and 1000 cd/m² both come out white.
    assert!(greys[0].iter().all(|&c| c <= 2), "black: {:?}", greys[0]);
    for pair in greys[..8].windows(2) {
        assert!(pair[1][1] > pair[0][1], "{name} grey steps: {greys:?}");
    }
    assert!(
        greys.windows(2).all(|pair| pair[1][1] >= pair[0][1]),
        "{name} grey steps: {greys:?}"
    );
    // Reference white (203 cd/m²) is SDR's near-white, where drawn as it is it would be grey
    // (PQ's signal for it is 0.58); the 1000 cd/m² peak is SDR white.
    let white = greys[6];
    assert!(
        white.iter().all(|c| (224..=236).contains(c)),
        "{name} reference white: {white:?}"
    );
    assert!(
        greys[9].iter().all(|&c| c >= 250),
        "{name} peak: {:?}",
        greys[9]
    );
    Some(white)
}

#[test]
fn pq_is_tone_mapped_to_sdr() {
    drawn_as_golden("pq");
}

#[test]
fn hlg_is_tone_mapped_to_sdr() {
    drawn_as_golden("hlg");
}

#[test]
fn pq_and_hlg_agree_on_reference_white() {
    let (Some(pq), Some(hlg)) = (drawn_as_golden("pq"), drawn_as_golden("hlg")) else {
        return;
    };
    for (a, b) in pq.iter().zip(&hlg) {
        assert!((a - b).abs() <= 1, "PQ {pq:?}, HLG {hlg:?}");
    }
}

/// The middle frame of an exported file, converted to RGB as the file's tags say.
fn middle_frame(gpu: &Gpu, path: &Path) -> Image {
    let mut demuxer = Demuxer::open(path).expect("open the export");
    let stream = demuxer.best_stream(StreamKind::Video).expect("a video");
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).expect("a decoder");
    let mut seen = 0;
    let frame = 'decode: loop {
        let packet = demuxer.read().expect("read the export");
        if packet.as_ref().is_some_and(|p| p.stream_index() != stream) {
            continue;
        }
        decoder.send(packet.as_ref()).expect("decode");
        loop {
            match decoder.receive() {
                Ok(Some(frame)) if seen == 15 => break 'decode frame,
                Ok(Some(_)) => seen += 1,
                Ok(None) => break,
                Err(MediaError::Eof) => panic!("the export has only {seen} frames"),
                Err(e) => panic!("{e}"),
            }
        }
    };
    let device = &gpu.shared.device;
    let uploaded = upload_frame(&gpu.shared, &frame).expect("upload the frame");
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("exported frame"),
        size: wgpu::Extent3d {
            width: uploaded.width,
            height: uploaded.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    YuvToRgb::new(device, wgpu::TextureFormat::Rgba8Unorm).encode(
        device,
        &mut encoder,
        &uploaded.y,
        &uploaded.uv,
        &target.create_view(&Default::default()),
        &uploaded.yuv_color(),
    );
    gpu.shared.queue.submit([encoder.finish()]);
    Image {
        width: uploaded.width,
        height: uploaded.height,
        data: read_rgba(&gpu.shared, &target),
    }
}

#[test]
fn the_export_is_tone_mapped_too() {
    let Some(gpu) = gpu() else { return };
    // Twice the card's size: hardware encoders have a smallest picture.
    const SCALE: u32 = 2;
    for name in ["pq", "hlg"] {
        let expected = golden(&format!("hdr/{name}.png")).expect("the golden");
        let out =
            std::env::temp_dir().join(format!("clipra-hdr-{name}-{}.mp4", std::process::id()));
        let request = ExportRequest {
            timeline: Arc::new(card(name, SCALE)),
            codec: VideoCodec::H264,
            bitrate: 8_000_000,
            fps: 30,
            out: out.clone(),
            extras: Default::default(),
            project: None,
            cover_us: 0,
        };
        let result = export(
            &gpu.shared,
            gpu.hw.as_ref(),
            &gpu.importer,
            &mut TimelineCompositor::new(0),
            &request,
            &ExportControl::default(),
            &mut |_| {},
        );
        match result {
            Ok(r) => println!("{name}: exported with {}", r.encoder),
            Err(ExportError::Media(e)) => return eprintln!("skipped, no H.264 encoder here: {e}"),
            Err(e) => panic!("{e}"),
        }
        let exported = middle_frame(gpu, &out);
        std::fs::remove_file(&out).ok();
        assert_eq!(
            (exported.width, exported.height),
            (WIDTH * SCALE, HEIGHT * SCALE)
        );
        // The patches' middles, through a lossy encode in BT.709.
        for row in [0, 1, 4, 5] {
            for column in 0..10 {
                let want = patch(&expected, column, row, 1);
                let got = patch(&exported, column, row, SCALE);
                assert!(
                    want.iter().zip(&got).all(|(a, b)| (a - b).abs() <= 8),
                    "{name}, row {row}, patch {column}: exported {got:?}, golden {want:?}"
                );
            }
        }
    }
}

/// `actual` has the golden's colours at the middles of the card's patches: the worst channel of
/// each within `each` levels, and `mean` levels off on average. Between the patches swscale
/// blends colours otherwise than the GPU. The greys alone would prove little: they come out
/// right with a wrong matrix, with BT.2020's primaries kept and with a curve on each channel.
fn assert_patches(what: &str, expected: &Image, actual: &Image, each: i32, mean: f32) {
    assert_eq!((actual.width, actual.height), (WIDTH, HEIGHT), "{what}");
    let mut worst = Vec::new();
    for row in [0, 1, 4, 5] {
        for column in 0..10 {
            let want = patch(expected, column, row, 1);
            let got = patch(actual, column, row, 1);
            let off = (0..3).map(|i| (want[i] - got[i]).abs()).max().unwrap();
            assert!(
                off <= each,
                "{what}, row {row}, patch {column}: {got:?}, golden {want:?}"
            );
            worst.push(off);
        }
    }
    let average = worst.iter().sum::<i32>() as f32 / worst.len() as f32;
    println!(
        "{what}: {average} levels off on average, at most {}",
        worst.iter().max().unwrap()
    );
    assert!(average <= mean, "{what}: {average} levels off on average");
}

/// What Auto and the Cutout panel's colour picker look at.
#[test]
fn a_still_has_the_colours_drawn() {
    for name in ["pq", "hlg"] {
        let expected = golden(&format!("hdr/{name}.png")).expect("the golden");
        let still = cache::still(&media(&format!("hdr/{name}.mp4")), DURATION_US / 2, 320).unwrap();
        let still = Image {
            width: still.width,
            height: still.height,
            data: still.pixels,
        };
        assert_patches(&format!("{name} still"), &expected, &still, 12, 2.0);
    }
}

/// The three pictures the cache keeps of a video, made from the card called `name`: its
/// thumbnail, the first frame of its filmstrip and a still for the pickers, all at its own size.
fn cached_pictures(cache: &MediaCache, name: &str) -> [(&'static str, PathBuf); 3] {
    let card = media(&format!("hdr/{name}.mp4"));
    [
        ("thumbnail", cache::thumbnail(cache, name, &card).unwrap()),
        (
            "filmstrip frame",
            cache::filmstrip_frame(cache, name, &card, 0).unwrap(),
        ),
        (
            "picker still",
            tiles::still(cache, name, &card, 0, WIDTH, HEIGHT).unwrap(),
        ),
    ]
}

/// The JPEG at `path`.
fn jpeg(path: &Path) -> Image {
    let picture = image::open(path).expect("a picture").into_rgba8();
    Image {
        width: picture.width(),
        height: picture.height(),
        data: picture.into_raw(),
    }
}

/// A cache of this test's own.
fn cache_for(test: &str) -> MediaCache {
    let name = format!("clipra-hdr-cache-{test}-{}", std::process::id());
    MediaCache::new(std::env::temp_dir().join(name))
}

#[test]
fn cached_pictures_have_the_colours_drawn() {
    let cache = cache_for("made");
    for name in ["pq", "hlg"] {
        let expected = golden(&format!("hdr/{name}.png")).expect("the golden");
        for (what, path) in cached_pictures(&cache, name) {
            assert_patches(&format!("{name} {what}"), &expected, &jpeg(&path), 16, 3.0);
        }
    }
    cache.clear().unwrap();
}

#[test]
fn pictures_of_an_older_clipra_are_made_again() {
    let cache = cache_for("old");
    let expected = golden("hdr/pq.png").expect("the golden");
    // Where 1.1.0 kept them.
    let old = [
        cache.root().join("thumbnails/pq.jpg"),
        cache.root().join("filmstrips/pq/0.jpg"),
        cache.root().join("stills/pq-0-160x96.jpg"),
    ];
    let grey = image::RgbImage::from_pixel(WIDTH, HEIGHT, image::Rgb([128; 3]));
    for path in &old {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        grey.save(path).unwrap();
    }
    // Where the UI looks for a picture to show meanwhile.
    assert_eq!(cache.old_thumbnail("pq"), old[0]);
    assert_eq!(cache.old_filmstrip_frame("pq", 0), old[1]);

    let made = cached_pictures(&cache, "pq");
    for ((what, path), old) in made.iter().zip(&old) {
        assert_patches(&format!("a new {what}"), &expected, &jpeg(path), 16, 3.0);
        assert!(!old.exists(), "the old {what} is still there");
    }
    // Made once: the same files again.
    let modified = |path: &Path| path.metadata().unwrap().modified().unwrap();
    let times = made.each_ref().map(|(_, path)| modified(path));
    assert_eq!(cached_pictures(&cache, "pq"), made);
    assert_eq!(made.each_ref().map(|(_, path)| modified(path)), times);
    cache.clear().unwrap();
}
