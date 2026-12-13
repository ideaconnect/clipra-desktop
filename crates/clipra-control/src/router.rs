//! `clipra --mcp`'s choice for each call: the open window when there is one, headless without.
//!
//! The window takes precedence, so what the user sees is what the agent edits. Switching between
//! the two is said in the answer of the call that switched: from headless to the window, the
//! project open headless is saved and closed (one project is never edited in two places), and
//! while it can't be saved it stays open and calls are answered with the save's error instead of
//! going to the window (#230); when the window closes, calls go on headless with no project open.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use clipra_platform::AppDirs;
use serde_json::{Value, json};

use crate::headless::HeadlessHost;
use crate::host::{Host, HostError, Mode};
use crate::jobs::Jobs;
use crate::link::WindowLink;
use crate::tools::{self, ToolResult};

/// How long `open_window` waits for the window to start listening.
const WINDOW_START: Duration = Duration::from_secs(60);

pub struct Router {
    headless: Arc<HeadlessHost>,
    host: Arc<dyn Host>,
    jobs: Arc<Jobs>,
    link: Mutex<Option<Arc<WindowLink>>>,
    /// `false` with `--headless`: the window is never used or opened.
    window_allowed: bool,
    /// Where the last call ran, to say when that changes.
    last: Mutex<Option<Mode>>,
}

impl Router {
    pub fn new(dirs: AppDirs, window_allowed: bool) -> Self {
        let headless = Arc::new(HeadlessHost::new(dirs));
        Self {
            host: headless.clone(),
            headless,
            jobs: Arc::new(Jobs::new("h")),
            link: Mutex::new(None),
            window_allowed,
            last: Mutex::new(None),
        }
    }

    /// The open window, connected now if it wasn't.
    fn window(&self) -> Option<Arc<WindowLink>> {
        if !self.window_allowed {
            return None;
        }
        let mut link = self.link.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(l) = link.as_ref().filter(|l| l.is_alive()) {
            return Some(l.clone());
        }
        *link = WindowLink::connect()
            .map_err(|e| log::debug!("no Clipra window: {e}"))
            .ok();
        link.clone()
    }

    /// Notes that calls run in `now`; what the agent should know when that changed. Moving to
    /// the window closes the project open headless first: when it can't be saved it stays open,
    /// calls stay where they ran, and the error is the call's answer (#230).
    fn switched(&self, now: Mode) -> Result<Option<String>, ToolResult> {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let before = *last;
        let note = match (before, now) {
            (Some(Mode::Headless) | None, Mode::Window) => {
                let closed = self.close_headless().map_err(|e| {
                    ToolResult::error(format!(
                        "{e} The Clipra window is open: calls act on it once the project open \
                         without the window is saved and closed."
                    ))
                })?;
                match closed {
                    Some(name) => Some(format!(
                        "The Clipra window is open, so this call and the next act on it. The \
                         project open without the window ({name}) was saved and closed; \
                         open_project opens it in the window."
                    )),
                    None if before.is_some() => Some(
                        "The Clipra window is open, so this call and the next act on it.".into(),
                    ),
                    None => None,
                }
            }
            (Some(Mode::Window), Mode::Headless) => Some(
                "The Clipra window closed: calls run without a window now, and no project is \
                 open (open_project)."
                    .into(),
            ),
            _ => None,
        };
        *last = Some(now);
        Ok(note)
    }

    /// Saves and closes the project open headless; its name, if one was. When it can't be
    /// saved it stays open (#230).
    fn close_headless(&self) -> Result<Option<String>, HostError> {
        let Some(project) = self.headless.project()? else {
            return Ok(None);
        };
        self.headless.close()?;
        Ok(Some(project.name.clone()))
    }

