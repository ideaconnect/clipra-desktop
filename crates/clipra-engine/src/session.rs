//! An open project (docs/architecture.md, section 6): its edit history (unlimited undo, as on
//! mobile) and autosave. Every committed edit is saved to the library at the latest `MAX_DELAY`
//! after the first edit of a run, debounced, on a background thread, so a crash loses at most
//! that much (roadmap M3-session). A failed save (a full disk, a permission change) keeps the
//! edit and is tried again every `RETRY`, with the next edit and when the project closes or
//! flushes (#155). A flush answers with the result of its own try, so closing can keep a
//! project open that can't be saved (#230). An open project is open nowhere else: the session
//! holds its lock (#162).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_model::{EditCommand, EditHistory, EditRejected, Project};

use crate::library::{Library, LibraryError, OpenElsewhere, ProjectLock};

/// How long the project must stay unchanged before it is written.
const QUIET: Duration = Duration::from_millis(300);
/// A run of edits is written at the latest this long after its first edit, even while edits
/// keep coming.
const MAX_DELAY: Duration = Duration::from_secs(1);
/// After a failed save, the project is tried again this long later, edits or not.
const RETRY: Duration = Duration::from_secs(5);

enum Save {
    Project(Arc<Project>),
    /// Save what is pending now; the answer is that try's result (`Ok` with nothing pending).
    Flush(Sender<Result<(), LibraryError>>),
}

/// The autosave thread's source of messages and of the time, so the loop can be driven by a
/// script in tests instead of a real clock.
trait Inbox {
    /// The next message, waiting at most `wait` (`None`: as long as it takes).
    fn next(&mut self, wait: Option<Duration>) -> Result<Save, RecvTimeoutError>;
    fn now(&self) -> Instant;
}

