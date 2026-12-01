//! Downloads resume, failed checks are rejected, archives unpack and sizes add up (mobile #43),
//! with the mobile `ModelDownloaderTest`'s fake server; the real fetcher against a local HTTP
//! server (`HttpFetcherTest`): redirects, range requests and missing files.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};

use super::*;
use crate::catalog::{ModelGroup, UnpackedFile};
use crate::status::{Activity, ModelStatus};

/// A folder that is removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("clipra-ml-{}-{n}", std::process::id()));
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

/// Repeatable bytes from a seed (xorshift), for test content.
fn random_bytes(seed: u64, count: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..count)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn sha(content: &[u8]) -> String {
    hex(&Sha256::digest(content))
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = GzEncoder::new(Vec::new(), Compression::default());
    out.write_all(data).unwrap();
    out.finish().unwrap()
}

fn model(content: &[u8]) -> AiModel {
    AiModel::downloaded(
        "test",
        "Test",
        ModelGroup::Captions,
        ModelFile::new(
            "https://example.invalid/model.bin",
            content.len() as u64,
            sha(content),
        ),
    )
}

/// A fetcher from a closure.
struct FromFn<F>(F);

impl<F: Fn(&str, u64) -> Result<Fetched, DownloadError>> Fetcher for FromFn<F> {
    fn open(&self, url: &str, offset: u64) -> Result<Fetched, DownloadError> {
        (self.0)(url, offset)
    }
}

fn no_progress() -> impl FnMut(u64) {
    |_| {}
}

fn never() -> bool {
    false
}

/// Serves `content` with range requests; drops the connection after `fail_after` bytes.
struct FakeServer {
    content: Arc<Vec<u8>>,
    fail_after: Cell<Option<usize>>,
    honours_range: Cell<bool>,
    offsets: RefCell<Vec<u64>>,
}

impl FakeServer {
    fn new(content: Vec<u8>) -> Self {
        Self {
            content: Arc::new(content),
            fail_after: Cell::new(None),
            honours_range: Cell::new(true),
            offsets: RefCell::new(Vec::new()),
        }
    }

    fn failing_after(content: Vec<u8>, bytes: usize) -> Self {
        let server = Self::new(content);
        server.fail_after.set(Some(bytes));
        server
    }
}

struct FakeStream {
    content: Arc<Vec<u8>>,
    position: usize,
    stop: Option<usize>,
}

impl Read for FakeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.is_some_and(|stop| self.position >= stop) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "connection reset",
            ));
        }
        if self.position >= self.content.len() {
            return Ok(0);
        }
        let mut n = buf.len().min(self.content.len() - self.position).min(8_192);
        if let Some(stop) = self.stop {
            n = n.min(stop - self.position);
        }
        buf[..n].copy_from_slice(&self.content[self.position..self.position + n]);
        self.position += n;
        Ok(n)
    }
}

impl Fetcher for FakeServer {
    fn open(&self, _url: &str, offset: u64) -> Result<Fetched, DownloadError> {
        self.offsets.borrow_mut().push(offset);
        let start = if self.honours_range.get() {
            offset as usize
        } else {
            0
        };
        Ok(Fetched {
            reader: Box::new(FakeStream {
                content: self.content.clone(),
                position: start,
                stop: self.fail_after.get(),
            }),
            offset: start as u64,
            total: Some(self.content.len() as u64),
        })
    }
}

#[test]
fn an_interrupted_download_resumes_where_it_stopped() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(7, 300_000);
    let model = model(&bytes);
    let server = FakeServer::failing_after(bytes.clone(), 120_000);
    let result =
        ModelDownloader::with_fetcher(&store, &server).download(&model, &mut no_progress(), &never);
    assert!(
        matches!(result, Err(DownloadError::Io(_))),
        "the connection drops"
    );
    assert!(!store.is_installed(&model));
    assert_eq!(120_000, length(&store.partial(&model, 0)));

    server.fail_after.set(None);
    let result =
        ModelDownloader::with_fetcher(&store, &server).download(&model, &mut no_progress(), &never);
    assert_eq!(Downloaded::Installed, result.unwrap());
    assert_eq!(vec![0, 120_000], *server.offsets.borrow());
    assert!(store.is_installed(&model));
    assert_eq!(
        bytes,
        fs::read(store.file(&model, "model.bin").unwrap()).unwrap()
    );
    assert!(!store.partial(&model, 0).exists());
}

