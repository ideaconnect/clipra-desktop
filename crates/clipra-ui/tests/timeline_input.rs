//! The timeline's gestures with real pointer events (spec section 3.1): a click selects, with Ctrl
//! or Shift it adds the clip to the selection or takes it out, a drag on an empty place draws a
//! rectangle that selects, a drag moves a clip (and the rest of the selection) along and onto
//! another layer, the selected clip's handles trim, a layer header dragged up or down reorders the
//! layers, and the wheel scrolls or, with Ctrl, zooms. Rendered with Slint's software renderer,
//! no window system.

use std::cell::RefCell;
use std::rc::Rc;

use clipra_ui::{ClipKind, LayerView, TimelineClipView, TimelineTestWindow};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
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
/// L3 is at 130 px, 56 px tall; L4 at 90 px, 34 px tall.
const L3_MIDDLE: f32 = 158.0;
const L4_MIDDLE: f32 = 107.0;
/// In a layer header, on its number chip: left of the hide, mute and lock toggles (the hide
/// toggle is 42 to 66 px).
const HEADER_X: f32 = 20.0;
const HIDE_TOGGLE_X: f32 = 54.0;

#[derive(Debug, PartialEq)]
enum Event {
    Clicked(i32),
    Toggled(i32),
    /// A rectangle dragged over the lanes: from x, to x (timeline pixels), the lowest and the
    /// highest lane it touches, and whether it adds to the selection.
    Marquee(f32, f32, i32, i32, bool),
    Moved(i32, f32, i32),
    Trimmed(i32, bool, f32),
    Scrolled(f32),
    Zoomed(f32, f32),
    KeyframeClicked(i32, i32),
    KeyframeMoved(i32, i32, f32),
    LayerMoved(i32, i32),
    LayerHidden(i32),
    MissingClicked(i32),
}

