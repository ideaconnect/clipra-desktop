//! An open project (docs/architecture.md, section 6): its edit history (unlimited undo, as on
//! mobile) and autosave. Every committed edit is saved to the library shortly after, debounced,
//! on a background thread, so a crash loses at most the last edit (roadmap M3-session). An open
//! project is open nowhere else: the session holds its lock (#162).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use clipra_model::{EditCommand, EditHistory, EditRejected, Project};

use crate::library::{Library, OpenElsewhere, ProjectLock};

/// How long the project must stay unchanged before it is written.
const QUIET: Duration = Duration::from_millis(400);

enum Save {
    Project(Arc<Project>),
    Flush(Sender<()>),
}

/// Writes the newest project after a quiet moment.
struct Autosaver {
    tx: Sender<Save>,
    thread: Option<JoinHandle<()>>,
}

impl Autosaver {
    fn new(library: Library) -> Self {
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("autosave".into())
            .spawn(move || run(library, rx))
            .expect("start the autosave thread");
        Self {
            tx,
            thread: Some(thread),
        }
    }

    fn schedule(&self, project: Arc<Project>) {
        self.tx.send(Save::Project(project)).ok();
    }

    /// Saves anything pending now and waits for it.
    fn flush(&self) {
        let (done, wait) = channel();
        if self.tx.send(Save::Flush(done)).is_ok() {
            wait.recv().ok();
        }
    }
}

impl Drop for Autosaver {
    fn drop(&mut self) {
        self.flush();
        let (tx, _) = channel();
        drop(std::mem::replace(&mut self.tx, tx));
        if let Some(t) = self.thread.take() {
            t.join().ok();
        }
    }
}

fn run(library: Library, rx: Receiver<Save>) {
    let mut pending: Option<Arc<Project>> = None;
    let save = |p: &Arc<Project>| {
        if let Err(e) = library.save(p) {
            log::error!("autosave of {}: {e}", p.id);
        }
    };
    loop {
        let message = if pending.is_some() {
            rx.recv_timeout(QUIET)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match message {
            Ok(Save::Project(p)) => pending = Some(p),
            Ok(Save::Flush(done)) => {
                if let Some(p) = pending.take() {
                    save(&p);
                }
                done.send(()).ok();
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(p) = pending.take() {
                    save(&p);
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(p) = pending.take() {
                    save(&p);
                }
                return;
            }
        }
    }
}

/// The project being edited.
pub struct Session {
    history: EditHistory,
    autosave: Autosaver,
    /// Let go after the autosave's last write: fields drop in this order.
    _lock: ProjectLock,
}

impl Session {
    /// Opens `project` for editing; edits are saved into `library`. Refused while another
    /// Clipra (a second window, an agent's `clipra --mcp --headless`) has it open, or another
    /// session of this one: one writer per project.
    pub fn open(library: Library, project: Project) -> Result<Self, OpenElsewhere> {
        let lock = library.lock(&project.id)?;
        Ok(Self {
            history: EditHistory::new(project),
            autosave: Autosaver::new(library),
            _lock: lock,
        })
    }

    pub fn project(&self) -> &Arc<Project> {
        self.history.project()
    }

    /// Applies an edit; the new project, or why the edit was refused (the project is unchanged).
    pub fn apply(&mut self, command: impl EditCommand) -> Result<Arc<Project>, EditRejected> {
        let project = self.history.apply(command)?;
        self.autosave.schedule(project.clone());
        Ok(project)
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn undo(&mut self) -> Arc<Project> {
        let project = self.history.undo();
        self.autosave.schedule(project.clone());
        project
    }

    pub fn redo(&mut self) -> Arc<Project> {
        let project = self.history.redo();
        self.autosave.schedule(project.clone());
        project
    }

    /// Writes pending changes now (closing the project, quitting).
    pub fn flush(&self) {
        self.autosave.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AddLayer, Project};
    use clipra_platform::AppDirs;

    #[test]
    fn edits_are_saved_and_undo_is_saved_too() {
        let root =
            std::env::temp_dir().join(format!("clipra-session-{}", crate::library::new_id()));
        let library = Library::new(AppDirs::under(&root));
        let project = Project::new(crate::library::new_id(), "Edits");
        let id = project.id.clone();
        let mut session = Session::open(library.clone(), project).unwrap();
        let edited = session.apply(AddLayer::new("L2")).unwrap();
        assert_eq!(edited.layers.len(), 2);
        session.flush();
        assert_eq!(library.load(&id).unwrap().layers.len(), 2);
        // Debounced: the file catches up a moment after the last edit.
        session.undo();
        std::thread::sleep(QUIET * 3);
        assert_eq!(library.load(&id).unwrap().layers.len(), 1);
        drop(session);
        std::fs::remove_dir_all(root).ok();
    }

    /// One writer per project (#162): a second window or a headless agent opening a project
    /// that is open is refused, until the first closes it.
    #[test]
    fn a_project_opens_in_one_session_at_a_time() {
        let root =
            std::env::temp_dir().join(format!("clipra-session-{}", crate::library::new_id()));
        let library = Library::new(AppDirs::under(&root));
        let project = Project::new(crate::library::new_id(), "Once");
        library.save(&project).unwrap();
        let mut first = Session::open(library.clone(), project.clone()).unwrap();
        assert!(Session::open(library.clone(), project.clone()).is_err());
        first.apply(AddLayer::new("L2")).unwrap();
        drop(first);
        // Its last edit is saved before the project is let go.
        let reopened = library.load(&project.id).unwrap();
        assert_eq!(reopened.layers.len(), 2);
        let second = Session::open(library.clone(), reopened).unwrap();
        assert_eq!(second.project().layers.len(), 2);
        drop(second);
        std::fs::remove_dir_all(root).ok();
    }
}