#[test]
fn a_server_that_ignores_the_range_starts_over() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(7, 300_000);
    let model = model(&bytes);
    let server = FakeServer::failing_after(bytes.clone(), 50_000);
    let downloader = ModelDownloader::with_fetcher(&store, &server);
    assert!(
        downloader
            .download(&model, &mut no_progress(), &never)
            .is_err()
    );
    server.fail_after.set(None);
    server.honours_range.set(false);
    downloader
        .download(&model, &mut no_progress(), &never)
        .unwrap();
    assert_eq!(
        bytes,
        fs::read(store.file(&model, "model.bin").unwrap()).unwrap()
    );
}

#[test]
fn a_corrupt_download_is_rejected_and_deleted() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(7, 300_000);
    let model = model(&bytes);
    let mut damaged = bytes.clone();
    damaged[1234] = damaged[1234].wrapping_add(1);
    let server = FakeServer::new(damaged);
    let result =
        ModelDownloader::with_fetcher(&store, &server).download(&model, &mut no_progress(), &never);
    assert!(
        matches!(result, Err(DownloadError::Corrupt(_))),
        "the checksum does not match"
    );
    assert_eq!(
        Some(DownloadFailure::Corrupt),
        result.unwrap_err().failure()
    );
    assert!(!store.is_installed(&model));
    assert!(!store.partial(&model, 0).exists());
    assert_eq!(None, store.file(&model, "model.bin"));
}

#[test]
fn a_file_of_the_wrong_size_is_rejected() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(7, 300_000);
    let model = model(&bytes);
    let mut longer = bytes.clone();
    longer.extend_from_slice(&[1, 2, 3]);
    let server = FakeServer::new(longer);
    let result =
        ModelDownloader::with_fetcher(&store, &server).download(&model, &mut no_progress(), &never);
    assert!(
        matches!(result, Err(DownloadError::Corrupt(_))),
        "the size does not match"
    );
    assert!(!store.is_installed(&model));
}

#[test]
fn a_stopped_download_keeps_what_it_has() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(7, 300_000);
    let model = model(&bytes);
    let server = FakeServer::new(bytes.clone());
    let seen = Cell::new(0u64);
    let result = ModelDownloader::with_fetcher(&store, &server).download(
        &model,
        &mut |n| seen.set(n),
        &|| seen.get() >= 100_000,
    );
    assert_eq!(Downloaded::Stopped, result.unwrap());
    assert!(!store.is_installed(&model));
    let kept = length(&store.partial(&model, 0));
    assert!((100_000..bytes.len() as u64).contains(&kept), "{kept}");
    assert_eq!(
        ModelStatus::Waiting {
            metered: true,
            bytes: kept
        },
        store.status(&model, Activity::Waiting { metered: true })
    );
}

#[test]
fn an_archive_unpacks_the_listed_files_and_the_storage_adds_up() {
    let dir = TempDir::new();
    let store = dir.store();
    let enc = random_bytes(1, 1_000);
    let dec = random_bytes(2, 700);
    let archive = gzip(&tar::archive(&[
        ("tmp/export/enc.onnx", &enc),
        ("tmp/export/notes.txt", b"ignored"),
        ("tmp/export/dec.onnx", &dec),
    ]));
    let packed = AiModel {
        unpacked: vec![
            UnpackedFile::new("tmp/export/enc.onnx", enc.len() as u64),
            UnpackedFile::new("tmp/export/dec.onnx", dec.len() as u64),
        ],
        ..model(&archive)
    };
    let server = FakeServer::new(archive);
    ModelDownloader::with_fetcher(&store, &server)
        .download(&packed, &mut no_progress(), &never)
        .unwrap();
    assert_eq!(
        enc,
        fs::read(store.file(&packed, "enc.onnx").unwrap()).unwrap()
    );
    assert_eq!(
        dec,
        fs::read(store.file(&packed, "dec.onnx").unwrap()).unwrap()
    );
    assert_eq!(None, store.file(&packed, "notes.txt"));
    // The storage shown is the files on disk, which is what the model says it takes.
    assert_eq!(1_700, store.bytes_on_disk(&packed));
    assert_eq!(packed.installed_bytes(), store.bytes_on_disk(&packed));
    assert_eq!(
        ModelStatus::Installed { bytes: 1_700 },
        store.status(&packed, Activity::Idle)
    );

    store.remove(&packed).unwrap();
    assert!(!store.is_installed(&packed));
    assert_eq!(0, store.bytes_on_disk(&packed));
    assert_eq!(
        ModelStatus::Missing { failure: None },
        store.status(&packed, Activity::Idle)
    );
}

