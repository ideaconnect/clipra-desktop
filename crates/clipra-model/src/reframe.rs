//! Auto-reframe (#53): a copy of a project in another ratio, its shots cropped to follow what
//! matters in them. A clip that covers the frame gets a crop path: transform keyframes that keep
//! its subject (a person, a face, or the middle) where the new frame wants it, as far as the
//! picture still covers the frame, smoothed for the camera motion asked for. The path stays
//! editable as keyframes. Titles can be kept inside the new frame. On a Blur project (#93), a
//! clip placed whole (Fit) as it was added is the app's own placement, not the user's, so it
//! follows and covers the frame too, the same as on a colour background.

use std::collections::HashMap;
use std::sync::Arc;

use crate::clip::{Clip, ClipType, Fit, Keyframe, Keyframed, Transform};
use crate::face_tracking::FaceTracking;
use crate::format::{AspectRatio, Background, Format, Size};
use crate::geometry::{ClipGeometry, Point};
use crate::kotlin::{coerce_in, exp, hypot};
use crate::project::{Easing, Layer, Project};

/// What the crop follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Follow {
    Subject,
    Face,
    Fixed,
}

/// A box in fractions of the frame: what a title covers (the mobile `Reframe.Box`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleBox {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl TitleBox {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

pub struct Reframe;

const MIDDLE: Point = Point::new(0.5, 0.5);

/// A face sits a little above the middle, leaving room for the shoulders below.
const FACE_AIM: Point = Point::new(0.5, 0.42);

const SMOOTHEST_US: f32 = 2_000_000.0;
const QUICKEST_US: f32 = 150_000.0;

/// How far, in fractions of the frame, the keyframes may stray from the path.
const TOLERANCE: f32 = 0.004;

/// The subject stays within this share of half the window: a tenth of it is margin.
const KEEP_IN: f32 = 0.8;

impl Reframe {
    /// How often a clip is looked at: ten times a second, as for Follow face.
    pub const SAMPLE_US: i64 = FaceTracking::SAMPLE_US;

    /// The board's camera motion: 30 of 100, nearer smooth than quick.
    pub const DEFAULT_MOTION: i32 = 30;

    /// The title-safe margin, as the Text board's guide draws it.
    pub const SAFE_MARGIN: f32 = 0.05;

    /// The new formats offered: the board's 9:16, 1:1 and 4:5, then 16:9; never the project's.
    pub fn ratios(project: &Project) -> Vec<AspectRatio> {
        [
            AspectRatio::Portrait9x16,
            AspectRatio::Square1x1,
            AspectRatio::Portrait4x5,
            AspectRatio::Landscape16x9,
        ]
        .into_iter()
        .filter(|r| *r != project.format.ratio)
        .collect()
    }

