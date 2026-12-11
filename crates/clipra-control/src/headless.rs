//! The editor without a window: one open project at a time with its undo history and autosave
//! (`Session`, as the window's), a playhead and a selection that nothing shows.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use clipra_engine::session::Session;
use clipra_engine::settings::Settings;
use clipra_model::{EditCommand, Project};
use clipra_platform::AppDirs;

use crate::engine::Engine;
use crate::host::{Host, HostError, Mode, View};

#[derive(Default)]
struct State {
    session: Option<Session>,
    playhead_us: i64,
    selection: Vec<String>,
}

pub struct HeadlessHost {
    engine: Engine,
    state: Mutex<State>,
}

impl HeadlessHost {
    /// No project open yet, on the library in `dirs`.
    pub fn new(dirs: AppDirs) -> Self {
        Self {
            engine: Engine::headless(dirs),
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The open project's id, if one is open.
    pub fn open_project_id(&self) -> Option<String> {
        self.state()
            .session
            .as_ref()
            .map(|s| s.project().id.clone())
    }
}

impl Host for HeadlessHost {
    fn mode(&self) -> Mode {
        Mode::Headless
    }

    fn engine(&self) -> &Engine {
        &self.engine
    }

    fn settings(&self) -> Settings {
        Settings::load(&self.engine.dirs.settings_file())
    }

    fn screen(&self) -> Result<String, HostError> {
        Ok("none".into())
    }

    fn project(&self) -> Result<Option<Arc<Project>>, HostError> {
        Ok(self.state().session.as_ref().map(|s| s.project().clone()))
    }

    fn open(&self, project: Project) -> Result<(), HostError> {
        let mut state = self.state();
        // The open project is saved first, the same one too (reopened, it would go back to its
        // last save): when that fails it stays open with its edits and nothing else opens (#230).
        if let Some(open) = &state.session {
            open.flush().map_err(HostError::NotSaved)?;
        }
        // Opening the open project again: it closes first, so its lock is free. Another
        // project opens before the one open now closes, so a refusal leaves that one open.
        if state
            .session
            .as_ref()
            .is_some_and(|s| s.project().id == project.id)
        {
            *state = State::default();
        }
        let session = Session::open(self.engine.library.clone(), project)?;
        *state = State {
            session: Some(session),
            ..State::default()
        };
        Ok(())
    }

    fn close(&self) -> Result<(), HostError> {
        let mut state = self.state();
        // Saved first, still open: a failed save keeps it open with its edits (#230).
        if let Some(open) = &state.session {
            open.flush().map_err(HostError::NotSaved)?;
        }
        *state = State::default();
        Ok(())
    }

    fn apply(&self, command: Box<dyn EditCommand>) -> Result<Arc<Project>, HostError> {
        let mut state = self.state();
        let session = state.session.as_mut().ok_or(HostError::NoProject)?;
        let project = session.apply(command)?;
        let live: Vec<String> = state
            .selection
            .iter()
            .filter(|id| project.find_clip(id).is_some())
            .cloned()
            .collect();
        state.selection = live;
        state.playhead_us = state.playhead_us.min(project.duration_us().max(0));
        Ok(project)
    }

    fn undo(&self) -> Result<Option<Arc<Project>>, HostError> {
        let mut state = self.state();
        let session = state.session.as_mut().ok_or(HostError::NoProject)?;
        Ok(session.can_undo().then(|| session.undo()))
    }

    fn redo(&self) -> Result<Option<Arc<Project>>, HostError> {
        let mut state = self.state();
        let session = state.session.as_mut().ok_or(HostError::NoProject)?;
        Ok(session.can_redo().then(|| session.redo()))
    }

    fn view(&self) -> Result<View, HostError> {
        let state = self.state();
        Ok(View {
            playhead_us: state.playhead_us,
            playing: false,
            selection: state.selection.clone(),
            can_undo: state.session.as_ref().is_some_and(Session::can_undo),
            can_redo: state.session.as_ref().is_some_and(Session::can_redo),
        })
    }

    fn seek(&self, time_us: i64) -> Result<(), HostError> {
        let mut state = self.state();
        let end = state
            .session
            .as_ref()
            .ok_or(HostError::NoProject)?
            .project()
            .duration_us();
        state.playhead_us = time_us.clamp(0, end.max(0));
        Ok(())
    }

    fn play(&self, _on: bool) -> Result<(), HostError> {
        Err(HostError::Other(
            "There is no window to play in: open one with open_window, or look at frames with \
             render_frame."
                .into(),
        ))
    }

    fn select(&self, clip_ids: Vec<String>) -> Result<(), HostError> {
        let mut state = self.state();
        let project = state
            .session
            .as_ref()
            .ok_or(HostError::NoProject)?
            .project()
            .clone();
        state.selection = clip_ids
            .into_iter()
            .filter(|id| project.find_clip(id).is_some())
            .collect();
        Ok(())
    }
}