#[test]
fn an_archive_without_a_listed_file_is_rejected() {
    let dir = TempDir::new();
    let store = dir.store();
    let archive = gzip(&tar::archive(&[("tmp/export/enc.onnx", &[0u8; 10])]));
    let packed = AiModel {
        unpacked: vec![
            UnpackedFile::new("tmp/export/enc.onnx", 10),
            UnpackedFile::new("tmp/export/dec.onnx", 20),
        ],
        ..model(&archive)
    };
    let server = FakeServer::new(archive);
    let result = ModelDownloader::with_fetcher(&store, &server).download(
        &packed,
        &mut no_progress(),
        &never,
    );
    assert!(
        matches!(result, Err(DownloadError::Corrupt(_))),
        "dec.onnx is missing"
    );
    assert!(!store.is_installed(&packed));
}

/// A translation direction (mobile #47): three gzipped files, each checked, then unpacked.
#[test]
fn a_model_of_several_gzipped_files_fetches_and_unpacks_each() {
    let dir = TempDir::new();
    let store = dir.store();
    let parts = [
        ("model.bin", random_bytes(3, 5_000)),
        ("vocab.spm", random_bytes(4, 800)),
        ("lex.bin", random_bytes(5, 1_200)),
    ];
    let packed: Vec<(String, Vec<u8>)> = parts
        .iter()
        .map(|(name, data)| (format!("{name}.gz"), gzip(data)))
        .collect();
    let files: Vec<ModelFile> = parts
        .iter()
        .zip(&packed)
        .map(|((_, data), (name, gz))| {
            ModelFile::gzipped(
                format!("https://example.invalid/{name}"),
                gz.len() as u64,
                sha(gz),
                data.len() as u64,
            )
        })
        .collect();
    let pair = AiModel {
        more_files: files[1..].to_vec(),
        ..AiModel::downloaded("pair", "en-pl", ModelGroup::Translation, files[0].clone())
    };
    let server = |url: &str, offset: u64| {
        let (_, gz) = packed.iter().find(|(name, _)| url.ends_with(name)).unwrap();
        FakeServer::new(gz.clone()).open(url, offset)
    };
    let mut progress = Vec::new();

    ModelDownloader::with_fetcher(&store, FromFn(server))
        .download(&pair, &mut |n| progress.push(n), &never)
        .unwrap();

    for (name, data) in &parts {
        assert_eq!(*data, fs::read(store.file(&pair, name).unwrap()).unwrap());
    }
    assert_eq!(pair.installed_bytes(), store.bytes_on_disk(&pair));
    // Progress counts across the files and never goes back.
    assert_eq!(Some(&pair.download_bytes()), progress.last());
    assert!(progress.windows(2).all(|w| w[0] <= w[1]));
    for index in 0..pair.file_count() {
        assert!(!store.partial(&pair, index).exists());
    }
}

/// What [`BZ2_FIXTURE`] unpacks to: 200 numbered lines.
fn bz2_content() -> Vec<u8> {
    (0..200)
        .flat_map(|i| format!("clipra openh264 fixture {i:04}\n").into_bytes())
        .collect()
}

