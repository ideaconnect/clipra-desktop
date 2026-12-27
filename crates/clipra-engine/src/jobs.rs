//! Background jobs (docs/architecture.md, section 6): proxies, thumbnails, filmstrips,
//! waveforms, analysis, transcription. Higher priority runs first; a job whose key is already
//! queued or running is not added twice. A job can take turns with others ([`Turn`]): one whose
//! turn is full stays in the queue, holding no worker, until a job of that turn ends (#89). A
//! queued job can be taken out again ([`Jobs::remove`]). A job can be followed by something that
//! runs once its key is free ([`Jobs::add_then`]).

use std::collections::{BinaryHeap, HashMap, HashSet};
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

/// A turn jobs take (#89): at most `limit` of the jobs naming it run at once. The others stay
/// queued, holding no worker, and the first of them by priority and age runs when one ends.
/// Follow face takes one turn per media (its trackings share the media's face file) and one for
/// all its jobs, so they never take every worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub name: String,
    /// At least 1; a job counts the turn's running jobs against its own limit.
    pub limit: usize,
}

impl Turn {
    pub fn new(name: impl Into<String>, limit: usize) -> Self {
        Self {
            name: name.into(),
            limit: limit.max(1),
        }
    }
}

/// A job's work; it gives what follows it once its key is free ([`Jobs::add_then`]).
type Work = Box<dyn FnOnce() -> Option<Then> + Send>;
type Then = Box<dyn FnOnce() + Send>;

struct Job {
    priority: Priority,
    order: u64,
    key: String,
    turns: Vec<Turn>,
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
    /// Queued jobs found waiting for a full turn, put back in `queue` when a job with turns ends.
    waiting: Vec<Job>,
    keys: HashSet<String>,
    /// How many running jobs hold each turn.
    turns: HashMap<String, usize>,
    order: u64,
    stopping: bool,
    running: usize,
}

impl State {
    /// The job to run next: the first in the queue whose turns all have room, now holding them.
    /// The ones before it whose turns are full wait.
    fn next(&mut self) -> Option<Job> {
        while let Some(job) = self.queue.pop() {
            let room = job
                .turns
                .iter()
                .all(|t| self.turns.get(&t.name).copied().unwrap_or(0) < t.limit);
            if !room {
                self.waiting.push(job);
                continue;
            }
            for turn in &job.turns {
                *self.turns.entry(turn.name.clone()).or_default() += 1;
            }
            self.running += 1;
            return Some(job);
        }
        None
    }

    /// A job holding `turns` ended: they have room again, so the waiting jobs are queued again.
    fn end(&mut self, key: &str, turns: &[Turn]) {
        self.running -= 1;
        self.keys.remove(key);
        for turn in turns {
            if let Some(held) = self.turns.get_mut(&turn.name) {
                *held -= 1;
                if *held == 0 {
                    self.turns.remove(&turn.name);
                }
            }
        }
        if !turns.is_empty() {
            self.queue.extend(self.waiting.drain(..));
        }
    }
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

    /// The pool's size.
    pub fn workers(&self) -> usize {
        self.workers.len()
    }

    /// Adds a job; `false` if one with the same key is already queued or running.
    pub fn add(
        &self,
        key: impl Into<String>,
        priority: Priority,
        work: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.add_in_turns(key, priority, Vec::new(), work)
    }

