//! The models on this machine and their downloads, ported from the mobile `ModelManager.kt`
//! (#43): every model's status, downloads, cancel, removal and retries.
//!
//! Mobile hands each download to WorkManager, which waits for a network (Wi-Fi unless the user
//! allows mobile data), runs downloads side by side and retries network errors with an
//! exponential backoff from 30 s. Desktop: one thread runs a queue, one download at a time in
//! the order they were asked for, and retries network errors with the same backoff while the
//! app runs. Before a download starts, the caller's `needs_ok` says whether the connection
//! needs the user's OK first (a metered connection, spec section 18); such a download waits
//! until the user allows it ([`ModelManager::allow_metered`]) or the connection no longer
//! needs it, checked again every backoff period.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::catalog::AiModel;
use crate::download::{DownloadError, Downloaded, Fetcher, ModelDownloader};
use crate::status::{Activity, DownloadFailure, ModelState, ModelStatus};
use crate::store::ModelStore;

/// The first retry after a network error; it doubles with each failure (mobile
/// `BACKOFF_SECONDS`, `BackoffPolicy.EXPONENTIAL`).
pub const BACKOFF: Duration = Duration::from_secs(30);
/// The longest wait between retries (WorkManager's `MAX_BACKOFF_MILLIS`).
const MAX_BACKOFF: Duration = Duration::from_secs(5 * 60 * 60);
/// Progress is reported at most this often (mobile `ModelDownloadWorker.PROGRESS_MS`).
const PROGRESS: Duration = Duration::from_millis(500);

/// The AI models on this machine: their states, downloads, removal and storage.
pub struct ModelManager {
    shared: Arc<Shared>,
}

struct Shared {
    store: ModelStore,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    needs_ok: Box<dyn Fn() -> bool + Send + Sync>,
    on_change: Box<dyn Fn() + Send + Sync>,
    backoff: Duration,
    queue: Mutex<Queue>,
    wake: Condvar,
}

#[derive(Default)]
struct Queue {
    /// The downloads, in the order they were asked for.
    entries: Vec<Entry>,
    /// Why the last download of a model failed for good, by model id.
    failed: HashMap<String, DownloadFailure>,
    next_ticket: u64,
    stopping: bool,
}

struct Entry {
    /// Tells this download from a later one of the same model.
    ticket: u64,
    model: AiModel,
    phase: Phase,
    /// Network errors so far, for the backoff.
    attempts: u32,
    /// The user allowed this download on a metered connection.
    metered_ok: bool,
    /// Stops the running download.
    stop: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// In line.
    Queued,
    Running {
        bytes: u64,
    },
    /// After a network error, until `at`.
    Retry {
        at: Instant,
    },
    /// Held for the user's OK on a metered connection; the connection is checked again at `at`.
    Metered {
        at: Instant,
    },
}

impl Entry {
    fn activity(&self) -> Activity {
        match self.phase {
            Phase::Queued => Activity::Queued,
            Phase::Running { bytes } => Activity::Downloading { bytes },
            Phase::Retry { .. } => Activity::Waiting { metered: false },
            Phase::Metered { .. } => Activity::Waiting { metered: true },
        }
    }

    /// When the entry may start, if it is waiting to.
    fn ready_at(&self) -> Option<Option<Instant>> {
        match self.phase {
            Phase::Queued => Some(None),
            Phase::Retry { at } | Phase::Metered { at } => Some(Some(at)),
            Phase::Running { .. } => None,
        }
    }
}