/// [`bz2_content`] compressed with `bzip2 -9`.
const BZ2_FIXTURE: [u8; 323] = [
    0x42, 0x5a, 0x68, 0x39, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x53, 0x19, 0x03, 0x8a, 0x00, 0x04,
    0xb0, 0xd9, 0x80, 0x40, 0x10, 0x40, 0x00, 0x7f, 0xe0, 0x2b, 0x65, 0xd6, 0x40, 0x40, 0x02, 0x70,
    0xe1, 0x3a, 0x16, 0x0a, 0x68, 0xd0, 0x06, 0x80, 0x00, 0x21, 0xea, 0xa4, 0x8d, 0x1f, 0xff, 0xaa,
    0xa9, 0x34, 0x00, 0x01, 0x07, 0xff, 0xea, 0xa5, 0x01, 0xff, 0xaa, 0x50, 0x00, 0x00, 0x29, 0x2a,
    0xa4, 0x68, 0x7f, 0x95, 0x43, 0x40, 0x66, 0xa0, 0xe5, 0xd7, 0x8e, 0xde, 0x7d, 0xdd, 0xee, 0x9e,
    0x1d, 0x5d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x3e, 0xc2, 0x2f, 0x31, 0x17, 0xa0,
    0x8b, 0xbd, 0xef, 0x7c, 0xfb, 0xde, 0xf7, 0xe7, 0xce, 0x73, 0x9c, 0xe7, 0x39, 0xce, 0x73, 0x9b,
    0xd1, 0x36, 0x4d, 0x93, 0x64, 0xd9, 0x36, 0x4d, 0x93, 0x64, 0xd9, 0x36, 0x4d, 0xe5, 0xbc, 0x93,
    0x64, 0xd9, 0x36, 0x4d, 0x93, 0x64, 0xd9, 0x36, 0x4d, 0x93, 0x64, 0xde, 0x5a, 0x9b, 0x53, 0x6a,
    0x6d, 0x4d, 0xa9, 0xb5, 0x36, 0xa6, 0xd4, 0xdd, 0xef, 0x7b, 0xde, 0xf7, 0xbc, 0x00, 0x16, 0xee,
    0x56, 0xee, 0x56, 0xee, 0x56, 0xee, 0x56, 0xee, 0x56, 0xee, 0x56, 0xee, 0x56, 0xee, 0x56, 0xee,
    0x56, 0xee, 0x40, 0x00, 0x01, 0x55, 0x55, 0x55, 0xeb, 0x99, 0x9b, 0x99, 0xff, 0x8c, 0x01, 0x9c,
    0xe7, 0x39, 0xce, 0x73, 0x55, 0x55, 0x54, 0x00, 0x00, 0x10, 0x00, 0x03, 0x96, 0x66, 0x6e, 0x66,
    0x95, 0x55, 0x55, 0x55, 0x55, 0x41, 0xcc, 0x00, 0x05, 0x55, 0x55, 0x55, 0x55, 0x50, 0x00, 0x00,
    0x55, 0x55, 0x33, 0x33, 0x73, 0x37, 0x8e, 0x2a, 0xaa, 0xab, 0x80, 0x00, 0x01, 0x55, 0x55, 0x55,
    0x55, 0x54, 0x00, 0x00, 0x15, 0x50, 0x00, 0x31, 0x8c, 0x55, 0x55, 0x55, 0x55, 0x5b, 0x76, 0x80,
    0x00, 0xcd, 0xe0, 0x45, 0xf7, 0x11, 0x61, 0x17, 0x81, 0x17, 0xa0, 0x8b, 0xd8, 0x45, 0xec, 0x22,
    0xf5, 0x11, 0x7a, 0x88, 0xbf, 0x62, 0x2f, 0x31, 0x17, 0x81, 0x17, 0x81, 0x17, 0xc8, 0x45, 0xfd,
    0x11, 0x7f, 0x84, 0x5f, 0xe1, 0x17, 0xbc, 0x45, 0xff, 0x17, 0x72, 0x45, 0x38, 0x50, 0x90, 0x53,
    0x19, 0x03, 0x8a,
];

fn bzipped(content: &[u8], unpacked_sha256: String) -> AiModel {
    AiModel::downloaded(
        "openh264",
        "OpenH264",
        ModelGroup::Codec,
        ModelFile::bzipped(
            "https://example.invalid/libopenh264-2.7.0-linux64.8.so.bz2",
            BZ2_FIXTURE.len() as u64,
            sha(&BZ2_FIXTURE),
            content.len() as u64,
            unpacked_sha256,
        ),
    )
}

