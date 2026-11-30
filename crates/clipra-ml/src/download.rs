//! Downloads a model from its official source into a [`ModelStore`], ported from the mobile
//! `ModelDownloader.kt` (#43): resumes a partial file with a range request, checks the size
//! and SHA-256, unpacks archives and installs the files. Network errors keep the partial file
//! for the next attempt; a failed check deletes it. The codecs Clipra downloads on request
//! (OpenH264, [`crate::codecs`]) come the same way.
//!
//! Mobile waits for Wi-Fi unless the user allows mobile data. On the desktop the caller asks
//! the platform whether the connection is metered and, if it is, asks the user before calling
//! [`ModelDownloader::download`] (spec section 18).

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::catalog::{AiModel, ModelFile};
use crate::status::DownloadFailure;
use crate::store::{ModelStore, remove_dir, remove_file};
use crate::tar;

const BUFFER: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

/// Why a download did not finish.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    /// The file failed its SHA-256 or size check, so it was deleted.
    #[error("{0}")]
    Corrupt(String),
    /// The source answered with an error (moved or removed), so retrying will not help.
    #[error("{0}")]
    SourceUnavailable(String),
    /// The network or the disk failed; the partial file stays for the next attempt.
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl DownloadError {
    /// Whether the download failed for good, and why; `None` when a retry may work.
    pub fn failure(&self) -> Option<DownloadFailure> {
        match self {
            DownloadError::Corrupt(_) => Some(DownloadFailure::Corrupt),
            DownloadError::SourceUnavailable(_) => Some(DownloadFailure::Unavailable),
            DownloadError::Io(_) => None,
        }
    }
}

/// A file's bytes from an `offset` on: where the stream really starts and the file's size.
pub struct Fetched {
    pub reader: Box<dyn Read + Send>,
    pub offset: u64,
    pub total: Option<u64>,
}

/// Opens a URL from a byte offset. Production uses [`HttpFetcher`]; tests use their own.
pub trait Fetcher {
    fn open(&self, url: &str, offset: u64) -> Result<Fetched, DownloadError>;
}

impl<T: Fetcher + ?Sized> Fetcher for &T {
    fn open(&self, url: &str, offset: u64) -> Result<Fetched, DownloadError> {
        (**self).open(url, offset)
    }
}

/// How a call to [`ModelDownloader::download`] ended without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Downloaded {
    /// The model is installed (now, or it already was).
    Installed,
    /// `stopped` ended the download early; the partial file stays for later.
    Stopped,
}

pub struct ModelDownloader<'a, F: Fetcher = HttpFetcher> {
    store: &'a ModelStore,
    fetcher: F,
}

impl<'a> ModelDownloader<'a, HttpFetcher> {
    /// A downloader from the models' official sources over HTTPS.
    pub fn new(store: &'a ModelStore) -> Self {
        Self::with_fetcher(store, HttpFetcher::new())
    }
}

impl<'a, F: Fetcher> ModelDownloader<'a, F> {
    pub fn with_fetcher(store: &'a ModelStore, fetcher: F) -> Self {
        Self { store, fetcher }
    }

    /// Installs `model` unless it already is. `on_progress` gets the bytes downloaded so far,
    /// across all of the model's files; `stopped` ends the download early (the partial file
    /// stays for later).
    pub fn download(
        &self,
        model: &AiModel,
        on_progress: &mut dyn FnMut(u64),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Downloaded, DownloadError> {
        if model.file_count() == 0 || self.store.is_installed(model) {
            return Ok(Downloaded::Installed);
        }
        fs::create_dir_all(self.store.root())?;
        // The files one after the other, each resumed and checked on its own.
        let mut done = 0u64;
        for (index, file) in model.files().enumerate() {
            let partial = self.store.partial(model, index);
            if length(&partial) > file.bytes {
                remove_file(&partial)?;
            }
            if length(&partial) < file.bytes {
                self.fetch(file, &partial, &mut |n| on_progress(done + n), stopped)?;
            }
            if stopped() {
                return Ok(Downloaded::Stopped);
            }
            let have = length(&partial);
            if have != file.bytes {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("Download ended at {have} of {} bytes", file.bytes),
                )
                .into());
            }
            if sha256(&partial)? != file.sha256 {
                remove_file(&partial)?;
                return Err(DownloadError::Corrupt(format!(
                    "{} does not match its SHA-256",
                    file.name()
                )));
            }
            done += file.bytes;
        }
        self.install(model)?;
        Ok(Downloaded::Installed)
    }

    fn fetch(
        &self,
        file: &ModelFile,
        partial: &Path,
        on_progress: &mut dyn FnMut(u64),
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), DownloadError> {
        let have = length(partial);
        let mut fetched = self.fetcher.open(&file.url, have)?;
        if let Some(total) = fetched.total
            && total != file.bytes
        {
            return Err(DownloadError::Corrupt(format!(
                "{} is {total} bytes, not {}",
                file.name(),
                file.bytes
            )));
        }
        // A server that ignores the range sends the whole file again.
        let append = fetched.offset == have && have > 0;
        let mut written = if append { have } else { 0 };
        let mut out = OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(partial)?;
        let mut buffer = vec![0u8; BUFFER];
        while !stopped() {
            let n = match fetched.reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            if written + n as u64 > file.bytes {
                drop(out);
                remove_file(partial)?;
                return Err(DownloadError::Corrupt(format!(
                    "{} is longer than expected",
                    file.name()
                )));
            }
            out.write_all(&buffer[..n])?;
            written += n as u64;
            on_progress(written);
        }
        out.flush()?;
        Ok(())
    }

    fn install(&self, model: &AiModel) -> Result<(), DownloadError> {
        let staged = self.store.staging(model);
        remove_dir(&staged)?;
        fs::create_dir_all(&staged)?;
        for (index, file) in model.files().enumerate() {
            let partial = self.store.partial(model, index);
            if index == 0 && !model.unpacked.is_empty() {
                unpack(model, &partial, &staged)?;
            } else if file.unpacked_bytes.is_some() {
                decompress(file, &partial, &staged)?;
            } else {
                fs::rename(&partial, staged.join(file.name()))?;
            }
            remove_file(&partial)?;
        }
        self.store.install(model, &staged)?;
        Ok(())
    }
}

