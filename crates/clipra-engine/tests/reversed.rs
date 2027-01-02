//! Reversed clips (#22) frame by frame (#229) and their sound, ported from the mobile
//! `ReversedFramesTest` and `ReversedSoundsTest`. Back to front, read from the media or from the
//! copy the preview plays, a reversed clip shows at each moment of its media the frame that shows
//! up to it: the last one that begins before it, where playing forwards shows the one that begins
//! there (#446). So it plays the frames of its part and no other, from the last to the first. A
//! source itself, asked for a time, shows the last frame at or before it whichever way it reads
//! (`expected_frame`); `video_time_us` asks it for the time that gives the frame due
//! (`due_backwards`). Read from the media, each frame is decoded about once, where seeking back for
//! every frame decoded half a group of pictures for each frame shown. Its sound plays back to
//! front, made for the preview and the export.
//!
//! Where the port differs: the desktop sources show the last frame at or before a time with no
//! tolerance (mobile allows half a project frame), so the expected frames are counted the same
//! way here; mobile starts a part with the frame after it; and scrubbing seeks, as the player
//! does, where mobile's frame source refills on its own.
//!
//! At 24 fps the moments of a clip hardly ever fall where one of the media's 60 frames a second
//! begins, so a frame either side of the right one shows as wrong; at 30 fps every one does, as in
//! most projects.
//!
//! `golden/frame-numbers.mp4` (from mobile) writes each frame's number in eight bars, the
//! highest bit on the left, light for 1 and dark for 0: 160x96, 60 fps, 3 s, H.264 High with
//! B-frames and a key frame every second, made with ffmpeg:
//!
//! ```text
//! ffmpeg -f lavfi -i "color=c=black:s=160x96:r=60:d=3,format=yuv420p,
//!     geq=lum='if(mod(floor(N/pow(2\,7-floor(X/20)))\,2)\,235\,16)':cb=128:cr=128" \
//!   -c:v libx264 -profile:v high -preset slow -crf 12 -g 60 -keyint_min 60 -sc_threshold 0 \
//!   -bf 2 -pix_fmt yuv420p -color_primaries smpte170m -color_trc smpte170m \
//!   -colorspace smpte170m -color_range tv -movflags +faststart -an frame-numbers.mp4
//! ```
//!
//! For pictures that show before a key picture (#377): `media/frame-numbers-leading.mp4` holds
//! the same pictures as HEVC from picture 58 on, two of which show before its first key picture,
//! and `media/frame-numbers-mpeg2.mkv` all of them as MPEG-2 in open groups of 30:
//!
//! ```text
//! ffmpeg -i frame-numbers.mp4 -c:v libx265 -preset fast -crf 12
//!   -x265-params open-gop=0:radl=2:keyint=60:min-keyint=60:scenecut=0:bframes=3:b-adapt=0
//!   -bitexact whole.mp4
//! ffmpeg -copyts -i whole.mp4 -c copy -bsf:v "noise=drop='lt(n,58)'"
//!   -output_ts_offset -0.966667 -avoid_negative_ts disabled -bitexact frame-numbers-leading.mp4
//! ffmpeg -i frame-numbers.mp4 -c:v mpeg2video -q:v 3 -g 30 -bf 2 -sc_threshold 1000000000
//!   -bitexact frame-numbers-mpeg2.mkv
//! ```

mod common;

use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use clipra_engine::audio_mix::PreviewMixer;
use clipra_engine::cache::MediaCache;
use clipra_engine::export::{ExportControl, ExportError, ExportRequest, export};
use clipra_engine::frame_builder::{clip_read, video_time_us};
use clipra_engine::import::{file_uri, inspect};
use clipra_engine::jobs::{Jobs, Priority};
use clipra_engine::render::project_render::{MediaResolver, ProjectRender};
use clipra_engine::render::{Picture, RenderClip, RenderLayer, RenderSource, RenderTimeline};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::reversed::{
    ReversedSounds, ReversedVideos, make_reversed_video, reverse_sound, wav_header,
};
use clipra_engine::sound_analysis::SoundAnalyzer;
use clipra_engine::sound_prep;
use clipra_engine::source::{Kept, Playback, VideoSource};
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_engine::{FrameInput, GpuFrame, TimelineCompositor, read_rgba};
use clipra_media::{AudioDecoder, Demuxer, MediaError, StreamKind, VideoDecoder, to_rgba};
use clipra_model::export::VideoCodec;
use clipra_model::shared;
use clipra_model::{
    Clip, ClipType, EditCommand, Format, FrameRate, FreezeFrame, Layer, MediaAsset, MediaKind,
    MediaRef, Project, Speed, TextSpec,
};
use common::*;

const WIDTH: u32 = 160;
const HEIGHT: u32 = 96;
const BAR: u32 = 20;
const FRAMES: usize = 180;
const DURATION_US: i64 = 3_000_000;
const WAIT: Duration = Duration::from_secs(30);

fn frame_numbers() -> PathBuf {
    media("frame-numbers.mp4")
}