struct Harness {
    window: Rc<MinimalSoftwareWindow>,
    ui: TimelineTestWindow,
    events: Rc<RefCell<Vec<Event>>>,
    /// The pixels `settle()` last rendered, so a test can read one back (#63).
    pixels: RefCell<Vec<slint::platform::software_renderer::PremultipliedRgbaColor>>,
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
        ui.on_toggled(move |i| e.borrow_mut().push(Event::Toggled(i)));
        let e = events.clone();
        ui.on_marquee_selected(move |from, to, low, high, add| {
            e.borrow_mut()
                .push(Event::Marquee(from, to, low, high, add))
        });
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
        let e = events.clone();
        ui.on_layer_moved(move |l, to| e.borrow_mut().push(Event::LayerMoved(l, to)));
        let e = events.clone();
        ui.on_layer_visibility_toggled(move |l| e.borrow_mut().push(Event::LayerHidden(l)));
        let e = events.clone();
        ui.on_missing_clicked(move |i| e.borrow_mut().push(Event::MissingClicked(i)));
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(1000, 271));
        let pixels = RefCell::new(vec![
            slint::platform::software_renderer::PremultipliedRgbaColor::default();
            1000 * 271
        ]);
        let harness = Self {
            window,
            ui,
            events,
            pixels,
        };
        harness.settle();
        harness
    }

    fn settle(&self) {
        slint::platform::update_timers_and_animations();
        self.window.request_redraw();
        let mut pixels = self.pixels.borrow_mut();
        self.window.draw_if_needed(|renderer| {
            renderer.render(pixels.as_mut_slice(), 1000);
        });
    }

    /// The colour `settle()` last rendered at (x, y) in window coordinates, as (red, green,
    /// blue): every fill this file reads is opaque, so alpha does not matter.
    fn pixel_rgb(&self, x: f32, y: f32) -> (u8, u8, u8) {
        let pixels = self.pixels.borrow();
        let c = pixels[y.round() as usize * 1000 + x.round() as usize];
        (c.red, c.green, c.blue)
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

    /// `count` plain layers, L1 to L`count`.
    fn set_layers(&self, count: usize) {
        self.ui.set_layers(ModelRc::new(VecModel::from(vec![
            LayerView::default();
            count
        ])));
        self.settle();
    }

    /// Presses the left button at (x, y) in window coordinates.
    fn press(&self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
    }

    fn move_to(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
    }

    fn release(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    fn key(&self, key: Key) {
        self.send(WindowEvent::KeyPressed { text: key.into() });
        self.send(WindowEvent::KeyReleased { text: key.into() });
    }

    /// Runs `gesture` with `modifier` (`Key::Control`, `Key::Shift`) held.
    fn holding(&self, modifier: Key, gesture: impl FnOnce()) {
        self.send(WindowEvent::KeyPressed {
            text: modifier.into(),
        });
        gesture();
        self.send(WindowEvent::KeyReleased {
            text: modifier.into(),
        });
    }

    /// The middle of the line showing where a dragged layer would land (window coordinates), if
    /// it is shown.
    fn landing_mark(&self) -> Option<f32> {
        i_slint_backend_testing::ElementHandle::find_by_element_id(
            &self.ui,
            "Timeline::layer-landing-mark",
        )
        .next()
        .map(|mark| mark.absolute_position().y + mark.size().height / 2.0)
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

/// `width`-px clips on L1 at each of `xs` (timeline pixels), those at the indices in `selected`
/// selected.
fn clips_at(h: &Harness, xs: &[f32], width: f32, selected: &[usize]) {
    h.ui.set_clips(ModelRc::new(VecModel::from(
        xs.iter()
            .enumerate()
            .map(|(i, &x)| TimelineClipView {
                x,
                width,
                lane: 0,
                kind: ClipKind::Video,
                label: "clip.mp4".into(),
                selected: selected.contains(&i),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    h.settle();
}

/// A trim handle takes the pointer 12 px past its clip's edge too, over the neighbour's edge,
/// so it stays 24 px wide on a clip too narrow to give it 24 px inside (#100): here a 40 px
/// clip, under a second at the default zoom, between two others. They are drawn 121 to 159,
/// 161 to 199 and 201 to 239 px.
#[test]
fn trim_handles_reach_past_a_narrow_clips_edges() {
    let h = Harness::new();
    clips_at(&h, &[120.0, 160.0, 200.0], 40.0, &[1]);

    // Pressed 6 px left of its left edge, on its neighbour, and dragged 10 px right.
    h.drag(
        (155.0, L1_MIDDLE),
        &[(160.0, L1_MIDDLE), (165.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        matches!(events[..], [Event::Trimmed(1, true, dx)] if (dx - 10.0).abs() < 1.0),
        "6 px outside the left edge: {events:?}"
    );

    // Pressed 6 px right of its right edge, on the other neighbour, and dragged 10 px left.
    h.drag(
        (205.0, L1_MIDDLE),
        &[(200.0, L1_MIDDLE), (195.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        matches!(events[..], [Event::Trimmed(1, false, dx)] if (dx + 10.0).abs() < 1.0),
        "6 px outside the right edge: {events:?}"
    );

    // Past the 12 px, the neighbours have their clicks.
    h.drag((147.0, L1_MIDDLE), &[]);
    assert_eq!(h.events(), [Event::Clicked(0)]);
    h.drag((213.0, L1_MIDDLE), &[]);
    assert_eq!(h.events(), [Event::Clicked(2)]);

    // A press on the clip's middle still moves it.
    h.drag(
        (180.0, L1_MIDDLE),
        &[(190.0, L1_MIDDLE), (200.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert_eq!(events[0], Event::Clicked(1));
    assert!(
        matches!(events[1], Event::Moved(1, dx, 0) if (dx - 20.0).abs() < 1.0),
        "{events:?}"
    );
    drop(h.ui);
}

/// Where two selected clips meet (Ctrl+A selects every clip), each one's bar trims that clip,
/// not the neighbour whose handle reaches over it (#100). The clips are drawn 101 to 139 px and
/// 141 to 179 px.
#[test]
fn where_two_selected_clips_meet_each_bar_trims_its_own_clip() {
    let h = Harness::new();
    clips_at(&h, &[100.0, 140.0], 40.0, &[0, 1]);

    // The first clip's right bar, 2 px in from its edge.
    h.drag(
        (137.0, L1_MIDDLE),
        &[(132.0, L1_MIDDLE), (127.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        matches!(events[..], [Event::Trimmed(0, false, dx)] if (dx + 10.0).abs() < 1.0),
        "the first clip's right bar: {events:?}"
    );

    // The second clip's left bar, 2 px in from its edge.
    h.drag(
        (143.0, L1_MIDDLE),
        &[(148.0, L1_MIDDLE), (153.0, L1_MIDDLE)],
    );
    let events = h.events();
    assert!(
        matches!(events[..], [Event::Trimmed(1, true, dx)] if (dx - 10.0).abs() < 1.0),
        "the second clip's left bar: {events:?}"
    );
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

/// A layer header dragged up or down moves the layer (#8): past 4 px the drag shows a line
/// where the layer would land, and the release moves it there. A click on the header still does
/// nothing, and its toggles keep their clicks.
#[test]
fn a_layer_header_dragged_moves_the_layer() {
    let h = Harness::new();
    h.set_layers(4);

    // A press and release on the header moves nothing; nor does a move within 4 px.
    h.press(HEADER_X, L1_MIDDLE);
    h.release(HEADER_X, L1_MIDDLE);
    assert_eq!(h.events(), []);
    h.press(HEADER_X, L1_MIDDLE);
    h.move_to(HEADER_X, L1_MIDDLE - 3.0);
    assert_eq!(h.ui.get_layer_landing(), -1);
    h.release(HEADER_X, L1_MIDDLE - 3.0);
    assert_eq!(h.events(), []);

    // The hide toggle in the header keeps its click.
    h.press(HIDE_TOGGLE_X, L1_MIDDLE);
    h.release(HIDE_TOGGLE_X, L1_MIDDLE);
    assert_eq!(h.events(), [Event::LayerHidden(0)]);

    // L1 dragged up, in steps, to the upper half of L3: it would land above L3 (index 2), and
    // the line is between L3 (top at 130 px) and L4 (bottom at 124 px).
    h.press(HEADER_X, L1_MIDDLE);
    h.move_to(HEADER_X, L1_MIDDLE - 10.0);
    h.move_to(HEADER_X, L2_MIDDLE);
    h.move_to(HEADER_X, L3_MIDDLE - 18.0);
    assert_eq!(h.ui.get_layer_landing(), 2);
    let mark = h.landing_mark().expect("a line where L1 would land");
    assert!((mark - 127.0).abs() < 1.0, "the line at {mark} px");
    h.release(HEADER_X, L3_MIDDLE - 18.0);
    assert_eq!(h.events(), [Event::LayerMoved(0, 2)]);
    assert_eq!(h.ui.get_layer_landing(), -1);
    assert_eq!(h.landing_mark(), None);
    drop(h.ui);
}

/// A drag that ends where it started, or that Esc cancels, moves nothing.
#[test]
fn a_layer_drag_back_to_its_place_or_cancelled_moves_nothing() {
    let h = Harness::new();
    h.set_layers(4);

    // Up to L3 and back over L1's own lane: no line there, and the release moves nothing.
    h.press(HEADER_X, L1_MIDDLE);
    h.move_to(HEADER_X, L3_MIDDLE - 15.0);
    assert_eq!(h.ui.get_layer_landing(), 2);
    h.move_to(HEADER_X, L1_MIDDLE + 2.0);
    assert_eq!(h.ui.get_layer_landing(), 0);
    assert_eq!(h.landing_mark(), None, "no line where nothing would move");
    h.release(HEADER_X, L1_MIDDLE + 2.0);
    assert_eq!(h.events(), []);

    // L2 dragged over the lower half of L4, then Esc: the drag ends, and moving on before the
    // release starts no new one.
    h.press(HEADER_X, L2_MIDDLE);
    h.move_to(HEADER_X, L4_MIDDLE + 8.0);
    assert_eq!(h.ui.get_layer_landing(), 2);
    assert!(h.landing_mark().is_some());
    h.key(Key::Escape);
    assert_eq!(h.ui.get_layer_landing(), -1);
    assert_eq!(h.landing_mark(), None);
    h.move_to(HEADER_X, L4_MIDDLE - 10.0);
    assert_eq!(h.ui.get_layer_landing(), -1);
    h.release(HEADER_X, L4_MIDDLE - 10.0);
    assert_eq!(h.events(), []);

    // The next drag works again: L2 to the lower half of L1, under it (the line just below L1).
    h.press(HEADER_X, L2_MIDDLE);
    h.move_to(HEADER_X, L1_MIDDLE + 9.0);
    assert_eq!(h.ui.get_layer_landing(), 0);
    let mark = h.landing_mark().expect("a line below L1");
    assert!((mark - 265.0).abs() < 1.0, "the line at {mark} px");
    h.release(HEADER_X, L1_MIDDLE + 9.0);
    assert_eq!(h.events(), [Event::LayerMoved(1, 0)]);
    drop(h.ui);
}

/// Where a dragged layer lands: over the upper half of a lane, above that layer; over the lower
/// half, below it; past the top layer, on top. Dragging L2 of four layers.
#[test]
fn a_dragged_layer_lands_by_the_half_of_the_lane_under_the_pointer() {
    let h = Harness::new();
    h.set_layers(4);
    h.press(HEADER_X, L2_MIDDLE);
    h.move_to(HEADER_X, L2_MIDDLE - 6.0);
    for (y, landing) in [
        // L1: lower half below it, upper half above it (L2's own place).
        (L1_MIDDLE + 9.0, 0),
        (L1_MIDDLE - 9.0, 1),
        // L2 itself, both halves.
        (L2_MIDDLE + 9.0, 1),
        (L2_MIDDLE - 9.0, 1),
        // L3: lower half under it (L2's own place), upper half above it.
        (L3_MIDDLE + 14.0, 1),
        (L3_MIDDLE - 14.0, 2),
        // L4, the top layer: lower half under it, upper half on top.
        (L4_MIDDLE + 9.0, 2),
        (L4_MIDDLE - 9.0, 3),
        // The empty lanes above the top layer: on top.
        (75.0, 3),
        (35.0, 3),
    ] {
        h.move_to(HEADER_X, y);
        assert_eq!(h.ui.get_layer_landing(), landing, "at {y} px");
    }
    h.release(HEADER_X, 35.0);
    assert_eq!(h.events(), [Event::LayerMoved(1, 3)]);
    drop(h.ui);
}

/// The text of the named element's default accessible label (its own rendered text, since
/// `Text` elements carry it unless the role is overridden to `none`).
fn text_of(h: &Harness, id: &str) -> Option<String> {
    i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, id)
        .next()
        .and_then(|e| e.accessible_label())
        .map(|s| s.to_string())
}

fn fx_badge_count(h: &Harness) -> usize {
    i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, "Timeline::fx-badge").count()
}

fn duration_badge_count(h: &Harness) -> usize {
    i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, "Timeline::duration-badge")
        .count()
}

/// The "fx N" badge (mobile #29): only on a clip that has effects and is at least 90 px wide,
/// however many clips are selected.
#[test]
fn fx_badge_shows_only_with_effects_and_room() {
    let h = Harness::new();
    let clip = |width: f32, effect_count: i32, selected: bool| TimelineClipView {
        width,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        effect_count,
        selected,
        ..Default::default()
    };

    // No effects: never shown, however wide.
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(300.0, 0, false)])));
    h.settle();
    assert_eq!(fx_badge_count(&h), 0, "no effects");

    // Effects, but narrower than the 90 px minimum: not shown.
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(89.0, 2, false)])));
    h.settle();
    assert_eq!(fx_badge_count(&h), 0, "89 px, just under the minimum");

    // Exactly 90 px: shown, with the effect count, selected or not.
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(90.0, 2, false)])));
    h.settle();
    assert_eq!(fx_badge_count(&h), 1, "90 px, at the minimum");
    assert_eq!(text_of(&h, "Timeline::fx-text"), Some("fx 2".to_string()));

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(90.0, 2, true)])));
    h.settle();
    assert_eq!(fx_badge_count(&h), 1, "90 px, selected");
    assert_eq!(text_of(&h, "Timeline::fx-text"), Some("fx 2".to_string()));
    drop(h.ui);
}

