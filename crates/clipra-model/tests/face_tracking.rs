//! The mobile `FaceTrackingTest`: Follow face (#52), the face's path, the mask over the head,
//! the keyframes it writes, and `FollowFace`.

use std::sync::Arc;

use clipra_model::face_tracking::{FaceBox, FaceSample, FaceTracking, Tile};
use clipra_model::*;

fn sample(i: usize, x: Option<f32>) -> FaceSample {
    FaceSample::new(
        i as i64 * FaceTracking::SAMPLE_US,
        x.map(|x| FaceBox::new(x, 0.3, 0.2, 0.12)),
    )
}

fn samples(xs: &[Option<f32>]) -> Vec<FaceSample> {
    xs.iter().enumerate().map(|(i, x)| sample(i, *x)).collect()
}

fn near(expected: f32, actual: f32, delta: f32) -> bool {
    (expected - actual).abs() <= delta
}

#[test]
fn gaps_are_filled_and_the_ends_held() {
    let path =
        FaceTracking::track(&samples(&[None, Some(0.2), None, None, Some(0.5), None])).unwrap();
    assert_eq!(6, path.len());
    // Monotonic between the faces, and no jump at the ends.
    let xs: Vec<f32> = path.iter().map(|(_, b)| b.x).collect();
    assert!(xs.windows(2).all(|w| w[1] >= w[0] - 1e-6));
    assert!(xs[0] < 0.3 && xs[xs.len() - 1] > 0.4);
    assert_eq!(None, FaceTracking::track(&samples(&[None, None])));
}

#[test]
fn the_detectors_jitter_is_smoothed_but_motion_followed() {
    // A head moving right steadily, the detector a hundredth off either way frame by frame.
    let jittery: Vec<FaceSample> = (0..40)
        .map(|i| {
            let off = if i % 2 == 0 { 0.01 } else { -0.01 };
            sample(i, Some(0.2 + i as f32 * 0.01 + off))
        })
        .collect();
    let path = FaceTracking::track(&jittery).unwrap();
    for (i, (_, face)) in path.iter().enumerate().take(35).skip(5) {
        let truth = 0.2 + i as f32 * 0.01;
        assert!(near(truth, face.x, 0.004), "at {i}");
    }
    // Steps between samples even out.
    let steps: Vec<f32> = path.windows(2).map(|w| w[1].1.x - w[0].1.x).collect();
    let middle = &steps[4..steps.len() - 4];
    assert!(middle.iter().all(|s| (s - 0.01).abs() < 0.004));
    // A faster sway still comes through at most of its size.
    let sway: Vec<FaceSample> = (0..40)
        .map(|i| sample(i, Some(0.5 + 0.1 * (i as f32 / 3.0).sin())))
        .collect();
    let swayed: Vec<f32> = FaceTracking::track(&sway)
        .unwrap()
        .iter()
        .map(|(_, b)| b.x)
        .collect();
    let max = swayed.iter().copied().fold(f32::MIN, f32::max);
    let min = swayed.iter().copied().fold(f32::MAX, f32::min);
    assert!(max - min > 0.16);
}

#[test]
fn the_mask_covers_the_head_and_keeps_its_look() {
    let face = FaceBox::new(0.5, 0.3, 0.2, 0.12);
    let look = Mask {
        shape: MaskShape::Rectangle,
        feather: 0.06,
        invert: true,
        effect: Some("blur".into()),
        ..Mask::default()
    };
    let mask = FaceTracking::mask_over(&face, &look);
    assert_eq!(MaskShape::Rectangle, mask.shape);
    assert!(mask.follow_face && mask.invert);
    assert_eq!(Some("blur"), mask.effect.as_deref());
    assert_eq!(0.06, mask.feather);
    assert!(near(0.3, mask.width, 0.001));
    assert!(near(0.228, mask.height, 0.001));
    // A little higher than the face's box, for the forehead and hair.
    assert!(near(0.282, mask.y, 0.001));
    // No shape yet: an oval.
    assert_eq!(
        MaskShape::Oval,
        FaceTracking::mask_over(&face, &Mask::default()).shape
    );
}

#[test]
fn keyframes_go_in_five_times_a_second_in_a_straight_line() {
    let steady: Vec<FaceSample> = (0..30).map(|i| sample(i, Some(0.4))).collect();
    let path = FaceTracking::track(&steady).unwrap();
    let keyframes = FaceTracking::keyframes(&path, &Mask::default());
    assert_eq!(15, keyframes.len());
    assert_eq!(
        vec![0, 200_000, 400_000],
        keyframes
            .iter()
            .take(3)
            .map(|k| k.time_us)
            .collect::<Vec<_>>()
    );
    assert!(
        keyframes
            .iter()
            .all(|k| k.easing == Easing::Linear && k.value.follow_face)
    );
}