    /// Whether `clip` gets a crop path on a project with `background`: a video or photo
    /// covering the frame, or on Blur one placed whole (Fit at scale 1, not moved), since that
    /// is the app's own placement, not the user's. Not moved by keyframes, not turned and not
    /// in a mosaic cell. Other clips keep their place.
    pub fn follows(clip: &Clip, background: Background) -> bool {
        let transform = &clip.transform.value;
        let covers = match transform.fit {
            Fit::Fill => transform.scale >= 1.0,
            // Blur's own placement (#93): whole, so the blurred fill shows around it.
            Fit::Fit => {
                background == Background::Blur
                    && transform.scale == 1.0
                    && transform.x == 0.0
                    && transform.y == 0.0
            }
        };
        (clip.r#type == ClipType::Video || clip.r#type == ClipType::Photo)
            && clip.source.is_some()
            && clip.cell.is_none()
            && clip.transform.keyframes.is_empty()
            && transform.rotation == 0.0
            && covers
    }

    /// Where the new frame puts the subject: a face a little above the middle, else the middle.
    pub fn aim(follow: Follow) -> Point {
        if follow == Follow::Face {
            FACE_AIM
        } else {
            MIDDLE
        }
    }

    /// The subject's path along a clip from `samples`: clip time, and where the subject is in
    /// fractions of the picture, or `None` where none was seen. Each gap takes the nearest
    /// sighting, then the path is smoothed for `motion` (0 smooth to 100 quick): the smoother,
    /// the more the crop moves like a steady camera. A subject moving steadily is followed
    /// exactly up to the clip's ends. With `leash` (fractions of the picture), the smoothed path
    /// never strays further than that from the subject, so it stays in frame. `None` when it was
    /// never seen.
    pub fn path(
        samples: &[(i64, Option<Point>)],
        motion: i32,
        leash: Option<Point>,
    ) -> Option<Vec<(i64, Point)>> {
        if samples.iter().all(|(_, p)| p.is_none()) {
            return None;
        }
        // The nearest sighting before and after each sample.
        let mut before: Vec<Option<usize>> = vec![None; samples.len()];
        let mut after: Vec<Option<usize>> = vec![None; samples.len()];
        let mut last = None;
        for i in 0..samples.len() {
            if samples[i].1.is_some() {
                last = Some(i);
            }
            before[i] = last;
        }
        last = None;
        for i in (0..samples.len()).rev() {
            if samples[i].1.is_some() {
                last = Some(i);
            }
            after[i] = last;
        }
        let filled: Vec<Point> = (0..samples.len())
            .map(|i| {
                let nearest = match (before[i], after[i]) {
                    (None, Some(b)) => b,
                    (Some(a), None) => a,
                    (Some(a), Some(b)) if i - a <= b - i => a,
                    (Some(_), Some(b)) => b,
                    (None, None) => unreachable!("the subject was seen"),
                };
                samples[nearest].1.expect("a sighting")
            })
            .collect();
        let sigma = Self::sigma_us(motion) as f32 / Self::SAMPLE_US as f32;
        let reach = (sigma * 3.0).ceil() as i32;
        let weights: Vec<f32> = (0..reach * 2 + 1)
            .map(|k| exp(-0.5 * sq((k - reach) as f32 / sigma)))
            .collect();
        let path = (0..samples.len())
            .map(|i| {
                let mut smooth = local_line(&filled, i, reach, &weights);
                if let Some(leash) = leash {
                    let subject = filled[i];
                    smooth = Point::new(
                        coerce_in(smooth.x, subject.x - leash.x, subject.x + leash.x),
                        coerce_in(smooth.y, subject.y - leash.y, subject.y + leash.y),
                    );
                }
                (samples[i].0, smooth)
            })
            .collect();
        Some(path)
    }

    /// How far, in fractions of the `source` picture, the crop's middle may be from the subject
    /// and still show it with a margin: `KEEP_IN` of half the window the `frame` cuts from the
    /// picture as `transform` places it. A crop does not count: it trims the picture where it
    /// is without changing its size.
    pub fn leash(transform: &Transform, frame: Size, source: Size) -> Point {
        let corners = ClipGeometry::uncropped_corners(&still(transform), frame, source);
        let width = max_of(&corners, |p| p.x) - min_of(&corners, |p| p.x);
        let height = max_of(&corners, |p| p.y) - min_of(&corners, |p| p.y);
        Point::new(
            frame.width as f32 / width / 2.0 * KEEP_IN,
            frame.height as f32 / height / 2.0 * KEEP_IN,
        )
    }

    /// How far the smoothing reaches (a Gaussian's sigma): 2 s at smooth, 0.15 s at quick.
    pub fn sigma_us(motion: i32) -> i64 {
        let quick = motion.clamp(0, 100) as f32 / 100.0;
        (SMOOTHEST_US + (QUICKEST_US - SMOOTHEST_US) * quick) as i64
    }

    /// `transform` moved so the picture point `point` (fractions of the `source` picture) shows
    /// at `aim` (fractions of the `frame`), as near as the picture still covering the frame
    /// allows. The mobile default `aim` is the middle, `Point::new(0.5, 0.5)`.
    pub fn centre_on(
        transform: &Transform,
        frame: Size,
        source: Size,
        point: Point,
        aim: Point,
    ) -> Transform {
        let still = still(transform);
        let at = ClipGeometry::to_frame(&still, frame, source, point.x, point.y);
        let corners = ClipGeometry::corners(&still, frame, source);
        let width = frame.width as f32;
        let height = frame.height as f32;
        let x = shift(
            aim.x - at.x / width,
            min_of(&corners, |p| p.x) / width,
            max_of(&corners, |p| p.x) / width,
        );
        let y = shift(
            aim.y - at.y / height,
            min_of(&corners, |p| p.y) / height,
            max_of(&corners, |p| p.y) / height,
        );
        Transform { x, y, ..*transform }
    }

    /// The crop path of `clip` in a `frame` of the new ratio, following `path`: the clip's
    /// transform at its start, and keyframes where it moves. Keyframes are as few as keep the
    /// path within `TOLERANCE` of the frame; a crop that hardly moves has none.
    pub fn crop_path(
        clip: &Clip,
        frame: Size,
        source: Size,
        path: &[(i64, Point)],
        aim: Point,
    ) -> Keyframed<Transform> {
        let base = &clip.transform.value;
        let moves: Vec<(i64, Transform)> = path
            .iter()
            .map(|(time, point)| (*time, Self::centre_on(base, frame, source, *point, aim)))
            .collect();
        // Nothing to follow: the middle of the picture in the middle of the frame.
        let Some(&(_, first)) = moves.first() else {
            return Keyframed::new(Self::centre_on(base, frame, source, MIDDLE, MIDDLE));
        };
        if moves.iter().all(|(_, m)| near(m, &first)) {
            return Keyframed::new(first);
        }
        let kept = simplify(&moves);
        Keyframed::with_keyframes(
            first,
            kept.into_iter()
                .map(|(time, transform)| Keyframe::with_easing(time, transform, Easing::Linear))
                .collect(),
        )
    }

    /// `transform` of a title moved just enough that its `title` box (fractions of the frame,
    /// where the title shows with no move or scale) is inside the title-safe area; one too big
    /// to fit is centred.
    pub fn inside(transform: &Transform, title: &TitleBox) -> Transform {
        let s = transform.scale;
        let fit = |low: f32, high: f32, shift: f32| -> f32 {
            let from = 0.5 + (low - 0.5) * s + shift;
            let to = 0.5 + (high - 0.5) * s + shift;
            if to - from > 1.0 - 2.0 * Self::SAFE_MARGIN {
                shift + 0.5 - (from + to) / 2.0
            } else if from < Self::SAFE_MARGIN {
                shift + Self::SAFE_MARGIN - from
            } else if to > 1.0 - Self::SAFE_MARGIN {
                shift - (to - (1.0 - Self::SAFE_MARGIN))
            } else {
                shift
            }
        };
        Transform {
            x: fit(title.left, title.right, transform.x),
            y: fit(title.top, title.bottom, transform.y),
            ..*transform
        }
    }

    /// `project` in `ratio`. Clips that [`Reframe::follows`] covers (on the project's own
    /// background) follow their subject in `samples` (see [`Reframe::path`]), smoothed for
    /// `motion` and kept in frame; those without one are centred. A clip placed whole on Blur
    /// covers the frame in the copy (Fill). With `boxes` (where each title shows in the new
    /// frame), titles that don't move by keyframes are kept inside it.
    pub fn apply(
        project: &Project,
        ratio: AspectRatio,
        follow: Follow,
        samples: &HashMap<String, Vec<(i64, Option<Point>)>>,
        motion: i32,
        boxes: Option<&HashMap<String, TitleBox>>,
    ) -> Project {
        let format = Format {
            ratio,
            ..project.format
        };
        let frame = format.output_size();
        let aim = Self::aim(follow);
        let layers = project
            .layers
            .iter()
            .map(|layer| Layer {
                clips: layer
                    .clips
                    .iter()
                    .map(|clip| {
                        let source = clip
                            .source
                            .as_ref()
                            .and_then(|s| project.asset(&s.media_id))
                            .map(|a| a.display_size());
                        let title = boxes.and_then(|b| b.get(&clip.id));
                        match (source, title) {
                            (Some(source), _)
                                if Self::follows(clip, project.format.background)
                                    && source.width > 0 =>
                            {
                                // A picture shown whole on Blur covers the frame in the copy.
                                let covering = Clip {
                                    transform: Keyframed::new(Transform {
                                        fit: Fit::Fill,
                                        ..clip.transform.value
                                    }),
                                    ..Clip::clone(clip)
                                };
                                let leash = Self::leash(&covering.transform.value, frame, source);
                                let path = samples
                                    .get(&clip.id)
                                    .and_then(|s| Self::path(s, motion, Some(leash)))
                                    .unwrap_or_default();
                                Arc::new(Clip {
                                    transform: Self::crop_path(
                                        &covering, frame, source, &path, aim,
                                    ),
                                    ..Clip::clone(clip)
                                })
                            }
                            (_, Some(title)) if clip.transform.keyframes.is_empty() => {
                                Arc::new(Clip {
                                    transform: Keyframed::new(Self::inside(
                                        &clip.transform.value,
                                        title,
                                    )),
                                    ..Clip::clone(clip)
                                })
                            }
                            _ => Arc::clone(clip),
                        }
                    })
                    .collect(),
                ..layer.clone()
            })
            .collect();
        Project {
            format,
            layers,
            ..project.clone()
        }
    }
}

/// The path at `i` by a straight line fitted to its neighbours, nearer ones counting more
/// (`weights`, Gaussian): in the middle of a clip that is the Gaussian average; at its ends,
/// where neighbours are only on one side, the line keeps a steady move going instead of
/// dragging the crop towards where the subject will be.
fn local_line(points: &[Point], i: usize, reach: i32, weights: &[f32]) -> Point {
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut sx = 0.0f64;
    let mut sy = 0.0f64;
    let mut sxt = 0.0f64;
    let mut syt = 0.0f64;
    for k in -reach..=reach {
        let at = i as i64 + k as i64;
        if at < 0 || at as usize >= points.len() {
            continue;
        }
        let p = points[at as usize];
        let w = weights[(k + reach) as usize] as f64;
        let k = k as f64;
        s0 += w;
        s1 += w * k;
        s2 += w * k * k;
        sx += w * p.x as f64;
        sy += w * p.y as f64;
        sxt += w * p.x as f64 * k;
        syt += w * p.y as f64 * k;
    }
    let det = s0 * s2 - s1 * s1;
    if det < 1e-9 * s0 * s0 {
        return Point::new((sx / s0) as f32, (sy / s0) as f32);
    }
    Point::new(
        ((s2 * sx - s1 * sxt) / det) as f32,
        ((s2 * sy - s1 * syt) / det) as f32,
    )
}

/// `wanted`, limited so a picture spanning `low` to `high` (fractions of the frame, before the
/// move) still covers 0 to 1. A picture too small to cover stays where it is.
fn shift(wanted: f32, low: f32, high: f32) -> f32 {
    let most = -low;
    let least = 1.0 - high;
    if least > most {
        return 0.0;
    }
    coerce_in(wanted, least, most)
}

fn near(a: &Transform, b: &Transform) -> bool {
    (a.x - b.x).abs() <= TOLERANCE && (a.y - b.y).abs() <= TOLERANCE
}

/// The fewest moves that keep the rest within `TOLERANCE` (Ramer-Douglas-Peucker).
fn simplify(moves: &[(i64, Transform)]) -> Vec<(i64, Transform)> {
    let last = moves.len() - 1;
    let mut keep = vec![false; moves.len()];
    keep[0] = true;
    keep[last] = true;
    let mut stack = vec![(0, last)];
    while let Some((from, to)) = stack.pop() {
        if to - from < 2 {
            continue;
        }
        let (t0, a) = moves[from];
        let (t1, b) = moves[to];
        let mut worst = None;
        let mut worst_off = TOLERANCE;
        for (i, (t, m)) in moves.iter().enumerate().take(to).skip(from + 1) {
            let f = (t - t0) as f32 / (t1 - t0) as f32;
            let off = hypot(m.x - (a.x + (b.x - a.x) * f), m.y - (a.y + (b.y - a.y) * f));
            if off > worst_off {
                worst = Some(i);
                worst_off = off;
            }
        }
        let Some(worst) = worst else {
            continue;
        };
        keep[worst] = true;
        stack.push((from, worst));
        stack.push((worst, to));
    }
    moves
        .iter()
        .zip(keep)
        .filter(|(_, keep)| *keep)
        .map(|(m, _)| *m)
        .collect()
}

/// `transform` with its move taken away.
fn still(transform: &Transform) -> Transform {
    Transform {
        x: 0.0,
        y: 0.0,
        ..*transform
    }
}

fn max_of(points: &[Point], value: impl Fn(&Point) -> f32) -> f32 {
    points.iter().map(value).fold(f32::NEG_INFINITY, f32::max)
}

fn min_of(points: &[Point], value: impl Fn(&Point) -> f32) -> f32 {
    points.iter().map(value).fold(f32::INFINITY, f32::min)
}

fn sq(v: f32) -> f32 {
    v * v
}
