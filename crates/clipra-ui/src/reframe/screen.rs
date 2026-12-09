//! Auto-reframe (#53; Reframe board; mobile `ReframeViewModel`, `ReframeDestination` and
//! `ReframeScreen`): from the editor's format pill, a copy of the open project in another ratio.
//! The screen shows the project's frame at the playhead with the new frame's window on it and
//! the result there, for the format, what the crop follows, the camera motion and whether titles
//! stay inside. Create tracks every shot on a background job (with its progress, and Cancel),
//! saves the copy, named after its format ("Lisbon weekend · Shorts"), and opens it in the
//! editor; the open project stays as it was.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use clipra_engine::jobs::Priority;
use clipra_engine::library::new_id;
use clipra_engine::reframer::{Sighting, title_boxes};
use clipra_ml::onnx::OnnxRuntime;
use clipra_ml::vision::Picture;
use clipra_model::reframe::{Follow, Reframe, TitleBox};
use clipra_model::{AspectRatio, Clip, ClipGeometry, Point, Project, Size};
use slint::platform::Key;
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use crate::app::{Ui, post, with_ui};
use crate::export_run;
use crate::labels;
use crate::tr::{tr, trf};
use crate::{FrameBox, ReframeState, Screen, SegmentItem};

/// The source frame's long side, and the result's (mobile `SOURCE_SIDE`, `RESULT_SIDE`).
const SOURCE_SIDE: u32 = 720;
const RESULT_SIDE: u32 = 480;
/// A slider being dragged settles first (mobile `SETTLE_MS`).
const SETTLE: Duration = Duration::from_millis(120);
/// How often the progress of Create is shown.
const TICK: Duration = Duration::from_millis(100);

/// A frame drawn: its size and RGBA pixels.
type Still = ((u32, u32), Arc<Vec<u8>>);

/// Create at work.
struct Creating {
    /// Tells this run's answer from an older one's.
    run: u64,
    stop: Arc<AtomicBool>,
    /// 0 to 1, as `f32` bits.
    progress: Arc<AtomicU32>,
    _timer: slint::Timer,
}

struct ReframeVm {
    project: Option<Arc<Project>>,
    /// Where the editor's playhead was; the previews show this moment.
    playhead: i64,
    /// The new formats offered, the project's own left out.
    ratios: Vec<AspectRatio>,
    ratio: AspectRatio,
    follow: Follow,
    motion: i32,
    keep_inside: bool,
    /// The project's frame at the playhead: its size and RGBA pixels.
    source: Option<Still>,
    /// Tells this opening of the screen from earlier ones, and the previews of the current
    /// choices from older ones.
    session: u64,
    generation: u64,
    settle: slint::Timer,
    creating: Option<Creating>,
    runs: u64,
    /// The last Create didn't finish: why.
    failure: Option<String>,
}

impl ReframeVm {
    fn new() -> Self {
        Self {
            project: None,
            playhead: 0,
            ratios: Vec::new(),
            ratio: AspectRatio::Portrait9x16,
            follow: Follow::Subject,
            motion: Reframe::DEFAULT_MOTION,
            keep_inside: true,
            source: None,
            session: 0,
            generation: 0,
            settle: slint::Timer::default(),
            creating: None,
            runs: 0,
            failure: None,
        }
    }
}

thread_local! {
    static REFRAME: RefCell<ReframeVm> = RefCell::new(ReframeVm::new());
}

fn with_reframe<T>(f: impl FnOnce(&mut ReframeVm) -> T) -> T {
    REFRAME.with(|r| f(&mut r.borrow_mut()))
}

/// What the crop follows, in the board's order.
const FOLLOWS: [Follow; 3] = [Follow::Subject, Follow::Face, Follow::Fixed];

/// What the new project is called after its format: "Shorts" for 9:16 (mobile `copyNameRes`).
fn copy_name(ratio: AspectRatio) -> String {
    match ratio {
        AspectRatio::Portrait9x16 => tr("Shorts"),
        AspectRatio::Square1x1 => tr("Square"),
        AspectRatio::Portrait4x5 => tr("Portrait"),
        _ => tr("Wide"),
    }
}

/// "Lisbon weekend · Shorts": the copy's name.
fn copy_title(project: &str, ratio: AspectRatio) -> String {
    trf("{} · {}", &[&project, &copy_name(ratio)])
}

