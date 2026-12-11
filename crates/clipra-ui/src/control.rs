//! AI agents in the window (docs/agents/control.md): the window listens on the control channel
//! for `clipra --mcp`, and the agent's tools act here, on [`LiveHost`]. Every call runs on the UI
//! thread through the editor's own paths (`EditorVm::apply_from_agent` and its kin), so an
//! agent's edit lands in the timeline, the preview and the undo history as a click's would.
//!
//! The tools themselves run on threads of the control server and hand each step to the UI thread
//! ([`on_ui`]), waiting for it; the UI thread never waits for them.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::Duration;

use clipra_control::{Engine, Gpu, Host, HostError, Jobs, Mode, View};
use clipra_engine::settings::Settings;
use clipra_model::{EditCommand, Project};
use clipra_platform::ControlListener;

use crate::Screen;
use crate::app::{OpenRefused, Ui, with_ui};

/// How long a tool waits for the UI thread before it says the window is busy.
const UI_WAIT: Duration = Duration::from_secs(60);

/// Runs `f` with the app on the UI thread and waits for its answer.
fn on_ui<R: Send + 'static>(f: impl FnOnce(&Rc<Ui>) -> R + Send + 'static) -> Result<R, HostError> {
    let (tx, rx) = sync_channel(1);
    slint::invoke_from_event_loop(move || {
        with_ui(|ui| {
            tx.send(f(ui)).ok();
        });
    })
    .map_err(|_| HostError::WindowClosed)?;
    match rx.recv_timeout(UI_WAIT) {
        Ok(answer) => Ok(answer),
        Err(RecvTimeoutError::Timeout) => Err(HostError::Other(
            "The Clipra window is busy and didn't answer within a minute.".into(),
        )),
        // The window closed before it ran `f`.
        Err(RecvTimeoutError::Disconnected) => Err(HostError::WindowClosed),
    }
}

/// Runs `f` with the open editor on the UI thread.
fn in_editor<R: Send + 'static>(
    f: impl FnOnce(&mut crate::editor::EditorVm, &Rc<Ui>) -> R + Send + 'static,
) -> Result<R, HostError> {
    on_ui(move |ui| {
        let mut editor = ui.editor.borrow_mut();
        let editor = editor.as_mut()?;
        Some(f(editor, ui))
    })?
    .ok_or(HostError::NoProject)
}

/// The open window as the tools' host.
pub struct LiveHost {
    engine: Engine,
}

impl Host for LiveHost {
    fn mode(&self) -> Mode {
        Mode::Window
    }

    fn engine(&self) -> &Engine {
        &self.engine
    }

    fn settings(&self) -> Settings {
        on_ui(|ui| ui.ctx.settings.borrow().clone())
            .unwrap_or_else(|_| Settings::load(&self.engine.dirs.settings_file()))
    }

    fn screen(&self) -> Result<String, HostError> {
        on_ui(|ui| {
            match ui.window.get_screen() {
                Screen::Home => "home",
                Screen::Editor => "editor",
                Screen::Models => "ai_models",
                Screen::Settings => "settings",
                Screen::Licenses => "licenses",
                Screen::Onboarding => "onboarding",
                Screen::Export => "export",
                Screen::Reframe => "auto_reframe",
            }
            .to_string()
        })
    }

    fn project(&self) -> Result<Option<Arc<Project>>, HostError> {
        on_ui(|ui| ui.editor.borrow().as_ref().map(|e| e.project()))
    }

    fn open(&self, project: Project) -> Result<(), HostError> {
        on_ui(move |ui| ui.open_editor(project))?.map_err(|refused| match refused {
            OpenRefused::Elsewhere(e) => HostError::from(e),
            OpenRefused::NotSaved(e) => HostError::NotSaved(e),
        })
    }

    fn close(&self) -> Result<(), HostError> {
        on_ui(|ui| ui.show_home())?.map_err(HostError::NotSaved)
    }

    fn apply(&self, command: Box<dyn EditCommand>) -> Result<Arc<Project>, HostError> {
        in_editor(move |e, ui| e.apply_from_agent(ui, command))?.map_err(HostError::Rejected)
    }

    fn undo(&self) -> Result<Option<Arc<Project>>, HostError> {
        in_editor(|e, ui| e.undo_for_agent(ui))
    }

    fn redo(&self) -> Result<Option<Arc<Project>>, HostError> {
        in_editor(|e, ui| e.redo_for_agent(ui))
    }

    fn view(&self) -> Result<View, HostError> {
        in_editor(|e, _| e.agent_view())
    }

    fn seek(&self, time_us: i64) -> Result<(), HostError> {
        in_editor(move |e, ui| e.seek_for_agent(ui, time_us))
    }

    fn play(&self, on: bool) -> Result<(), HostError> {
        in_editor(move |e, _| e.play_for_agent(on))
    }

    fn select(&self, clip_ids: Vec<String>) -> Result<(), HostError> {
        in_editor(move |e, ui| e.select_for_agent(ui, clip_ids))
    }

    fn library_changed(&self) {
        on_ui(|ui| {
            if ui.editor.borrow().is_none() {
                ui.home.borrow_mut().refresh(ui);
            }
        })
        .ok();
    }

    fn models_changed(&self) {
        on_ui(|ui| {
            ui.models.borrow().manager().recheck();
            ui.models.borrow_mut().refresh(ui);
        })
        .ok();
    }
}

/// Starts listening for agents; `false` when another Clipra window listens already (agents
/// drive that one) or this system has no channel yet.
pub fn start(ui: &Rc<Ui>) -> bool {
    let ctx = &ui.ctx;
    let listener = match ControlListener::bind() {
        Ok(listener) => listener,
        Err(e) => {
            log::info!("AI agents can't control this window: {e}");
            return false;
        }
    };
    let gpu = Gpu {
        device: ctx.gpu.clone(),
        hw: ctx.hw.clone(),
        importer: ctx.importer.clone(),
    };
    let engine = Engine::of_window(
        ctx.dirs.clone(),
        ctx.cache.clone(),
        ctx.voices.clone(),
        ctx.analyzer.clone(),
        ctx.stabilizer.clone(),
        crate::cutout::cutouts(ui),
        crate::reframe::faces(ui),
        crate::reframe::reframer(ui),
        gpu,
    );
    let host: Arc<dyn Host> = Arc::new(LiveHost { engine });
    match clipra_control::link::serve(listener, host, Arc::new(Jobs::new("w"))) {
        Ok(_) => {
            if let Some(address) = clipra_platform::control_address() {
                log::info!("AI agents can control this window ({})", address.display());
            }
            true
        }
        Err(e) => {
            log::warn!("AI agents can't control this window: {e}");
            false
        }
    }
}

/// The window is closing: agents can't reach it any more.
pub fn stop() {
    if let Some(address) = clipra_platform::control_address() {
        std::fs::remove_file(address).ok();
    }
}