/// A rectangle given as (x, y, width, height) in window coordinates, for a named element.
fn rect_of(h: &Harness, id: &str) -> Option<(f32, f32, f32, f32)> {
    i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, id)
        .next()
        .map(|e| {
            let p = e.absolute_position();
            let s = e.size();
            (p.x, p.y, s.width, s.height)
        })
}

/// Every keyframe marker's rect (window coordinates), sorted by `x`: the keyframes loop keeps
/// `c.keyframes`' own sorted order (`keyframe_times`), so this matches the keyframes' order too.
fn marker_rects(h: &Harness) -> Vec<(f32, f32, f32, f32)> {
    let mut rects: Vec<(f32, f32, f32, f32)> =
        i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, "Timeline::marker")
            .map(|e| {
                let p = e.absolute_position();
                let s = e.size();
                (p.x, p.y, s.width, s.height)
            })
            .collect();
    rects.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    rects
}

/// Two rectangles, each (x, y, width, height), share no pixel.
fn disjoint(
    (x1, y1, w1, h1): (f32, f32, f32, f32),
    (x2, y2, w2, h2): (f32, f32, f32, f32),
) -> bool {
    x1 + w1 <= x2 || x2 + w2 <= x1 || y1 + h1 <= y2 || y2 + h2 <= y1
}

/// The lanes span (LANES_X, LANES_X + 879) horizontally (see `a_long_clip_draws_only_the_part_in_view`).
const LANES_RIGHT: f32 = LANES_X + 879.0;

/// A rectangle lies inside the lanes' horizontal span.
fn inside_the_lanes((x, _, w, _): (f32, f32, f32, f32)) -> bool {
    x >= LANES_X && x + w <= LANES_RIGHT
}

/// A linked clip with effects (#9, finding 1 of PR #63's review): the fx badge moves clear of
/// the link mark instead of painting over it.
#[test]
fn fx_badge_moves_clear_of_the_link_mark_when_linked() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width: 200.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        linked: true,
        effect_count: 2,
        ..Default::default()
    }])));
    h.settle();
    let fx = rect_of(&h, "Timeline::fx-badge").expect("fx badge shown");
    let link = rect_of(&h, "Timeline::link-icon").expect("link mark shown");
    assert!(
        disjoint(fx, link),
        "fx badge {fx:?} overlaps the link mark {link:?}"
    );
    drop(h.ui);
}

/// The fx badge stays inside the lanes (#9, finding 1) when the clip runs past the view, at a
/// few scroll positions, the way `a_long_clip_draws_only_the_part_in_view` checks the clip body.
#[test]
fn fx_badge_stays_inside_the_lanes_when_the_clip_runs_past_the_view() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width: 2000.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        effect_count: 2,
        ..Default::default()
    }])));
    for scroll in [0.0, 500.0, 1200.0] {
        h.ui.set_scroll(scroll);
        h.settle();
        let fx = rect_of(&h, "Timeline::fx-badge").expect("fx badge shown");
        assert!(inside_the_lanes(fx), "at scroll {scroll}: {fx:?}");
    }
    drop(h.ui);
}

/// The selected clip's duration badge ("9.2s", one decimal), at a few lengths, in English and
/// Polish (finding 4 of PR #63's review): the point follows the interface language, like the
/// spoken duration already does.
#[test]
fn duration_badge_shows_one_decimal() {
    let h = Harness::new();
    let clip = |width: f32| TimelineClipView {
        width,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        ..Default::default()
    };
    // The default zoom is 48 px/s (`Theme.timeline-pixels-per-second`). Each clip stays wide
    // enough that the badge is shown (round 2, finding 2 made a too-narrow clip hide it
    // instead, covered separately below): a 1 or 0.5 second clip at this zoom would not be.
    for (width, expected) in [
        (48.0 * 9.24, "9.2s"),
        (48.0 * 25.0, "25.0s"),
        (48.0 * 3.5, "3.5s"),
    ] {
        h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(width)])));
        h.settle();
        assert_eq!(
            text_of(&h, "Timeline::duration-text"),
            Some(expected.to_string()),
            "at {width} px"
        );
    }

    // In Polish, as the clip's spoken duration already does (accessibility.rs:1358, :1376).
    slint::select_bundled_translation("pl").unwrap();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(48.0 * 9.24)])));
    h.settle();
    assert_eq!(
        text_of(&h, "Timeline::duration-text"),
        Some("9,2s".to_string())
    );
    slint::select_bundled_translation("").unwrap();
    drop(h.ui);
}

/// The duration badge follows a trim handle while it is dragged, not only once it is released
/// (#9): a clip 10 s long (480 px at 48 px/s), its left handle dragged 1 s (48 px) to the right.
#[test]
fn duration_badge_follows_a_trim_handle_while_dragging() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 100.0,
        width: 480.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        ..Default::default()
    }])));
    h.settle();
    assert_eq!(
        text_of(&h, "Timeline::duration-text"),
        Some("10.0s".to_string())
    );

    // The left handle (the clip's first 24 px) pressed 10 px in and dragged 48 px right.
    h.press(LANES_X + 110.0, L1_MIDDLE);
    h.move_to(LANES_X + 158.0, L1_MIDDLE);
    assert_eq!(
        text_of(&h, "Timeline::duration-text"),
        Some("9.0s".to_string()),
        "mid-drag, before the release"
    );
    h.release(LANES_X + 158.0, L1_MIDDLE);
    let events = h.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Trimmed(0, true, dx) if (dx - 48.0).abs() < 1.0)),
        "{events:?}"
    );
    drop(h.ui);
}

/// The duration badge stays inside the lanes (finding 3 of PR #63's review) when the clip runs
/// past the view, at a few scroll positions, mirroring the fx badge's own test above.
#[test]
fn duration_badge_stays_inside_the_lanes_when_the_clip_runs_past_the_view() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width: 2000.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        ..Default::default()
    }])));
    for scroll in [0.0, 500.0, 1200.0] {
        h.ui.set_scroll(scroll);
        h.settle();
        let badge = rect_of(&h, "Timeline::duration-badge").expect("duration badge shown");
        assert!(inside_the_lanes(badge), "at scroll {scroll}: {badge:?}");
    }
    drop(h.ui);
}