/// What the crop does, under the result.
fn result_note(follow: Follow) -> String {
    match follow {
        Follow::Subject => tr(
            "Every shot is tracked on this computer. The crop follows the subject, and you can adjust the path later with keyframes.",
        ),
        Follow::Face => tr(
            "Every shot is tracked on this computer. The crop follows the face, and you can adjust the path later with keyframes.",
        ),
        Follow::Fixed => {
            tr("The crop stays in the middle of every shot. You can move it later with keyframes.")
        }
    }
}

/// The clip the preview follows: the top one under the playhead that gets a crop path.
fn followed(project: &Project, playhead: i64) -> Option<&Clip> {
    project
        .layers
        .iter()
        .rev()
        .flat_map(|l| &l.clips)
        .find(|c| {
            Reframe::follows(c, project.format.background)
                && playhead >= c.start_us
                && playhead < c.end_us()
        })
}

/// Where the `moved` clip's new frame shows its picture at `playhead`, on the old frame of
/// `project` (mobile `window`).
fn window(
    clip: &Clip,
    moved: &Clip,
    project: &Project,
    copy: &Project,
    picture: Size,
    playhead: i64,
) -> TitleBox {
    let old = project.format.output_size();
    let new = copy.format.output_size();
    let (w, h) = (new.width as f32, new.height as f32);
    let transform = moved.transform_at(playhead - moved.start_us);
    let corners: Vec<Point> = [
        Point::new(0.0, 0.0),
        Point::new(w, 0.0),
        Point::new(0.0, h),
        Point::new(w, h),
    ]
    .into_iter()
    .map(|corner| {
        let at = ClipGeometry::to_source(&transform, new, picture, corner);
        ClipGeometry::to_frame(&clip.transform.value, old, picture, at.x, at.y)
    })
    .collect();
    let fold = |f: fn(f32, f32) -> f32, start: f32, v: fn(&Point) -> f32| {
        corners.iter().map(v).fold(start, f)
    };
    let (ow, oh) = (old.width as f32, old.height as f32);
    TitleBox::new(
        (fold(f32::min, f32::MAX, |p| p.x) / ow).clamp(0.0, 1.0),
        (fold(f32::min, f32::MAX, |p| p.y) / oh).clamp(0.0, 1.0),
        (fold(f32::max, f32::MIN, |p| p.x) / ow).clamp(0.0, 1.0),
        (fold(f32::max, f32::MIN, |p| p.y) / oh).clamp(0.0, 1.0),
    )
}

/// The largest window of `ratio` in the middle of a frame of `from` (mobile `centred`).
fn centred(from: AspectRatio, ratio: AspectRatio) -> TitleBox {
    let old = from.width() as f32 / from.height() as f32;
    let new = ratio.width() as f32 / ratio.height() as f32;
    let width = if new < old { new / old } else { 1.0 };
    let height = if new < old { 1.0 } else { old / new };
    TitleBox::new(
        (1.0 - width) / 2.0,
        (1.0 - height) / 2.0,
        (1.0 + width) / 2.0,
        (1.0 + height) / 2.0,
    )
}

fn frame_box(b: &TitleBox) -> FrameBox {
    FrameBox {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    }
}

fn image_of((w, h): (u32, u32), pixels: &[u8]) -> Image {
    if pixels.len() < (w * h * 4) as usize {
        return Image::default();
    }
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &pixels[..(w * h * 4) as usize],
        w,
        h,
    ))
}

/// What the preview of the current choices shows: the new frame's window on the source, the
/// face followed there, and the copy to draw at the playhead.
struct Preview {
    window: TitleBox,
    face: Option<TitleBox>,
    copy: Project,
}

