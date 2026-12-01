//! Background jobs (docs/architecture.md, section 6): proxies, thumbnails, filmstrips,
//! waveforms, analysis, transcription. Higher priority runs first; a job whose key is already
//! queued or running is not added twice.

use std::collections::{BinaryHeap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// How soon a job should run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Can wait (filmstrip frames far from the playhead, analysis).
    Background = 0,
    /// Shown soon (thumbnails, waveforms of visible clips).
    Visible = 1,
    /// Needed now (the user asked for it: transcribe, export).
    Now = 2,
}

type Work = Box<dyn FnOnce() + Send>;

struct Job {
    priority: Priority,
    order: u64,
    key: String,
    work: Work,
}

impl PartialEq for Job {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.order == other.order
    }
}
impl Eq for Job {}
impl PartialOrd for Job {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Job {
    /// Higher priority first, then older first.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority
            .cmp(&other.priority)
            .then(other.order.cmp(&self.order))
    }
}

#[derive(Default)]
struct State {
    queue: BinaryHeap<Job>,
    keys: HashSet<String>,
    order: u64,
    stopping: bool,
    running: usize,
}

/// A pool of worker threads.
pub struct Jobs {
    state: Arc<(Mutex<State>, Condvar)>,
    workers: Vec<JoinHandle<()>>,
}

impl Jobs {
    pub fn new(workers: usize) -> Self {
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let workers = (0..workers.max(1))
            .map(|i| {
                let state = state.clone();
                std::thread::Builder::new()
                    .name(format!("job {i}"))
                    .spawn(move || work(&state))
                    .expect("start a job thread")
            })
            .collect();
        Self { state, workers }
    }

    /// Adds a job; `false` if one with the same key is already queued or running.
    pub fn add(
        &self,
        key: impl Into<String>,
        priority: Priority,
        work: impl FnOnce() + Send + 'static,
    ) -> bool {
        let key = key.into();
        let (lock, cv) = &*self.state;
        let mut s = lock.lock().unwrap();
        if !s.keys.insert(key.clone()) {
            return false;
        }
        s.order += 1;
        let order = s.order;
        s.queue.push(Job {
            priority,
            order,
            key,
            work: Box::new(work),
        });
        cv.notify_one();
        true
    }

    /// Jobs queued or running.
    pub fn pending(&self) -> usize {
        let s = self.state.0.lock().unwrap();
        s.queue.len() + s.running
    }

    /// Waits until every job added so far is done (tests, quitting).
    pub fn wait_idle(&self) {
        let (lock, cv) = &*self.state;
        let s = lock.lock().unwrap();
        let _s = cv
            .wait_while(s, |s| !s.queue.is_empty() || s.running > 0)
            .unwrap();
    }
}

fn work(state: &Arc<(Mutex<State>, Condvar)>) {
    let (lock, cv) = &**state;
    loop {
        let job = {
            let s = lock.lock().unwrap();
            let mut s = cv
                .wait_while(s, |s| s.queue.is_empty() && !s.stopping)
                .unwrap();
            if s.stopping {
                return;
            }
            let job = s.queue.pop().expect("a job");
            s.running += 1;
            job
        };
        let key = job.key;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job.work));
        if result.is_err() {
            log::error!("job {key} failed");
        }
        let mut s = lock.lock().unwrap();
        s.running -= 1;
        s.keys.remove(&key);
        cv.notify_all();
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            let mut s = lock.lock().unwrap();
            s.stopping = true;
            s.queue.clear();
            cv.notify_all();
        }
        for w in self.workers.drain(..) {
            w.join().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn runs_by_priority_and_skips_duplicates() {
        let jobs = Jobs::new(1);
        let order = Arc::new(Mutex::new(Vec::new()));
        // Hold the only worker so the queue fills.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let g = gate.clone();
        jobs.add("gate", Priority::Now, move || {
            let (l, c) = &*g;
            let _open = c.wait_while(l.lock().unwrap(), |open| !*open).unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        for (key, p) in [
            ("a", Priority::Background),
            ("b", Priority::Now),
            ("c", Priority::Visible),
        ] {
            let o = order.clone();
            assert!(jobs.add(key, p, move || o.lock().unwrap().push(key)));
        }
        assert!(
            !jobs.add("a", Priority::Now, || {}),
            "a duplicate key is not added"
        );
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        jobs.wait_idle();
        assert_eq!(*order.lock().unwrap(), ["b", "c", "a"]);

        let count = Arc::new(AtomicUsize::new(0));
        let pool = Jobs::new(4);
        for i in 0..100 {
            let c = count.clone();
            pool.add(format!("n{i}"), Priority::Visible, move || {
                c.fetch_add(1, Ordering::Relaxed);
            });
        }
        pool.wait_idle();
        assert_eq!(count.load(Ordering::Relaxed), 100);
    }
}