/// On a clip too narrow for the duration badge's own width plus its margins, the badge is
/// hidden entirely rather than shown cut off (round 2, finding 2): the old clamp only kept `x`
/// from going negative, which still cropped the leading digit once the clip was narrower than
/// the badge plus its margin (here 22 px against a 34 px badge). The clip's spoken accessible
/// label gives the duration either way.
#[test]
fn duration_badge_hides_rather_than_crops_on_a_narrow_clip() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        width: 24.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        duration: "0.5 seconds".into(),
        ..Default::default()
    }])));
    h.settle();
    assert_eq!(
        duration_badge_count(&h),
        0,
        "too narrow for the badge plus its margin: hidden, not cropped"
    );
    assert_eq!(
        text_of(&h, "Timeline::clip"),
        Some("Video clip.mp4, 0.5 seconds, layer L1, selected".to_string()),
        "the accessible label still gives the duration"
    );
    drop(h.ui);
}

/// A long clip scrolled until only a sliver of it is in view hides the duration badge instead
/// of cropping it (round 2, finding 2): the visible span is narrower than the badge plus its
/// margin, taking `duration_badge_stays_inside_the_lanes_when_the_clip_runs_past_the_view`'s
/// scroll a long way further, down to about 20 px still in view.
#[test]
fn duration_badge_hides_when_only_a_sliver_of_the_clip_is_in_view() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width: 2000.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        ..Default::default()
    }])));
    h.ui.set_scroll(1980.0);
    h.settle();
    assert_eq!(
        duration_badge_count(&h),
        0,
        "only a sliver of the clip in view: hidden, not cropped"
    );
    drop(h.ui);
}

/// On every lane, a selected clip that is linked, has sound and has effects shows the duration
/// badge apart from both the "fx N" badge and the link mark (round 2, finding 1): a bottom-right
/// badge only had room to spare on L3 (56 px tall); every shorter lane moves it up next to the
/// label row instead, clear of the other two.
#[test]
fn duration_badge_stays_apart_from_the_fx_badge_and_link_mark_on_every_lane() {
    let h = Harness::new();
    for lane in 0..6 {
        h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
            width: 300.0,
            lane,
            kind: ClipKind::Video,
            label: "clip.mp4".into(),
            selected: true,
            linked: true,
            effect_count: 2,
            wave: ModelRc::new(VecModel::from(vec![0.5, 0.5])),
            ..Default::default()
        }])));
        h.settle();
        let duration = rect_of(&h, "Timeline::duration-badge").expect("duration badge shown");
        let fx = rect_of(&h, "Timeline::fx-badge").expect("fx badge shown");
        let link = rect_of(&h, "Timeline::link-icon").expect("link mark shown");
        assert!(
            disjoint(duration, fx),
            "lane {lane}: duration {duration:?} overlaps fx {fx:?}"
        );
        assert!(
            disjoint(duration, link),
            "lane {lane}: duration {duration:?} overlaps the link mark {link:?}"
        );
    }
    drop(h.ui);
}

/// Mid-drag, the duration badge keeps its 16 px gap from the clip's own live right edge for
/// both trim handles dragged outward (round 2, finding 3): the old `x` formula's
/// `c.width - self.width` term pinned it to the clip's pre-trim width, so it fell behind while
/// the clip grew. A 200 px clip on L1 (a short lane, with neither link nor effects, so nothing
/// else to clear), each handle dragged 60 px outward.
#[test]
fn duration_badge_keeps_its_gap_while_a_trim_handle_drags_outward() {
    fn right_edge_gap(h: &Harness) -> f32 {
        let view = rect_of(h, "Timeline::view").expect("the clip's view rect");
        let badge = rect_of(h, "Timeline::duration-badge").expect("duration badge shown");
        (view.0 + view.2) - (badge.0 + badge.2)
    }

    let h = Harness::new();
    let clip = || TimelineClipView {
        x: 100.0,
        width: 200.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        ..Default::default()
    };

    // The right handle, dragged right (outward): the clip's right edge, and the badge, must
    // move together.
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip()])));
    h.settle();
    assert!(
        (right_edge_gap(&h) - 16.0).abs() < 1.0,
        "before the drag: gap {}",
        right_edge_gap(&h)
    );
    h.press(LANES_X + 100.0 + 200.0 - 10.0, L1_MIDDLE);
    h.move_to(LANES_X + 100.0 + 200.0 - 10.0 + 60.0, L1_MIDDLE);
    assert!(
        (right_edge_gap(&h) - 16.0).abs() < 1.0,
        "right handle, mid-drag: gap {}",
        right_edge_gap(&h)
    );
    h.release(LANES_X + 100.0 + 200.0 - 10.0 + 60.0, L1_MIDDLE);

    // The left handle, dragged left (outward): the clip's right edge does not move, and
    // neither should the badge.
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip()])));
    h.settle();
    h.press(LANES_X + 100.0 + 10.0, L1_MIDDLE);
    h.move_to(LANES_X + 100.0 + 10.0 - 60.0, L1_MIDDLE);
    assert!(
        (right_edge_gap(&h) - 16.0).abs() < 1.0,
        "left handle, mid-drag: gap {}",
        right_edge_gap(&h)
    );
    h.release(LANES_X + 100.0 + 10.0 - 60.0, L1_MIDDLE);
    drop(h.ui);
}

/// On a video clip with sound, the duration badge clears the audio strip along the bottom
/// (finding 3) instead of sitting on top of the waveform, as `editor.png` showed before the fix.
/// L3 (lane 2, 56 px tall) has enough room that the clearance is not clamped by the top.
#[test]
fn duration_badge_clears_the_audio_strip() {
    let h = Harness::new();
    let clip = |wave| TimelineClipView {
        width: 300.0,
        lane: 2,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        wave,
        ..Default::default()
    };

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(ModelRc::default())])));
    h.settle();
    let (_, silent_y, _, silent_h) = rect_of(&h, "Timeline::duration-badge").expect("shown");

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(ModelRc::new(
        VecModel::from(vec![0.5, 0.5]),
    ))])));
    h.settle();
    let (_, sound_y, _, sound_h) = rect_of(&h, "Timeline::duration-badge").expect("shown");

    // The audio strip is 13 px tall: with sound the badge sits at least that much higher.
    assert!(
        silent_y - sound_y >= 13.0,
        "silent {silent_y}, with sound {sound_y}"
    );
    assert_eq!(silent_h, sound_h, "same badge size either way");
    drop(h.ui);
}

/// The clip's accessible text adds its effect count (mobile #29), after the duration and before
/// the layer; a clip without effects keeps the label it already had.
#[test]
fn accessible_label_adds_the_effect_count() {
    let h = Harness::new();
    let clip = |effect_count: i32| TimelineClipView {
        width: 200.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        duration: "9.2 seconds".into(),
        effect_count,
        ..Default::default()
    };

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(0)])));
    h.settle();
    assert_eq!(
        text_of(&h, "Timeline::clip"),
        Some("Video clip.mp4, 9.2 seconds, layer L1".to_string()),
        "no effects: the label is unchanged"
    );

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(1)])));
    h.settle();
    assert_eq!(
        text_of(&h, "Timeline::clip"),
        Some("Video clip.mp4, 9.2 seconds, 1 effect, layer L1".to_string()),
        "one effect, singular"
    );

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(2)])));
    h.settle();
    assert_eq!(
        text_of(&h, "Timeline::clip"),
        Some("Video clip.mp4, 9.2 seconds, 2 effects, layer L1".to_string()),
        "several effects, plural"
    );
    drop(h.ui);
}

