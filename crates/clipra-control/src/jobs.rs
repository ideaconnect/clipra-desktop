//! Long work an agent starts and comes back to: exports, transcriptions, translations, model
//! downloads. Each job runs on a thread of its own; a tool call waits for it a while and answers
//! with its result or with where it stands, and `job_wait`, `job_cancel` and `jobs` reach it
//! later by its id.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Where a job stands.
#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    /// Under way; `progress` from 0 to 1 when it is known.
    Running {
        progress: Option<f64>,
        note: String,
    },
    /// Finished, with what it made.
    Done(Value),
    Failed(String),
    Cancelled,
}

impl JobState {
    pub fn is_running(&self) -> bool {
        matches!(self, JobState::Running { .. })
    }
}

pub struct Job {
    pub id: String,
    pub kind: &'static str,
    /// What it does, in a few words ("Export of Lisbon weekend").
    pub title: String,
    started: Instant,
    state: Mutex<JobState>,
    changed: Condvar,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn state(&self) -> JobState {
        self.lock().clone()
    }

    /// Asks the job to stop; it ends as cancelled soon after.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Waits until the job ends, `wait` passes or `stop` is set, reporting its progress to
    /// `progress` as it changes; where it stands then.
    pub fn wait(
        &self,
        wait: Duration,
        stop: &AtomicBool,
        progress: &dyn Fn(Option<f64>, &str),
    ) -> JobState {
        let until = Instant::now() + wait;
        let mut state = self.lock();
        let mut reported = None;
        loop {
            match &*state {
                JobState::Running { progress: p, note } => {
                    if reported.as_ref() != Some(&(*p, note.clone())) {
                        reported = Some((*p, note.clone()));
                        let (p, note) = (*p, note.clone());
                        drop(state);
                        progress(p, &note);
                        state = self.lock();
                        continue;
                    }
                }
                done => return done.clone(),
            }
            let now = Instant::now();
            if now >= until || stop.load(Ordering::Relaxed) {
                return state.clone();
            }
            // Wakes for progress and the end, and now and then to see `stop`.
            let slice = (until - now).min(Duration::from_millis(250));
            state = self
                .changed
                .wait_timeout(state, slice)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The job as the tools show it.
    pub fn describe(&self) -> Value {
        let state = self.state();
        let mut value = json!({
            "job_id": self.id,
            "kind": self.kind,
            "title": self.title,
            "seconds": (self.started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        });
        let map = value.as_object_mut().expect("an object");
        match state {
            JobState::Running { progress, note } => {
                map.insert("state".into(), "running".into());
                if let Some(p) = progress {
                    map.insert("progress".into(), json!((p * 1000.0).round() / 1000.0));
                }
                if !note.is_empty() {
                    map.insert("note".into(), note.into());
                }
            }
            JobState::Done(result) => {
                map.insert("state".into(), "done".into());
                map.insert("result".into(), result);
            }
            JobState::Failed(why) => {
                map.insert("state".into(), "failed".into());
                map.insert("error".into(), why.into());
            }
            JobState::Cancelled => {
                map.insert("state".into(), "cancelled".into());
            }
        }
        value
    }
}

/// What a job's work sees of its job.
pub struct JobHandle {
    job: Arc<Job>,
}

impl JobHandle {
    /// Reports how far the work is, 0 to 1, with a few words on what it does now.
    pub fn progress(&self, fraction: Option<f64>, note: impl Into<String>) {
        let mut state = self.job.lock();
        if state.is_running() {
            *state = JobState::Running {
                progress: fraction.map(|f| f.clamp(0.0, 1.0)),
                note: note.into(),
            };
            self.job.changed.notify_all();
        }
    }

    /// Whether the job was asked to stop.
    pub fn cancelled(&self) -> bool {
        self.job.cancel.load(Ordering::Relaxed)
    }

    /// The flag the work can hand to engine calls that take one.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.job.cancel.clone()
    }
}

/// What ends a job's work: its result, a failure, or a stop it was asked for.
pub enum JobEnd {
    Done(Value),
    Failed(String),
    Cancelled,
}

impl From<Result<Value, String>> for JobEnd {
    fn from(result: Result<Value, String>) -> Self {
        match result {
            Ok(value) => JobEnd::Done(value),
            Err(why) => JobEnd::Failed(why),
        }
    }
}

/// The jobs of one process (the window's, or the headless bridge's), told apart by the prefix
/// of their ids.
pub struct Jobs {
    prefix: &'static str,
    next: AtomicU64,
    jobs: Mutex<Vec<Arc<Job>>>,
}

/// Finished jobs kept for `jobs` and `job_wait`.
const KEEP_FINISHED: usize = 50;

impl Jobs {
    pub fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            next: AtomicU64::new(1),
            jobs: Mutex::new(Vec::new()),
        }
    }

