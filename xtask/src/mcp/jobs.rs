//! The jobs of `cargo xtask mcp`. A tool call runs its commands one after another in a job, on a
//! thread of its own, in the repository root. Each command leads a process group of its own, so
//! that cancelling a job stops everything it started (rustc, the C compiler, make). Its standard
//! output and error are kept line by line for the reports and `job_log`, and written to
//! `target/mcp/logs`.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};

/// Output lines kept in memory per job (the log file has them all).
const MAX_LINES: usize = 200_000;
/// The longest line kept, in bytes.
const MAX_LINE_BYTES: usize = 8 * 1024;
/// Finished jobs kept for the job tools.
const KEEP_FINISHED: usize = 40;
/// Log files older than this are deleted when the server starts.
const LOG_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// How often a waiting call reports progress.
const PROGRESS_EVERY: Duration = Duration::from_secs(10);
/// How long a cancelled command has to stop before it is killed.
const GRACE: Duration = Duration::from_secs(5);

/// One command of a job.
pub struct Step {
    /// The command line as it would be typed (`cargo test --workspace`), for the reports.
    pub label: String,
    action: Action,
}

enum Action {
    /// A program, started in the repository root.
    Run {
        program: OsString,
        args: Vec<String>,
        env: Vec<(String, OsString)>,
    },
    /// Work the server does itself (deleting `dist/`); returns what to log.
    Internal(Box<dyn FnOnce() -> Result<String> + Send>),
}

impl Step {
    pub fn run(label: String, program: impl Into<OsString>, args: Vec<String>) -> Self {
        Self {
            label,
            action: Action::Run {
                program: program.into(),
                args,
                env: Vec::new(),
            },
        }
    }

    pub fn internal(label: &str, work: impl FnOnce() -> Result<String> + Send + 'static) -> Self {
        Self {
            label: label.to_string(),
            action: Action::Internal(Box::new(work)),
        }
    }

    /// Adds environment variables to the command; later ones win.
    pub fn with_env(mut self, vars: &[(String, OsString)]) -> Self {
        self.add_env(vars);
        self
    }

    pub fn add_env(&mut self, vars: &[(String, OsString)]) {
        if let Action::Run { env, .. } = &mut self.action {
            env.extend(vars.iter().cloned());
        }
    }

    /// The value the program gets for `name` from the step (the last one given), not from
    /// the server's own environment.
    #[cfg(test)]
    pub fn var(&self, name: &str) -> Option<&OsString> {
        match &self.action {
            Action::Run { env, .. } => env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v),
            Action::Internal(_) => None,
        }
    }
}