/// The keyframe markers paint over the duration badge instead of being painted under it (#9,
/// PR #63 round 3): the badge used to be drawn after them, so on every lane shorter than L3 it
/// covered the diamonds underneath. Mobile keeps the markers on top of the badge
/// (Timeline.kt:778-793, after the badge at :766-776).
#[test]
fn keyframe_marker_paints_over_the_duration_badge() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        width: 300.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        keyframes: ModelRc::new(VecModel::from(vec![270.0])),
        ..Default::default()
    }])));
    h.settle();

    let marker = rect_of(&h, "Timeline::marker").expect("keyframe marker shown");
    let badge = rect_of(&h, "Timeline::duration-badge").expect("duration badge shown");
    assert!(
        !disjoint(marker, badge),
        "test setup: the marker {marker:?} should overlap the badge {badge:?}"
    );

    // The diamond's own centre, inside the marker (x + 12, y + 7; see
    // `crates/clipra-ui/ui/timeline.slint`'s keyframe `Path`).
    let (r, g, b) = h.pixel_rgb(marker.0 + 12.0, marker.1 + 7.0);
    assert!(
        r > 200 && g > 200 && b > 200,
        "expected the keyframe's white (Theme.text-primary, #F4F3EF) on top, got ({r}, {g}, {b})"
    );
    drop(h.ui);
}

/// The duration badge never starts inside the left trim handle's reach (#9, PR #63 round 3):
/// moving the badge below the keyframe markers and the trim handles also puts the handles on
/// top of it, so a badge starting inside the handle's 12 px bar would have its leading digit
/// cut by the handle instead. Hidden below 16 px of clearance from the clip's own left edge,
/// the same floor the badge already keeps from the right edge.
#[test]
fn duration_badge_stays_off_the_left_trim_handle() {
    let h = Harness::new();
    let clip = |width: f32| TimelineClipView {
        width,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        ..Default::default()
    };

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(56.0)])));
    h.settle();
    assert_eq!(
        duration_badge_count(&h),
        0,
        "56 px: would start inside the left trim handle's reach, hidden"
    );

    h.ui.set_clips(ModelRc::new(VecModel::from(vec![clip(70.0)])));
    h.settle();
    let clip_rect = rect_of(&h, "Timeline::clip").expect("clip shown");
    let badge = rect_of(&h, "Timeline::duration-badge").expect("duration badge shown at 70 px");
    assert!(
        badge.0 - clip_rect.0 >= 15.0,
        "badge at {} should sit at least 16 px into the clip at {}",
        badge.0,
        clip_rect.0
    );
    drop(h.ui);
}

/// A selected, missing video clip `width` px wide on `lane` is shown, and the duration badge
/// is either hidden or apart from the Missing media label's chip (#74). Returns whether the badge
/// shows.
fn badge_clear_of_missing_label(h: &Harness, lane: i32, width: f32, what: &str) -> bool {
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        width,
        lane,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        missing: true,
        ..Default::default()
    }])));
    h.settle();
    let label = rect_of(h, "Timeline::missing").expect("Missing media label shown");
    let badge = rect_of(h, "Timeline::duration-badge");
    if let Some(badge) = badge {
        assert!(
            disjoint(label, badge),
            "{what}: duration {badge:?} overlaps the Missing media label {label:?}"
        );
    }
    badge.is_some()
}

/// A selected clip whose file is missing keeps its Missing media label whole (#74): the label is
/// the clip's only way to find the file, so the duration badge never paints over it. On L3 the
/// badge sits at the bottom, in the label's own row; on every other lane it sits at the top and
/// reaches down into the label's rows. At 120 px the two would overlap, so the badge hides (the
/// clip's spoken label still gives the duration); at 160 px there is room for both, apart.
#[test]
fn duration_badge_leaves_the_missing_media_label_whole() {
    let h = Harness::new();
    for lane in 0..6 {
        let layer = format!("L{}", lane + 1);
        assert!(
            !badge_clear_of_missing_label(&h, lane, 120.0, &format!("{layer} at 120 px")),
            "{layer} at 120 px: the badge would cover the label, so it hides"
        );
        assert!(
            badge_clear_of_missing_label(&h, lane, 160.0, &format!("{layer} at 160 px")),
            "{layer} at 160 px: room for both, the badge shows"
        );

        // The same narrow clip with its file in place keeps its badge: only the label makes room.
        h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
            width: 120.0,
            lane,
            kind: ClipKind::Video,
            label: "clip.mp4".into(),
            selected: true,
            ..Default::default()
        }])));
        h.settle();
        assert_eq!(
            duration_badge_count(&h),
            1,
            "{layer} at 120 px, not missing: the badge shows"
        );
    }

    // The badge measures the label in the interface language. The Polish one is shorter ("Brak
    // pliku"), so at 150 px, where the English label keeps the badge hidden, both show.
    for lane in [0, 2] {
        let what = format!("L{} at 150 px", lane + 1);
        assert!(
            !badge_clear_of_missing_label(&h, lane, 150.0, &what),
            "{what}: the English label leaves no room, the badge hides"
        );
    }
    slint::select_bundled_translation("pl").unwrap();
    for lane in [0, 2] {
        let what = format!("Polish, L{} at 150 px", lane + 1);
        assert!(
            badge_clear_of_missing_label(&h, lane, 150.0, &what),
            "{what}: the shorter label leaves room, the badge shows"
        );
    }
    slint::select_bundled_translation("").unwrap();
    drop(h.ui);
}

/// The label of a clip: its chip (media) or its words (text, captions).
fn label_of(h: &Harness) -> Option<(f32, f32, f32, f32)> {
    rect_of(h, "Timeline::label-chip").or_else(|| rect_of(h, "Timeline::label-words"))
}

/// A selected, linked clip with a long name still shows its link mark (#68): the label's chip
/// used to reach 6 px from the clip's right edge and paint over the mark, 11 x 10 px of it on
/// this 150 px clip.
#[test]
fn label_chip_ends_before_the_link_mark_on_a_selected_clip() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width: 150.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "VID_20261201_123456.mp4".into(),
        selected: true,
        linked: true,
        ..Default::default()
    }])));
    h.settle();
    let chip = rect_of(&h, "Timeline::label-chip").expect("label chip shown");
    let link = rect_of(&h, "Timeline::link-icon").expect("link mark shown");
    assert!(
        disjoint(chip, link),
        "label chip {chip:?} overlaps the link mark {link:?}"
    );
    drop(h.ui);
}

/// The label ends before every mark along the top right (#68): the link mark, the "fx N" badge
/// and, on a lane shorter than L3, the selected clip's duration badge, alone or together, on
/// every lane, selected or not, for a long file name on its chip and for a caption's words. On
/// L3 a caption's words sit in the middle, below the marks, so they keep all their room there.
#[test]
fn label_ends_before_every_mark_at_the_top_right() {
    let h = Harness::new();
    h.set_layers(6);
    for (kind, label) in [
        (ClipKind::Video, "VID_20261201_123456.mp4"),
        (ClipKind::Caption, "and that is how the whole thing started"),
    ] {
        for lane in 0..6 {
            for selected in [false, true] {
                for (linked, effect_count) in [(false, 0), (true, 0), (false, 2), (true, 2)] {
                    let case = format!(
                        "{kind:?} on L{}, selected {selected}, linked {linked}, {effect_count} effects",
                        lane + 1
                    );
                    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
                        x: 0.0,
                        width: 150.0,
                        lane,
                        kind,
                        label: label.into(),
                        selected,
                        linked,
                        effect_count,
                        ..Default::default()
                    }])));
                    h.settle();
                    let label = label_of(&h).expect("label shown");
                    if kind == ClipKind::Caption && lane == 2 {
                        // L3: 16 px short of the clip's right edge, as without any marks.
                        let clip = rect_of(&h, "Timeline::clip").expect("clip shown");
                        assert_eq!(label.0 + label.2, clip.0 + clip.2 - 16.0, "{case}");
                        continue;
                    }
                    for id in [
                        "Timeline::link-icon",
                        "Timeline::fx-badge",
                        "Timeline::duration-badge",
                    ] {
                        if let Some(mark) = rect_of(&h, id) {
                            assert!(
                                disjoint(label, mark),
                                "{case}: label {label:?} overlaps {id} {mark:?}"
                            );
                        }
                    }
                }
            }
        }
    }
    drop(h.ui);
}