#[test]
fn the_face_under_the_mask_is_followed() {
    // Two people: one sits on the left, one walks in from the right. The detector is surer of
    // the one sitting.
    let face = |x: f32| FaceBox::new(x, 0.4, 0.1, 0.12);
    let seen: Vec<Vec<FaceBox>> = [0.8, 0.7, 0.6, 0.5]
        .iter()
        .map(|&walker| vec![face(0.2), face(walker)])
        .collect();
    let xs = |picked: Vec<Option<FaceBox>>| -> Vec<Option<f32>> {
        picked.iter().map(|f| f.map(|f| f.x)).collect()
    };

    // Without a mask, the surest face from the start.
    assert_eq!(vec![Some(0.2); 4], xs(FaceTracking::follow(&seen, 0, None)));
    // The mask put on the walker at the third sample follows the walker both ways.
    assert_eq!(
        vec![Some(0.8), Some(0.7), Some(0.6), Some(0.5)],
        xs(FaceTracking::follow(&seen, 2, Some(face(0.62))))
    );
    // A sample with no face stays empty and the path goes on from the last face.
    let mut gap = seen.clone();
    gap[1] = Vec::new();
    assert_eq!(
        vec![Some(0.8), None, Some(0.6), Some(0.5)],
        xs(FaceTracking::follow(&gap, 3, Some(face(0.5))))
    );
}

#[test]
fn a_lost_face_does_not_jump_to_someone_else() {
    // A small face (0.04 wide) walking right, lost for two samples while a stranger stands far
    // off, then seen again.
    let face = |x: f32| FaceBox::new(x, 0.4, 0.04, 0.07);
    let stranger = face(0.1);
    // Something taken for a face nearby, three times as big, isn't it either.
    let sign = FaceBox::new(0.55, 0.45, 0.12, 0.2);
    let seen = vec![
        vec![face(0.5), stranger],
        vec![stranger, sign],
        vec![stranger],
        vec![face(0.56), stranger],
    ];
    let picked = FaceTracking::follow(&seen, 0, Some(face(0.5)));
    assert_eq!(
        vec![Some(0.5), None, None, Some(0.56)],
        picked.iter().map(|f| f.map(|f| f.x)).collect::<Vec<_>>()
    );
}

#[test]
fn small_faces_are_looked_for_in_tiles_of_the_picture() {
    // Follow face's mask over a face a twentieth of a 720p frame wide (#182): 12 tiles of
    // 410 px, where the face is 20 px of the detector's 128.
    let mask = FaceBox::new(0.5, 0.5, 0.075, 0.17);
    let tiles = FaceTracking::tiles(1280, 720, &mask);
    assert_eq!(12, tiles.len());
    let side = tiles[0].side;
    assert!((side - 410).abs() <= 2);
    assert_eq!(Tile::new(0, 0, side), tiles[0]);
    assert_eq!(
        Tile::new(1280 - side, 720 - side, side),
        tiles[tiles.len() - 1]
    );
    // Neighbours overlap by at least a quarter, so a face on an edge is whole in one.
    let mut xs: Vec<i32> = Vec::new();
    for tile in &tiles {
        if !xs.contains(&tile.x) {
            xs.push(tile.x);
        }
    }
    assert!(xs.windows(2).all(|w| w[1] - w[0] <= side * 3 / 4));

    // A face big enough in the whole picture needs none; a tiny one at most 15.
    assert!(FaceTracking::tiles(1280, 720, &FaceBox::new(0.5, 0.5, 0.3, 0.5)).is_empty());
    let tiny = FaceTracking::tiles(1280, 720, &FaceBox::new(0.5, 0.5, 0.01, 0.02));
    assert_eq!(15, tiny.len());
    assert_eq!(320, tiny[0].side);
    // In portrait the tiles stay inside the picture.
    let portrait = FaceTracking::tiles(720, 1280, &FaceBox::new(0.5, 0.5, 0.06, 0.04));
    assert!(
        portrait
            .iter()
            .all(|t| t.x + t.side <= 720 && t.y + t.side <= 1280)
    );
}

fn follow_project() -> Project {
    Project {
        layers: vec![Layer {
            clips: vec![Arc::new(Clip {
                source: Some(MediaRef::new("m", 0, 3_000_000)),
                ..Clip::new("v", ClipType::Video, 1_000_000, 3_000_000)
            })],
            ..Layer::new("L1")
        }],
        ..Project::new("p", "p")
    }
}

fn follow_path() -> Vec<(i64, FaceBox)> {
    let samples: Vec<FaceSample> = (0..30)
        .map(|i| sample(i, Some(0.3 + i as f32 * 0.01)))
        .collect();
    FaceTracking::track(&samples).unwrap()
}

#[test]
fn follow_face_writes_editable_keyframes_in_one_step() {
    let project = follow_project();
    let mut history = EditHistory::new(project.clone());
    let following = history
        .apply(FollowFace::new("v", Some(follow_path()), 1_000_000).adding("mosaic"))
        .unwrap();
    let followed = following.find_clip("v").unwrap().1;
    assert_eq!(15, followed.mask_keyframes.len());
    assert!(followed.mask.as_ref().unwrap().follow_face);
    // The Mosaic it adds hides the face completely (#239).
    assert_eq!(vec![Effect::new("mosaic", 1.0)], followed.effects);
    // Halfway through, the mask is where the face was then.
    assert!(near(0.45, followed.mask_at(1_500_000).unwrap().x, 0.01));
    assert_eq!(project, *history.undo());

    // Stopping leaves the mask where it is, without keyframes.
    let stopped = FollowFace::new("v", None, 2_500_000)
        .apply(&following)
        .unwrap();
    let stopped = stopped.find_clip("v").unwrap().1;
    assert!(stopped.mask_keyframes.is_empty());
    assert!(near(0.45, stopped.mask.as_ref().unwrap().x, 0.01));
    assert!(!stopped.mask.as_ref().unwrap().follow_face);
    assert!(
        FollowFace::new("v", Some(Vec::new()), 0)
            .apply(&project)
            .is_err()
    );
}