/// A fresh folder of this test's own.
fn folder(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("reversed")
        .join(format!("{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The times of a file's video frames, in order.
fn frame_times(path: &Path) -> Vec<i64> {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut times = Vec::new();
    while let Some(packet) = demuxer.read().unwrap() {
        if packet.stream_index() == stream {
            times.push(demuxer.packet_time_us(&packet).unwrap());
        }
    }
    times.sort_unstable();
    times
}

/// The source times a timeline at `fps` asks for, playing the whole clip reversed.
fn reversed_playback(fps: i64) -> Vec<i64> {
    (0..DURATION_US * fps / 1_000_000)
        .map(|k| (DURATION_US - k * 1_000_000 / fps).clamp(0, DURATION_US - 1_000_000 / fps))
        .collect()
}

/// The frame a source shows for `source_us`: the last one at or before it.
fn expected_frame(times: &[i64], source_us: i64) -> i64 {
    times
        .iter()
        .copied()
        .rfind(|&t| t <= source_us)
        .unwrap_or(times[0])
}

/// The frame a reversed clip shows when it gets to `source_us`: the last one that begins before it.
/// One within half a millisecond of it begins there, as both are rounded.
fn due_backwards(times: &[i64], source_us: i64) -> i64 {
    times
        .iter()
        .copied()
        .rfind(|&t| t < source_us - 500)
        .unwrap_or(times[0])
}

fn backwards(gpu: &Gpu, path: &Path, start_us: i64, kept: Kept) -> VideoSource {
    VideoSource::open_as(
        path.to_path_buf(),
        Playback::Backwards(kept),
        start_us,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap()
}

/// The time of the frame `source` shows at `time_us`, once it is settled.
fn shown(source: &VideoSource, time_us: i64) -> i64 {
    assert!(source.wait_for(time_us, WAIT), "no frame at {time_us}");
    source.frame_at(time_us).unwrap().pts_us.unwrap()
}

#[test]
fn back_to_front_each_frame_is_decoded_once() {
    let Some(gpu) = gpu() else { return };
    let times = frame_times(&frame_numbers());
    assert_eq!(times.len(), FRAMES);
    let requests = reversed_playback(24);
    let kept = Kept {
        frame_side: WIDTH,
        budget_bytes: Kept::BUDGET_BYTES,
    };
    let reversed = backwards(gpu, &frame_numbers(), requests[0], kept);
    let seeking = VideoSource::open(
        frame_numbers(),
        requests[0],
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    for &source_us in &requests {
        // A source playing forwards seeks back for every earlier frame.
        seeking.seek(source_us);
        let expected = expected_frame(&times, source_us);
        assert_eq!(shown(&reversed, source_us), expected, "at {source_us} us");
        assert_eq!(
            shown(&seeking, source_us),
            expected,
            "seeking, at {source_us} us"
        );
    }
    let (decoded, sought) = (reversed.decoded_frames(), seeking.decoded_frames());
    println!(
        "back to front: {decoded} frames decoded for {} shown, seeking back: {sought}",
        requests.len()
    );
    // Three groups of 60 frames, each decoded once, and the frame after each stretch.
    assert!(decoded <= FRAMES as u64 + 6, "decoded {decoded}");
    // Seeking back for every frame decodes half a group for each of the 72 shown.
    assert!(
        sought > 8 * decoded,
        "seeking decoded {sought}, kept frames {decoded}"
    );
}

#[test]
fn few_slots_decode_a_group_in_passes() {
    let Some(gpu) = gpu() else { return };
    let times = frame_times(&frame_numbers());
    let slot_bytes = (WIDTH * HEIGHT * 4) as u64;
    let kept = Kept {
        frame_side: WIDTH,
        budget_bytes: 8 * slot_bytes,
    };
    let requests = reversed_playback(24);
    let reversed = backwards(gpu, &frame_numbers(), requests[0], kept);
    for &source_us in &requests {
        assert_eq!(
            shown(&reversed, source_us),
            expected_frame(&times, source_us),
            "at {source_us} us"
        );
    }
    assert_eq!(reversed.slots(), 8);
    // Each group of 60 in passes of 8 frames: about 60 * 60 / 16 decoded, not 60 * 30.
    let decoded = reversed.decoded_frames();
    println!("back to front in 8 slots: {decoded} frames decoded");
    assert!(
        (FRAMES as u64 + 1..=3 * 300).contains(&decoded),
        "decoded {decoded}"
    );
}

#[test]
fn scrubbing_both_ways_shows_each_times_frame() {
    let Some(gpu) = gpu() else { return };
    let times = frame_times(&frame_numbers());
    let slot_bytes = (WIDTH * HEIGHT * 4) as u64;
    let kept = Kept {
        frame_side: WIDTH,
        budget_bytes: 8 * slot_bytes,
    };
    let scrubbed = [
        2_500_000, 2_480_000, 2_700_000, 900_000, 1_010_000, 990_000, 0, 16_000, 2_966_000,
        1_999_000, 2_000_000, 1_400_000, 1_380_000, 1_420_000, 600_000,
    ];
    let reversed = backwards(gpu, &frame_numbers(), scrubbed[0], kept);
    let mut at = scrubbed[0];
    for source_us in scrubbed {
        // As the player scrubs: a seek unless the time is just before, the way it reads.
        if !(0..=1_000_000).contains(&(at - source_us)) {
            reversed.seek(source_us);
        }
        at = source_us;
        assert_eq!(
            shown(&reversed, source_us),
            expected_frame(&times, source_us),
            "at {source_us} us"
        );
    }
}

fn timeline_of(clip: RenderClip, fps: i32) -> RenderTimeline {
    RenderTimeline {
        width: WIDTH as i32,
        height: HEIGHT as i32,
        frame_rate: fps,
        duration_us: DURATION_US,
        background: 0xFF00_0000,
        blurred_fill: false,
        layers: vec![RenderLayer::new(vec![clip])],
    }
}

/// The number each frame of `timeline` shows, drawn in order by one compositor.
fn drawn_frames(gpu: &'static Gpu, timeline: &RenderTimeline) -> Vec<(i64, i64)> {
    let mut offscreen = Offscreen::new(gpu);
    let fps = timeline.frame_rate as i64;
    (0..DURATION_US * fps / 1_000_000)
        .map(|k| {
            let time_us = k * 1_000_000 / fps;
            (time_us, number(&offscreen.render(timeline, time_us), BAR))
        })
        .collect()
}

#[test]
fn the_compositor_draws_a_reversed_clips_frames() {
    let Some(gpu) = gpu() else { return };
    let times = frame_times(&frame_numbers());
    let clip = RenderClip {
        speed: Speed {
            reverse: true,
            ..Speed::default()
        },
        source_span_us: DURATION_US,
        ..RenderClip::new(
            "reversed",
            0,
            DURATION_US,
            RenderSource::Video {
                path: frame_numbers(),
                in_point_us: 0,
                duration_us: DURATION_US,
                has_audio: false,
            },
        )
    };
    // Read back to front from the media, as the export and the preview without a copy do.
    let read = clip_read(&clip, WIDTH).unwrap();
    assert!(matches!(read.playback, Playback::Backwards(_)), "{read:?}");
    let timeline = timeline_of(clip.clone(), 24);
    for (time_us, number) in drawn_frames(gpu, &timeline) {
        let frame = due_backwards(&times, clip.source_offset_at(time_us));
        let expected = times.iter().position(|&t| t == frame).unwrap() as i64;
        assert_eq!(number, expected, "at {time_us} us");
    }
}

/// The numbers that a clip of `path`'s first `pictures` draws played back to front, both at 60 a
/// second.
fn reversed_numbers(gpu: &'static Gpu, path: &Path, pictures: i64) -> Vec<i64> {
    let span_us = pictures * 1_000_000 / 60;
    let source = RenderSource::Video {
        path: path.to_path_buf(),
        in_point_us: 0,
        duration_us: DURATION_US,
        has_audio: false,
    };
    let clip = RenderClip {
        speed: Speed {
            reverse: true,
            ..Speed::default()
        },
        source_span_us: span_us,
        ..RenderClip::new("reversed", 0, span_us, source)
    };
    let timeline = timeline_of(clip, 60);
    let mut offscreen = Offscreen::new(gpu);
    // In the middle of each picture.
    (0..pictures)
        .map(|k| {
            let drawn = offscreen.render(&timeline, k * 1_000_000 / 60 + 8_000);
            number(&drawn, BAR)
        })
        .collect()
}

/// A good file can start with pictures that show before its first key picture. There is no group
/// before it to take them from, so reversed play keeps them (#377).
#[test]
fn a_reversed_clip_shows_the_pictures_before_the_first_key_picture() {
    let Some(gpu) = gpu() else { return };
    let leading = workspace().join("tests/media/frame-numbers-leading.mp4");
    let shown = reversed_numbers(gpu, &leading, 120);
    assert_eq!(shown, (58..178).rev().collect::<Vec<_>>());
}

/// The pictures that lead a later key picture come from the group before it, which has what they
/// refer to. In an open group FFmpeg drops them itself after a seek, so every group after the
/// first is marked as closed here.
#[test]
fn a_reversed_clip_takes_the_pictures_before_a_later_key_picture_from_the_group_before() {
    let Some(gpu) = gpu() else { return };
    let mut bytes = std::fs::read(workspace().join("tests/media/frame-numbers-mpeg2.mkv")).unwrap();
    // A group's header: its start code, 25 bits of time code and `closed_gop`.
    let groups: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == [0x00, 0x00, 0x01, 0xb8])
        .map(|(at, _)| at)
        .collect();
    assert!(groups.len() > 1, "{} groups", groups.len());
    for &at in &groups[1..] {
        bytes[at + 7] |= 0x40;
    }
    let dir = folder("closed");
    let path = dir.join("closed.mkv");
    std::fs::write(&path, bytes).unwrap();

    let shown = reversed_numbers(gpu, &path, 178);
    assert_eq!(shown, (0..178).rev().collect::<Vec<_>>());
    std::fs::remove_dir_all(&dir).ok();
}

fn reversed_clip(id: &str, r#type: ClipType, asset: &MediaAsset, from: i64, to: i64) -> Clip {
    Clip {
        speed: Speed {
            reverse: true,
            ..Speed::default()
        },
        source: Some(MediaRef::new(asset.id.clone(), from, to)),
        ..Clip::new(id, r#type, 0, to - from)
    }
}

fn project_of(assets: Vec<MediaAsset>, layers: Vec<Vec<Clip>>) -> Project {
    Project {
        format: Format {
            frame_rate: FrameRate::Fps30,
            ..Format::default()
        },
        media: assets,
        layers: layers
            .into_iter()
            .enumerate()
            .map(|(i, clips)| Layer {
                clips: shared(clips),
                ..Layer::new(format!("L{}", i + 1))
            })
            .collect(),
        ..Project::new("reversed", "Reversed")
    }
}

#[test]
fn the_preview_plays_the_copy_laid_out_back_to_front() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy");
    let video = dir.join("frame-numbers.mp4");
    std::fs::copy(frame_numbers(), &video).unwrap();
    let times = frame_times(&video);
    let cache = MediaCache::new(dir.join("cache"));
    let asset = inspect(&video).unwrap();
    let clip = reversed_clip("reversed", ClipType::Video, &asset, 0, DURATION_US);
    let project = project_of(vec![asset.clone()], vec![vec![clip.clone()]]);
    let preview = DesktopResolver::new(
        cache.clone(),
        dir.join("luts"),
        Purpose::Preview { proxies: true },
    );
    let copies = ReversedVideos::new(
        cache.clone(),
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    );
    assert!(copies.prepare(&project, &clip, &preview, &|_| false));
    let copy = cache.reversed_video(&asset.id, 0, DURATION_US);
    assert!(copy.is_file());
    // Every frame of the media, the first one at the out point.
    let copied = frame_times(&copy);
    assert!(
        copied.len().abs_diff(FRAMES) <= 1,
        "{} frames",
        copied.len()
    );
    assert_eq!(copied[0], 0);

    let played = ProjectRender::timeline_with(&project, &preview, WIDTH as i32, HEIGHT as i32, 30)
        .layers
        .remove(0)
        .clips
        .remove(0);
    assert_eq!(played.reversed_video_path.as_ref(), Some(&copy));
    let read = clip_read(&played, WIDTH).unwrap();
    assert_eq!(read.path, copy);
    assert_eq!(
        read.playback,
        Playback::Mirrored {
            mirror_us: DURATION_US
        }
    );
    let export = DesktopResolver::new(cache.clone(), dir.join("luts"), Purpose::Export);
    let exported = ProjectRender::timeline_with(&project, &export, WIDTH as i32, HEIGHT as i32, 30);
    assert_eq!(exported.layers[0].clips[0].reversed_video_path, None);

    // The copy is encoded once more, each frame at its own time: the same frames, also where a
    // moment falls on one of them. The media itself goes first, so that the frames can only come
    // from the copy.
    std::fs::remove_file(&video).unwrap();
    let timeline = timeline_of(played.clone(), 30);
    let shown = drawn_frames(gpu, &timeline);
    let expected_at = |time_us| {
        let frame = due_backwards(&times, played.source_offset_at(time_us));
        times.iter().position(|&t| t == frame).unwrap() as i64
    };
    let off = shown.iter().filter(|(t, n)| *n != expected_at(*t)).count();
    println!("from the copy: {off} of {} frames off", shown.len());
    for (time_us, number) in shown {
        assert_eq!(number, expected_at(time_us), "at {time_us} us");
    }
    drop(copies);
    std::fs::remove_dir_all(&dir).ok();
}

/// A part of `frame-numbers.mp4` played back to front, and the numbers its frames have to show.
struct Part {
    from_us: i64,
    to_us: i64,
    rate: f64,
    fps: i32,
    due: Vec<i64>,
}

/// None starts at 0: a black picture reads as number 0.
fn parts() -> Vec<Part> {
    let part = |from_us, to_us, rate, fps, due: Vec<i64>| Part {
        from_us,
        to_us,
        rate,
        fps,
        due,
    };
    let back = |from: i64, to: i64| (from..=to).rev();
    vec![
        part(500_000, 1_500_000, 1.0, 60, back(30, 89).collect()),
        part(
            500_000,
            1_500_000,
            1.0,
            30,
            back(30, 89).step_by(2).collect(),
        ),
        // To the end of the file.
        part(2_000_000, 3_000_000, 1.0, 60, back(120, 179).collect()),
        // Every other moment lies between two pictures.
        part(
            500_000,
            1_500_000,
            0.5,
            60,
            back(30, 89).flat_map(|n| [n, n]).collect(),
        ),
        // One picture and two, longer by as much as rounding can leave.
        part(1_000_000, 1_016_669, 1.0, 60, vec![60, 60]),
        part(1_000_000, 1_033_334, 1.0, 30, vec![61, 60]),
        // Cut between two pictures.
        part(508_000, 1_492_000, 1.0, 60, back(30, 89).collect()),
        part(
            508_000,
            1_492_000,
            1.0,
            30,
            back(30, 89).step_by(2).collect(),
        ),
        part(1_000_000, 1_060_000, 1.0, 60, back(60, 63).collect()),
    ]
}

impl Part {
    /// The clip that plays it, read from the original and from the copy, which goes into `dir`.
    fn both_ways(&self, gpu: &Gpu, dir: &Path) -> [(String, RenderClip); 2] {
        let span_us = self.to_us - self.from_us;
        let original = RenderClip {
            speed: Speed {
                reverse: true,
                rate: self.rate,
                ..Speed::default()
            },
            source_span_us: span_us,
            ..RenderClip::new(
                "reversed",
                0,
                (span_us as f64 / self.rate).round() as i64,
                RenderSource::Video {
                    path: frame_numbers(),
                    in_point_us: self.from_us,
                    duration_us: DURATION_US,
                    has_audio: false,
                },
            )
        };
        let out = dir.join(format!("{}-{}.mp4", self.from_us, self.to_us));
        copy_of(gpu, &frame_numbers(), (self.from_us, self.to_us), &out);
        let copy = RenderClip {
            reversed_video_path: Some(out),
            ..original.clone()
        };
        let Self {
            from_us,
            to_us,
            rate,
            fps,
            ..
        } = self;
        let name = format!("{from_us} to {to_us} at {rate}x and {fps} fps");
        [
            (format!("{name}, the original"), original),
            (format!("{name}, the copy"), copy),
        ]
    }

    /// The time on the timeline of each frame of the project.
    fn times(&self) -> impl Iterator<Item = i64> {
        let fps = i64::from(self.fps);
        (0..self.due.len() as i64).map(move |k| k * 1_000_000 / fps)
    }
}

/// Makes the copy of `part` of `source` at `out`.
fn copy_of(gpu: &Gpu, source: &Path, part: (i64, i64), out: &Path) {
    make_reversed_video(
        &gpu.shared,
        gpu.hw.as_ref(),
        &gpu.importer,
        source,
        part,
        inspect(source).unwrap().duration_us,
        out,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
}

/// A reversed clip begins with the last picture of its part, not with the one after it, and ends
/// with its first (#446), read from the original, as the export does, and from the preview's copy.
#[test]
fn a_reversed_clip_shows_its_part_back_to_front() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("part");
    let mut wrong = Vec::new();
    for part in parts() {
        for (name, clip) in part.both_ways(gpu, &dir) {
            let timeline = RenderTimeline {
                duration_us: clip.duration_us,
                ..timeline_of(clip, part.fps)
            };
            let mut offscreen = Offscreen::new(gpu);
            let shown: Vec<i64> = part
                .times()
                .map(|time_us| number(&offscreen.render(&timeline, time_us), BAR))
                .collect();
            if shown != part.due {
                wrong.push(format!("{name}: {shown:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Stabilization and person masks go by the time a picture comes with. The copy's can be a little
/// after the picture's beginning, as its file rounds them, but never before it, where the picture
/// before has its mask.
#[test]
fn a_reversed_clips_pictures_come_with_their_own_times() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("own-times");
    let times = frame_times(&frame_numbers());
    let mut wrong = Vec::new();
    for part in parts() {
        for (name, clip) in part.both_ways(gpu, &dir) {
            let read = clip_read(&clip, WIDTH).unwrap();
            let asked: Vec<i64> = part
                .times()
                .map(|time_us| video_time_us(&clip, time_us).unwrap())
                .collect();
            let source = VideoSource::open_read(
                &read,
                asked[0],
                gpu.shared.clone(),
                gpu.hw.clone(),
                gpu.importer.clone(),
            )
            .unwrap();
            for (&asked_us, &due) in asked.iter().zip(&part.due) {
                let begins_us = times[due as usize];
                let time_us = shown(&source, asked_us);
                if !(begins_us..=begins_us + 200).contains(&time_us) {
                    wrong.push(format!(
                        "{name}, asked for {asked_us}: {time_us}, picture {due} begins at {begins_us}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A slide show has a picture every 8 s, and says it has 60 a second: its copy holds each picture
/// once, for as long as the slide show does.
#[test]
fn a_copy_holds_each_picture_once_where_it_begins() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("slides");
    let out = dir.join("copy.mp4");
    let slides = workspace().join("tests/media/slides.mkv");
    copy_of(gpu, &slides, (4_000_000, 36_000_000), &out);
    let times = frame_times(&out);
    // The picture at the out point, then those from 32 s back to the one that shows at 4 s.
    let due = [0, 4_000_000, 12_000_000, 20_000_000, 28_000_000, 36_000_000];
    assert_eq!(times.len(), due.len(), "{times:?}");
    for (time_us, due_us) in times.iter().zip(due) {
        assert!((due_us - 100..=due_us).contains(time_us), "{times:?}");
    }
    // Played, each stands as long as it does in the slide show: one after another, then by jumps.
    let played = [
        (35_999_000, 32_000_000),
        (32_000_000, 32_000_000),
        (31_999_000, 24_000_000),
        (4_000_000, 0),
    ];
    let jumped = [
        (20_000_000, 16_000_000),
        (33_000_000, 32_000_000),
        (5_000_000, 0),
    ];
    let read = Playback::Mirrored {
        mirror_us: 36_000_000,
    };
    let source = VideoSource::open_as(
        out,
        read,
        played[0].0,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    )
    .unwrap();
    let assert_shown = |asked_us: i64, begins_us: i64| {
        let time_us = shown(&source, asked_us);
        assert!(
            (begins_us..=begins_us + 100).contains(&time_us),
            "asked for {asked_us}: {time_us}"
        );
    };
    for (asked_us, begins_us) in played {
        assert_shown(asked_us, begins_us);
    }
    for (asked_us, begins_us) in jumped {
        source.seek(asked_us);
        assert_shown(asked_us, begins_us);
    }
    // Windows keeps a file that is open.
    drop(source);
    std::fs::remove_dir_all(&dir).ok();
}

/// The still of a reversed clip holds the picture at the playhead, which is the one the clip goes on
/// with after it (#446).
#[test]
fn a_freeze_frame_of_a_reversed_clip_holds_the_picture_at_the_playhead() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("freeze");
    let asset = inspect(&frame_numbers()).unwrap();
    let media = DesktopResolver::new(
        MediaCache::new(dir.join("cache")),
        dir.join("luts"),
        Purpose::Export,
    );
    let shown = |project: &Project, times: &[i64]| -> Vec<i64> {
        let timeline =
            ProjectRender::timeline_with(project, &media, WIDTH as i32, HEIGHT as i32, 30);
        let mut offscreen = Offscreen::new(gpu);
        times
            .iter()
            .map(|&time_us| number(&offscreen.render(&timeline, time_us), BAR))
            .collect()
    };
    let clip = reversed_clip("clip", ClipType::Video, &asset, 500_000, 1_500_000);
    let project = project_of(vec![asset], vec![vec![clip]]);
    // Where picture 66 begins in the media, and in the middle of picture 65.
    for at_us in [400_000, 408_000] {
        assert_eq!(shown(&project, &[at_us]), [65], "at {at_us} us");
        let freeze = FreezeFrame::new("clip", at_us);
        let still_us = freeze.duration_us;
        let frozen = freeze.apply(&project).unwrap();
        // The still's first and last moment, and the first one after it.
        let times = [at_us, at_us + still_us - 1, at_us + still_us];
        assert_eq!(shown(&frozen, &times), [65, 65, 65], "frozen at {at_us} us");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// #464: in the file's last tenth of a second too, the still is the picture that the clip shows at
/// that moment when it isn't frozen, whichever way it plays.
#[test]
fn a_freeze_frame_at_the_files_end_holds_the_picture_the_clip_shows_there() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("freeze-end");
    let asset = inspect(&frame_numbers()).unwrap();
    let media = DesktopResolver::new(
        MediaCache::new(dir.join("cache")),
        dir.join("luts"),
        Purpose::Export,
    );
    let shown = |project: &Project, time_us: i64| -> i64 {
        let timeline = ProjectRender::timeline_with(
            project,
            &media,
            WIDTH as i32,
            HEIGHT as i32,
            project.format.frame_rate.fps(),
        );
        number(&Offscreen::new(gpu).render(&timeline, time_us), BAR)
    };
    let mut wrong = Vec::new();
    // A tenth of a second of the file, played for as long as the speed makes it.
    for (rate, duration_us, frame_rate) in [
        (0.25, 400_000, FrameRate::Fps24),
        (0.1, 1_000_000, FrameRate::Fps30),
    ] {
        for reverse in [true, false] {
            let clip = Clip {
                speed: Speed {
                    rate,
                    reverse,
                    ..Speed::default()
                },
                source: Some(MediaRef::new(
                    asset.id.clone(),
                    DURATION_US - 100_000,
                    DURATION_US,
                )),
                ..Clip::new("clip", ClipType::Video, 0, duration_us)
            };
            let mut project = project_of(vec![asset.clone()], vec![vec![clip]]);
            project.format.frame_rate = frame_rate;
            // Frames 2 to 6 of the project, counted from where the clip shows the file's end.
            for frame in 2..=6 {
                let from_end_us =
                    (f64::from(frame) * 1e6 / f64::from(frame_rate.fps())).round() as i64;
                let at_us = if reverse {
                    from_end_us
                } else {
                    duration_us - from_end_us
                };
                let playing = shown(&project, at_us);
                let frozen = FreezeFrame::new("clip", at_us).apply(&project).unwrap();
                let still = shown(&frozen, at_us);
                if still != playing {
                    wrong.push(format!(
                        "{rate}x, reverse {reverse}, at {at_us} us: {playing} plays, {still} holds"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    std::fs::remove_dir_all(&dir).ok();
}

const RATE: usize = 48_000;
const FROM_US: i64 = 250_000;
const TO_US: i64 = 750_000;

fn ramp_at(frame: usize) -> i32 {
    (frame % 20_000) as i32 - 10_000
}

/// A second of stereo 16-bit sound: a ramp on the left, the same upside down on the right.
fn ramp(dir: &Path) -> MediaAsset {
    let file = dir.join("ramp.wav");
    let mut bytes = wav_header(RATE as u32, 2, RATE).to_vec();
    for i in 0..RATE {
        bytes.extend_from_slice(&(ramp_at(i) as i16).to_le_bytes());
        bytes.extend_from_slice(&(-ramp_at(i) as i16).to_le_bytes());
    }
    std::fs::write(&file, bytes).unwrap();
    MediaAsset {
        duration_us: 1_000_000,
        has_audio: true,
        ..MediaAsset::new("ramp", file_uri(&file), MediaKind::Audio)
    }
}

/// The channel count and the samples of a 16-bit PCM WAV with a 44-byte header.
fn read_wav(file: &Path) -> (u16, Vec<i16>) {
    let bytes = std::fs::read(file).unwrap();
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let samples = bytes[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    (channels, samples)
}

#[test]
fn a_reversed_clip_plays_its_stretch_back_to_front_in_stereo() {
    let dir = folder("ramp");
    let cache = MediaCache::new(dir.join("cache"));
    let asset = ramp(&dir);
    let clip = Clip {
        duration_us: 500_000,
        ..reversed_clip("clip", ClipType::Audio, &asset, FROM_US, TO_US)
    };
    let project = project_of(vec![asset.clone()], vec![vec![clip.clone()]]);

    assert!(ReversedSounds::prepare(&project, &clip, &cache));

    let file = cache.reversed_sound(&asset.id, FROM_US, TO_US);
    let (channels, samples) = read_wav(&file);
    assert_eq!(channels, 2);
    let frames = samples.len() / 2;
    assert!(frames.abs_diff(24_000) <= 1, "{frames} frames");
    // The first frame is the stretch's last one, give or take the decoder's rounding.
    let last = TO_US as usize * RATE / 1_000_000 - 1;
    let start = (last - 2..=last + 2)
        .find(|&f| ramp_at(f) == samples[0] as i32)
        .expect("the stretch's last frame first");
    for k in 0..frames {
        assert_eq!(samples[2 * k] as i32, ramp_at(start - k), "left {k}");
        assert_eq!(samples[2 * k + 1] as i32, -ramp_at(start - k), "right {k}");
    }

    // The render plays it, in the preview and the export.
    let media = DesktopResolver::new(cache.clone(), dir.join("luts"), Purpose::Export);
    assert_eq!(
        media.reversed_sound(&asset, None, FROM_US, TO_US),
        Some(file.clone())
    );
    let timeline = ProjectRender::timeline_with(&project, &media, 64, 64, 30);
    let played = &timeline.layers[0].clips[0];
    assert_eq!(played.reversed_sound_path.as_ref(), Some(&file));
    // The mixer plays it from the clip's last moment back.
    let mut mixer = PreviewMixer::for_export(Arc::new(timeline.clone()), 0);
    let mixed = mixer.mix(RATE / 4);
    for k in 0..RATE / 4 {
        let left = (mixed[2 * k] * 32768.0).round() as i32;
        assert_eq!(left, ramp_at(start - k), "mixed left {k}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A sound track that ends before the picture: the reversed clip is silent until it starts.
#[test]
fn a_stretch_past_the_sound_starts_with_silence() {
    let dir = folder("past");
    let cache = MediaCache::new(dir.join("cache"));
    let asset = MediaAsset {
        duration_us: 1_500_000,
        ..ramp(&dir)
    };
    let clip = reversed_clip("clip", ClipType::Audio, &asset, 500_000, 1_500_000);
    let project = project_of(vec![asset.clone()], vec![vec![clip.clone()]]);

    assert!(ReversedSounds::prepare(&project, &clip, &cache));

    let (_, samples) = read_wav(&cache.reversed_sound(&asset.id, 500_000, 1_500_000));
    let frames = samples.len() / 2;
    assert!(frames.abs_diff(RATE) <= 1, "{frames} frames");
    // The half second past the sound's end, then the sound's second half, backwards.
    let silent = (0..frames).find(|&f| samples[2 * f] != 0).unwrap();
    assert!(silent.abs_diff(RATE / 2) <= 2, "silent for {silent} frames");
    let start = (RATE - 3..RATE)
        .find(|&f| ramp_at(f) == samples[2 * silent] as i32)
        .unwrap();
    for k in 0..frames - silent {
        assert_eq!(
            samples[2 * (silent + k)] as i32,
            ramp_at(start - k),
            "left {k}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A clip from inside its file ends with the first sound of its stretch, not with silence: right
/// after a seek an AAC or MP3 decoder gives nothing, or only a part (#303).
#[test]
fn a_stretch_from_inside_ends_with_its_first_sound() {
    let dir = folder("inside");
    let out = dir.join("reversed.wav");
    for name in ["tone-late.mp4", "tone-32k.mp3"] {
        let file = media("../media").join(name);
        for from_us in (0..10).map(|i| 400_000 + i * 7_000) {
            assert!(reverse_sound(&file, from_us, from_us + 300_000, &out).unwrap());
            let (_, samples) = read_wav(&out);
            let last_5_ms = &samples[samples.len() - 480..];
            let peak = last_5_ms.iter().map(|s| s.unsigned_abs()).max().unwrap();
            // The tone's is 0.3 of full scale.
            assert!(peak > 8_000, "{name} from {from_us}: ends at {peak}");
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A reversed MP3 ends with the file's first sound, not with the encoder's padding (#305).
#[test]
fn a_reversed_mp3_ends_with_its_first_sound() {
    let dir = folder("mp3");
    let out = dir.join("reversed.wav");
    let file = media("../media").join("tone-32k.mp3");
    assert!(reverse_sound(&file, 0, 300_000, &out).unwrap());
    let (_, samples) = read_wav(&out);
    let last_5_ms = &samples[samples.len() - 480..];
    let peak = last_5_ms.iter().map(|s| s.unsigned_abs()).max().unwrap();
    // The tone's is 0.3 of full scale.
    assert!(peak > 8_000, "ends at {peak}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A project with one reversed clip of `asset`'s sound, from `FROM_US` to `TO_US`.
fn one_reversed_sound(r#type: ClipType, asset: &MediaAsset) -> Arc<Project> {
    let clip = reversed_clip("clip", r#type, asset, FROM_US, TO_US);
    Arc::new(project_of(vec![asset.clone()], vec![vec![clip]]))
}

/// Asks for `project`'s reversed sounds as an edit does, and makes them. Returns how many
/// were queued; `meanwhile` runs while they wait for the only worker.
fn ask_for_sounds(project: &Arc<Project>, cache: &MediaCache, meanwhile: impl FnOnce()) -> usize {
    let jobs = Jobs::new(1);
    let (hold, held) = mpsc::channel::<()>();
    jobs.add("hold", Priority::Now, move || {
        held.recv().ok();
    });
    ReversedSounds::request_all(&jobs, project, cache);
    let queued = jobs.pending() - 1;
    meanwhile();
    hold.send(()).unwrap();
    jobs.wait_idle();
    queued
}

/// The ramp's asset while its file is elsewhere.
fn missing(asset: &MediaAsset, dir: &Path) -> MediaAsset {
    MediaAsset {
        uri: file_uri(&dir.join("gone.wav")),
        ..asset.clone()
    }
}

#[test]
fn a_missing_reversed_sound_is_not_asked_for() {
    let dir = folder("missing");
    let cache = MediaCache::new(dir.join("cache"));
    let asset = missing(&ramp(&dir), &dir);
    let project = one_reversed_sound(ClipType::Audio, &asset);
    assert_eq!(ask_for_sounds(&project, &cache, || {}), 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_missing_reversed_sound_is_made_after_a_relink() {
    let dir = folder("relinked");
    let cache = MediaCache::new(dir.join("cache"));
    let asset = ramp(&dir);
    let project = one_reversed_sound(ClipType::Audio, &missing(&asset, &dir));
    ask_for_sounds(&project, &cache, || {});

    // Found again, under the same id.
    let project = one_reversed_sound(ClipType::Audio, &asset);
    ask_for_sounds(&project, &cache, || {});
    assert!(cache.reversed_sound(&asset.id, FROM_US, TO_US).is_file());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_file_without_sound_is_read_again_only_from_another_place() {
    let dir = folder("silent");
    let cache = MediaCache::new(dir.join("cache"));
    // It says it has sound, and has none.
    let video = |name: &str| {
        let file = dir.join(name);
        std::fs::copy(frame_numbers(), &file).unwrap();
        MediaAsset {
            duration_us: DURATION_US,
            has_audio: true,
            ..MediaAsset::new("silent", file_uri(&file), MediaKind::Video)
        }
    };
    let project = one_reversed_sound(ClipType::Video, &video("silent.mp4"));
    assert_eq!(ask_for_sounds(&project, &cache, || {}), 1);
    assert_eq!(ask_for_sounds(&project, &cache, || {}), 0);

    let project = one_reversed_sound(ClipType::Video, &video("moved.mp4"));
    assert_eq!(ask_for_sounds(&project, &cache, || {}), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_reversed_sound_gone_before_it_is_read_is_made_once_it_is_back() {
    let dir = folder("unplugged");
    let cache = MediaCache::new(dir.join("cache"));
    let asset = ramp(&dir);
    let project = one_reversed_sound(ClipType::Audio, &asset);
    let file = dir.join("ramp.wav");
    ask_for_sounds(&project, &cache, || std::fs::remove_file(&file).unwrap());
    assert!(!cache.reversed_sound(&asset.id, FROM_US, TO_US).is_file());

    ramp(&dir);
    ask_for_sounds(&project, &cache, || {});
    assert!(cache.reversed_sound(&asset.id, FROM_US, TO_US).is_file());
    std::fs::remove_dir_all(&dir).ok();
}

/// The media read from one place, there or not, as by a copy queued while the file was there.
struct ReadFrom(PathBuf);

impl MediaResolver for ReadFrom {
    fn source(&self, _: &MediaAsset) -> Option<PathBuf> {
        Some(self.0.clone())
    }

    fn image(&self, _: &MediaAsset) -> Option<Picture> {
        None
    }

    fn text(&self, _: &Arc<TextSpec>, _: bool, _: i32, _: i32) -> Option<Picture> {
        None
    }
}

/// A project with one reversed clip of all of `frame-numbers.mp4`, where its copy goes, and
/// what makes it.
fn one_reversed_video(gpu: &Gpu, dir: &Path) -> (Project, PathBuf, ReversedVideos) {
    let cache = MediaCache::new(dir.join("cache"));
    let asset = inspect(&frame_numbers()).unwrap();
    let clip = reversed_clip("clip", ClipType::Video, &asset, 0, DURATION_US);
    let copy = cache.reversed_video(&asset.id, 0, DURATION_US);
    let copies = ReversedVideos::new(
        cache,
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    );
    (project_of(vec![asset], vec![vec![clip]]), copy, copies)
}

/// Asks for `project`'s copy, read from `file`, as an edit does, and waits for it; `meanwhile`
/// runs while it is being made.
fn ask_for_copy(
    copies: &ReversedVideos,
    project: &Project,
    file: &Path,
    mut meanwhile: impl FnMut(),
) {
    copies.request_all(project, &ReadFrom(file.to_path_buf()), &|_| false);
    let asked = Instant::now();
    while copies.pending() > 0 {
        meanwhile();
        assert!(asked.elapsed() < WAIT, "the copy never ended");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_copy_whose_file_was_gone_when_read_is_made_once_it_is_back() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-gone");
    let (project, copy, copies) = one_reversed_video(gpu, &dir);
    let video = dir.join("video.mp4");
    ask_for_copy(&copies, &project, &video, || {});
    assert!(!copy.is_file());

    std::fs::copy(frame_numbers(), &video).unwrap();
    ask_for_copy(&copies, &project, &video, || {});
    assert!(copy.is_file());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_file_that_cant_be_read_is_not_read_again_for_a_copy() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-unread");
    let (project, copy, copies) = one_reversed_video(gpu, &dir);
    let video = dir.join("video.mp4");
    std::fs::write(&video, "no video").unwrap();
    ask_for_copy(&copies, &project, &video, || {});
    assert!(!copy.is_file());

    // A good video in the same place would be copied, were it read.
    std::fs::copy(frame_numbers(), &video).unwrap();
    ask_for_copy(&copies, &project, &video, || {});
    assert!(!copy.is_file());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_copy_that_failed_is_made_from_a_file_in_another_place() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-moved");
    let (project, copy, copies) = one_reversed_video(gpu, &dir);
    let video = dir.join("video.mp4");
    std::fs::write(&video, "no video").unwrap();
    ask_for_copy(&copies, &project, &video, || {});
    assert!(!copy.is_file());

    let moved = dir.join("moved.mp4");
    std::fs::copy(frame_numbers(), &moved).unwrap();
    ask_for_copy(&copies, &project, &moved, || {});
    assert!(copy.is_file());
    std::fs::remove_dir_all(&dir).ok();
}

/// Once no copy is pending the next one can be asked for: the job of the last one must not take
/// the request with it as it ends (#429).
#[test]
fn a_copy_can_be_asked_for_as_soon_as_none_is_pending() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-again");
    let (project, _, copies) = one_reversed_video(gpu, &dir);
    // No videos, each in another place, so each is tried once.
    let files: Vec<PathBuf> = (0..500).map(|i| dir.join(format!("{i}.mp4"))).collect();
    for file in &files {
        std::fs::write(file, "no video").unwrap();
    }
    let ask = |file: &Path| copies.request_all(&project, &ReadFrom(file.to_path_buf()), &|_| false);
    for (i, file) in files.iter().enumerate() {
        ask(file);
        let asked = Instant::now();
        while copies.pending() > 0 {
            assert!(asked.elapsed() < WAIT, "copy {i} never ended");
            std::hint::spin_loop();
        }
    }
    for (i, file) in files.iter().enumerate() {
        ask(file);
        assert_eq!(copies.pending(), 0, "file {i} was not tried");
    }
    std::fs::remove_dir_all(&dir).ok();
}

// Not on Windows, which doesn't delete a file that FFmpeg holds open.
#[cfg(not(windows))]
#[test]
fn a_copy_whose_file_went_while_it_was_made_is_made_once_it_is_back() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-pulled");
    let (project, copy, copies) = one_reversed_video(gpu, &dir);
    let video = dir.join("video.mp4");
    std::fs::copy(frame_numbers(), &video).unwrap();

    // The whole folder goes while the copy is made: the file, and where the copy would be kept.
    let mut gone = false;
    ask_for_copy(&copies, &project, &video, || {
        if !gone && copies.making().values().any(|&done| done > 0.0) {
            std::fs::remove_dir_all(&dir).unwrap();
            gone = true;
        }
    });
    assert!(gone, "the copy ended before its file could go");
    assert!(!copy.is_file());

    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(frame_numbers(), &video).unwrap();
    ask_for_copy(&copies, &project, &video, || {});
    assert!(copy.is_file());
    std::fs::remove_dir_all(&dir).ok();
}

/// 1.1.0's copies hold the picture squeezed, where Vulkan Video decoded it (#422): one in the
/// cache is not played, and goes once the new copy is made.
#[test]
fn a_copy_of_1_1_0_is_not_played_and_goes_once_the_new_one_is_made() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-old");
    let (project, copy, copies) = one_reversed_video(gpu, &dir);
    // Where 1.1.0 kept the copy.
    let old = dir
        .join("cache/reversed")
        .join(format!("{}-0-{DURATION_US}.mp4", project.media[0].id));
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "1.1.0's copy").unwrap();
    let preview = DesktopResolver::new(
        MediaCache::new(dir.join("cache")),
        dir.join("luts"),
        Purpose::Preview { proxies: true },
    );
    assert_eq!(
        preview.reversed_video(&project.media[0], 0, DURATION_US),
        None
    );

    ask_for_copy(&copies, &project, &frame_numbers(), || {});
    assert!(copy.is_file());
    assert!(!old.exists(), "{} is still there", old.display());
    assert_eq!(
        preview.reversed_video(&project.media[0], 0, DURATION_US),
        Some(copy)
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Two Clipra windows can make one copy at once (#308): here the second is made while the first
/// is being made.
#[test]
fn a_copy_made_while_another_is_made_leaves_both_whole() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("copy-twice");
    let out = dir.join("copy.mp4");
    let stop = AtomicBool::new(false);
    // Half a second of the media: 30 frames, and the one at its out point.
    let make = |progress: &mut dyn FnMut(f32)| {
        make_reversed_video(
            &gpu.shared,
            gpu.hw.as_ref(),
            &gpu.importer,
            &frame_numbers(),
            (0, 500_000),
            DURATION_US,
            &out,
            &stop,
            progress,
        )
    };
    let mut second = None;
    make(&mut |_| {
        second.get_or_insert_with(|| make(&mut |_| {}).map(drop));
    })
    .unwrap();
    second.expect("progress").unwrap();
    assert_eq!(frame_times(&out).len(), 31);
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["copy.mp4"]);
    std::fs::remove_dir_all(&dir).ok();
}

fn export_project(
    gpu: &Gpu,
    project: &Project,
    cache: &MediaCache,
    dir: &Path,
    (width, height): (i32, i32),
) -> Option<PathBuf> {
    // As the export runs it: the sound made ready first, then the original media.
    let voices = VoiceCleaner::new(
        cache.clone(),
        clipra_ml::ModelStore::new(dir.join("models")),
    );
    let analyzer = SoundAnalyzer::new(cache.clone());
    let drawn = sound_prep::prepare(project, &voices, &analyzer, cache, &|| false).unwrap();
    let media = DesktopResolver::new(cache.clone(), dir.join("luts"), Purpose::Export);
    let timeline = ProjectRender::timeline_with(&drawn, &media, width, height, 30);
    let out = dir.join("export.mp4");
    let request = ExportRequest {
        timeline: Arc::new(timeline),
        codec: VideoCodec::H264,
        bitrate: 4_000_000,
        fps: 30,
        out: out.clone(),
        extras: Default::default(),
        project: None,
        cover_us: 0,
    };
    match export(
        &gpu.shared,
        gpu.hw.as_ref(),
        &gpu.importer,
        &mut TimelineCompositor::new(width.max(height) as u32),
        &request,
        &ExportControl::default(),
        &mut |_| {},
    ) {
        Ok(result) => {
            println!("exported with {}", result.encoder);
            Some(out)
        }
        Err(ExportError::Media(e)) => {
            eprintln!("no H.264 encoder here: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn a_reversed_video_exports_with_its_sound() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("sound");
    let cache = MediaCache::new(dir.join("cache"));
    let asset = inspect(&media("spike/red.mp4")).unwrap();
    assert!(asset.has_audio);
    let clip = reversed_clip("clip", ClipType::Video, &asset, 1_000_000, 3_000_000);
    let project = project_of(vec![asset.clone()], vec![vec![clip]]);
    let Some(out) = export_project(gpu, &project, &cache, &dir, (320, 180)) else {
        return;
    };
    let demuxer = Demuxer::open(&out).unwrap();
    assert!(demuxer.best_stream(StreamKind::Audio).is_some());
    assert!(
        cache
            .reversed_sound(&asset.id, 1_000_000, 3_000_000)
            .is_file()
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Three seconds of stereo 440 Hz, rising from quiet to loud.
fn swell(dir: &Path) -> MediaAsset {
    let file = dir.join("swell.wav");
    let frames = 3 * RATE;
    let mut bytes = wav_header(RATE as u32, 2, frames).to_vec();
    for i in 0..frames {
        let t = i as f32 / RATE as f32;
        let value = (2.0 * PI * 440.0 * t).sin() * (0.05 + 0.25 * t);
        let sample = (value * 32767.0) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(&file, bytes).unwrap();
    MediaAsset {
        duration_us: DURATION_US,
        has_audio: true,
        ..MediaAsset::new("swell", file_uri(&file), MediaKind::Audio)
    }
}

/// The loudness of each tenth of a second of `path`'s sound.
fn levels(path: &Path) -> Vec<f32> {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
    let mut decoder = AudioDecoder::new(&demuxer, stream).unwrap();
    let mut samples = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p)).unwrap(),
                Some(_) => continue,
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(chunk)) => samples.extend(chunk.samples),
            Ok(None) => {}
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    samples
        .chunks(RATE / 10 * 2)
        .map(|block| (block.iter().map(|s| s * s).sum::<f32>() / block.len() as f32).sqrt())
        .collect()
}

/// The frame number of every frame of `path`, decoded in software.
fn exported_numbers(path: &Path, bar: u32) -> Vec<(i64, i64)> {
    let mut demuxer = Demuxer::open(path).unwrap();
    let stream = demuxer.best_stream(StreamKind::Video).unwrap();
    let mut decoder = VideoDecoder::new(&demuxer, stream, None).unwrap();
    let mut numbers = Vec::new();
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read().unwrap() {
                Some(p) if p.stream_index() == stream => decoder.send(Some(&p)).unwrap(),
                Some(_) => continue,
                None => {
                    decoder.send(None).unwrap();
                    eof = true;
                }
            }
        }
        match decoder.receive() {
            Ok(Some(frame)) => {
                let (w, h) = (frame.width() as u32, frame.height() as u32);
                let rgba = to_rgba(&frame, w, h).unwrap();
                let image = Image {
                    width: w,
                    height: h,
                    data: rgba.pixels,
                };
                numbers.push((frame.pts_us().unwrap(), number(&image, bar)));
            }
            Ok(None) => {}
            Err(MediaError::Eof) => break,
            Err(e) => panic!("{e}"),
        }
    }
    numbers
}

/// A reversed clip end to end: its frames back to front in the preview, read from the media
/// until its copy is made and from the copy then, and in the export, with its sound reversed.
#[test]
fn a_reversed_clip_plays_and_exports_back_to_front_with_its_sound() {
    let Some(gpu) = gpu() else { return };
    let dir = folder("end-to-end");
    let cache = MediaCache::new(dir.join("cache"));
    let video = inspect(&frame_numbers()).unwrap();
    let sound = swell(&dir);
    // From 0.5 s to 2.5 s of the video and of the sound, both reversed.
    let (from, to) = (500_000, 2_500_000);
    let picture = reversed_clip("picture", ClipType::Video, &video, from, to);
    let voice = reversed_clip("sound", ClipType::Audio, &sound, from, to);
    let project = project_of(
        vec![video.clone(), sound.clone()],
        vec![vec![picture.clone()], vec![voice]],
    );
    let times = frame_times(&frame_numbers());
    // At 30 fps, frame k of the timeline shows what the media shows up to 2.5 s less k thirtieths:
    // frame 149 - 2k of the 60 fps media.
    let expected = |time_us: i64| {
        let frame = due_backwards(&times, to - time_us);
        times.iter().position(|&t| t == frame).unwrap() as i64
    };
    let frames = (to - from) * 30 / 1_000_000;

    // The preview, before the copy is made and once it is.
    let preview = DesktopResolver::new(
        cache.clone(),
        dir.join("luts"),
        Purpose::Preview { proxies: true },
    );
    let copies = ReversedVideos::new(
        cache.clone(),
        gpu.shared.clone(),
        gpu.hw.clone(),
        gpu.importer.clone(),
    );
    for made in [false, true] {
        if made {
            assert!(copies.prepare(&project, &picture, &preview, &|_| false));
        }
        let timeline =
            ProjectRender::timeline_with(&project, &preview, WIDTH as i32, HEIGHT as i32, 30);
        assert_eq!(
            timeline.layers[0].clips[0].reversed_video_path.is_some(),
            made
        );
        let mut offscreen = Offscreen::new(gpu);
        for k in 0..frames {
            let time_us = k * 1_000_000 / 30;
            let shown = number(&offscreen.render(&timeline, time_us), BAR);
            assert_eq!(
                shown,
                expected(time_us),
                "copy made: {made}, at {time_us} us"
            );
        }
    }
    drop(copies);

    // The export, from the original read back to front, at twice the size.
    let Some(out) = export_project(gpu, &project, &cache, &dir, (320, 192)) else {
        return;
    };
    let numbers = exported_numbers(&out, 2 * BAR);
    assert_eq!(numbers.len() as i64, frames);
    for (k, (pts, shown)) in numbers.iter().enumerate() {
        assert_eq!(
            *shown,
            expected(k as i64 * 1_000_000 / 30),
            "exported, at {pts} us"
        );
    }
    // The sound swells forwards, so reversed it fades: louder at the start than at the end.
    let levels = levels(&out);
    println!("exported loudness by tenths: {levels:.3?}");
    let (first, last) = (levels[1], levels[levels.len() - 3]);
    assert!(first > 2.0 * last, "first {first}, last {last}");
    let falling = levels[1..levels.len() - 2]
        .windows(2)
        .filter(|w| w[1] <= w[0] * 1.05)
        .count();
    assert!(falling >= levels.len() - 5, "{levels:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The largest difference of the mean colours of `a` and `b` over blocks of `side` pixels.
fn block_difference(a: &Image, b: &Image, side: u32) -> i32 {
    let mean = |image: &Image, bx: u32, by: u32, c: usize| {
        let mut sum = 0u32;
        for y in by * side..(by + 1) * side {
            for x in bx * side..(bx + 1) * side {
                sum += image.data[((y * image.width + x) * 4) as usize + c] as u32;
            }
        }
        (sum / (side * side)) as i32
    };
    let mut worst = 0;
    for by in 0..a.height / side {
        for bx in 0..a.width / side {
            for c in 0..3 {
                worst = worst.max((mean(a, bx, by, c) - mean(b, bx, by, c)).abs());
            }
        }
    }
    worst
}

/// The frame of `timeline` at `time_us` drawn from `frame`, the decoded frame of its only clip.
fn draw_with(gpu: &Gpu, timeline: &RenderTimeline, time_us: i64, frame: &mut GpuFrame) -> Image {
    let (width, height) = (timeline.width as u32, timeline.height as u32);
    let target = gpu.shared.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("output"),
        size: wgpu::Extent3d {
            width,
            height,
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
    let input = FrameInput {
        gpu: &gpu.shared,
        importer: &gpu.importer,
        timeline,
        time_us,
        live: None,
        size: (width, height),
    };
    let clip = &timeline.layers[0].clips[0];
    TimelineCompositor::new(0).render(&input, &mut [(clip, frame)], &view);
    Image {
        width,
        height,
        data: read_rgba(&gpu.shared, &target),
    }
}

/// Kept frames are copies of the decoded ones, at 8 and 10 bits, decoded on the GPU or not:
/// read back to front, a clip draws as it draws read forwards; kept smaller to fit the budget,
/// nearly so.
#[test]
fn kept_frames_draw_as_the_decoded_ones() {
    let Some(gpu) = gpu() else { return };
    let span = 1_000_000;
    for name in ["small-hevc10.mp4", "small-h264.mp4"] {
        let path = workspace().join("tests/media").join(name);
        let video = |reverse| RenderClip {
            speed: Speed {
                reverse,
                ..Speed::default()
            },
            source_span_us: span,
            ..RenderClip::new(
                "v",
                0,
                span,
                RenderSource::Video {
                    path: path.clone(),
                    in_point_us: 0,
                    duration_us: span,
                    has_audio: false,
                },
            )
        };
        let at = |clip| RenderTimeline {
            width: 320,
            height: 240,
            duration_us: span,
            ..timeline_of(clip, 30)
        };
        let (forwards, reversed) = (at(video(false)), at(video(true)));
        let (mut ahead, mut back) = (Offscreen::new(gpu), Offscreen::new(gpu));
        // Halfway through frames 25 down to 1 of the media.
        for k in [25, 20, 12, 5, 1] {
            let media_us = k * 1_000_000 / 30 + 16_000;
            let expected = ahead.render(&forwards, media_us);
            let shown = back.render(&reversed, span - media_us);
            assert_similar(&format!("{name} at {media_us}"), &expected, &shown, 3, 0.99);
        }

        // Kept at half size: a budget of 15 frames of a quarter of the pixels, drawn in a
        // frame half as large.
        let kept = Kept {
            frame_side: 160,
            budget_bytes: 15 * 4 * 320 * 240 / 4,
        };
        assert_eq!(kept.slots_for(320, 240), (160, 120, 15));
        let small = backwards(gpu, &path, 900_000, kept);
        let forward = VideoSource::open(
            path.clone(),
            900_000,
            gpu.shared.clone(),
            gpu.hw.clone(),
            gpu.importer.clone(),
        )
        .unwrap();
        for media_us in [900_000, 616_000, 300_000, 16_000] {
            forward.seek(media_us);
            assert!(small.wait_for(media_us, WAIT) && forward.wait_for(media_us, WAIT));
            let mut kept_frame = small.frame_at(media_us).unwrap();
            let mut decoded = forward.frame_at(media_us).unwrap();
            let sizes = (kept_frame.width, kept_frame.height);
            let times = (kept_frame.pts_us, decoded.pts_us);
            let time_us = span - media_us;
            let expected = draw_with(gpu, &reversed, time_us, &mut decoded);
            let shown = draw_with(gpu, &reversed, time_us, &mut kept_frame);
            drop((kept_frame, decoded));
            assert_eq!(sizes, (160, 120));
            assert_eq!(times.0, times.1, "{name}");
            // Half the detail (the timecode's letters soften): alike over blocks of 32 pixels.
            let worst = block_difference(&expected, &shown, 32);
            println!("{name} half size at {media_us}: blocks differ by {worst} at most");
            assert!(worst <= 8, "{name} half size: blocks differ by {worst}");
        }
    }
}