/// The preview of `project` reframed to `ratio`: the subject in the source frame (or, for
/// Subject, along the clip from masks already made), as Create would follow it (mobile
/// `refresh`).
#[allow(clippy::too_many_arguments)]
fn preview(
    reframer: &clipra_engine::reframer::Reframer,
    project: &Project,
    playhead: i64,
    source: Option<&Still>,
    ratio: AspectRatio,
    follow: Follow,
    motion: i32,
    keep_inside: bool,
) -> Preview {
    let old = project.format.output_size();
    let clip = followed(project, playhead);
    let picture = clip
        .and_then(|c| c.source.as_ref())
        .and_then(|s| project.asset(&s.media_id))
        .map(|a| a.display_size());
    // The people along the clip as the copy will follow them, when their masks are made; else
    // what the frame at the playhead shows.
    let cached = match clip {
        Some(c) if follow == Follow::Subject => reframer.cached_people(project, c),
        _ => None,
    };
    let sighting: Option<Sighting> = match (&cached, source) {
        (None, Some(((w, h), pixels))) => {
            let frame = Picture::new(*w as usize, *h as usize, pixels);
            reframer
                .subject_in(&frame, follow)
                .map_err(|e| log::info!("reframe preview: {e}"))
                .ok()
                .flatten()
        }
        _ => None,
    };
    let mut samples: HashMap<String, Vec<(i64, Option<Point>)>> = HashMap::new();
    match (clip, cached, &sighting, picture) {
        (Some(c), Some(cached), _, _) => {
            samples.insert(c.id.clone(), cached);
        }
        (Some(c), None, Some(sighting), Some(picture)) => {
            // From the frame into the followed clip's picture.
            let point = ClipGeometry::to_source(
                &c.transform.value,
                old,
                picture,
                Point::new(
                    sighting.at.x * old.width as f32,
                    sighting.at.y * old.height as f32,
                ),
            );
            samples.insert(c.id.clone(), vec![(playhead - c.start_us, Some(point))]);
        }
        _ => {}
    }
    let boxes = keep_inside.then(|| title_boxes(project, ratio));
    let copy = Reframe::apply(project, ratio, follow, &samples, motion, boxes.as_ref());
    let window = match (clip, picture) {
        (Some(c), Some(picture)) => match copy.find_clip(&c.id) {
            Some((_, moved)) => window(c, moved, project, &copy, picture, playhead),
            None => centred(project.format.ratio, ratio),
        },
        _ => centred(project.format.ratio, ratio),
    };
    Preview {
        window,
        face: sighting.and_then(|s| s.face),
        copy,
    }
}

impl ReframeVm {
    /// Auto-reframe on `project` at `playhead`: the first new format, Subject, the board's
    /// camera motion, titles kept inside.
    fn open(&mut self, ui: &Rc<Ui>, project: Arc<Project>, playhead: i64) {
        self.stop_creating();
        self.ratios = Reframe::ratios(&project);
        self.ratio = self
            .ratios
            .first()
            .copied()
            .unwrap_or(AspectRatio::Portrait9x16);
        self.follow = Follow::Subject;
        self.motion = Reframe::DEFAULT_MOTION;
        self.keep_inside = true;
        self.playhead = playhead;
        self.source = None;
        self.failure = None;
        self.session += 1;
        self.generation += 1;
        self.project = Some(project.clone());
        let state = ui.window.global::<ReframeState>();
        state.set_source(Image::default());
        state.set_result(Image::default());
        state.set_has_window(false);
        state.set_has_face(false);
        let size = project.format.output_size();
        state.set_source_aspect(size.width.max(1) as f32 / size.height.max(1) as f32);
        state.set_source_label(
            trf(
                "Source {} · {}",
                &[&project.format.ratio.label(), &labels::timecode(playhead)],
            )
            .into(),
        );
        let ratios: Vec<SegmentItem> = self
            .ratios
            .iter()
            .map(|r| SegmentItem {
                label: r.label().into(),
                detail: SharedString::default(),
            })
            .collect();
        state.set_ratios(ModelRc::new(VecModel::from(ratios)));
        state.set_motion(self.motion as f32);
        state.set_keep_inside(self.keep_inside);
        self.show(ui);
        ui.window.set_screen(Screen::Reframe);
        ui.window.invoke_focus_shortcuts();

        let at = playhead.clamp(0, (project.duration_us() - 1).max(0));
        let session = self.session;
        export_run::stills(
            ui,
            format!("reframe source {session}"),
            (*project).clone(),
            vec![at],
            SOURCE_SIDE,
            move |ui, _, size, pixels| {
                with_reframe(|r| {
                    if r.session != session {
                        return;
                    }
                    ui.window
                        .global::<ReframeState>()
                        .set_source(image_of(size, &pixels));
                    r.source = Some((size, Arc::new(pixels)));
                    r.refresh(ui);
                });
            },
        );
    }