/// Unpacks a gzipped or bzip2-compressed `file` and checks its size, and its SHA-256 when the
/// catalog has it.
fn decompress(file: &ModelFile, packed: &Path, into: &Path) -> Result<(), DownloadError> {
    let out = into.join(file.installed_name());
    let input = BufReader::new(File::open(packed)?);
    let mut input: Box<dyn Read> = if file.is_bzip2() {
        Box::new(bzip2_rs::DecoderReader::new(input))
    } else {
        Box::new(GzDecoder::new(input))
    };
    io::copy(&mut input, &mut File::create(&out)?)?;
    let size = length(&out);
    if Some(size) != file.unpacked_bytes {
        return Err(DownloadError::Corrupt(format!(
            "{} unpacks to {size} bytes",
            file.name()
        )));
    }
    if let Some(want) = &file.unpacked_sha256
        && sha256(&out)? != *want
    {
        return Err(DownloadError::Corrupt(format!(
            "{} unpacks to a file that does not match its SHA-256",
            file.name()
        )));
    }
    Ok(())
}

/// Keeps the archive's files the model lists, flattened, and checks their sizes.
fn unpack(model: &AiModel, archive: &Path, into: &Path) -> Result<(), DownloadError> {
    let input = GzDecoder::new(BufReader::new(File::open(archive)?));
    tar::read(input, |name: &str, size, data: &mut dyn Read| {
        let Some(entry) = model.unpacked.iter().find(|u| u.path == name) else {
            return Ok(());
        };
        if size != entry.bytes {
            return Err(DownloadError::Corrupt(format!(
                "{name} is {size} bytes, not {}",
                entry.bytes
            )));
        }
        io::copy(data, &mut File::create(into.join(entry.name()))?)?;
        Ok(())
    })?;
    let missing: Vec<&str> = model
        .unpacked
        .iter()
        .filter(|u| length(&into.join(u.name())) != u.bytes)
        .map(|u| u.path.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(DownloadError::Corrupt(format!(
            "Archive is missing {missing:?}"
        )));
    }
    Ok(())
}

/// A file's length, 0 when it does not exist.
fn length(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// The SHA-256 of a file, in lowercase hex.
pub fn sha256(path: &Path) -> io::Result<String> {
    let mut digest = Sha256::new();
    let mut input = File::open(path)?;
    let mut buffer = vec![0u8; BUFFER];
    loop {
        let n = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        digest.update(&buffer[..n]);
    }
    Ok(hex(&digest.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Fetches over HTTPS, following the sources' redirects to their file hosts.
pub struct HttpFetcher {
    agent: ureq::Agent,
}

impl HttpFetcher {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            // Status codes are answers here: 206, 403, 404 and 410 all mean something.
            .http_status_as_error(false)
            .timeout_connect(Some(TIMEOUT))
            .timeout_recv_response(Some(TIMEOUT))
            // A stalled connection fails after this long without a byte; the whole body may
            // take as long as the connection needs.
            .timeout_per_read(Some(TIMEOUT))
            .build();
        Self {
            agent: config.new_agent(),
        }
    }
}

impl Default for HttpFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher for HttpFetcher {
    fn open(&self, url: &str, offset: u64) -> Result<Fetched, DownloadError> {
        let mut request = self.agent.get(url);
        if offset > 0 {
            request = request.header("Range", format!("bytes={offset}-"));
        }
        let response = request.call().map_err(network)?;
        let code = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        match code {
            200 => {
                let total = header("Content-Length").and_then(|v| v.trim().parse().ok());
                Ok(Fetched {
                    reader: body(response),
                    offset: 0,
                    total,
                })
            }
            206 => {
                // "bytes 100-199/7983136"
                let (start, total) = content_range(&header("Content-Range").unwrap_or_default());
                Ok(Fetched {
                    reader: body(response),
                    offset: start.unwrap_or(0),
                    total,
                })
            }
            // Moved or removed: the fix ships in an app update.
            403 | 404 | 410 => Err(DownloadError::SourceUnavailable(format!(
                "HTTP {code} for {url}"
            ))),
            _ => Err(io::Error::other(format!("HTTP {code} for {url}")).into()),
        }
    }
}

fn body(response: ureq::http::Response<ureq::Body>) -> Box<dyn Read + Send> {
    // Unlimited: the size is checked against the catalog as the bytes arrive.
    Box::new(response.into_body().into_reader())
}

/// The start and total of a `Content-Range` header such as "bytes 100-199/7983136".
fn content_range(value: &str) -> (Option<u64>, Option<u64>) {
    let range = value.trim().strip_prefix("bytes ").unwrap_or("");
    let start = range.split('-').next().and_then(|s| s.trim().parse().ok());
    let total = range
        .rsplit_once('/')
        .and_then(|(_, t)| t.trim().parse().ok());
    (start, total)
}

fn network(error: ureq::Error) -> DownloadError {
    match error {
        ureq::Error::Io(e) => DownloadError::Io(e),
        other => DownloadError::Io(io::Error::other(other)),
    }
}

#[cfg(test)]
mod tests;