impl Inbox for Receiver<Save> {
    fn next(&mut self, wait: Option<Duration>) -> Result<Save, RecvTimeoutError> {
        match wait {
            Some(wait) => self.recv_timeout(wait),
            None => self.recv().map_err(|_| RecvTimeoutError::Disconnected),
        }
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Writes the newest project after a quiet moment, or sooner if edits keep coming or the
/// project is flushed. A failed save is kept and tried again (#155).
struct Autosaver {
    tx: Sender<Save>,
    /// Whether the last save failed; a failed save is kept for the next try.
    failing: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Autosaver {
    fn new(save: impl FnMut(&Project) -> Result<(), LibraryError> + Send + 'static) -> Self {
        let (tx, mut rx) = channel();
        let failing = Arc::new(AtomicBool::new(false));
        let thread_failing = failing.clone();
        let thread = std::thread::Builder::new()
            .name("autosave".into())
            .spawn(move || run(&mut rx, &thread_failing, save))
            .expect("start the autosave thread");
        Self {
            tx,
            failing,
            thread: Some(thread),
        }
    }

    fn schedule(&self, project: Arc<Project>) {
        self.tx.send(Save::Project(project)).ok();
    }

    /// Saves anything pending now, whether or not the last save already failed, and waits
    /// for it: the result of that try, `Ok` when nothing was pending (#230).
    fn flush(&self) -> Result<(), LibraryError> {
        let stopped = || LibraryError::from(std::io::Error::other("the autosave stopped"));
        let (done, wait) = channel();
        self.tx.send(Save::Flush(done)).map_err(|_| stopped())?;
        wait.recv().map_err(|_| stopped())?
    }

    /// Whether the last save failed.
    fn save_failing(&self) -> bool {
        self.failing.load(Ordering::Relaxed)
    }
}

impl Drop for Autosaver {
    fn drop(&mut self) {
        // One more try; a failure is in the log already (`run`), and nobody is left to tell.
        let _ = self.flush();
        let (tx, _) = channel();
        drop(std::mem::replace(&mut self.tx, tx));
        if let Some(t) = self.thread.take() {
            t.join().ok();
        }
    }
}

fn run(
    inbox: &mut impl Inbox,
    failing: &AtomicBool,
    mut save: impl FnMut(&Project) -> Result<(), LibraryError>,
) {
    let mut unsaved: Option<Arc<Project>> = None;
    // A failed save keeps the project for the next try; the result is what a flush answers.
    let mut save_now = |unsaved: &mut Option<Arc<Project>>| -> Result<(), LibraryError> {
        let Some(p) = unsaved.as_ref() else {
            return Ok(());
        };
        match save(p) {
            Ok(()) => {
                failing.store(false, Ordering::Relaxed);
                *unsaved = None;
                Ok(())
            }
            Err(e) => {
                log::error!("autosave of {}: {e}", p.id);
                failing.store(true, Ordering::Relaxed);
                Err(e)
            }
        }
    };
    loop {
        // After a failed save the newest project is tried again a while later, edits or not.
        let wait = failing.load(Ordering::Relaxed).then_some(RETRY);
        match inbox.next(wait) {
            Ok(Save::Project(p)) => unsaved = Some(p),
            Ok(Save::Flush(done)) => {
                done.send(save_now(&mut unsaved)).ok();
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let _ = save_now(&mut unsaved);
                return;
            }
        }
        // Written once edits pause, and at the latest `MAX_DELAY` after this round began.
        let deadline = inbox.now() + MAX_DELAY;
        loop {
            let wait = QUIET.min(deadline.saturating_duration_since(inbox.now()));
            if wait.is_zero() {
                break;
            }
            match inbox.next(Some(wait)) {
                Ok(Save::Project(p)) => unsaved = Some(p),
                Ok(Save::Flush(done)) => {
                    done.send(save_now(&mut unsaved)).ok();
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = save_now(&mut unsaved);
                    return;
                }
            }
        }
        // A failure is logged and kept for the retry; no one waits for this try.
        let _ = save_now(&mut unsaved);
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
            autosave: Autosaver::new(move |p: &Project| library.save(p).map(drop)),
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

    /// Writes pending changes now (closing the project, quitting): the result of that try, `Ok`
    /// when nothing was pending. A failed save keeps the edits for the next try, so a caller
    /// that would close on an error keeps the session open instead and says so (#230).
    pub fn flush(&self) -> Result<(), LibraryError> {
        self.autosave.flush()
    }

    /// Whether the last autosave failed (a full disk, a permission change): the edit is kept
    /// and tried again every `RETRY`, with the next edit and when the project closes or
    /// flushes. The editor shows this as `EditorMessage::NotSaved`.
    pub fn save_failing(&self) -> bool {
        self.autosave.save_failing()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AddLayer, Project};
    use clipra_platform::AppDirs;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::Mutex;

    /// After the undo the debounced autosave must catch up with the disk; `Library::save`
    /// syncs to disk (#162), which can take far longer than `QUIET` under load, so the test
    /// waits with a deadline instead of a fixed sleep.
    const UNDO_SAVE_DEADLINE: Duration = Duration::from_secs(10);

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
        session.flush().unwrap();
        assert_eq!(library.load(&id).unwrap().layers.len(), 2);
        // Debounced: the file catches up a moment after the last edit, without a flush().
        session.undo();
        let deadline = Instant::now() + UNDO_SAVE_DEADLINE;
        let mut layers = library.load(&id).unwrap().layers.len();
        while layers != 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            layers = library.load(&id).unwrap().layers.len();
        }
        assert_eq!(
            layers, 1,
            "the undo was not saved within {UNDO_SAVE_DEADLINE:?}"
        );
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

    // -- The scripted clock: drives `run` with no real thread and no real time, so the tests
    // -- below run in a few milliseconds and never sleep.

    enum Step {
        Edit(Arc<Project>),
        Flush,
        Toggle(Box<dyn FnOnce()>),
        End,
    }

    /// A scripted `Inbox`: every message fires at its own time, in milliseconds from the
    /// script's start. A message due at the exact moment a wait ends arrives only after that
    /// wait has timed out, matching `kotlinx-coroutines-test`'s order (`advanceTimeBy`,
    /// `runCurrent`, then the next `submit`).
    struct Scripted {
        base: Instant,
        clock_ms: Rc<Cell<u64>>,
        steps: VecDeque<(u64, Step)>,
        /// Where each flush's answer arrives, in the script's order (`answers`).
        answers: Vec<Receiver<Result<(), LibraryError>>>,
    }

    impl Scripted {
        fn new() -> Self {
            Self {
                base: Instant::now(),
                clock_ms: Rc::new(Cell::new(0)),
                steps: VecDeque::new(),
                answers: Vec::new(),
            }
        }

        /// What each flush answered once `run` returned, in order: `true` for `Ok`.
        fn answers(&self) -> Vec<bool> {
            self.answers
                .iter()
                .enumerate()
                .map(|(i, answer)| {
                    answer
                        .try_recv()
                        .unwrap_or_else(|e| panic!("flush {i} was not answered: {e}"))
                        .is_ok()
                })
                .collect()
        }

        /// The clock the script drives, so a test's save closure can stamp its records with
        /// the same virtual time the loop sees.
        fn clock(&self) -> Rc<Cell<u64>> {
            self.clock_ms.clone()
        }

        fn edit(mut self, at_ms: u64, project: Arc<Project>) -> Self {
            self.push(at_ms, Step::Edit(project));
            self
        }

        fn flush(mut self, at_ms: u64) -> Self {
            self.push(at_ms, Step::Flush);
            self
        }

        /// Runs `action` when the script reaches `at_ms`, without that counting as a message:
        /// the test's way to flip a fixture (free disk space) at an exact virtual moment.
        fn toggle(mut self, at_ms: u64, action: impl FnOnce() + 'static) -> Self {
            self.push(at_ms, Step::Toggle(Box::new(action)));
            self
        }

        /// Ends the script: `run` sees this as the channel disconnecting.
        fn end(mut self, at_ms: u64) -> Self {
            self.push(at_ms, Step::End);
            self
        }

        fn push(&mut self, at_ms: u64, step: Step) {
            self.steps.push_back((at_ms, step));
        }
    }

    impl Inbox for Scripted {
        fn now(&self) -> Instant {
            self.base + Duration::from_millis(self.clock_ms.get())
        }

        fn next(&mut self, wait: Option<Duration>) -> Result<Save, RecvTimeoutError> {
            let now = self.clock_ms.get();
            let deadline = wait.map(|w| now + w.as_millis() as u64);
            loop {
                let Some(&(at, _)) = self.steps.front() else {
                    let deadline = deadline.expect("the script has nothing left to wait for");
                    self.clock_ms.set(deadline);
                    return Err(RecvTimeoutError::Timeout);
                };
                if deadline.is_some_and(|d| at >= d) {
                    self.clock_ms.set(deadline.unwrap());
                    return Err(RecvTimeoutError::Timeout);
                }
                self.clock_ms.set(at.max(self.clock_ms.get()));
                let (_, step) = self.steps.pop_front().unwrap();
                match step {
                    Step::Toggle(action) => action(),
                    Step::Edit(p) => return Ok(Save::Project(p)),
                    Step::Flush => {
                        let (tx, rx) = channel();
                        self.answers.push(rx);
                        return Ok(Save::Flush(tx));
                    }
                    Step::End => return Err(RecvTimeoutError::Disconnected),
                }
            }
        }
    }

    /// A project named `name`, for the scripted tests (the id never matters there).
    fn project(name: &str) -> Arc<Project> {
        Arc::new(Project::new("p", name))
    }

    #[test]
    fn saves_once_edits_pause() {
        let mut script = Scripted::new()
            .edit(0, project("a"))
            .edit(0, project("b"))
            .end(1_000);
        let clock = script.clock();
        let recorder: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let saves = recorder.clone();
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, move |p: &Project| {
            saves.borrow_mut().push((clock.get(), p.name.clone()));
            Ok(())
        });
        assert_eq!(*recorder.borrow(), vec![(300, "b".to_string())]);
    }

    #[test]
    fn continuous_edits_are_saved_at_least_every_second() {
        // An edit every 100 ms for 5 s: the pause rule alone would never save.
        let mut script = Scripted::new();
        for i in 0..50 {
            script = script.edit(i as u64 * 100, project(&format!("edit {i}")));
        }
        let mut script = script.end(5_400);
        let clock = script.clock();
        let recorder: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let saves = recorder.clone();
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, move |p: &Project| {
            saves.borrow_mut().push((clock.get(), p.name.clone()));
            Ok(())
        });
        let saves = recorder.borrow();
        let times: Vec<u64> = saves.iter().map(|(t, _)| *t).collect();
        assert!(times.len() >= 4, "saves: {times:?}");
        let mut previous = 0;
        for &t in &times {
            assert!(t - previous <= 1_000, "gap {} ms", t - previous);
            previous = t;
        }
        // After the last edit, the pause saves it.
        let (last_time, last_name) = saves.last().unwrap();
        assert_eq!(last_name.as_str(), "edit 49");
        assert!(*last_time < 5_400);
    }

    #[test]
    fn flush_saves_the_latest_edit_at_once() {
        let mut script = Scripted::new().edit(0, project("now")).flush(0).end(2_000);
        let clock = script.clock();
        let recorder: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let saves = recorder.clone();
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, move |p: &Project| {
            saves.borrow_mut().push((clock.get(), p.name.clone()));
            Ok(())
        });
        // Nothing left to save when the pause comes.
        assert_eq!(*recorder.borrow(), vec![(0, "now".to_string())]);
    }