    /// Whether `job_id` is one of these jobs' ids.
    pub fn owns(&self, job_id: &str) -> bool {
        job_id
            .strip_prefix(self.prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Arc<Job>>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts `work` on a thread of its own.
    pub fn start(
        &self,
        kind: &'static str,
        title: impl Into<String>,
        work: impl FnOnce(&JobHandle) -> JobEnd + Send + 'static,
    ) -> Arc<Job> {
        let id = format!(
            "{}{}",
            self.prefix,
            self.next.fetch_add(1, Ordering::Relaxed)
        );
        let job = Arc::new(Job {
            id,
            kind,
            title: title.into(),
            started: Instant::now(),
            state: Mutex::new(JobState::Running {
                progress: None,
                note: String::new(),
            }),
            changed: Condvar::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        {
            let mut jobs = self.lock();
            let finished = jobs.iter().filter(|j| !j.state().is_running()).count();
            if finished >= KEEP_FINISHED
                && let Some(oldest) = jobs.iter().position(|j| !j.state().is_running())
            {
                jobs.remove(oldest);
            }
            jobs.push(job.clone());
        }
        let handle = JobHandle { job: job.clone() };
        let spawned = std::thread::Builder::new()
            .name(format!("job {}", job.id))
            .spawn(move || {
                let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&handle)))
                    .unwrap_or_else(|_| {
                        JobEnd::Failed("The job stopped on an internal error.".into())
                    });
                let job = handle.job;
                let mut state = job.lock();
                *state = match end {
                    JobEnd::Done(value) => JobState::Done(value),
                    JobEnd::Failed(why) => JobState::Failed(why),
                    JobEnd::Cancelled => JobState::Cancelled,
                };
                job.changed.notify_all();
            });
        if let Err(e) = spawned {
            *job.lock() = JobState::Failed(format!("The job could not start: {e}"));
        }
        job
    }

    pub fn get(&self, job_id: &str) -> Option<Arc<Job>> {
        self.lock().iter().find(|j| j.id == job_id).cloned()
    }

    /// Every job kept, oldest first.
    pub fn list(&self) -> Vec<Arc<Job>> {
        self.lock().clone()
    }

    /// Asks every running job to stop (the process is ending).
    pub fn cancel_all(&self) {
        for job in self.lock().iter() {
            job.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_reports_progress_and_its_result() {
        let jobs = Jobs::new("h");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let job = jobs.start("test", "Counting", move |h| {
            h.progress(Some(0.5), "half");
            wait.recv().ok();
            JobEnd::Done(json!({"counted": 2}))
        });
        assert!(jobs.owns(&job.id) && !jobs.owns("w1") && !jobs.owns("h"));
        let seen = Mutex::new(Vec::new());
        let stop = AtomicBool::new(false);
        let state = job.wait(Duration::from_millis(300), &stop, &|p, note| {
            seen.lock().unwrap().push((p, note.to_string()))
        });
        assert!(state.is_running());
        assert!(
            seen.lock()
                .unwrap()
                .contains(&(Some(0.5), "half".to_string()))
        );
        go.send(()).unwrap();
        let state = job.wait(Duration::from_secs(5), &stop, &|_, _| {});
        assert_eq!(state, JobState::Done(json!({"counted": 2})));
        assert_eq!(job.describe()["state"], "done");
        assert_eq!(jobs.get(&job.id).unwrap().id, job.id);
    }

    #[test]
    fn a_cancelled_job_ends_cancelled() {
        let jobs = Jobs::new("w");
        let job = jobs.start("test", "Waiting", |h| {
            while !h.cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            JobEnd::Cancelled
        });
        job.cancel();
        let state = job.wait(Duration::from_secs(5), &AtomicBool::new(false), &|_, _| {});
        assert_eq!(state, JobState::Cancelled);
    }

    #[test]
    fn a_panicking_job_fails() {
        let jobs = Jobs::new("h");
        let job = jobs.start("test", "Panicking", |_| panic!("boom"));
        let state = job.wait(Duration::from_secs(5), &AtomicBool::new(false), &|_, _| {});
        assert!(matches!(state, JobState::Failed(_)));
    }
}