/// A bzip2-compressed file (Cisco's OpenH264): the archive is checked, unpacked into a staging
/// folder, checked again, moved into place, and removed.
#[test]
fn a_bzip2_file_is_checked_unpacked_checked_again_and_installed() {
    let dir = TempDir::new();
    let store = dir.store();
    let content = bz2_content();
    let codec = bzipped(&content, sha(&content));
    let server = FakeServer::new(BZ2_FIXTURE.to_vec());

    let done = ModelDownloader::with_fetcher(&store, &server)
        .download(&codec, &mut no_progress(), &never)
        .unwrap();

    assert_eq!(Downloaded::Installed, done);
    let library = store
        .file(&codec, "libopenh264-2.7.0-linux64.8.so")
        .expect("the unpacked library");
    assert_eq!(content, fs::read(library).unwrap());
    assert_eq!(content.len() as u64, store.bytes_on_disk(&codec));
    // Neither the archive nor the staging folder is left.
    assert!(!store.partial(&codec, 0).exists());
    assert!(!store.staging(&codec).exists());
}

/// An archive that passes its check but unpacks to other bytes than the pinned library is
/// refused, and nothing is installed.
#[test]
fn a_bzip2_file_that_unpacks_to_other_bytes_is_refused() {
    let dir = TempDir::new();
    let store = dir.store();
    let content = bz2_content();
    let codec = bzipped(&content, sha(b"another library"));
    let server = FakeServer::new(BZ2_FIXTURE.to_vec());

    let result =
        ModelDownloader::with_fetcher(&store, &server).download(&codec, &mut no_progress(), &never);

    assert!(
        matches!(result, Err(DownloadError::Corrupt(_))),
        "{result:?}"
    );
    assert!(!store.is_installed(&codec));
    assert_eq!(None, store.file(&codec, "libopenh264-2.7.0-linux64.8.so"));
}

#[test]
fn an_installed_or_built_in_model_downloads_nothing() {
    let dir = TempDir::new();
    let store = dir.store();
    let fail = |_: &str, _: u64| -> Result<Fetched, DownloadError> { panic!("nothing to fetch") };
    let rnnoise = AiModel::built_in("rnnoise", "RNNoise", ModelGroup::VoiceCleanup);
    let downloader = ModelDownloader::with_fetcher(&store, FromFn(fail));
    assert_eq!(
        Downloaded::Installed,
        downloader
            .download(&rnnoise, &mut no_progress(), &never)
            .unwrap()
    );
    assert_eq!(ModelStatus::BuiltIn, store.status(&rnnoise, Activity::Idle));
}

#[test]
fn a_complete_partial_file_is_checked_and_installed_without_fetching() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(9, 50_000);
    let model = model(&bytes);
    fs::create_dir_all(store.root()).unwrap();
    fs::write(store.partial(&model, 0), &bytes).unwrap();
    let fail = |_: &str, _: u64| -> Result<Fetched, DownloadError> { panic!("nothing to fetch") };
    ModelDownloader::with_fetcher(&store, FromFn(fail))
        .download(&model, &mut no_progress(), &never)
        .unwrap();
    assert!(store.is_installed(&model));
    assert_eq!(50_000, store.bytes_on_disk(&model));
}

#[test]
fn a_cancelled_download_leaves_nothing_behind() {
    let dir = TempDir::new();
    let store = dir.store();
    let bytes = random_bytes(7, 30_000);
    let model = model(&bytes);
    let server = FakeServer::failing_after(bytes, 10_000);
    let downloader = ModelDownloader::with_fetcher(&store, &server);
    assert!(
        downloader
            .download(&model, &mut no_progress(), &never)
            .is_err()
    );
    assert_eq!(10_000, store.partial_bytes(&model));
    store.discard_download(&model).unwrap();
    assert_eq!(0, store.partial_bytes(&model));
    assert!(!store.partial(&model, 0).exists());
}

/// A tiny HTTP/1.1 server on 127.0.0.1 for the real fetcher: `/resolve/model.bin` redirects,
/// as Hugging Face and GitHub do, to `/files/model.bin`, which honours ranges; `/drop/model.bin`
/// sends `drop_after` bytes of a full response and closes; anything else is 404.
struct LocalServer {
    base: String,
    ranges: Arc<std::sync::Mutex<Vec<Option<String>>>>,
}