/// With nothing at the top right, a long name ends 16 px short of the clip's right edge, the
/// room it had before #68 on an unselected clip. A selected chip used to reach 6 px from the
/// edge, under the 12 px trim handle; it now ends there too. A selected clip on L3 has its
/// duration badge at the bottom, so nothing at the top right.
#[test]
fn label_keeps_its_room_without_marks() {
    let h = Harness::new();
    h.set_layers(3);
    for (kind, label) in [
        (ClipKind::Video, "VID_20261201_123456.mp4"),
        (ClipKind::Caption, "and that is how the whole thing started"),
    ] {
        for (lane, selected) in [(0, false), (2, true)] {
            h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
                x: 0.0,
                width: 150.0,
                lane,
                kind,
                label: label.into(),
                selected,
                ..Default::default()
            }])));
            h.settle();
            let clip = rect_of(&h, "Timeline::clip").expect("clip shown");
            let label = label_of(&h).expect("label shown");
            assert_eq!(
                label.0 + label.2,
                clip.0 + clip.2 - 16.0,
                "{kind:?} on L{}, selected {selected}",
                lane + 1
            );
        }
    }
    drop(h.ui);
}

/// A rectangle as (x, y, width, height) in window coordinates, as `rect_of` gives it.
type Rect = (f32, f32, f32, f32);

/// A missing clip of `kind` named "sunset.mp4", `width` px wide on `lane`, with `marks` (two
/// effects and a link) or without them. Returns the clip's rect and its Missing media chip's.
fn missing_clip(
    h: &Harness,
    kind: ClipKind,
    lane: i32,
    width: f32,
    selected: bool,
    marks: bool,
) -> (Rect, Rect) {
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 0.0,
        width,
        lane,
        kind,
        label: "sunset.mp4".into(),
        selected,
        linked: marks,
        effect_count: if marks { 2 } else { 0 },
        missing: true,
        ..Default::default()
    }])));
    h.settle();
    let clip = rect_of(h, "Timeline::clip").expect("clip shown");
    let missing = rect_of(h, "Timeline::missing").expect("Missing media label shown");
    (clip, missing)
}

/// On a lane shorter than L3 a missing clip's label says Missing media in place of its name, as
/// mobile's does (#88): the name's chip and the Missing media chip used to paint over each other
/// there, the name half hidden on L1 and gone on L6, and the Missing media chip also met the
/// "fx N" badge. L3 has room for both rows, so the name stays along its top, apart. Either way
/// the chip keeps clear of the link mark, the fx badge and the duration badge, and the clip's
/// spoken label still gives the name.
#[test]
fn missing_media_takes_the_names_place_on_a_short_lane() {
    let h = Harness::new();
    h.set_layers(6);
    for kind in [ClipKind::Video, ClipKind::Photo] {
        for lane in 0..6 {
            for width in [100.0, 120.0] {
                for selected in [false, true] {
                    let case =
                        format!("{kind:?} on L{}, {width} px, selected {selected}", lane + 1);
                    let (clip, missing) = missing_clip(&h, kind, lane, width, selected, true);
                    let name = label_of(&h);
                    if lane == 2 {
                        let name = name.unwrap_or_else(|| panic!("{case}: L3 keeps the name"));
                        assert!(
                            disjoint(name, missing),
                            "{case}: name {name:?} overlaps Missing media {missing:?}"
                        );
                    } else {
                        assert_eq!(name, None, "{case}: Missing media in the name's place");
                    }
                    assert!(
                        missing.0 >= clip.0
                            && missing.1 >= clip.1
                            && missing.1 + missing.3 <= clip.1 + clip.3,
                        "{case}: Missing media {missing:?} outside the clip {clip:?}"
                    );
                    for id in ["Timeline::link-icon", "Timeline::fx-badge"] {
                        let mark = rect_of(&h, id).unwrap_or_else(|| panic!("{case}: {id} shown"));
                        assert!(
                            disjoint(missing, mark),
                            "{case}: Missing media {missing:?} overlaps {id} {mark:?}"
                        );
                    }
                    if let Some(badge) = rect_of(&h, "Timeline::duration-badge") {
                        assert!(
                            disjoint(missing, badge),
                            "{case}: Missing media {missing:?} overlaps the duration {badge:?}"
                        );
                    }
                    let spoken = text_of(&h, "Timeline::clip").unwrap_or_default();
                    assert!(
                        spoken.contains("sunset.mp4"),
                        "{case}: the spoken label gives the name: {spoken:?}"
                    );
                }
            }
        }
    }
    drop(h.ui);
}

/// The Missing media chip ends at least 16 px short of the clip's right edge (#88), the room the
/// name's chip keeps since #68: it used to stop 22 px short of the clip's width whatever the
/// label's inset, so on a selected clip under about 110 px it ended 6 px from the edge, under
/// the 12 px trim handle. On every lane, selected or not, without marks to stop it sooner.
#[test]
fn missing_media_label_keeps_off_the_right_trim_handle() {
    let h = Harness::new();
    h.set_layers(6);
    for lane in 0..6 {
        for width in [60.0, 80.0, 100.0, 120.0] {
            for selected in [true, false] {
                let (clip, missing) =
                    missing_clip(&h, ClipKind::Video, lane, width, selected, false);
                let gap = (clip.0 + clip.2) - (missing.0 + missing.2);
                assert!(
                    gap >= 16.0,
                    "L{} at {width} px, selected {selected}: Missing media ends {gap} px from the right edge",
                    lane + 1
                );
            }
        }
    }
    drop(h.ui);
}

/// What takes the pointer for the Missing media label follows the chip into the name's row on a
/// short lane (#88): 24 px tall around the chip and inside the lane, and a press on the chip
/// finds the file instead of selecting the clip.
#[test]
fn missing_media_label_takes_the_press_where_it_is_drawn() {
    let h = Harness::new();
    h.set_layers(6);
    for lane in 0..6 {
        let layer = format!("L{}", lane + 1);
        let (clip, missing) = missing_clip(&h, ClipKind::Video, lane, 200.0, false, false);
        let touch = rect_of(&h, "Timeline::missing-touch").expect("its pointer target");
        assert_eq!(
            touch.3,
            24.0f32.min(clip.3),
            "{layer}: 24 px tall, as far as the lane is"
        );
        assert!(
            touch.1 >= clip.1 && touch.1 + touch.3 <= clip.1 + clip.3,
            "{layer}: pointer target {touch:?} outside the clip {clip:?}"
        );
        assert!(
            touch.1 <= missing.1 && touch.1 + touch.3 >= missing.1 + missing.3,
            "{layer}: pointer target {touch:?} not around the chip {missing:?}"
        );
        h.events();
        h.press(missing.0 + missing.2 / 2.0, missing.1 + missing.3 / 2.0);
        h.release(missing.0 + missing.2 / 2.0, missing.1 + missing.3 / 2.0);
        assert_eq!(h.events(), vec![Event::MissingClicked(0)], "{layer}");
    }
    drop(h.ui);
}

