//! The download queue with a fake server: downloads run one at a time in order, network errors
//! retry, failed checks and missing sources fail for good, cancel throws the partial file away,
//! and a metered connection holds a download until the user allows it.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::*;
use crate::catalog::{ModelFile, ModelGroup};
use crate::download::{Fetched, hex};

/// A folder that is removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("clipra-queue-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn store(&self) -> ModelStore {
        ModelStore::new(self.0.join("models"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn content(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31) ^ seed)
        .collect()
}

fn model(id: &str, data: &[u8]) -> AiModel {
    AiModel::downloaded(
        id,
        id,
        ModelGroup::Captions,
        ModelFile::new(
            format!("https://example.invalid/{id}.bin"),
            data.len() as u64,
            hex(&Sha256::digest(data)),
        ),
    )
}

/// A switch the fake server's bodies wait on.
#[derive(Default)]
struct Valve {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Valve {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
    }
}

/// A body that gives its first half at once and the rest once `valve` opens.
struct HalfThenWait {
    data: Vec<u8>,
    at: usize,
    valve: Option<Arc<Valve>>,
}

impl Read for HalfThenWait {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.data.len() / 2
            && let Some(valve) = self.valve.take()
        {
            valve.wait();
        }
        let n = buf.len().min(self.data.len() - self.at).min(1000);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Files by URL, with range requests. A file may wait half way for a valve, fail its first
/// requests with a network error, or be gone.
#[derive(Default)]
struct FakeServer {
    files: Mutex<HashMap<String, Vec<u8>>>,
    valves: HashMap<String, Arc<Valve>>,
    network_errors: Mutex<HashMap<String, usize>>,
    gone: Vec<String>,
    requests: Mutex<Vec<String>>,
}

impl FakeServer {
    fn serve(self, model: &AiModel, data: &[u8]) -> Self {
        self.replace(model, data);
        self
    }

    fn replace(&self, model: &AiModel, data: &[u8]) {
        let url = model.download.as_ref().unwrap().url.clone();
        self.files.lock().unwrap().insert(url, data.to_vec());
    }

    fn held(mut self, model: &AiModel, valve: &Arc<Valve>) -> Self {
        let url = model.download.as_ref().unwrap().url.clone();
        self.valves.insert(url, valve.clone());
        self
    }

    fn failing(self, model: &AiModel, times: usize) -> Self {
        let url = model.download.as_ref().unwrap().url.clone();
        self.network_errors.lock().unwrap().insert(url, times);
        self
    }