    /// Adds a job whose `then` gets what `work` gave, on the same worker, once the key is free:
    /// what it starts can add the key again. It isn't called when the work panics or the job is
    /// taken out. `false` if one with the same key is already queued or running.
    pub fn add_then<T: Send + 'static>(
        &self,
        key: impl Into<String>,
        priority: Priority,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(T) + Send + 'static,
    ) -> bool {
        let work: Work = Box::new(move || {
            let got = work();
            Some(Box::new(move || then(got)))
        });
        self.queue(key.into(), priority, Vec::new(), work)
    }

    /// Adds a job that runs only while each of `turns` has room ([`Turn`]); until then it stays
    /// queued, holding no worker. `false` if one with the same key is already queued or running.
    pub fn add_in_turns(
        &self,
        key: impl Into<String>,
        priority: Priority,
        turns: Vec<Turn>,
        work: impl FnOnce() + Send + 'static,
    ) -> bool {
        let work: Work = Box::new(move || {
            work();
            None
        });
        self.queue(key.into(), priority, turns, work)
    }

    /// Queues `work` under `key` unless the key is taken.
    fn queue(&self, key: String, priority: Priority, turns: Vec<Turn>, work: Work) -> bool {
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
            turns,
            work,
        });
        // All: `wait_idle` waits on the same condition as the workers.
        cv.notify_all();
        true
    }

    /// Takes the job under `key` out of the queue, unrun; `false` when it is running or there is
    /// none. Its key can be added again at once.
    pub fn remove(&self, key: &str) -> bool {
        let (lock, cv) = &*self.state;
        let mut s = lock.lock().unwrap();
        let mut gone = Vec::new();
        let mut kept = BinaryHeap::new();
        for job in std::mem::take(&mut s.queue) {
            if job.key == key {
                gone.push(job);
            } else {
                kept.push(job);
            }
        }
        s.queue = kept;
        let (out, waiting) = std::mem::take(&mut s.waiting)
            .into_iter()
            .partition(|j| j.key == key);
        s.waiting = waiting;
        gone.extend::<Vec<Job>>(out);
        if gone.is_empty() {
            return false;
        }
        s.keys.remove(key);
        cv.notify_all();
        drop(s);
        // What the job held goes outside the lock.
        drop(gone);
        true
    }

    /// Jobs queued (waiting for their turn too) or running.
    pub fn pending(&self) -> usize {
        let s = self.state.0.lock().unwrap();
        s.queue.len() + s.waiting.len() + s.running
    }

    /// Waits until every job added so far is done; only tests call it. It doesn't wait for
    /// what follows one ([`Jobs::add_then`]).
    pub fn wait_idle(&self) {
        let (lock, cv) = &*self.state;
        let s = lock.lock().unwrap();
        let _s = cv
            .wait_while(s, |s| {
                !s.queue.is_empty() || !s.waiting.is_empty() || s.running > 0
            })
            .unwrap();
    }
}