/// A keyframe at the clip's first or last frame (#164): both are kept by `keyframe_times`
/// (clip-local 0 and the clip's duration), and a zoom or a move across the whole clip puts one
/// at each end. A selected 200 px clip on L1 at x 100, with keyframes at 0, 10, 100 and 200 px,
/// at a scroll of 0 and of 40 px. Every diamond is drawn (not hidden under the trim bar), a
/// press on it goes to that keyframe, a drag moves it, and a press on the bar below the
/// diamonds' row still trims the clip.
#[test]
fn keyframes_at_the_clips_edges_take_the_pointer_over_the_trim_handles() {
    let h = Harness::new();
    for scroll in [0.0, 40.0] {
        h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
            x: 100.0,
            width: 200.0,
            lane: 0,
            kind: ClipKind::Video,
            label: "clip.mp4".into(),
            selected: true,
            keyframes: ModelRc::new(VecModel::from(vec![0.0, 10.0, 100.0, 200.0])),
            ..Default::default()
        }])));
        h.ui.set_scroll(scroll);
        h.settle();

        assert_eq!(marker_rects(&h).len(), 4, "scroll {scroll}");

        // The clip's own drawn rect, read after the scroll and `settle()`: it is 1 px in from
        // the clip's span, so the end keyframe's centre lands 2 px past its drawn right edge.
        let clip = rect_of(&h, "Timeline::clip").expect("clip shown");

        for (j, k) in [0.0, 10.0, 100.0, 200.0].into_iter().enumerate() {
            // The diamond's own centre: the clip's drawn left plus k, 7 px below the lane's top.
            let (cx, cy) = (clip.0 + k, clip.1 + 7.0);

            // Parked away from the markers, so none is hovered: a hovered diamond turns the
            // bar's yellow instead of its own white.
            h.move_to(LANES_X + 600.0, L1_MIDDLE);
            h.settle();
            let (r, g, b) = h.pixel_rgb(cx, cy);
            assert!(
                r > 200 && g > 200 && b > 200,
                "scroll {scroll}, keyframe {j}: expected the diamond's white at ({cx}, {cy}), got ({r}, {g}, {b})"
            );

            h.press(cx, cy);
            h.release(cx, cy);
            assert_eq!(
                h.events(),
                [Event::KeyframeClicked(0, j as i32)],
                "scroll {scroll}, keyframe {j}: a click on its diamond"
            );

            h.press(cx, cy);
            h.move_to(cx + 20.0, cy);
            h.release(cx + 20.0, cy);
            let events = h.events();
            assert!(
                matches!(events[..], [Event::KeyframeMoved(0, moved, dx)] if moved == j as i32 && (dx - 20.0).abs() < 1.0),
                "scroll {scroll}, keyframe {j}: dragged 20 px: {events:?}"
            );
        }

        let bar_y = clip.1 + 28.0;

        // The left bar, 5 px in, below the diamonds' row, dragged 20 px right.
        h.press(clip.0 + 5.0, bar_y);
        h.move_to(clip.0 + 25.0, bar_y);
        h.release(clip.0 + 25.0, bar_y);
        let events = h.events();
        assert!(
            matches!(events[..], [Event::Trimmed(0, true, dx)] if (dx - 20.0).abs() < 1.0),
            "scroll {scroll}: left bar below the diamonds: {events:?}"
        );

        // The right bar, 5 px before the end, dragged 20 px left.
        h.press(clip.0 + clip.2 - 5.0, bar_y);
        h.move_to(clip.0 + clip.2 - 25.0, bar_y);
        h.release(clip.0 + clip.2 - 25.0, bar_y);
        let events = h.events();
        assert!(
            matches!(events[..], [Event::Trimmed(0, false, dx)] if (dx + 20.0).abs() < 1.0),
            "scroll {scroll}: right bar below the diamonds: {events:?}"
        );
    }
    drop(h.ui);
}

/// The Missing media label of a selected missing clip still takes a press at its ends (#164): on
/// `main` a press 2 px inside either end is swallowed by the trim handle's reach, which used to
/// cover it. A click on the label, not a drag, and the handle still trims from inside its own,
/// now capped, reach.
#[test]
fn missing_media_label_takes_a_press_near_its_ends_on_a_selected_clip() {
    let h = Harness::new();
    h.set_layers(6);
    for lane in 0..6 {
        let layer = format!("L{}", lane + 1);
        h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
            x: 100.0,
            width: 100.0,
            lane,
            kind: ClipKind::Video,
            label: "sunset.mp4".into(),
            selected: true,
            missing: true,
            ..Default::default()
        }])));
        h.settle();
        let missing = rect_of(&h, "Timeline::missing").expect("Missing media label shown");
        let clip = rect_of(&h, "Timeline::clip").expect("clip shown");
        let row_y = missing.1 + missing.3 / 2.0;

        h.events();
        h.press(missing.0 + 2.0, row_y);
        h.release(missing.0 + 2.0, row_y);
        assert_eq!(
            h.events(),
            [Event::MissingClicked(0)],
            "{layer}: 2 px inside the label's left end"
        );

        h.press(missing.0 + missing.2 - 2.0, row_y);
        h.release(missing.0 + missing.2 - 2.0, row_y);
        assert_eq!(
            h.events(),
            [Event::MissingClicked(0)],
            "{layer}: 2 px inside the label's right end"
        );

        // The handle still trims: 6 px outside the clip's left edge, and 5 px inside it (clear
        // of the label, which starts 16 px in on a selected clip).
        let clip_mid_y = clip.1 + clip.3 / 2.0;
        h.press(clip.0 - 6.0, clip_mid_y);
        h.move_to(clip.0 - 6.0 + 20.0, clip_mid_y);
        h.release(clip.0 - 6.0 + 20.0, clip_mid_y);
        let events = h.events();
        assert!(
            matches!(events[..], [Event::Trimmed(0, true, dx)] if (dx - 20.0).abs() < 1.0),
            "{layer}: 6 px outside the left edge: {events:?}"
        );

        h.press(clip.0 + 5.0, clip_mid_y);
        h.move_to(clip.0 + 5.0 + 20.0, clip_mid_y);
        h.release(clip.0 + 5.0 + 20.0, clip_mid_y);
        let events = h.events();
        assert!(
            matches!(events[..], [Event::Trimmed(0, true, dx)] if (dx - 20.0).abs() < 1.0),
            "{layer}: 5 px inside the left edge: {events:?}"
        );
    }
    drop(h.ui);
}

/// The keyframe markers live in a loop of their own (#164), which cannot read a clip's own
/// `drag-dx` and `drag-lane` while its body is dragged: they are hidden for the duration of the
/// drag instead of lagging behind, and come back once the clip is released.
#[test]
fn keyframe_markers_hide_while_the_clip_is_dragged_by_its_body() {
    let h = Harness::new();
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![TimelineClipView {
        x: 100.0,
        width: 200.0,
        lane: 0,
        kind: ClipKind::Video,
        label: "clip.mp4".into(),
        selected: true,
        keyframes: ModelRc::new(VecModel::from(vec![0.0, 10.0, 100.0, 200.0])),
        ..Default::default()
    }])));
    h.settle();
    assert_eq!(marker_rects(&h).len(), 4, "before the drag");

    // A point on the clip's body, clear of the handles and every marker's area.
    h.press(LANES_X + 150.0, L1_MIDDLE);
    h.move_to(LANES_X + 180.0, L1_MIDDLE);
    assert_eq!(marker_rects(&h).len(), 0, "mid-drag: none should be found");

    h.release(LANES_X + 180.0, L1_MIDDLE);
    h.events();
    assert_eq!(marker_rects(&h).len(), 4, "after the release");
    drop(h.ui);
}