impl LocalServer {
    fn start(content: Vec<u8>, drop_after: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let ranges = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = ranges.clone();
        let location = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = serve(stream, &content, drop_after, &location, &seen);
            }
        });
        Self { base, ranges }
    }
}

fn serve(
    mut stream: TcpStream,
    content: &[u8],
    drop_after: usize,
    base: &str,
    ranges: &std::sync::Mutex<Vec<Option<String>>>,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut range = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("range")
        {
            range = Some(value.trim().to_owned());
        }
    }
    let start = range
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.split('-').next())
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    match path.as_str() {
        "/resolve/model.bin" => write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {base}/files/model.bin\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        )?,
        "/files/model.bin" | "/drop/model.bin" => {
            ranges.lock().unwrap().push(range.clone());
            let body = &content[start..];
            let status = if range.is_some() {
                format!(
                    "206 Partial Content\r\nContent-Range: bytes {start}-{}/{}",
                    content.len() - 1,
                    content.len()
                )
            } else {
                "200 OK".to_owned()
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            let send = if path == "/drop/model.bin" && start == 0 {
                drop_after.min(body.len())
            } else {
                body.len()
            };
            stream.write_all(&body[..send])?;
        }
        _ => write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )?,
    }
    stream.flush()
}

fn read_all(fetched: Fetched) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut reader = fetched.reader;
    reader.read_to_end(&mut bytes).unwrap();
    bytes
}

#[test]
fn follows_the_redirect_and_asks_for_the_rest() {
    let content = random_bytes(3, 10_000);
    let server = LocalServer::start(content.clone(), 0);
    let fetcher = HttpFetcher::new();
    let url = format!("{}/resolve/model.bin", server.base);

    let fetched = fetcher.open(&url, 0).unwrap();
    assert_eq!(0, fetched.offset);
    assert_eq!(Some(content.len() as u64), fetched.total);
    assert_eq!(content, read_all(fetched));

    let fetched = fetcher.open(&url, 4_000).unwrap();
    assert_eq!(4_000, fetched.offset);
    assert_eq!(Some(content.len() as u64), fetched.total);
    assert_eq!(content[4_000..], read_all(fetched)[..]);
    // The range survives the redirect.
    assert_eq!(
        vec![None, Some("bytes=4000-".to_owned())],
        *server.ranges.lock().unwrap()
    );
}

#[test]
fn a_missing_file_is_unavailable() {
    let server = LocalServer::start(Vec::new(), 0);
    let result = HttpFetcher::new().open(&format!("{}/missing", server.base), 0);
    assert!(matches!(result, Err(DownloadError::SourceUnavailable(_))));
    assert_eq!(
        Some(DownloadFailure::Unavailable),
        result.err().unwrap().failure()
    );
}

#[test]
fn a_dropped_connection_resumes_over_http() {
    let dir = TempDir::new();
    let store = dir.store();
    let content = random_bytes(11, 200_000);
    let server = LocalServer::start(content.clone(), 70_000);
    let model = AiModel::downloaded(
        "dropped",
        "Dropped",
        ModelGroup::Captions,
        ModelFile::new(
            format!("{}/drop/model.bin", server.base),
            content.len() as u64,
            sha(&content),
        ),
    );
    let downloader = ModelDownloader::new(&store);
    let result = downloader.download(&model, &mut no_progress(), &never);
    assert!(matches!(result, Err(DownloadError::Io(_))), "{result:?}");
    assert_eq!(70_000, store.partial_bytes(&model));

    downloader
        .download(&model, &mut no_progress(), &never)
        .unwrap();
    assert_eq!(
        content,
        fs::read(store.file(&model, "model.bin").unwrap()).unwrap()
    );
    assert_eq!(
        vec![None, Some("bytes=70000-".to_owned())],
        *server.ranges.lock().unwrap()
    );
}

#[test]
fn content_ranges_parse() {
    assert_eq!(
        (Some(100), Some(7_983_136)),
        content_range("bytes 100-199/7983136")
    );
    assert_eq!((Some(5), None), content_range("bytes 5-9/*"));
    assert_eq!((None, None), content_range(""));
}