impl Queue {
    fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.model.id == id)
    }

    fn by_ticket(&mut self, ticket: u64) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.ticket == ticket)
    }

    fn remove(&mut self, ticket: u64) {
        self.entries.retain(|e| e.ticket != ticket);
    }

    /// The first entry that may start now.
    fn next(&self, now: Instant) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| matches!(e.ready_at(), Some(at) if at.is_none_or(|at| at <= now)))
    }

    /// The earliest time a waiting entry may start.
    fn next_wake(&self) -> Option<Instant> {
        self.entries.iter().filter_map(|e| e.ready_at()?).min()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self) {
        (self.on_change)();
    }

    /// The wait before retry number `attempts` (1 is the first).
    fn backoff(&self, attempts: u32) -> Duration {
        let doublings = attempts.saturating_sub(1).min(20);
        self.backoff.saturating_mul(1 << doublings).min(MAX_BACKOFF)
    }

    /// The download thread: the queue's entries one at a time, until the manager is dropped.
    fn run(&self) {
        let mut queue = self.lock();
        loop {
            if queue.stopping {
                return;
            }
            let now = Instant::now();
            let Some(index) = queue.next(now) else {
                queue = match queue.next_wake() {
                    Some(at) => {
                        let wait = at.saturating_duration_since(now);
                        self.wake
                            .wait_timeout(queue, wait)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                    None => self
                        .wake
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner),
                };
                continue;
            };
            // It keeps its phase while the connection is checked; only this thread starts
            // downloads, so it is not picked twice.
            let entry = &queue.entries[index];
            let ticket = entry.ticket;
            let model = entry.model.clone();
            let stop = entry.stop.clone();
            let metered_ok = entry.metered_ok;
            drop(queue);

            // Asking the system about the connection may take a moment: not under the lock.
            let hold = !metered_ok && (self.needs_ok)();
            queue = self.lock();
            let Some(entry) = queue.by_ticket(ticket) else {
                // Cancelled meanwhile; `cancel` threw away its files.
                continue;
            };
            // The user may have said yes while the connection was checked.
            if hold && !entry.metered_ok {
                entry.phase = Phase::Metered {
                    at: Instant::now() + self.backoff,
                };
                drop(queue);
                self.changed();
                queue = self.lock();
                continue;
            }
            entry.phase = Phase::Running {
                bytes: self.store.partial_bytes(&model),
            };
            drop(queue);
            self.changed();

            let result = self.download(ticket, &model, &stop);
            queue = self.lock();
            if queue.stopping {
                // The app is closing: the partial file stays for next time.
                return;
            }
            let Some(entry) = queue.by_ticket(ticket) else {
                // Cancelled while it ran: throw away what it fetched (mobile `cancel`).
                drop(queue);
                if let Err(e) = self.store.discard_download(&model) {
                    log::warn!("can't discard the download of {}: {e}", model.id);
                }
                self.changed();
                queue = self.lock();
                continue;
            };
            match result {
                Ok(Downloaded::Installed) => {
                    log::info!("installed the {} model", model.id);
                    queue.remove(ticket);
                }
                Ok(Downloaded::Stopped) => {
                    // Only cancel and closing stop a download, and both are handled above.
                    queue.remove(ticket);
                }
                Err(e) => match e.failure() {
                    Some(failure) => {
                        log::warn!("the {} model failed to download: {e}", model.id);
                        queue.remove(ticket);
                        queue.failed.insert(model.id.clone(), failure);
                    }
                    None => {
                        entry.attempts += 1;
                        let wait = self.backoff(entry.attempts);
                        log::info!(
                            "the {} model's download stopped ({e}); retrying in {} s",
                            model.id,
                            wait.as_secs()
                        );
                        entry.phase = Phase::Retry {
                            at: Instant::now() + wait,
                        };
                    }
                },
            }
            drop(queue);
            self.changed();
            queue = self.lock();
        }
    }

    fn download(
        &self,
        ticket: u64,
        model: &AiModel,
        stop: &AtomicBool,
    ) -> Result<Downloaded, DownloadError> {
        let total = model.download_bytes();
        let mut reported = Instant::now();
        let downloader = ModelDownloader::with_fetcher(&self.store, &*self.fetcher);
        downloader.download(
            model,
            &mut |bytes| {
                if let Some(entry) = self.lock().by_ticket(ticket) {
                    entry.phase = Phase::Running { bytes };
                }
                let now = Instant::now();
                if now.duration_since(reported) >= PROGRESS || bytes == total {
                    reported = now;
                    self.changed();
                }
            },
            &|| stop.load(Ordering::Relaxed),
        )
    }
}

impl ModelManager {
    /// The models in `store`, downloaded with `fetcher` on a thread of their own. `needs_ok`
    /// says whether the connection needs the user's OK before a download starts (it may block
    /// for a moment); `on_change` runs, on any thread, whenever a status changes.
    pub fn new(
        store: ModelStore,
        fetcher: impl Fetcher + Send + Sync + 'static,
        needs_ok: impl Fn() -> bool + Send + Sync + 'static,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::with_backoff(store, fetcher, needs_ok, on_change, BACKOFF)
    }