    /// Runs tool `name`: in the window when it is open, else headless.
    pub fn call(
        &self,
        name: &str,
        arguments: Option<&Value>,
        progress: &dyn Fn(Option<f64>, &str),
        stop: &AtomicBool,
    ) -> ToolResult {
        // Jobs started headless are reached headless, wherever calls run now.
        let job_id = arguments
            .and_then(|a| a.get("job_id"))
            .and_then(Value::as_str);
        if job_id.is_some_and(|id| self.jobs.owns(id)) {
            return tools::call(&self.host, &self.jobs, name, arguments, progress, stop);
        }
        if name == "open_window" {
            return self.open_window(progress, stop);
        }
        if let Some(link) = self.window() {
            let note = match self.switched(Mode::Window) {
                Ok(note) => note,
                Err(refused) => return refused,
            };
            let result = match link.call(name, arguments, progress, stop) {
                Ok(result) => result,
                Err(_) => {
                    self.link
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    return ToolResult::error(
                        "The Clipra window closed during the call, so it may or may not have \
                         happened. Calls run without a window now; status says what is open.",
                    );
                }
            };
            let result = if name == "jobs" {
                self.with_headless_jobs(result)
            } else {
                result
            };
            return match note {
                Some(note) => result.with_note(note),
                None => result,
            };
        }
        // Moving to headless closes nothing, so it is never refused.
        let note = self.switched(Mode::Headless).unwrap_or_default();
        let result = tools::call(&self.host, &self.jobs, name, arguments, progress, stop);
        match note {
            Some(note) => result.with_note(note),
            None => result,
        }
    }

    /// The window's `jobs` answer with the headless jobs added.
    fn with_headless_jobs(&self, result: ToolResult) -> ToolResult {
        let headless: Vec<Value> = self.jobs.list().iter().map(|j| j.describe()).collect();
        if headless.is_empty() || result.is_error {
            return result;
        }
        let Ok(mut window) = serde_json::from_str::<Value>(result.first_text()) else {
            return result;
        };
        if let Some(jobs) = window["jobs"].as_array_mut() {
            jobs.extend(headless);
        }
        ToolResult::json(&window)
    }

    /// Opens the window with the project open headless (`open_window`).
    fn open_window(&self, progress: &dyn Fn(Option<f64>, &str), stop: &AtomicBool) -> ToolResult {
        if let Some(link) = self.window() {
            let note = match self.switched(Mode::Window) {
                Ok(note) => note,
                Err(refused) => return refused,
            };
            let result = link
                .call("open_window", None, progress, stop)
                .unwrap_or_else(|_| ToolResult::error("The Clipra window closed."));
            return match note {
                Some(note) => result.with_note(note),
                None => result,
            };
        }
        if !self.window_allowed {
            return ToolResult::error(
                "This server was started with --headless, so it doesn't open the window.",
            );
        }
        let project = self.headless.open_project_id();
        // The window opens the project only once it is saved here: a failed save keeps it open
        // here and starts no window (#230).
        let name = match self.close_headless() {
            Ok(name) => name,
            Err(e) => return ToolResult::error(e.to_string()),
        };
        let program = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => return ToolResult::error(format!("Clipra can't find itself: {e}")),
        };
        let args: Vec<String> = match &project {
            Some(id) => vec!["--project".into(), id.clone()],
            None => Vec::new(),
        };
        if let Err(e) = clipra_platform::start_detached(&program, &args) {
            return ToolResult::error(format!("The Clipra window couldn't start: {e}"));
        }
        progress(None, "starting the window");
        let started = Instant::now();
        while started.elapsed() < WINDOW_START {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return ToolResult::error("Cancelled; the window may still open.");
            }
            if self.window().is_some() {
                *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Mode::Window);
                return ToolResult::json(&json!({
                    "window": "open",
                    "project": name,
                }))
                .with_note("The Clipra window is open; the tools act on it now.");
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        ToolResult::error(
            "The Clipra window didn't answer within a minute; status says whether it opened.",
        )
    }

    /// The bridge is ending: running headless jobs stop and the open project is saved.
    pub fn shutdown(&self) {
        self.jobs.cancel_all();
        self.headless.close().ok();
    }
}

