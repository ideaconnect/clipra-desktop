//! The export's time left follows the work, so photos and 4K video each count (#183). Ported
//! from the mobile `ExportWorkTest`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clipra_model::export::work::{ExportClock, ExportWork, TimeLeft};
use clipra_model::{Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Project, Size};

const SEC: i64 = 1_000_000;
const HD: Size = Size::new(1920, 1080);

fn clip(id: &str, r#type: ClipType, start: i64, media: MediaRef) -> Clip {
    let mut clip = Clip::new(id, r#type, start, 10 * SEC);
    clip.source = Some(media);
    clip
}

fn asset(id: &str, uri: &str, kind: MediaKind, width: i32, height: i32) -> MediaAsset {
    MediaAsset {
        width,
        height,
        ..MediaAsset::new(id, uri, kind)
    }
}

/// Photos for 10 s, then 4K video for 10 s, exported in 1080p.
fn project() -> Project {
    let mut layer = Layer::new("L1");
    layer.clips = vec![
        Arc::new(clip(
            "still",
            ClipType::Photo,
            0,
            MediaRef::new("photo", 0, 0),
        )),
        Arc::new(clip(
            "talk",
            ClipType::Video,
            10 * SEC,
            MediaRef::new("uhd", 0, 10 * SEC),
        )),
    ];
    Project {
        media: vec![
            asset("uhd", "content://1", MediaKind::Video, 3840, 2160),
            asset("fhd", "content://2", MediaKind::Video, 1920, 1080),
            asset("photo", "content://3", MediaKind::Photo, 4000, 3000),
        ],
        layers: vec![layer],
        ..Project::new("p", "p")
    }
}

/// One poll: the progress, the seconds left shown, and the true seconds left.
type Poll = (f32, Option<i32>, f64);

/// Seconds left at each poll (every 250 ms) of an export whose real pace at each progress is
/// `ms_per_progress`, with the true seconds left alongside.
fn export<F: Fn(f32) -> f32>(
    time_left: &TimeLeft<F>,
    ms_per_progress: impl Fn(f32) -> f64,
) -> Vec<Poll> {
    let step = 0.001f32;
    let mut ms = Vec::new();
    let mut p = 0.0f32;
    while p <= 1.0 {
        ms.push(ms_per_progress(p) * step as f64);
        p += step;
    }
    let total: f64 = ms.iter().sum();
    let mut elapsed = 0.0f64;
    let mut next_poll = 0.0f64;
    let mut seen = Vec::new();
    for (i, cost) in ms.iter().enumerate() {
        elapsed += cost;
        if elapsed >= next_poll {
            let progress = (i + 1) as f32 * step;
            let left = time_left.update(elapsed as i64, progress);
            seen.push((progress, left, (total - elapsed) / 1000.0));
            next_poll += 250.0;
        }
    }
    seen
}

/// Within `share` of the true seconds left, give or take the rounding.
fn close(left: i32, truth: f64, share: f64) -> bool {
    (left as f64 - truth).abs() <= truth * share + 1.0
}

#[test]
fn the_work_is_in_the_video_not_the_photos() {
    let work = ExportWork::new(&project(), HD);
    // A frame is 1, a photo on it 0.1, 4K video 4 more: the photos are 1.1 / 6.1 of it.
    let half = work.share(0.5);
    assert!((1.1f32 / 6.1 - half).abs() <= 0.01, "{half}");
    assert_eq!(0.0, work.share(0.0));
    assert!((1.0 - work.share(1.0)).abs() <= 1e-6);

    // Rendered at the pace of its work, 6 s per unit of it: right almost from the start.
    let seen = export(&TimeLeft::new(|p| work.share(p)), |p| {
        if p < 0.5 {
            1.1 * 6_000.0
        } else {
            5.0 * 6_000.0
        }
    });
    for (progress, left, truth) in seen.into_iter().filter(|s| s.0 >= 0.1) {
        let left = left.unwrap();
        assert!(
            close(left, truth, 0.25),
            "at {progress}: {left} s, truly {truth} s"
        );
    }
}

#[test]
fn a_decoder_starting_at_a_clip_change_does_not_throw_it_off() {
    // As on the emulator: a three-minute export whose frames stop for 10 s where the 4K video
    // starts.
    let work = ExportWork::new(&project(), HD);
    let seen = export(&TimeLeft::new(|p| work.share(p)), |p| {
        if p < 0.5 {
            1.1 * 60_000.0
        } else if p < 0.501 {
            10_000_000.0
        } else {
            5.0 * 60_000.0
        }
    });
    // The stall counts in the pace for a while (28% over at worst); a pace over the last
    // seconds would have gone to hours.
    for (progress, left, truth) in seen.into_iter().filter(|s| s.0 >= 0.1) {
        let left = left.unwrap();
        assert!(
            close(left, truth, 0.3),
            "at {progress}: {left} s, truly {truth} s"
        );
    }
}

#[test]
fn nothing_is_shown_until_the_export_is_under_way() {
    let work = ExportWork::new(&project(), HD);
    let seen = export(&TimeLeft::new(|p| work.share(p)), |p| {
        if p < 0.5 {
            1.1 * 6_000.0
        } else {
            5.0 * 6_000.0
        }
    });
    assert!(seen.iter().find(|s| s.0 >= 0.02).unwrap().1.is_some());
    assert_eq!(None, seen[0].1);
}

// M1-M4: ExportClock (#167), beside TimeLeft's own tests.

/// One 50 s photo clip, exported in 1080p: `ExportWork::share` is then linear in the progress,
/// as the issue's own check stood in for with `TimeLeft::new(|p| p)`.
fn photo_project() -> Project {
    let mut layer = Layer::new("L1");
    layer.clips = vec![Arc::new(clip(
        "still",
        ClipType::Photo,
        0,
        MediaRef::new("photo", 0, 0),
    ))];
    Project {
        media: vec![asset("photo", "content://1", MediaKind::Photo, 4000, 3000)],
        layers: vec![layer],
        ..Project::new("p", "p")
    }
}

/// 50 steps of the render, 1 s apart, starting at `now`: the seconds left `clock` gives at each
/// one, from 2 % to 100 %. Drives the clock with `Instant`s advanced by hand, never a sleep.
fn rendered<F: Fn(f32) -> f32>(
    clock: &mut ExportClock,
    time_left: &TimeLeft<F>,
    now: &mut Instant,
) -> Vec<Option<i32>> {
    (1..=50)
        .map(|step| {
            *now += Duration::from_secs(1);
            let progress = step as f32 / 50.0;
            let elapsed_ms = clock.progressed(*now).as_millis() as i64;
            time_left.update(elapsed_ms, progress)
        })
        .collect()
}

#[test]
fn the_clock_starts_at_the_first_progress_not_at_start() {
    let work = ExportWork::new(&photo_project(), HD);
    let time_left = TimeLeft::new(|p| work.share(p));
    let mut clock = ExportClock::default();
    let mut now = Instant::now();

    now += Duration::from_secs(30); // 30 s of preparation before the render's first frame.
    clock.progressed(now); // The first progress starts the clock here, not 30 s ago.

    let left = rendered(&mut clock, &time_left, &mut now);
    assert!(close(left[0].unwrap(), 49.0, 0.25), "at 2 %: {:?}", left[0]);
    assert!(
        close(left[24].unwrap(), 25.0, 0.25),
        "at 50 %: {:?}",
        left[24]
    );
}

#[test]
fn a_pause_during_the_preparation_resumed_before_the_first_progress_does_not_count() {
    let work = ExportWork::new(&photo_project(), HD);
    let time_left = TimeLeft::new(|p| work.share(p));
    let mut clock = ExportClock::default();
    let mut now = Instant::now();

    now += Duration::from_secs(10); // 10 s of preparation before the pause.
    clock.pause(now);
    now += Duration::from_secs(15); // Paused for 15 s.
    clock.resume(now); // Resumed before the render's first frame: still not started.
    now += Duration::from_secs(10); // 10 s more preparation after the resume.
    clock.progressed(now); // The first progress starts the clock now.

    let left = rendered(&mut clock, &time_left, &mut now);
    assert!(close(left[0].unwrap(), 49.0, 0.25), "at 2 %: {:?}", left[0]);
    assert!(
        close(left[24].unwrap(), 25.0, 0.25),
        "at 50 %: {:?}",
        left[24]
    );
}

#[test]
fn a_pause_while_the_first_progress_arrives_starts_the_clock_at_the_resume() {
    let work = ExportWork::new(&photo_project(), HD);
    let time_left = TimeLeft::new(|p| work.share(p));
    let mut clock = ExportClock::default();
    let mut now = Instant::now();

    now += Duration::from_secs(5); // 5 s of preparation before the pause.
    clock.pause(now);
    clock.progressed(now); // A stray first progress while paused: it starts nothing yet.
    now += Duration::from_secs(15); // Paused for 15 s.
    clock.resume(now); // The clock starts here.
    clock.progressed(now); // A second progress right after the resume.

    let left = rendered(&mut clock, &time_left, &mut now);
    assert!(close(left[0].unwrap(), 49.0, 0.25), "at 2 %: {:?}", left[0]);
    assert!(
        close(left[24].unwrap(), 25.0, 0.25),
        "at 50 %: {:?}",
        left[24]
    );
}

/// Desktop only (no mobile test): a pause during the render itself does not count either.
#[test]
fn a_pause_during_the_render_does_not_count() {
    let work = ExportWork::new(&photo_project(), HD);
    let time_left = TimeLeft::new(|p| work.share(p));
    let mut clock = ExportClock::default();
    let mut now = Instant::now();

    clock.progressed(now); // The render's first frame starts the clock.
    for _ in 1..=25 {
        now += Duration::from_secs(1);
        clock.progressed(now);
    }
    clock.pause(now); // 25 s of render done; a long pause follows.
    now += Duration::from_secs(60);
    clock.resume(now);

    for step in 26..=50 {
        now += Duration::from_secs(1);
        let progress = step as f32 / 50.0;
        let elapsed_ms = clock.progressed(now).as_millis() as i64;
        let left = time_left.update(elapsed_ms, progress);
        if step == 26 {
            assert!(close(left.unwrap(), 24.0, 0.25), "at 52 %: {left:?}");
        }
        if step == 40 {
            assert!(close(left.unwrap(), 10.0, 0.25), "at 80 %: {left:?}");
        }
    }
}