    /// A full disk: the save fails, nothing ends, and the edit is saved once there is room.
    #[test]
    fn a_failed_save_is_tried_again_until_it_works() {
        let full = Rc::new(Cell::new(true));
        let room = full.clone();
        let mut script = Scripted::new()
            .edit(0, project("edit"))
            .flush(301)
            .toggle(301, move || room.set(false))
            .end(5_701);
        let clock = script.clock();
        let recorder: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let saves = recorder.clone();
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, move |p: &Project| {
            if full.get() {
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
            }
            saves.borrow_mut().push((clock.get(), p.name.clone()));
            Ok(())
        });
        let saves = recorder.borrow();
        assert_eq!(saves.len(), 1, "saves: {saves:?}");
        let (time, name) = &saves[0];
        assert_eq!(name.as_str(), "edit");
        assert!(*time > 301 && *time < 5_701, "saved at {time}");
        assert!(!failing.load(Ordering::Relaxed));
    }

    /// A flush while the loop waits to try a failed save again (closing or quitting then)
    /// writes it at once, not at the next retry.
    #[test]
    fn a_flush_while_waiting_to_retry_saves_at_once() {
        let full = Rc::new(Cell::new(true));
        let room = full.clone();
        let mut script = Scripted::new()
            .edit(0, project("edit"))
            .toggle(1_000, move || room.set(false))
            .flush(1_000)
            .end(2_000);
        let clock = script.clock();
        let recorder: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let saves = recorder.clone();
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, move |p: &Project| {
            if full.get() {
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
            }
            saves.borrow_mut().push((clock.get(), p.name.clone()));
            Ok(())
        });
        assert_eq!(*recorder.borrow(), vec![(1_000, "edit".to_string())]);
        assert!(!failing.load(Ordering::Relaxed));
    }

    /// A save that fails while `full` is set, recording each save that worked with its time.
    fn scripted_save(
        full: Rc<Cell<bool>>,
        clock: Rc<Cell<u64>>,
        saves: Rc<RefCell<Vec<(u64, String)>>>,
    ) -> impl FnMut(&Project) -> Result<(), LibraryError> {
        move |p: &Project| {
            if full.get() {
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
            }
            saves.borrow_mut().push((clock.get(), p.name.clone()));
            Ok(())
        }
    }

    /// A flush during a round of edits answers with its own try (#230): closing then can't
    /// claim a save that failed.
    #[test]
    fn a_flush_during_a_round_answers_its_failed_save() {
        let full = Rc::new(Cell::new(true));
        let mut script = Scripted::new().edit(0, project("edit")).flush(100).end(200);
        let saves = Rc::new(RefCell::new(Vec::new()));
        let save = scripted_save(full, script.clock(), saves.clone());
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, save);
        assert_eq!(script.answers(), [false]);
        assert!(saves.borrow().is_empty());
    }

    /// A flush while waiting to retry a failed save answers with its own try: an error while
    /// the disk is full, `Ok` once the edit is saved (#230).
    #[test]
    fn a_flush_while_waiting_to_retry_answers_its_own_try() {
        let full = Rc::new(Cell::new(true));
        let room = full.clone();
        let mut script = Scripted::new()
            .edit(0, project("edit"))
            .flush(1_000)
            .toggle(1_500, move || room.set(false))
            .flush(2_000)
            .end(2_500);
        let saves = Rc::new(RefCell::new(Vec::new()));
        let save = scripted_save(full, script.clock(), saves.clone());
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, save);
        assert_eq!(script.answers(), [false, true]);
        assert_eq!(*saves.borrow(), vec![(2_000, "edit".to_string())]);
    }

    /// With nothing pending a flush tries nothing and answers `Ok`, even while the disk is
    /// full.
    #[test]
    fn a_flush_with_nothing_pending_answers_ok() {
        let full = Rc::new(Cell::new(true));
        let mut script = Scripted::new().flush(0).end(100);
        let saves = Rc::new(RefCell::new(Vec::new()));
        let save = scripted_save(full, script.clock(), saves.clone());
        let failing = AtomicBool::new(false);
        run(&mut script, &failing, save);
        assert_eq!(script.answers(), [true]);
        assert!(!failing.load(Ordering::Relaxed));
    }

    /// A save that fails while `full` is set, for the two tests below that run on the real
    /// autosave thread.
    fn failable_save(
        full: Arc<AtomicBool>,
        saved: Arc<Mutex<Vec<String>>>,
    ) -> impl FnMut(&Project) -> Result<(), LibraryError> + Send + 'static {
        move |p: &Project| {
            if full.load(Ordering::Relaxed) {
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
            }
            saved.lock().unwrap().push(p.name.clone());
            Ok(())
        }
    }

    #[test]
    fn a_flush_after_a_failed_save_writes_the_latest_project() {
        let full = Arc::new(AtomicBool::new(true));
        let saved = Arc::new(Mutex::new(Vec::new()));
        let autosave = Autosaver::new(failable_save(full.clone(), saved.clone()));
        autosave.schedule(Arc::new(Project::new("p", "a")));
        autosave.schedule(Arc::new(Project::new("p", "b")));
        assert!(autosave.flush().is_err());
        assert!(autosave.save_failing());
        assert!(saved.lock().unwrap().is_empty());

        // Room again: only the latest edit is written.
        full.store(false, Ordering::Relaxed);
        assert!(autosave.flush().is_ok());
        assert_eq!(*saved.lock().unwrap(), vec!["b".to_string()]);
        assert!(!autosave.save_failing());
    }

    #[test]
    fn closing_after_a_failed_save_tries_it_again() {
        let full = Arc::new(AtomicBool::new(true));
        let saved = Arc::new(Mutex::new(Vec::new()));
        let autosave = Autosaver::new(failable_save(full.clone(), saved.clone()));
        autosave.schedule(Arc::new(Project::new("p", "edit")));
        assert!(autosave.flush().is_err());
        assert!(saved.lock().unwrap().is_empty());

        full.store(false, Ordering::Relaxed);
        drop(autosave);
        assert_eq!(*saved.lock().unwrap(), vec!["edit".to_string()]);
    }
}