    /// Shows the choices and what Create can do.
    fn show(&self, ui: &Rc<Ui>) {
        let Some(project) = &self.project else {
            return;
        };
        let state = ui.window.global::<ReframeState>();
        let from = project.format.ratio.label();
        let to = self.ratio.label();
        state.set_subtitle(trf("{} · {} → {}", &[&project.name, &from, &to]).into());
        state.set_ratio(
            self.ratios
                .iter()
                .position(|r| *r == self.ratio)
                .map_or(0, |i| i as i32),
        );
        state.set_follow(FOLLOWS.iter().position(|f| *f == self.follow).unwrap_or(0) as i32);
        state.set_source_description(trf("Source frame with a {} crop window", &[&to]).into());
        state.set_result_aspect(self.ratio.width() as f32 / self.ratio.height() as f32);
        state.set_result_title(trf("Result · {}", &[&to]).into());
        state.set_result_note(result_note(self.follow).into());
        state.set_result_description(trf("Reframed {} result", &[&to]).into());
        state.set_create_label(trf("Create {} copy", &[&to]).into());
        // Following needs the vision models; the export reads the open project.
        let problem = if self.follow != Follow::Fixed && !OnnxRuntime::is_available() {
            tr("Subject and Face need ONNX Runtime, which is missing here. Fixed works without it.")
        } else if crate::export_vm::is_exporting() {
            tr("An export is running. Create the copy once it is done.")
        } else {
            self.failure.clone().unwrap_or_default()
        };
        let blocked = (self.follow != Follow::Fixed && !OnnxRuntime::is_available())
            || crate::export_vm::is_exporting();
        state.set_can_create(!blocked);
        state.set_problem(problem.into());
        state.set_creating(self.creating.is_some());
    }

    /// The previews again, for the current choices, once they settle.
    fn refresh(&mut self, ui: &Rc<Ui>) {
        self.generation += 1;
        self.show(ui);
        let generation = self.generation;
        self.settle
            .start(slint::TimerMode::SingleShot, SETTLE, move || {
                with_ui(|ui| with_reframe(|r| r.draw_preview(ui, generation)));
            });
    }

    /// Works out the preview on a job, then draws the result.
    fn draw_preview(&mut self, ui: &Rc<Ui>, generation: u64) {
        let (Some(project), Some(source)) = (self.project.clone(), self.source.clone()) else {
            return;
        };
        if generation != self.generation {
            return;
        }
        let reframer = super::reframer(ui);
        let (playhead, ratio, follow, motion, keep_inside) = (
            self.playhead,
            self.ratio,
            self.follow,
            self.motion,
            self.keep_inside,
        );
        ui.ctx.jobs.add(
            format!("reframe preview {generation}"),
            Priority::Visible,
            move || {
                let shown = preview(
                    &reframer,
                    &project,
                    playhead,
                    Some(&source),
                    ratio,
                    follow,
                    motion,
                    keep_inside,
                );
                post(move |ui| with_reframe(|r| r.preview_ready(ui, generation, shown)));
            },
        );
    }

    fn preview_ready(&mut self, ui: &Rc<Ui>, generation: u64, shown: Preview) {
        if generation != self.generation {
            return;
        }
        let state = ui.window.global::<ReframeState>();
        state.set_has_window(true);
        state.set_window(frame_box(&shown.window));
        state.set_has_face(shown.face.is_some());
        if let Some(face) = &shown.face {
            state.set_face(frame_box(face));
        }
        state.set_result(Image::default());
        let at = self
            .playhead
            .clamp(0, (shown.copy.duration_us() - 1).max(0));
        export_run::stills(
            ui,
            format!("reframe result {generation}"),
            shown.copy,
            vec![at],
            RESULT_SIDE,
            move |ui, _, size, pixels| {
                with_reframe(|r| {
                    if r.generation == generation {
                        ui.window
                            .global::<ReframeState>()
                            .set_result(image_of(size, &pixels));
                    }
                });
            },
        );
    }

