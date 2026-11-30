//! The export's time left follows the work, so photos and 4K video each count (#183). Ported
//! from the mobile `ExportWorkTest`.

use clipra_model::export::work::{ExportWork, TimeLeft};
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
        clip("still", ClipType::Photo, 0, MediaRef::new("photo", 0, 0)),
        clip(
            "talk",
            ClipType::Video,
            10 * SEC,
            MediaRef::new("uhd", 0, 10 * SEC),
        ),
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