/// The call that waits for a job: whether its client cancelled it, and where progress goes.
pub trait Watch {
    fn cancelled(&self) -> bool;
    fn progress(&self, seconds: u64, message: &str);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitEnd {
    /// The job ended.
    Finished,
    /// The job's last command runs until it is closed (the app) and has run for the job's
    /// settle time.
    Settled,
    /// Still running when the wait ran out.
    TimedOut,
    /// The client cancelled the call.
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Cancelled,
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Status {
    Waiting,
    Running(Instant),
    Passed(Duration),
    Failed(String, Duration),
    Skipped,
}

pub struct StepState {
    pub label: String,
    pub status: Status,
}

pub struct State {
    /// The output, without the lines dropped from the front.
    pub lines: VecDeque<String>,
    /// Lines dropped from the front of `lines` to bound the memory (they are in the log file).
    pub dropped: usize,
    pub steps: Vec<StepState>,
    pub current: Option<usize>,
    pub cancelled: bool,
    pub ended: Option<Instant>,
    pub outcome: Option<Outcome>,
    file: Option<File>,
    /// The running command's process id, which is also its process group's.
    pid: Option<u32>,
}

impl State {
    pub fn total_lines(&self) -> usize {
        self.dropped + self.lines.len()
    }

    fn push(&mut self, line: String) {
        if let Some(file) = &mut self.file {
            let _ = writeln!(file, "{line}");
        }
        self.lines.push_back(line);
        if self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }
}

pub struct Job {
    pub id: u64,
    pub tool: String,
    pub started: Instant,
    pub log_path: Option<PathBuf>,
    /// For a job whose last command runs until it is closed (the app): how long it runs before
    /// a wait stops.
    settle: Option<Duration>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Job {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_running(&self) -> bool {
        self.state().outcome.is_none()
    }

    pub fn elapsed(&self, state: &State) -> Duration {
        state.ended.unwrap_or_else(Instant::now) - self.started
    }

    /// Whether the job's last command runs until it is closed and has run for the settle time.
    pub fn settled(&self, state: &State) -> bool {
        let Some(settle) = self.settle else {
            return false;
        };
        let last = state.steps.len().saturating_sub(1);
        state.outcome.is_none()
            && !state.cancelled
            && state.current == Some(last)
            && matches!(state.steps[last].status, Status::Running(since) if since.elapsed() >= settle)
    }

    /// The command running now, if any.
    pub fn running_step(&self, state: &State) -> Option<String> {
        state.current.map(|i| state.steps[i].label.clone())
    }

    fn push(&self, line: String) {
        self.state().push(line);
    }

    /// Stops the job: the running command's process group gets SIGTERM, then SIGKILL after a
    /// grace period, and the steps after it are skipped. False when it has ended already.
    pub fn cancel(self: &Arc<Self>) -> bool {
        let mut state = self.state();
        if state.outcome.is_some() {
            return false;
        }
        state.cancelled = true;
        if let Some(pid) = state.pid {
            group::stop(pid, false);
        }
        drop(state);
        let job = Arc::clone(self);
        thread::spawn(move || {
            thread::sleep(GRACE);
            let state = job.state();
            if state.outcome.is_none()
                && let Some(pid) = state.pid
            {
                group::stop(pid, true);
            }
        });
        true
    }

    /// Waits until the job ends, `max` has passed or the call is cancelled, reporting progress
    /// every few seconds. With `until_settled` it also stops once the job's app has run for the
    /// settle time.
    pub fn wait(&self, max: Duration, until_settled: bool, watch: &dyn Watch) -> WaitEnd {
        let begun = Instant::now();
        let deadline = begun + max;
        let mut next_progress = begun + PROGRESS_EVERY;
        let mut state = self.state();
        loop {
            if state.outcome.is_some() {
                return WaitEnd::Finished;
            }
            if until_settled && self.settled(&state) {
                return WaitEnd::Settled;
            }
            if watch.cancelled() {
                return WaitEnd::Cancelled;
            }
            let now = Instant::now();
            if now >= deadline {
                return WaitEnd::TimedOut;
            }
            if now >= next_progress {
                let message = self.progress_message(&state);
                drop(state);
                watch.progress(self.started.elapsed().as_secs(), &message);
                next_progress = now + PROGRESS_EVERY;
                state = self.state();
                continue;
            }
            let slice = (deadline - now)
                .min(next_progress - now)
                .min(Duration::from_millis(250));
            state = self
                .changed
                .wait_timeout(state, slice)
                .map(|(guard, _)| guard)
                .unwrap_or_else(|e| e.into_inner().0);
        }
    }

    fn progress_message(&self, state: &State) -> String {
        let step = self.running_step(state).unwrap_or_default();
        let last = state.lines.back().map(String::as_str).unwrap_or("");
        let last: String = last.chars().take(160).collect();
        format!("{}: {step}: {last}", self.tool)
    }

    fn set_status(&self, index: usize, status: Status) {
        let mut state = self.state();
        if matches!(status, Status::Running(_)) {
            state.current = Some(index);
        }
        state.steps[index].status = status;
        drop(state);
        self.changed.notify_all();
    }

    fn run(self: Arc<Self>, steps: Vec<Step>, keep_going: bool, root: &Path) {
        let mut failed = false;
        for (index, step) in steps.into_iter().enumerate() {
            if self.state().cancelled || (failed && !keep_going) {
                self.set_status(index, Status::Skipped);
                continue;
            }
            let begun = Instant::now();
            self.set_status(index, Status::Running(begun));
            self.push(format!("$ {}", step.label));
            let result = match step.action {
                Action::Run { program, args, env } => self.command(&program, &args, &env, root),
                Action::Internal(work) => work().map(|message| {
                    for line in message.lines() {
                        self.push(line.to_string());
                    }
                }),
            };
            let took = begun.elapsed();
            let status = match result {
                Ok(()) => Status::Passed(took),
                Err(e) => {
                    failed = true;
                    Status::Failed(format!("{e:#}"), took)
                }
            };
            self.push(match &status {
                Status::Failed(why, _) => format!("-- failed: {why}"),
                _ => "-- passed".to_string(),
            });
            self.set_status(index, status);
        }
        let mut state = self.state();
        state.current = None;
        state.ended = Some(Instant::now());
        state.outcome = Some(if state.cancelled {
            Outcome::Cancelled
        } else if failed {
            Outcome::Failed
        } else {
            Outcome::Passed
        });
        state.file = None;
        drop(state);
        self.changed.notify_all();
    }

    fn command(
        self: &Arc<Self>,
        program: &OsString,
        args: &[String],
        env: &[(String, OsString)],
        root: &Path,
    ) -> Result<()> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in base_env().iter().chain(env) {
            cmd.env(name, value);
        }
        group::own(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("could not start `{}`", program.to_string_lossy()))?;
        let pid = child.id();
        {
            let mut state = self.state();
            state.pid = Some(pid);
            if state.cancelled {
                group::stop(pid, false);
            }
        }
        let (done, pumped) = mpsc::channel();
        let mut pumps = 0;
        if let Some(out) = child.stdout.take() {
            pumps += 1;
            let (job, done) = (Arc::clone(self), done.clone());
            thread::spawn(move || {
                job.pump(out);
                let _ = done.send(());
            });
        }
        if let Some(err) = child.stderr.take() {
            pumps += 1;
            let (job, done) = (Arc::clone(self), done.clone());
            thread::spawn(move || {
                job.pump(err);
                let _ = done.send(());
            });
        }
        drop(done);
        let status = child.wait();
        self.state().pid = None;
        // The rest of the output. A process the command left behind that still holds its
        // output open is in the same group: it is stopped, rather than waited for.
        let mut stopped = false;
        while pumps > 0 {
            match pumped.recv_timeout(Duration::from_secs(3)) {
                Ok(()) => pumps -= 1,
                Err(RecvTimeoutError::Timeout) if !stopped => {
                    group::stop(pid, true);
                    stopped = true;
                }
                Err(_) => break,
            }
        }
        let status = status.context("wait for the command")?;
        if !status.success() {
            bail!("{status}");
        }
        Ok(())
    }

    fn pump(&self, mut source: impl Read) {
        let mut lines = LineSplitter::default();
        let mut buf = [0u8; 8192];
        loop {
            match source.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => lines.feed(&buf[..n], |line| self.push(line)),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        lines.finish(|line| self.push(line));
    }
}

/// Splits output into lines. A carriage return without a line feed starts the line again, as on
/// a terminal, so that progress meters (curl) keep only their last state.
#[derive(Default)]
pub struct LineSplitter {
    line: Vec<u8>,
    carriage_return: bool,
    truncated: bool,
}

impl LineSplitter {
    pub fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(String)) {
        for &byte in bytes {
            match byte {
                b'\n' => {
                    emit(self.take());
                    self.carriage_return = false;
                }
                b'\r' => self.carriage_return = true,
                _ => {
                    if self.carriage_return {
                        self.line.clear();
                        self.truncated = false;
                        self.carriage_return = false;
                    }
                    if self.line.len() < MAX_LINE_BYTES {
                        self.line.push(byte);
                    } else {
                        self.truncated = true;
                    }
                }
            }
        }
    }

    pub fn finish(mut self, mut emit: impl FnMut(String)) {
        if !self.line.is_empty() {
            emit(self.take());
        }
    }

    fn take(&mut self) -> String {
        let mut line = String::from_utf8_lossy(&self.line).into_owned();
        if self.truncated {
            line.push_str(" [...]");
        }
        self.line.clear();
        self.truncated = false;
        line
    }
}

/// The jobs of this server.
pub struct Jobs {
    root: PathBuf,
    log_dir: PathBuf,
    next: AtomicU64,
    list: Mutex<Vec<Arc<Job>>>,
}

impl Jobs {
    pub fn new(root: &Path) -> Self {
        let log_dir = root.join("target").join("mcp").join("logs");
        prune_logs(&log_dir);
        Self {
            root: root.to_path_buf(),
            log_dir,
            next: AtomicU64::new(1),
            list: Mutex::new(Vec::new()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn list(&self) -> MutexGuard<'_, Vec<Arc<Job>>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a job. With `keep_going` the commands after a failed one still run; with `settle`
    /// the last command runs until it is closed, and waits stop once it has run that long.
    pub fn start(
        &self,
        tool: &str,
        steps: Vec<Step>,
        keep_going: bool,
        settle: Option<Duration>,
    ) -> Arc<Job> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let path = self
            .log_dir
            .join(format!("{}-{id}-{tool}.log", std::process::id()));
        let file = fs::create_dir_all(&self.log_dir)
            .and_then(|()| File::create(&path))
            .ok();
        let job = Arc::new(Job {
            id,
            tool: tool.to_string(),
            started: Instant::now(),
            log_path: file.is_some().then_some(path),
            settle,
            state: Mutex::new(State {
                lines: VecDeque::new(),
                dropped: 0,
                steps: steps
                    .iter()
                    .map(|step| StepState {
                        label: step.label.clone(),
                        status: Status::Waiting,
                    })
                    .collect(),
                current: None,
                cancelled: false,
                ended: None,
                outcome: None,
                file,
                pid: None,
            }),
            changed: Condvar::new(),
        });
        {
            let mut list = self.list();
            list.push(Arc::clone(&job));
            let finished = list.iter().filter(|j| !j.is_running()).count();
            let mut extra = finished.saturating_sub(KEEP_FINISHED);
            list.retain(|j| {
                let forget = extra > 0 && !j.is_running();
                extra -= usize::from(forget);
                !forget
            });
        }
        let (runner, root) = (Arc::clone(&job), self.root.clone());
        thread::spawn(move || runner.run(steps, keep_going, &root));
        job
    }

    pub fn get(&self, id: u64) -> Option<Arc<Job>> {
        self.list().iter().find(|j| j.id == id).cloned()
    }

    /// Every job kept, oldest first.
    pub fn all(&self) -> Vec<Arc<Job>> {
        self.list().clone()
    }

    pub fn running(&self) -> Vec<Arc<Job>> {
        self.list()
            .iter()
            .filter(|j| j.is_running())
            .cloned()
            .collect()
    }

    /// Cancels every running job and waits up to `grace` for them to end.
    pub fn stop_all(&self, grace: Duration) {
        let running = self.running();
        for job in &running {
            job.cancel();
        }
        let deadline = Instant::now() + grace;
        while running.iter().any(|j| j.is_running()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        for job in running.iter().filter(|j| j.is_running()) {
            if let Some(pid) = job.state().pid {
                group::stop(pid, true);
            }
        }
    }
}

/// The variables every command gets: no colours, no prompts, and Cargo's folder of programs on
/// `PATH`.
fn base_env() -> Vec<(String, OsString)> {
    vec![
        ("CARGO_TERM_COLOR".into(), "never".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("PATH".into(), search_path()),
    ]
}

/// `PATH` with Cargo's folder of programs (`~/.cargo/bin`, where rustup and `cargo-deny` are)
/// first, as the Makefile has it: it is not always on the `PATH` an agent starts with.
pub fn search_path() -> OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".cargo")));
    let Some(bin) = cargo_home.map(|h| h.join("bin")).filter(|b| b.is_dir()) else {
        return current;
    };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&current).collect();
    if dirs.contains(&bin) {
        return current;
    }
    dirs.insert(0, bin);
    std::env::join_paths(dirs).unwrap_or(current)
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Deletes the logs of earlier servers that are older than a week.
fn prune_logs(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > LOG_AGE);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Process groups: each command leads one, so that it can be stopped with everything it started.
#[cfg(unix)]
mod group {
    use std::process::Command;

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }

    pub fn own(cmd: &mut Command) {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    /// Sends SIGTERM, or SIGKILL with `force`, to the group that `pid` leads.
    pub fn stop(pid: u32, force: bool) {
        let Ok(pid) = i32::try_from(pid) else {
            return;
        };
        if pid <= 1 {
            return;
        }
        let signal = if force { 9 } else { 15 };
        // SAFETY: kill(2) takes plain integers. The negative id names the process group the
        // command was started in (`process_group(0)`), never this server's own group.
        unsafe {
            kill(-pid, signal);
        }
    }
}

#[cfg(windows)]
mod group {
    use std::process::{Command, Stdio};

    pub fn own(cmd: &mut Command) {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    /// Ends the process and its children (`taskkill /T`).
    pub fn stop(pid: u32, _force: bool) {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(not(any(unix, windows)))]
mod group {
    pub fn own(_cmd: &mut std::process::Command) {}
    pub fn stop(_pid: u32, _force: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    struct NoWatch;

    #[cfg(unix)]
    impl Watch for NoWatch {
        fn cancelled(&self) -> bool {
            false
        }
        fn progress(&self, _seconds: u64, _message: &str) {}
    }

    fn split(chunks: &[&[u8]]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut splitter = LineSplitter::default();
        for chunk in chunks {
            splitter.feed(chunk, |l| lines.push(l));
        }
        splitter.finish(|l| lines.push(l));
        lines
    }

    #[test]
    fn lines() {
        assert_eq!(split(&[b"a\nb", b"c\n", b"d"]), ["a", "bc", "d"]);
        assert_eq!(split(&[b"crlf\r\n", b"x\r\n"]), ["crlf", "x"]);
        // A progress meter keeps its last state.
        assert_eq!(split(&[b"10%\r50%\r", b"100%\ndone\n"]), ["100%", "done"]);
        let long = vec![b'x'; MAX_LINE_BYTES + 10];
        let got = split(&[&long, b"\n"]);
        assert!(got[0].ends_with(" [...]"));
        assert_eq!(got[0].len(), MAX_LINE_BYTES + " [...]".len());
    }

    /// A folder of its own under the system's temporary folder, for the logs.
    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clipra-mcp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Step {
        Step::run(
            format!("sh -c '{script}'"),
            "sh",
            vec!["-c".into(), script.into()],
        )
    }

    #[cfg(unix)]
    #[test]
    fn steps_stop_at_the_first_failure() {
        let root = scratch("fail");
        let jobs = Jobs::new(&root);
        let job = jobs.start(
            "steps",
            vec![sh("echo one"), sh("echo two >&2; exit 3"), sh("echo three")],
            false,
            None,
        );
        assert_eq!(
            job.wait(Duration::from_secs(30), true, &NoWatch),
            WaitEnd::Finished
        );
        let state = job.state();
        assert_eq!(state.outcome, Some(Outcome::Failed));
        assert!(matches!(state.steps[0].status, Status::Passed(_)));
        assert!(matches!(&state.steps[1].status, Status::Failed(why, _) if why.contains('3')));
        assert!(matches!(state.steps[2].status, Status::Skipped));
        assert!(state.lines.iter().any(|l| l == "one"));
        assert!(state.lines.iter().any(|l| l == "two"));
        assert!(!state.lines.iter().any(|l| l == "three"));
        let log = fs::read_to_string(job.log_path.as_ref().unwrap()).unwrap();
        assert!(log.contains("$ sh -c 'echo one'\none\n"));
        drop(state);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn keep_going_runs_every_step() {
        let root = scratch("keep-going");
        let jobs = Jobs::new(&root);
        let job = jobs.start("steps", vec![sh("exit 1"), sh("echo after")], true, None);
        job.wait(Duration::from_secs(30), true, &NoWatch);
        let state = job.state();
        assert_eq!(state.outcome, Some(Outcome::Failed));
        assert!(matches!(state.steps[1].status, Status::Passed(_)));
        assert!(state.lines.iter().any(|l| l == "after"));
        drop(state);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_stops_the_whole_group() {
        let root = scratch("cancel");
        let jobs = Jobs::new(&root);
        // The shell waits for a child that holds the output open: both must stop.
        let job = jobs.start(
            "sleep",
            vec![sh("sleep 60 & wait; echo late"), sh("echo never")],
            false,
            None,
        );
        assert_eq!(
            job.wait(Duration::from_millis(300), true, &NoWatch),
            WaitEnd::TimedOut
        );
        let begun = Instant::now();
        assert!(job.cancel());
        assert_eq!(
            job.wait(Duration::from_secs(30), true, &NoWatch),
            WaitEnd::Finished
        );
        assert!(begun.elapsed() < Duration::from_secs(10));
        let state = job.state();
        assert_eq!(state.outcome, Some(Outcome::Cancelled));
        assert!(matches!(state.steps[1].status, Status::Skipped));
        assert!(!state.lines.iter().any(|l| l == "late" || l == "never"));
        drop(state);
        assert!(!job.cancel());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn an_app_settles() {
        let root = scratch("settle");
        let jobs = Jobs::new(&root);
        let job = jobs.start(
            "run",
            vec![sh("echo built"), sh("echo started; sleep 60")],
            false,
            Some(Duration::from_millis(200)),
        );
        assert_eq!(
            job.wait(Duration::from_secs(30), true, &NoWatch),
            WaitEnd::Settled
        );
        assert!(job.state().lines.iter().any(|l| l == "started"));
        assert_eq!(
            job.wait(Duration::from_millis(300), false, &NoWatch),
            WaitEnd::TimedOut
        );
        job.cancel();
        assert_eq!(
            job.wait(Duration::from_secs(30), true, &NoWatch),
            WaitEnd::Finished
        );
        let _ = fs::remove_dir_all(root);
    }
}