fn work(state: &Arc<(Mutex<State>, Condvar)>) {
    let (lock, cv) = &**state;
    loop {
        let job = {
            let mut s = lock.lock().unwrap();
            loop {
                if s.stopping {
                    return;
                }
                if let Some(job) = s.next() {
                    break job;
                }
                s = cv.wait(s).unwrap();
            }
        };
        let Job {
            key, turns, work, ..
        } = job;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        if result.is_err() {
            log::error!("job {key} failed");
        }
        let mut s = lock.lock().unwrap();
        s.end(&key, &turns);
        cv.notify_all();
        drop(s);
        // Caught apart from the work: a panic here must not end the worker either.
        if let Ok(Some(then)) = result
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(then)).is_err()
        {
            log::error!("what follows job {key} failed");
        }
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            let mut s = lock.lock().unwrap();
            s.stopping = true;
            s.queue.clear();
            s.waiting.clear();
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
    use std::sync::mpsc;
    use std::time::Duration;

    /// Long enough for a free worker to take a job on a loaded machine.
    const WAIT: Duration = Duration::from_secs(10);

    /// A job's work that holds its worker until the gate opens.
    #[derive(Clone, Default)]
    struct Gate(Arc<(Mutex<bool>, Condvar)>);

    impl Gate {
        /// Until it opens, or a while: a test that fails with it closed ends, its pool too.
        fn wait(&self) {
            let (l, c) = &*self.0;
            let _open = c
                .wait_timeout_while(l.lock().unwrap(), WAIT * 2, |open| !*open)
                .unwrap();
        }

        fn open(&self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }
    }

    #[test]
    fn runs_by_priority_and_skips_duplicates() {
        let jobs = Jobs::new(1);
        let order = Arc::new(Mutex::new(Vec::new()));
        // Hold the only worker so the queue fills.
        let gate = Gate::default();
        let g = gate.clone();
        jobs.add("gate", Priority::Now, move || g.wait());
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
        gate.open();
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

    /// #89: a job whose turn is full holds no worker, so later jobs run past it; it runs when the
    /// turn has room, the first of its turn by priority; and queued, it can be taken out.
    #[test]
    fn jobs_waiting_for_their_turn_hold_no_worker() {
        let jobs = Jobs::new(2);
        assert_eq!(2, jobs.workers());
        let (ran, runs) = mpsc::channel();
        let gate = Gate::default();
        let held = |name: &'static str| {
            let (ran, gate) = (ran.clone(), gate.clone());
            move || {
                ran.send(name).unwrap();
                gate.wait();
            }
        };
        let media = || vec![Turn::new("media m", 1)];
        assert!(jobs.add_in_turns("a", Priority::Now, media(), held("a")));
        assert_eq!(Ok("a"), runs.recv_timeout(WAIT));
        // More of the same turn wait in the queue; the second worker stays free.
        let quick = |name: &'static str| {
            let ran = ran.clone();
            move || ran.send(name).unwrap()
        };
        assert!(jobs.add_in_turns("b", Priority::Visible, media(), quick("b")));
        assert!(jobs.add_in_turns("c", Priority::Now, media(), quick("c")));
        assert!(jobs.add_in_turns("d", Priority::Now, media(), quick("d")));
        assert!(jobs.add("thumbnail", Priority::Background, quick("thumbnail")));
        assert_eq!(Ok("thumbnail"), runs.recv_timeout(WAIT));
        // The thumbnail's worker counts it until its `end`, a moment after it reported.
        let until = std::time::Instant::now() + WAIT;
        while jobs.pending() != 4 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(4, jobs.pending());
        // Taken out while it waits: it never runs, and its key is free again.
        assert!(jobs.remove("d"));
        assert!(!jobs.remove("d"));
        assert!(!jobs.remove("a"), "a running job stays");
        assert_eq!(3, jobs.pending());
        // One at a time, the later one first by its priority.
        gate.open();
        jobs.wait_idle();
        assert_eq!(vec!["c", "b"], runs.try_iter().collect::<Vec<_>>());
        assert!(jobs.add_in_turns("d", Priority::Visible, media(), quick("d")));
        jobs.wait_idle();
        assert_eq!(Ok("d"), runs.try_recv());
        assert_eq!(0, jobs.pending());
    }

    /// #294: what follows a job gets what its work gave, once the key is free: it can add the
    /// same key again.
    #[test]
    fn what_follows_a_job_can_add_its_key_again() {
        let jobs = Arc::new(Jobs::new(1));
        let (ran, runs) = mpsc::channel();
        let pool = jobs.clone();
        assert!(jobs.add_then(
            "a",
            Priority::Now,
            || 7,
            move |got| {
                let added = pool.add("a", Priority::Now, || {});
                // Before the report, so the pool is never dropped on its own worker.
                drop(pool);
                ran.send((got, added)).unwrap();
            },
        ));
        assert_eq!(Ok((7, true)), runs.recv_timeout(WAIT));
    }

    /// A job that panics and one taken out of the queue are followed by nothing.
    #[test]
    fn nothing_follows_a_job_that_panics_or_is_taken_out() {
        let jobs = Jobs::new(1);
        let (ran, runs) = mpsc::channel();
        // Hold the only worker until the last job is queued and one is taken out.
        let gate = Gate::default();
        let g = gate.clone();
        assert!(jobs.add("gate", Priority::Now, move || g.wait()));
        let follows = |name: &'static str| {
            let ran = ran.clone();
            move |()| ran.send(name).unwrap()
        };
        let panics = || panic!("the work fails");
        assert!(jobs.add_then("panics", Priority::Now, panics, follows("panics")));
        assert!(jobs.add_then("removed", Priority::Now, || {}, follows("removed")));
        assert!(jobs.add_then("later", Priority::Background, || {}, follows("later")));
        assert!(
            !jobs.add_then("later", Priority::Now, || {}, follows("duplicate")),
            "a duplicate key is not added"
        );
        assert!(jobs.remove("removed"));
        gate.open();
        // The first report: the jobs before it were followed by nothing.
        assert_eq!(Ok("later"), runs.recv_timeout(WAIT));
        assert!(jobs.add("panics", Priority::Now, || {}));
    }

    /// A panic in what follows a job leaves its worker: the next job runs.
    #[test]
    fn a_panic_in_what_follows_a_job_leaves_the_worker() {
        let jobs = Jobs::new(1);
        let (ran, runs) = mpsc::channel();
        let fails = |()| panic!("what follows fails");
        assert!(jobs.add_then("a", Priority::Now, || {}, fails));
        assert!(jobs.add("b", Priority::Background, move || ran.send("b").unwrap()));
        assert_eq!(Ok("b"), runs.recv_timeout(WAIT));
    }

    /// A turn with a limit of 2 runs two of its jobs at once, never three.
    #[test]
    fn a_turn_runs_as_many_as_its_limit() {
        let jobs = Jobs::new(3);
        let (ran, runs) = mpsc::channel();
        let gate = Gate::default();
        for name in ["a", "b", "c"] {
            let (ran, gate) = (ran.clone(), gate.clone());
            jobs.add_in_turns(
                name,
                Priority::Now,
                vec![Turn::new("faces", 2)],
                move || {
                    ran.send(name).unwrap();
                    gate.wait();
                },
            );
        }
        // "a" and "b" run at once on two workers, so either can report first.
        let mut first_two = vec![
            runs.recv_timeout(WAIT).unwrap(),
            runs.recv_timeout(WAIT).unwrap(),
        ];
        first_two.sort_unstable();
        assert_eq!(vec!["a", "b"], first_two);
        assert!(runs.recv_timeout(Duration::from_millis(100)).is_err());
        gate.open();
        assert_eq!(Ok("c"), runs.recv_timeout(WAIT));
        jobs.wait_idle();
        assert_eq!(1, Turn::new("none", 0).limit);
    }
}
