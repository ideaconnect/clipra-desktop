//! The timeline's gestures with real pointer events (spec section 3.1): a click selects, a drag
//! moves a clip along and onto another layer, the selected clip's handles trim, and the wheel
//! scrolls or, with Ctrl, zooms. Rendered with Slint's software renderer, no window system.

use std::cell::RefCell;
use std::rc::Rc;

use clipra_ui::{ClipKind, LayerView, TimelineClipView, TimelineTestWindow};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};

struct TestPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

/// The lanes start right of the 120 px header column (and its 1 px border); L1 is at 230 px,
/// 32 px tall, and L2 at 192 px (the design tokens).
const LANES_X: f32 = 121.0;
const L1_MIDDLE: f32 = 246.0;
const L2_MIDDLE: f32 = 208.0;

#[derive(Debug, PartialEq)]
enum Event {
    Clicked(i32),
    Moved(i32, f32, i32),
    Trimmed(i32, bool, f32),
    Scrolled(f32),
    Zoomed(f32, f32),
    KeyframeClicked(i32, i32),
    KeyframeMoved(i32, i32, f32),
}

struct Harness {
    window: Rc<MinimalSoftwareWindow>,
    ui: TimelineTestWindow,
    events: Rc<RefCell<Vec<Event>>>,
}

impl Harness {
    /// Two clips on L1: 0 from 100 to 300 px (selected), 1 from 320 to 420 px.
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestPlatform {
            window: window.clone(),
        }))
        .expect("one platform per test thread");
        let ui = TimelineTestWindow::new().unwrap();
        let clip = |x: f32, width: f32, selected: bool| TimelineClipView {
            x,
            width,
            lane: 0,
            kind: ClipKind::Video,
            label: "clip.mp4".into(),
            selected,
            // The selected clip has a keyframe 100 px in.
            keyframes: if selected {
                ModelRc::new(VecModel::from(vec![100.0]))
            } else {
                ModelRc::default()
            },
            ..Default::default()
        };
        ui.set_clips(ModelRc::new(VecModel::from(vec![
            clip(100.0, 200.0, true),
            clip(320.0, 100.0, false),
        ])));
        ui.set_layers(ModelRc::new(VecModel::from(vec![LayerView::default()])));
        let events = Rc::new(RefCell::new(Vec::new()));
        let e = events.clone();
        ui.on_clicked(move |i| e.borrow_mut().push(Event::Clicked(i)));
        let e = events.clone();
        ui.on_clip_moved(move |i, dx, lane| e.borrow_mut().push(Event::Moved(i, dx, lane)));
        let e = events.clone();
        ui.on_clip_trimmed(move |i, s, dx| e.borrow_mut().push(Event::Trimmed(i, s, dx)));
        let e = events.clone();
        ui.on_scrolled(move |dx| e.borrow_mut().push(Event::Scrolled(dx)));
        let e = events.clone();
        ui.on_zoomed(move |steps, at| e.borrow_mut().push(Event::Zoomed(steps, at)));
        let e = events.clone();
        ui.on_keyframe_clicked(move |i, k| e.borrow_mut().push(Event::KeyframeClicked(i, k)));
        let e = events.clone();
        ui.on_keyframe_moved(move |i, k, dx| e.borrow_mut().push(Event::KeyframeMoved(i, k, dx)));
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(1000, 271));
        let harness = Self { window, ui, events };
        harness.settle();
        harness
    }

    fn settle(&self) {
        slint::platform::update_timers_and_animations();
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            let mut pixels = vec![
                slint::platform::software_renderer::PremultipliedRgbaColor::default();
                1000 * 271
            ];
            renderer.render(&mut pixels, 1000);
        });
    }

    fn send(&self, event: WindowEvent) {
        self.window.dispatch_event(event);
        self.settle();
    }

    /// Presses at (x, y) in lanes coordinates, moves through `path`, releases at its end.
    fn drag(&self, from: (f32, f32), path: &[(f32, f32)]) {
        let at = |(x, y): (f32, f32)| LogicalPosition::new(LANES_X + x, y);
        self.send(WindowEvent::PointerMoved { position: at(from) });
        self.send(WindowEvent::PointerPressed {
            position: at(from),
            button: PointerEventButton::Left,
        });
        for &p in path {
            self.send(WindowEvent::PointerMoved { position: at(p) });
        }
        let end = path.last().copied().unwrap_or(from);
        self.send(WindowEvent::PointerReleased {
            position: at(end),
            button: PointerEventButton::Left,
        });
    }

    fn events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
}