    fn without(mut self, model: &AiModel) -> Self {
        self.gone.push(model.download.as_ref().unwrap().url.clone());
        self
    }
}

impl Fetcher for Arc<FakeServer> {
    fn open(&self, url: &str, offset: u64) -> Result<Fetched, DownloadError> {
        self.requests.lock().unwrap().push(url.to_string());
        if self.gone.iter().any(|g| g == url) {
            return Err(DownloadError::SourceUnavailable(format!(
                "HTTP 404 for {url}"
            )));
        }
        if let Some(left) = self.network_errors.lock().unwrap().get_mut(url)
            && *left > 0
        {
            *left -= 1;
            return Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset").into());
        }
        let data = self.files.lock().unwrap()[url].clone();
        let total = data.len() as u64;
        Ok(Fetched {
            reader: Box::new(HalfThenWait {
                data: data[offset as usize..].to_vec(),
                at: 0,
                valve: self.valves.get(url).cloned(),
            }),
            offset,
            total: Some(total),
        })
    }
}

/// A manager on `server` with a 20 ms backoff; `metered` says whether the connection needs the
/// user's OK. Counts its changes.
fn manager(
    dir: &TempDir,
    server: &Arc<FakeServer>,
    metered: &Arc<AtomicBool>,
) -> (ModelManager, Arc<AtomicUsize>) {
    let changes = Arc::new(AtomicUsize::new(0));
    let counted = changes.clone();
    let metered = metered.clone();
    let manager = ModelManager::with_backoff(
        dir.store(),
        server.clone(),
        move || metered.load(Ordering::Relaxed),
        move || {
            counted.fetch_add(1, Ordering::Relaxed);
        },
        Duration::from_millis(20),
    );
    (manager, changes)
}

/// Waits up to 10 s for `done`.
fn eventually(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn installed(manager: &ModelManager, model: &AiModel) -> bool {
    matches!(manager.status(model), ModelStatus::Installed { .. })
}

#[test]
fn a_download_installs_the_model_and_reports_it() {
    let dir = TempDir::new();
    let data = content(1, 50_000);
    let tiny = model("tiny", &data);
    let server = Arc::new(FakeServer::default().serve(&tiny, &data));
    let (manager, changes) = manager(&dir, &server, &Arc::default());

    assert_eq!(
        ModelStatus::Missing { failure: None },
        manager.status(&tiny)
    );
    manager.download(&tiny);
    eventually("installed", || installed(&manager, &tiny));
    assert_eq!(
        ModelStatus::Installed { bytes: 50_000 },
        manager.status(&tiny)
    );
    assert!(changes.load(Ordering::Relaxed) >= 3);
    // Installed: another Get does nothing.
    manager.download(&tiny);
    assert_eq!(Activity::Idle, manager.activity(&tiny));
    assert_eq!(1, server.requests.lock().unwrap().len());
}

#[test]
fn downloads_queue_and_run_one_at_a_time_in_order() {
    let dir = TempDir::new();
    let (a, b) = (content(2, 40_000), content(3, 30_000));
    let (first, second) = (model("first", &a), model("second", &b));
    let valve = Arc::new(Valve::default());
    let server = Arc::new(
        FakeServer::default()
            .serve(&first, &a)
            .serve(&second, &b)
            .held(&first, &valve),
    );
    let (manager, _) = manager(&dir, &server, &Arc::default());

    manager.download(&first);
    manager.download(&second);
    // Asking again keeps the download that is under way (mobile `ExistingWorkPolicy.KEEP`).
    manager.download(&first);
    eventually("the first half", || {
        manager.status(&first)
            == ModelStatus::Downloading {
                bytes: 20_000,
                total: 40_000,
            }
    });
    assert_eq!(ModelStatus::Queued { bytes: 0 }, manager.status(&second));

    valve.open();
    eventually("both installed", || {
        installed(&manager, &first) && installed(&manager, &second)
    });
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(
        vec![
            "https://example.invalid/first.bin",
            "https://example.invalid/second.bin"
        ],
        requests
    );
}

#[test]
fn network_errors_wait_and_retry_until_it_works() {
    let dir = TempDir::new();
    let data = content(4, 10_000);
    let base = model("base", &data);
    let server = Arc::new(FakeServer::default().serve(&base, &data).failing(&base, 2));
    let (manager, _) = manager(&dir, &server, &Arc::default());

    manager.download(&base);
    eventually("installed after two retries", || installed(&manager, &base));
    assert_eq!(3, server.requests.lock().unwrap().len());
}

#[test]
fn the_backoff_doubles_up_to_five_hours() {
    let dir = TempDir::new();
    let (manager, _) = manager(&dir, &Arc::default(), &Arc::default());
    let shared = &manager.shared;
    assert_eq!(Duration::from_millis(20), shared.backoff(1));
    assert_eq!(Duration::from_millis(40), shared.backoff(2));
    assert_eq!(Duration::from_millis(80), shared.backoff(3));
    let real = ModelManager::new(dir.store(), Arc::<FakeServer>::default(), || false, || {});
    assert_eq!(Duration::from_secs(30), real.shared.backoff(1));
    assert_eq!(Duration::from_secs(60), real.shared.backoff(2));
    assert_eq!(MAX_BACKOFF, real.shared.backoff(12));
    assert_eq!(MAX_BACKOFF, real.shared.backoff(u32::MAX));
}

#[test]
fn a_failed_check_or_a_missing_source_fails_until_retried() {
    let dir = TempDir::new();
    let data = content(5, 8_000);
    let small = model("small", &data);
    let mut wrong = data.clone();
    wrong[100] ^= 0xFF;
    let gone = model("gone", &data);
    let server = Arc::new(
        FakeServer::default()
            .serve(&small, &wrong)
            .serve(&gone, &data)
            .without(&gone),
    );
    let (manager, _) = manager(&dir, &server, &Arc::default());

    manager.download(&small);
    manager.download(&gone);
    eventually("both failed", || {
        manager.activity(&small) == Activity::Failed(DownloadFailure::Corrupt)
            && manager.activity(&gone) == Activity::Failed(DownloadFailure::Unavailable)
    });
    assert_eq!(
        ModelStatus::Missing {
            failure: Some(DownloadFailure::Corrupt)
        },
        manager.status(&small)
    );
    // The bad file was deleted, so a retry starts again from the first byte.
    assert_eq!(0, dir.store().partial_bytes(&small));

    // Retry starts again; cancel forgets the failure.
    server.replace(&small, &data);
    manager.download(&small);
    eventually("installed on retry", || installed(&manager, &small));
    manager.cancel(&gone);
    assert_eq!(Activity::Idle, manager.activity(&gone));
}

#[test]
fn cancel_stops_the_download_and_throws_its_file_away() {
    let dir = TempDir::new();
    let data = content(6, 40_000);
    let turbo = model("turbo", &data);
    let valve = Arc::new(Valve::default());
    let server = Arc::new(
        FakeServer::default()
            .serve(&turbo, &data)
            .held(&turbo, &valve),
    );
    let (manager, _) = manager(&dir, &server, &Arc::default());

    manager.download(&turbo);
    eventually("half way", || dir.store().partial_bytes(&turbo) == 20_000);
    manager.cancel(&turbo);
    assert_eq!(Activity::Idle, manager.activity(&turbo));
    valve.open();
    eventually("the partial file deleted", || {
        dir.store().partial_bytes(&turbo) == 0
    });
    assert_eq!(
        ModelStatus::Missing { failure: None },
        manager.status(&turbo)
    );
}

#[test]
fn a_metered_connection_holds_the_download_until_the_user_allows_it() {
    let dir = TempDir::new();
    let data = content(7, 12_000);
    let small = model("small", &data);
    let server = Arc::new(FakeServer::default().serve(&small, &data));
    let metered = Arc::new(AtomicBool::new(true));
    let (manager, _) = manager(&dir, &server, &metered);

    manager.download(&small);
    eventually("held", || {
        manager.status(&small)
            == ModelStatus::Waiting {
                metered: true,
                bytes: 0,
            }
    });
    // It keeps waiting while the connection is metered, checked again every backoff.
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        Activity::Waiting { metered: true },
        manager.activity(&small)
    );
    assert!(server.requests.lock().unwrap().is_empty());

    manager.allow_metered(&small);
    eventually("installed", || installed(&manager, &small));
}

#[test]
fn a_held_download_starts_once_the_connection_is_not_metered() {
    let dir = TempDir::new();
    let data = content(8, 12_000);
    let small = model("small", &data);
    let server = Arc::new(FakeServer::default().serve(&small, &data));
    let metered = Arc::new(AtomicBool::new(true));
    let (manager, _) = manager(&dir, &server, &metered);

    manager.download(&small);
    eventually("held", || {
        manager.activity(&small) == Activity::Waiting { metered: true }
    });
    metered.store(false, Ordering::Relaxed);
    manager.recheck();
    eventually("installed", || installed(&manager, &small));
}

#[test]
fn remove_deletes_an_installed_model() {
    let dir = TempDir::new();
    let data = content(9, 5_000);
    let tiny = model("tiny", &data);
    let server = Arc::new(FakeServer::default().serve(&tiny, &data));
    let (manager, _) = manager(&dir, &server, &Arc::default());

    manager.download(&tiny);
    eventually("installed", || installed(&manager, &tiny));
    manager.remove(&tiny).unwrap();
    assert_eq!(
        ModelStatus::Missing { failure: None },
        manager.status(&tiny)
    );
    assert!(!dir.store().root().join("tiny").exists());
}

#[test]
fn built_in_models_need_no_download() {
    let dir = TempDir::new();
    let (manager, changes) = manager(&dir, &Arc::default(), &Arc::default());
    let rnnoise = AiModel::built_in("rnnoise", "RNNoise", ModelGroup::VoiceCleanup);
    manager.download(&rnnoise);
    assert_eq!(ModelStatus::BuiltIn, manager.status(&rnnoise));
    assert_eq!(0, changes.load(Ordering::Relaxed));
}
