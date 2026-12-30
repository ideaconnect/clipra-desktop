//! Files dragged in from other apps, such as the file manager (spec section 2): on Home they make
//! a new project, as `clipra <files>` does; in the editor they are imported, and dropped on the
//! timeline they land at the drop point, on the lane under the pointer.
//!
//! On Wayland `clipra_platform` passes the drag on from the clipboard's data device (ADR 0007),
//! with the pointer's place. Elsewhere winit delivers the dropped files, one event each and
//! without a place, so they are imported as Import media does.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use clipra_platform::FileDrop;
use slint::ComponentHandle;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::raw_window_handle::HasWindowHandle;
use slint::winit_030::{EventResult, WinitWindowAccessor};

use crate::app::{Ui, keep_keyboard, post, run_waiting, with_ui};
use crate::editor::{import_files, with_editor};
use crate::{EditorState, Screen};

thread_local! {
    /// Files dropped in the editor, until the timeline says where (`files-dropped`).
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// Files winit dropped one by one, gathered into one import.
    static GATHERED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

pub fn bind(ui: &Rc<Ui>) {
    clipra_platform::accept_file_drops(ui.window.get_takes_files());
    ui.window
        .on_takes_files_changed(clipra_platform::accept_file_drops);
    ui.window
        .global::<EditorState>()
        .on_files_dropped(|lane, x| with_ui(|ui| files_dropped(ui, lane, x)));

    // X11, Windows and macOS. The window has one such handler, so the other winit events the app
    // takes come through here too.
    ui.window.window().on_winit_window_event(|_, event| {
        // What the last event left to do comes before this one.
        run_waiting();
        match event {
            // A control that went took the keyboard with it, so the shortcuts take it before the
            // key (#380). Not before a repeat: a Space held on Done must not go on to play.
            WindowEvent::KeyboardInput { event: key, .. } if !key.repeat => {
                with_ui(|ui| keep_keyboard(&ui.window));
            }
            WindowEvent::DroppedFile(path) => gather(path.clone()),
            // The window lost focus while `\` was held (spec section 3.1): Slint sends no key
            // release then (winit's synthetic one is dropped, and the real one would reach
            // whichever window has the focus by then), so hold-to-compare (#17) ends it here
            // instead.
            WindowEvent::Focused(false) => with_editor(|e, _| e.end_compare()),
            // A link's activation token (`links`).
            WindowEvent::ActivationTokenDone { .. } => crate::links::window_event(event),
            _ => {}
        }
        EventResult::Propagate
    });

    // Wayland: the window's surface exists once it shows.
    let window = ui.window.as_weak();
    let listen = slint::spawn_local(async move {
        let Some(window) = window.upgrade() else {
            return;
        };
        let Ok(winit) = window.window().winit_window().await else {
            return;
        };
        let handle = match winit.window_handle() {
            Ok(handle) => handle.as_raw(),
            Err(e) => {
                log::warn!("the window's handle is unknown, so drops are off: {e}");
                return;
            }
        };
        if clipra_platform::listen_for_file_drops(handle, |drop| post(move |ui| step(ui, drop))) {
            log::debug!("files dragged onto the window come through the clipboard's data device");
        }
    });
    if let Err(e) = listen {
        log::warn!("drops from other apps are off: {e}");
    }
}

/// A step of a drag over the window, on Wayland.
fn step(ui: &Rc<Ui>, drop: FileDrop) {
    let state = ui.window.global::<EditorState>();
    match drop {
        FileDrop::Over { x, y } => {
            if ui.window.get_screen() == Screen::Editor {
                let (x, y) = window_position(ui, x, y);
                state.set_drag_x(x);
                state.set_drag_y(y);
                state.set_file_drag(true);
            }
        }
        FileDrop::Left => state.set_file_drag(false),
        FileDrop::Dropped { x, y, files } => {
            if files.is_empty() || ui.window.get_screen() != Screen::Editor {
                state.set_file_drag(false);
                dropped_anywhere(ui, files);
                return;
            }
            // The timeline answers with the lane and time under the pointer (`files_dropped`).
            let (x, y) = window_position(ui, x, y);
            state.set_drag_x(x);
            state.set_drag_y(y);
            state.set_file_drag(true);
            DROPPED.with(|d| *d.borrow_mut() = files);
            state.set_file_drops(state.get_file_drops().wrapping_add(1));
        }
    }
}

/// The timeline's answer to a drop in the editor: the lane and time (timeline pixels) under the
/// pointer, -1 off the lanes, where the files are imported as Import media does.
fn files_dropped(ui: &Rc<Ui>, lane: i32, x: f32) {
    ui.window.global::<EditorState>().set_file_drag(false);
    let files = DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    if files.is_empty() {
        return;
    }
    match usize::try_from(lane) {
        Ok(lane) => with_editor(|e, ui| e.import_dropped(ui, files, lane, x)),
        Err(_) => dropped_anywhere(ui, files),
    }
}

/// Files dropped without a place on the timeline: a new project on Home, imported in the editor.
fn dropped_anywhere(ui: &Rc<Ui>, files: Vec<PathBuf>) {
    if files.is_empty() {
        return;
    }
    match ui.window.get_screen() {
        Screen::Home => crate::home::open_files(ui, files),
        Screen::Editor => import_files(ui, files),
        _ => {}
    }
}

/// Gathers the files winit drops one event each, and takes them together once its events are
/// handled.
fn gather(path: PathBuf) {
    let first = GATHERED.with(|g| {
        let mut gathered = g.borrow_mut();
        gathered.push(path);
        gathered.len() == 1
    });
    if first {
        slint::Timer::single_shot(Duration::ZERO, || {
            let files = GATHERED.with(|g| std::mem::take(&mut *g.borrow_mut()));
            with_ui(|ui| {
                if ui.window.get_takes_files() {
                    dropped_anywhere(ui, files);
                }
            });
        });
    }
}

/// A place on the window's surface (its logical pixels to the windowing system) in Slint's
/// logical pixels, which differ only when Slint scales the window on its own.
fn window_position(ui: &Ui, x: f64, y: f64) -> (f32, f32) {
    let window = ui.window.window();
    let system = window
        .with_winit_window(|w| w.scale_factor() as f32)
        .unwrap_or(1.0);
    let ratio = system / window.scale_factor();
    (x as f32 * ratio, y as f32 * ratio)
}