    /// Makes the copy: every shot tracked, its crop path made, titles kept inside if asked; then
    /// it is saved and the editor opens it (mobile `create`). Leaving the screen stops it.
    fn create(&mut self, ui: &Rc<Ui>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.creating.is_some() {
            return;
        }
        self.failure = None;
        self.runs += 1;
        let run = self.runs;
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU32::new(0f32.to_bits()));
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, TICK, || {
            with_ui(|ui| with_reframe(|r| r.show_progress(ui)));
        });
        self.creating = Some(Creating {
            run,
            stop: stop.clone(),
            progress: progress.clone(),
            _timer: timer,
        });
        self.show_progress(ui);
        self.show(ui);

        let (ratio, follow, motion, keep_inside) =
            (self.ratio, self.follow, self.motion, self.keep_inside);
        let name = copy_title(&project.name, ratio);
        let reframer = super::reframer(ui);
        let library = ui.ctx.library.clone();
        ui.ctx
            .jobs
            .add(format!("reframe create {run}"), Priority::Now, move || {
                let tracked = reframer.track(
                    &project,
                    follow,
                    &|p| progress.store(p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed),
                    &|| stop.load(Ordering::Relaxed),
                );
                let outcome = match tracked {
                    Ok(Some(samples)) => {
                        let boxes = keep_inside.then(|| title_boxes(&project, ratio));
                        let copy = Project {
                            id: new_id(),
                            name,
                            created_at_millis: now_millis(),
                            ..Reframe::apply(
                                &project,
                                ratio,
                                follow,
                                &samples,
                                motion,
                                boxes.as_ref(),
                            )
                        };
                        // Saved even if the screen goes now, so the copy is never half made.
                        match library.save(&copy) {
                            Ok(_) => Ok(Some(copy)),
                            Err(e) => {
                                log::warn!("reframed copy: {e}");
                                Err(tr("Couldn't save the copy. The project is as it was."))
                            }
                        }
                    }
                    Ok(None) => Ok(None),
                    Err(e) => {
                        log::warn!("reframe: {e}");
                        Err(tr("Couldn't track the shots. The project is as it was."))
                    }
                };
                post(move |ui| finished(ui, run, outcome));
            });
    }

    fn show_progress(&self, ui: &Rc<Ui>) {
        let Some(creating) = &self.creating else {
            return;
        };
        let p = f32::from_bits(creating.progress.load(Ordering::Relaxed));
        let state = ui.window.global::<ReframeState>();
        state.set_progress(p);
        let percent = format!("{}%", (p * 100.0).round() as i32);
        state.set_progress_label(trf("Tracking every shot · {}", &[&percent]).into());
    }

    fn stop_creating(&mut self) {
        if let Some(creating) = self.creating.take() {
            creating.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Back to the editor; tracking stops and the project stays as it was.
    fn back(&mut self, ui: &Rc<Ui>) {
        self.stop_creating();
        self.session += 1;
        self.generation += 1;
        self.source = None;
        self.project = None;
        let state = ui.window.global::<ReframeState>();
        state.set_source(Image::default());
        state.set_result(Image::default());
        state.set_creating(false);
        ui.window.set_screen(Screen::Editor);
        ui.window.invoke_focus_shortcuts();
    }
}

/// Create is done: the copy opens in the editor, or the screen says why it isn't there.
fn finished(ui: &Rc<Ui>, run: u64, outcome: Result<Option<Project>, String>) {
    let current = with_reframe(|r| r.creating.as_ref().is_some_and(|c| c.run == run));
    if !current {
        // Cancelled, or the screen was left: a copy made meanwhile stays in the library.
        return;
    }
    let copy = with_reframe(|r| {
        r.creating = None;
        match outcome {
            Ok(Some(copy)) => Some(copy),
            Ok(None) => {
                r.show(ui);
                None
            }
            Err(why) => {
                r.failure = Some(why);
                r.show(ui);
                None
            }
        }
    });
    let Some(copy) = copy else {
        return;
    };
    with_reframe(|r| {
        r.session += 1;
        r.generation += 1;
        r.project = None;
        r.source = None;
    });
    if let Some(editor) = ui.editor.borrow_mut().take() {
        editor.close();
    }
    // A new id, so nothing else has it open.
    ui.open_editor(copy).ok();
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Opens Auto-reframe on the open project (the format pill) once the event at hand is handled,
/// as it needs the editor.
pub fn open_later() {
    post(|ui| {
        let Some((project, playhead)) = ui.editor.borrow_mut().as_mut().map(|e| {
            e.pause();
            (e.project(), e.playhead())
        }) else {
            return;
        };
        with_reframe(|r| r.open(ui, project, playhead));
    });
}

/// A key no control took while Auto-reframe is on screen; whether it was used.
pub fn key(ui: &Rc<Ui>, text: &str) -> bool {
    if text != SharedString::from(Key::Escape).as_str() {
        return false;
    }
    with_reframe(|r| r.back(ui));
    true
}

/// Connects the screen's callbacks.
pub(super) fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<ReframeState>();
    state.on_back(|| with_ui(|ui| with_reframe(|r| r.back(ui))));
    state.on_ratio_changed(|i| {
        with_ui(|ui| {
            with_reframe(|r| {
                if let Some(&ratio) = usize::try_from(i).ok().and_then(|i| r.ratios.get(i)) {
                    r.ratio = ratio;
                    r.refresh(ui);
                }
            })
        })
    });
    state.on_follow_changed(|i| {
        with_ui(|ui| {
            with_reframe(|r| {
                if let Some(&follow) = usize::try_from(i).ok().and_then(|i| FOLLOWS.get(i)) {
                    r.follow = follow;
                    r.refresh(ui);
                }
            })
        })
    });
    // Camera motion shapes the path, which the preview shows once the masks are made.
    state.on_motion_changed(|motion| {
        with_ui(|ui| {
            with_reframe(|r| {
                let motion = (motion.round() as i32).clamp(0, 100);
                if motion != r.motion {
                    r.motion = motion;
                    r.refresh(ui);
                }
            })
        })
    });
    state.on_keep_inside_changed(|on| {
        with_ui(|ui| {
            with_reframe(|r| {
                r.keep_inside = on;
                r.refresh(ui);
            })
        })
    });
    state.on_create(|| with_ui(|ui| with_reframe(|r| r.create(ui))));
    state.on_cancel(|| {
        with_ui(|ui| {
            with_reframe(|r| {
                r.stop_creating();
                r.show(ui);
            })
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{Background, ClipType, Fit, Format, Layer, MediaAsset, MediaKind, MediaRef};

    /// Mobile `ReframeScreenTest.reframe`'s names: the copy is named after its format.
    #[test]
    fn the_copy_is_named_after_its_format() {
        assert_eq!(
            "Lisbon weekend · Shorts",
            copy_title("Lisbon weekend", AspectRatio::Portrait9x16)
        );
        assert_eq!("Square", copy_name(AspectRatio::Square1x1));
        assert_eq!("Portrait", copy_name(AspectRatio::Portrait4x5));
        assert_eq!("Wide", copy_name(AspectRatio::Landscape16x9));
    }

    /// Mobile `centred`: 9:16 in 16:9 is a tall strip in the middle; 16:9 in 1:1 a wide one.
    #[test]
    fn a_window_without_a_subject_is_the_largest_in_the_middle() {
        let tall = centred(AspectRatio::Landscape16x9, AspectRatio::Portrait9x16);
        let width = (9.0 / 16.0) / (16.0 / 9.0);
        assert!((tall.right - tall.left - width).abs() < 1e-6);
        assert!((tall.left + tall.right - 1.0).abs() < 1e-6);
        assert_eq!((0.0, 1.0), (tall.top, tall.bottom));
        let wide = centred(AspectRatio::Square1x1, AspectRatio::Landscape16x9);
        assert_eq!((0.0, 1.0), (wide.left, wide.right));
        assert!((wide.bottom - wide.top - 9.0 / 16.0).abs() < 1e-6);
    }

    fn project() -> Project {
        let mut asset = MediaAsset::new("m", "file:///nowhere/sunset.mp4", MediaKind::Video);
        asset.width = 1920;
        asset.height = 1080;
        asset.duration_us = 10_000_000;
        let clip = Clip {
            source: Some(MediaRef::new("m", 0, 10_000_000)),
            ..Clip::new("v", ClipType::Video, 0, 10_000_000)
        };
        Project {
            format: Format {
                ratio: AspectRatio::Landscape16x9,
                ..Format::default()
            },
            media: vec![asset],
            layers: vec![Layer {
                clips: vec![clip],
                ..Layer::new("L1")
            }],
            ..Project::new("lisbon", "Lisbon weekend")
        }
    }

    /// The window of a 16:9 clip reframed to 9:16 with the subject on the right: a full-height
    /// strip around it, as the board's window.
    #[test]
    fn the_window_shows_where_the_new_frame_cuts_the_picture() {
        let project = project();
        let clip = followed(&project, 5_000_000).expect("the clip under the playhead");
        assert_eq!("v", clip.id);
        assert!(followed(&project, 10_000_000).is_none());
        let samples = HashMap::from([(
            "v".to_string(),
            vec![(5_000_000, Some(Point::new(0.7, 0.5)))],
        )]);
        let copy = Reframe::apply(
            &project,
            AspectRatio::Portrait9x16,
            Follow::Subject,
            &samples,
            Reframe::DEFAULT_MOTION,
            None,
        );
        let moved = &copy.find_clip("v").unwrap().1;
        let shown = window(
            clip,
            moved,
            &project,
            &copy,
            Size::new(1920, 1080),
            5_000_000,
        );
        let width = (9.0 / 16.0) / (16.0 / 9.0);
        assert!((shown.right - shown.left - width).abs() < 1e-3, "{shown:?}");
        assert!(
            ((shown.left + shown.right) / 2.0 - 0.7).abs() < 1e-3,
            "{shown:?}"
        );
        assert!(shown.top.abs() < 1e-3 && (shown.bottom - 1.0).abs() < 1e-3);
    }

    /// A 16:9 project on `background`, with a video clip placed whole as it was added
    /// ([`MediaAsset::clip_on`]), the Blur/colour twin of [`project`].
    fn project_on(background: Background) -> Project {
        let mut asset = MediaAsset::new("m", "file:///nowhere/sunset.mp4", MediaKind::Video);
        asset.width = 1920;
        asset.height = 1080;
        asset.duration_us = 10_000_000;
        let clip = asset.clip_on("v", 0, background);
        Project {
            format: Format {
                ratio: AspectRatio::Landscape16x9,
                background,
                ..Format::default()
            },
            media: vec![asset],
            layers: vec![Layer {
                clips: vec![clip],
                ..Layer::new("L1")
            }],
            ..Project::new("lisbon", "Lisbon weekend")
        }
    }

    /// T4: #163. A Blur twin of [`the_window_shows_where_the_new_frame_cuts_the_picture`]: a
    /// clip placed whole (Fit) as it was added still follows and gives the same window.
    #[test]
    fn on_blur_the_window_still_follows_a_clip_added_whole() {
        let project = project_on(Background::Blur);
        let clip = followed(&project, 5_000_000).expect("the clip under the playhead");
        assert_eq!("v", clip.id);
        assert_eq!(Fit::Fit, clip.transform.value.fit);
        let samples = HashMap::from([(
            "v".to_string(),
            vec![(5_000_000, Some(Point::new(0.7, 0.5)))],
        )]);
        let copy = Reframe::apply(
            &project,
            AspectRatio::Portrait9x16,
            Follow::Subject,
            &samples,
            Reframe::DEFAULT_MOTION,
            None,
        );
        let moved = &copy.find_clip("v").unwrap().1;
        let shown = window(
            clip,
            moved,
            &project,
            &copy,
            Size::new(1920, 1080),
            5_000_000,
        );
        let width = (9.0 / 16.0) / (16.0 / 9.0);
        assert!((shown.right - shown.left - width).abs() < 1e-3, "{shown:?}");
        assert!(
            ((shown.left + shown.right) / 2.0 - 0.7).abs() < 1e-3,
            "{shown:?}"
        );
        assert!(shown.top.abs() < 1e-3 && (shown.bottom - 1.0).abs() < 1e-3);
    }

    /// Fixed, with nothing to follow, centres the window; the result note says what it does.
    #[test]
    fn fixed_centres_the_window() {
        let project = project();
        let shown = preview_without_models(&project, Follow::Fixed);
        let tall = centred(AspectRatio::Landscape16x9, AspectRatio::Portrait9x16);
        assert!((shown.left - tall.left).abs() < 1e-3, "{shown:?}");
        assert_eq!(
            "The crop stays in the middle of every shot. You can move it later with keyframes.",
            result_note(Follow::Fixed)
        );
    }

    /// The window with no sighting: the clip's crop centred, as `preview` does without models.
    fn preview_without_models(project: &Project, follow: Follow) -> TitleBox {
        let copy = Reframe::apply(
            project,
            AspectRatio::Portrait9x16,
            follow,
            &HashMap::new(),
            Reframe::DEFAULT_MOTION,
            None,
        );
        let clip = followed(project, 5_000_000).unwrap();
        let moved = &copy.find_clip("v").unwrap().1;
        window(
            clip,
            moved,
            project,
            &copy,
            Size::new(1920, 1080),
            5_000_000,
        )
    }
}