#[test]
fn timeline_gestures() {
    let h = Harness::new();

    // A click on the second clip selects it and moves nothing.
    h.drag((370.0, L1_MIDDLE), &[]);
    assert_eq!(h.events(), [Event::Clicked(1)]);

    // A drag of the second clip 60 px right, in steps, and up onto L2.
    h.drag(
        (370.0, L1_MIDDLE),
        &[(380.0, L1_MIDDLE), (400.0, 230.0), (430.0, L2_MIDDLE)],
    );
    let events = h.events();
    assert_eq!(events[0], Event::Clicked(1));
    match events[1] {
        Event::Moved(1, dx, 1) => assert!((dx - 60.0).abs() < 1.0, "moved {dx} px"),
        ref other => panic!("expected a move onto L2, got {other:?}"),
    }

    // The selected clip's keyframe marker (at 200 px, 7 px from its top): a click goes to it, a
    // drag moves it.
    h.drag((200.0, 237.0), &[]);
    assert!(h.events().contains(&Event::KeyframeClicked(0, 0)));
    h.drag((200.0, 237.0), &[(205.0, 237.0), (225.0, 237.0)]);
    let events = h.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::KeyframeMoved(0, 0, dx) if (dx - 25.0).abs() < 1.0)),
        "a keyframe dragged: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, Event::Moved(..))),
        "{events:?}"
    );

    // The selected first clip's left handle (its first 12 px) dragged 30 px right trims it.
    h.drag(
        (107.0, L1_MIDDLE),
        &[(117.0, L1_MIDDLE), (137.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Trimmed(0, true, dx) if (dx - 30.0).abs() < 1.0)),
        "trim from the left handle: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, Event::Moved(..))),
        "{events:?}"
    );

    // The right handle dragged 40 px left.
    h.drag(
        (294.0, L1_MIDDLE),
        &[(284.0, L1_MIDDLE), (254.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Trimmed(0, false, dx) if (dx + 40.0).abs() < 1.0)),
        "trim from the right handle: {events:?}"
    );

    // The wheel scrolls; with Ctrl it zooms around the pointer.
    let at = LogicalPosition::new(LANES_X + 500.0, 100.0);
    h.send(WindowEvent::PointerMoved { position: at });
    h.send(WindowEvent::PointerScrolled {
        position: at,
        delta_x: 0.0,
        delta_y: -120.0,
    });
    assert_eq!(h.events(), [Event::Scrolled(120.0)]);
    h.send(WindowEvent::KeyPressed {
        text: slint::platform::Key::Control.into(),
    });
    h.send(WindowEvent::PointerScrolled {
        position: at,
        delta_x: 0.0,
        delta_y: 120.0,
    });
    h.send(WindowEvent::KeyReleased {
        text: slint::platform::Key::Control.into(),
    });
    assert_eq!(h.events(), [Event::Zoomed(1.0, 500.0)]);

    // A library item dragged over the lanes: the lane and the time (timeline pixels, scroll
    // included) under the pointer; off the lanes, none.
    h.ui.set_scroll(40.0);
    h.ui.set_probe(true);
    h.ui.set_probe_x(LANES_X + 200.0);
    h.ui.set_probe_y(L2_MIDDLE);
    h.settle();
    assert_eq!(h.ui.get_drop_lane(), 1);
    assert!(
        (h.ui.get_drop_x() - 240.0).abs() < 0.5,
        "{}",
        h.ui.get_drop_x()
    );
    h.ui.set_probe_y(L1_MIDDLE);
    h.settle();
    assert_eq!(h.ui.get_drop_lane(), 0);
    h.ui.set_probe_x(50.0);
    h.settle();
    assert_eq!(h.ui.get_drop_lane(), -1, "over the layer headers");
    h.ui.set_probe(false);
    h.settle();
    assert_eq!(h.ui.get_drop_lane(), -1);
    drop(h.ui);
}

/// A 10-minute clip at the default zoom is 30458 px wide, more than a GPU texture can be (16384
/// px on most). The clip's rounded clipping renders into a layer of its own size, so it covers
/// only the part of the clip in view; the clip still takes clicks and drags anywhere in view.
#[test]
fn a_long_clip_draws_only_the_part_in_view() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width: 30458.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "bbb.mp4".into(),
        ..Default::default()
    }])));
    let widest = |h: &Harness| {
        i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, "Timeline::view")
            .map(|v| v.size().width)
            .fold(0.0, f32::max)
    };
    for scroll in [0.0, 12000.0, 30000.0] {
        h.ui.set_scroll(scroll);
        h.settle();
        let width = widest(&h);
        // The lanes are 879 px wide; 16 px more on each side keeps the cut corners out of view.
        assert!(
            width > 0.0 && width <= 879.0 + 32.0,
            "at {scroll} px the clipped part is {width} px wide"
        );
    }

    h.ui.set_scroll(12000.0);
    h.settle();
    h.drag((400.0, L1_MIDDLE), &[]);
    assert_eq!(h.events(), [Event::Clicked(0)]);
    h.drag(
        (400.0, L1_MIDDLE),
        &[(410.0, L1_MIDDLE), (450.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Moved(0, dx, 0) if (dx - 50.0).abs() < 1.0)),
        "a drag in the middle of a long clip: {events:?}"
    );
    drop(h.ui);
}