/// Every clip's rect (window coordinates), in the order of `clips`.
fn clip_rects(h: &Harness) -> Vec<(f32, f32, f32, f32)> {
    i_slint_backend_testing::ElementHandle::find_by_element_id(&h.ui, "Timeline::clip")
        .map(|e| {
            let p = e.absolute_position();
            let s = e.size();
            (p.x, p.y, s.width, s.height)
        })
        .collect()
}

/// Ctrl or Shift with a click adds the clip to the selection or takes it out (#261), selected or
/// not, and a drag that starts that way moves nothing.
#[test]
fn ctrl_or_shift_with_a_click_toggles_a_clip() {
    let h = Harness::new();
    h.holding(Key::Control, || h.drag((370.0, L1_MIDDLE), &[]));
    assert_eq!(h.events(), [Event::Toggled(1)]);
    // The selected first clip, clear of its handles and its keyframe.
    h.holding(Key::Shift, || h.drag((150.0, L1_MIDDLE), &[]));
    assert_eq!(h.events(), [Event::Toggled(0)]);
    h.holding(Key::Control, || {
        h.drag(
            (370.0, L1_MIDDLE),
            &[(380.0, L1_MIDDLE), (430.0, L2_MIDDLE)],
        )
    });
    assert_eq!(h.events(), [Event::Toggled(1)], "a drag with Ctrl held");
    // Without them a click still selects the clip alone.
    h.drag((370.0, L1_MIDDLE), &[]);
    assert_eq!(h.events(), [Event::Clicked(1)]);
    drop(h.ui);
}

/// A drag from an empty place draws a rectangle (#261): at the release it asks for the clips it
/// touches, from and to a timeline pixel (scroll included), from the lowest lane to the highest;
/// with Ctrl or Shift held at the press they join the selection. A lane counts from its top to
/// its bottom, so a rectangle inside the gap between two lanes touches none. A click there
/// selects nothing.
#[test]
fn a_rectangle_dragged_over_the_lanes_selects_what_it_touches() {
    let h = Harness::new();
    h.set_layers(2);

    // From before the first clip, on L2, down to the second clip on L1.
    h.press(LANES_X + 50.0, L2_MIDDLE);
    h.move_to(LANES_X + 60.0, 230.0);
    h.move_to(LANES_X + 350.0, L1_MIDDLE);
    assert_eq!(
        rect_of(&h, "Timeline::marquee"),
        Some((LANES_X + 50.0, L2_MIDDLE, 300.0, L1_MIDDLE - L2_MIDDLE)),
        "drawn while dragged"
    );
    h.release(LANES_X + 350.0, L1_MIDDLE);
    assert_eq!(h.events(), [Event::Marquee(50.0, 350.0, 0, 1, false)]);
    assert_eq!(
        rect_of(&h, "Timeline::marquee"),
        None,
        "gone at the release"
    );

    // Scrolled 40 px, right to left on L2, with Ctrl held at the press only.
    h.ui.set_scroll(40.0);
    h.holding(Key::Control, || h.press(LANES_X + 300.0, L2_MIDDLE));
    h.move_to(LANES_X + 200.0, L2_MIDDLE + 10.0);
    h.release(LANES_X + 200.0, L2_MIDDLE + 10.0);
    assert_eq!(h.events(), [Event::Marquee(240.0, 340.0, 1, 1, true)]);
    h.ui.set_scroll(0.0);

    // Inside the gap between L2 (192 to 224 px) and L1 (230 to 262 px).
    h.press(LANES_X + 450.0, 225.0);
    h.move_to(LANES_X + 470.0, 228.0);
    h.release(LANES_X + 470.0, 228.0);
    assert_eq!(h.events(), [Event::Marquee(450.0, 470.0, 1, 0, false)]);

    h.drag((450.0, L1_MIDDLE), &[]);
    assert!(h.events().is_empty(), "a click on an empty place");
    drop(h.ui);
}

/// With several clips selected (#261), a press on one of them waits for the release: a click
/// selects it alone, a drag moves every selected clip by as much, along and across layers, and
/// leaves the others. The selection never goes below L1: here the second clip is on L2 and the
/// first on L1, so dragging the second down moves neither down.
#[test]
fn a_drag_of_one_of_several_selected_clips_moves_them_all() {
    let h = Harness::new();
    h.set_layers(3);
    clips_at(&h, &[100.0, 320.0, 500.0], 100.0, &[0, 1]);
    h.ui.set_selected_count(2);
    h.settle();
    // Where each clip is drawn (1 px in from its place), x and y.
    let at = |h: &Harness| -> Vec<(f32, f32)> {
        clip_rects(h).iter().map(|&(x, y, _, _)| (x, y)).collect()
    };
    let before = at(&h);

    h.press(LANES_X + 370.0, L1_MIDDLE);
    assert!(h.events().is_empty(), "nothing at the press");
    h.release(LANES_X + 370.0, L1_MIDDLE);
    assert_eq!(h.events(), [Event::Clicked(1)]);

    // The second clip 30 px right and up onto L2: the first follows while it is dragged.
    h.press(LANES_X + 370.0, L1_MIDDLE);
    h.move_to(LANES_X + 380.0, L1_MIDDLE);
    h.move_to(LANES_X + 400.0, L2_MIDDLE);
    assert_eq!(
        at(&h),
        [
            (before[0].0 + 30.0, 192.0),
            (before[1].0 + 30.0, 192.0),
            before[2]
        ]
    );
    h.release(LANES_X + 400.0, L2_MIDDLE);
    let events = h.events();
    assert!(
        matches!(events[..], [Event::Moved(1, dx, 1)] if (dx - 30.0).abs() < 1.0),
        "{events:?}"
    );
    assert_eq!(at(&h), before, "back until the model moves them");

    // A clip not selected is clicked at the press and moves alone.
    h.press(LANES_X + 550.0, L1_MIDDLE);
    assert_eq!(h.events(), [Event::Clicked(2)]);
    h.move_to(LANES_X + 560.0, L1_MIDDLE);
    h.move_to(LANES_X + 570.0, L1_MIDDLE);
    assert_eq!(at(&h), [before[0], before[1], (before[2].0 + 20.0, 230.0)]);
    h.release(LANES_X + 570.0, L1_MIDDLE);
    h.events();

    // The second clip on L2, the first on L1 (the lowest): dragged down, both keep their lanes.
    h.ui.set_clips(ModelRc::new(VecModel::from(vec![
        TimelineClipView {
            x: 100.0,
            width: 100.0,
            kind: ClipKind::Video,
            label: "clip.mp4".into(),
            selected: true,
            ..Default::default()
        },
        TimelineClipView {
            x: 320.0,
            width: 100.0,
            lane: 1,
            kind: ClipKind::Video,
            label: "clip.mp4".into(),
            selected: true,
            ..Default::default()
        },
    ])));
    h.settle();
    let before = at(&h);
    h.press(LANES_X + 370.0, L2_MIDDLE);
    h.move_to(LANES_X + 380.0, L2_MIDDLE);
    h.move_to(LANES_X + 390.0, L1_MIDDLE);
    assert_eq!(
        at(&h),
        [(before[0].0 + 20.0, 230.0), (before[1].0 + 20.0, 192.0)]
    );
    h.release(LANES_X + 390.0, L1_MIDDLE);
    h.events();
    drop(h.ui);
}