// The control socket is Unix-only for now (clipra-platform).
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::jobs::JobEnd;
    use crate::link;
    use clipra_engine::library::Library;
    use clipra_platform::ControlListener;

    fn text(result: &ToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The only test of this crate that reaches the control socket, so the runtime folder it
    /// sets is its own.
    #[test]
    fn calls_move_to_the_window_when_it_opens() {
        let root = std::env::temp_dir().join(format!("clipra-router-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let runtime = root.join("run");
        std::fs::create_dir_all(&runtime).unwrap();
        // SAFETY: set before this test reaches the socket; no other test of this crate reads it.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime) };
        let bridge_dirs = AppDirs::under(&root.join("bridge"));
        bridge_dirs.create().unwrap();
        let router = Router::new(bridge_dirs.clone(), true);
        let stop = AtomicBool::new(false);
        let call =
            |name: &str, arguments: Value| router.call(name, Some(&arguments), &|_, _| {}, &stop);

        // No window yet: headless.
        let made = call("create_project", json!({"name": "Before the window"}));
        assert!(!made.is_error, "{}", text(&made));
        let status: Value = serde_json::from_str(call("status", json!({})).first_text()).unwrap();
        assert_eq!(status["mode"], "headless");

        // Its saves fail from now on (#230): `project.json` is a folder, which no save can
        // replace. The edit after it is what a move to the window has to save.
        let open_id = router.headless.open_project_id().unwrap();
        let file = bridge_dirs.project_file(&open_id);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let renamed = call(
            "rename_project",
            json!({"name": "Before the window, renamed"}),
        );
        assert!(!renamed.is_error, "{}", text(&renamed));

        // Item 1 (#234): open_window refuses to start a window while the project open
        // headless can't be saved (#230), and the project stays open headless.
        let still_broken = call("open_window", json!({}));
        assert!(
            still_broken.is_error && text(&still_broken).contains("couldn't be saved"),
            "{}",
            text(&still_broken)
        );
        assert_eq!(
            router.headless.project().unwrap().unwrap().name,
            "Before the window, renamed"
        );

        // Item 3 (#234): a job started headless, before the window opens, so it is one
        // the window never owns.
        let (release_headless, wait_headless) = std::sync::mpsc::channel::<()>();
        let headless_job = router.jobs.start("test", "Headless job", move |_| {
            wait_headless.recv().ok();
            JobEnd::Done(json!({"counted": 1}))
        });

        // A window starts listening (here a headless host stands in for its LiveHost).
        let window_dirs = AppDirs::under(&root.join("window"));
        window_dirs.create().unwrap();
        let window: Arc<dyn Host> = Arc::new(HeadlessHost::new(window_dirs));
        let window_jobs = Arc::new(Jobs::new("w"));
        link::serve(
            ControlListener::bind().unwrap(),
            window.clone(),
            window_jobs.clone(),
        )
        .unwrap();
        // The window has a job of its own, so the `jobs` check below has to add the
        // headless one rather than replace it (item 3, row 3c).
        let window_job = window_jobs.start("test", "Window job", |_| {
            JobEnd::Done(json!({"counted": 0}))
        });

        // The project open headless can't be saved, so it stays open there and the call is
        // answered with the save's error instead of going to the window.
        let refused = call("create_project", json!({"name": "In the window"}));
        assert!(
            refused.is_error
                && text(&refused).contains("couldn't be saved")
                && text(&refused).contains("project file:"),
            "{}",
            text(&refused)
        );
        assert_eq!(
            router.headless.project().unwrap().unwrap().name,
            "Before the window, renamed"
        );
        assert!(window.project().unwrap().is_none());

        // Saves work again: the next call moves.
        std::fs::remove_dir(&file).unwrap();
        let moved = call("create_project", json!({"name": "In the window"}));
        assert!(!moved.is_error, "{}", text(&moved));
        assert!(
            text(&moved).contains("Before the window") && text(&moved).contains("saved and closed"),
            "{}",
            text(&moved)
        );
        assert_eq!(window.project().unwrap().unwrap().name, "In the window");
        // The project open headless was saved and closed, never edited in two places.
        assert!(router.headless.project().unwrap().is_none());
        let saved = Library::new(bridge_dirs).list();
        assert_eq!(saved[0].project.name, "Before the window, renamed");

        // Refusals and results come back over the socket as they are.
        let refused = call("delete_clips", json!({"clip_ids": ["nope"]}));
        assert!(
            refused.is_error && text(&refused).contains("no clip"),
            "{}",
            text(&refused)
        );

        // Item 3 (#234): `jobs` lists the window's own job, then the headless one.
        let listed = call("jobs", json!({}));
        assert!(!listed.is_error);
        let listed: Value = serde_json::from_str(listed.first_text()).unwrap();
        let ids: Vec<&str> = listed["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["job_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec![window_job.id.as_str(), headless_job.id.as_str()]);

        // `job_wait` reaches the headless job headless, wherever calls run now: it isn't
        // done yet, so the answer isn't an error and says it is still running.
        let waiting = call(
            "job_wait",
            json!({"job_id": headless_job.id, "wait_seconds": 0}),
        );
        assert!(
            !waiting.is_error && text(&waiting).contains("is still running"),
            "{}",
            text(&waiting)
        );
        // The window never owns it: the same call sent straight to the window answers
        // that it has no such job.
        let from_window = tools::call(
            &window,
            &window_jobs,
            "job_wait",
            Some(&json!({"job_id": headless_job.id, "wait_seconds": 0})),
            &|_, _| {},
            &stop,
        );
        assert!(
            from_window.is_error
                && text(&from_window)
                    == format!("There is no job {:?}; jobs lists them.", headless_job.id),
            "{}",
            text(&from_window)
        );
        // Released, the headless job finishes and job_wait reports its result.
        release_headless.send(()).unwrap();
        let done = call(
            "job_wait",
            json!({"job_id": headless_job.id, "wait_seconds": 5}),
        );
        let done: Value = serde_json::from_str(done.first_text()).unwrap();
        assert_eq!(done["state"], "done");
        assert_eq!(done["result"], json!({"counted": 1}));

        // Item 4 (#234): the window closes (its process ending, stood in for here); calls
        // go back on headless with no project open, and the answer says so.
        std::fs::remove_file(clipra_platform::control_address().unwrap()).ok();
        router.link.lock().unwrap().take();
        let status = call("status", json!({}));
        assert!(!status.is_error);
        assert!(
            text(&status).contains("The Clipra window closed"),
            "{}",
            text(&status)
        );
        let status: Value =
            serde_json::from_str(status.content.last().unwrap()["text"].as_str().unwrap()).unwrap();
        assert_eq!(status["project"], Value::Null);

        router.shutdown();
        window.close().ok();
        std::fs::remove_dir_all(root).ok();
    }

    /// Item 2 (#234): `open_window` refuses under `--headless`, since `Router::window`
    /// never looks for a window while `window_allowed` is false, and the project stays
    /// open headless.
    #[test]
    fn open_window_refuses_under_headless() {
        let root =
            std::env::temp_dir().join(format!("clipra-router-headless-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let dirs = AppDirs::under(&root);
        dirs.create().unwrap();
        let router = Router::new(dirs, false);
        let stop = AtomicBool::new(false);
        let call =
            |name: &str, arguments: Value| router.call(name, Some(&arguments), &|_, _| {}, &stop);

        let made = call("create_project", json!({"name": "Headless only"}));
        assert!(!made.is_error, "{}", text(&made));

        let refused = call("open_window", json!({}));
        assert!(
            refused.is_error && text(&refused).contains("--headless"),
            "{}",
            text(&refused)
        );
        assert_eq!(
            router.headless.project().unwrap().unwrap().name,
            "Headless only"
        );

        router.shutdown();
        std::fs::remove_dir_all(root).ok();
    }
}