    /// As [`ModelManager::new`], with the first retry after `backoff` (tests use a short one).
    pub fn with_backoff(
        store: ModelStore,
        fetcher: impl Fetcher + Send + Sync + 'static,
        needs_ok: impl Fn() -> bool + Send + Sync + 'static,
        on_change: impl Fn() + Send + Sync + 'static,
        backoff: Duration,
    ) -> Self {
        let shared = Arc::new(Shared {
            store,
            fetcher: Box::new(fetcher),
            needs_ok: Box::new(needs_ok),
            on_change: Box::new(on_change),
            backoff,
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("model downloads".into())
            .spawn(move || worker.run())
            .expect("start the model download thread");
        Self { shared }
    }

    pub fn store(&self) -> &ModelStore {
        &self.shared.store
    }

    /// What the manager is doing with `model`'s download.
    pub fn activity(&self, model: &AiModel) -> Activity {
        let queue = self.shared.lock();
        match queue.entry(&model.id) {
            Some(entry) => entry.activity(),
            None => queue
                .failed
                .get(&model.id)
                .map_or(Activity::Idle, |f| Activity::Failed(*f)),
        }
    }

    pub fn status(&self, model: &AiModel) -> ModelStatus {
        self.store().status(model, self.activity(model))
    }

    /// Every model of `models` with its status, for the AI models screen.
    pub fn states<'a>(&self, models: impl IntoIterator<Item = &'a AiModel>) -> Vec<ModelState<'a>> {
        self.store().states(models, |m| self.activity(m))
    }

    /// Queues a download of `model`, or keeps the one already queued or running. A model that
    /// is built in or installed needs none.
    pub fn download(&self, model: &AiModel) {
        if model.is_built_in() || self.store().is_installed(model) {
            return;
        }
        let mut queue = self.shared.lock();
        if queue.entry(&model.id).is_some() {
            return;
        }
        queue.failed.remove(&model.id);
        let ticket = queue.next_ticket;
        queue.next_ticket += 1;
        queue.entries.push(Entry {
            ticket,
            model: model.clone(),
            phase: Phase::Queued,
            attempts: 0,
            metered_ok: false,
            stop: Arc::new(AtomicBool::new(false)),
        });
        drop(queue);
        self.shared.wake.notify_all();
        self.shared.changed();
    }

    /// Stops a download and throws away what it fetched.
    pub fn cancel(&self, model: &AiModel) {
        if self.unqueue(model) {
            // Not running: nothing writes its files.
            if let Err(e) = self.store().discard_download(model) {
                log::warn!("can't discard the download of {}: {e}", model.id);
            }
        }
        self.shared.changed();
    }

    /// Removes an installed model's files (and stops any download of it).
    pub fn remove(&self, model: &AiModel) -> io::Result<()> {
        let idle = self.unqueue(model);
        let result = if idle {
            self.store().remove(model)
        } else {
            Ok(())
        };
        self.shared.changed();
        result
    }

    /// Lets `model`'s download use a metered connection: the user said yes.
    pub fn allow_metered(&self, model: &AiModel) {
        let mut queue = self.shared.lock();
        if let Some(entry) = queue.entries.iter_mut().find(|e| e.model.id == model.id) {
            entry.metered_ok = true;
            if matches!(entry.phase, Phase::Metered { .. }) {
                entry.phase = Phase::Queued;
            }
        }
        drop(queue);
        self.shared.wake.notify_all();
        self.shared.changed();
    }

    /// Checks again now whether the downloads held for a metered connection may start (the
    /// user turned the question off).
    pub fn recheck(&self) {
        let mut queue = self.shared.lock();
        for entry in &mut queue.entries {
            if matches!(entry.phase, Phase::Metered { .. }) {
                entry.phase = Phase::Queued;
            }
        }
        drop(queue);
        self.shared.wake.notify_all();
    }

    /// Takes `model` out of the queue and forgets its failure; `true` unless its download is
    /// running, which then stops and is thrown away by the download thread.
    fn unqueue(&self, model: &AiModel) -> bool {
        let mut queue = self.shared.lock();
        queue.failed.remove(&model.id);
        let Some(entry) = queue.entry(&model.id) else {
            return true;
        };
        let running = matches!(entry.phase, Phase::Running { .. });
        entry.stop.store(true, Ordering::Relaxed);
        let ticket = entry.ticket;
        queue.remove(ticket);
        !running
    }
}

impl Drop for ModelManager {
    /// Stops the download thread. A running download stops at its next read and keeps its
    /// partial file for next time; the thread is not waited for, as a read may take a while.
    fn drop(&mut self) {
        let mut queue = self.shared.lock();
        queue.stopping = true;
        for entry in &queue.entries {
            entry.stop.store(true, Ordering::Relaxed);
        }
        drop(queue);
        self.shared.wake.notify_all();
    }
}

#[cfg(test)]
mod tests;
