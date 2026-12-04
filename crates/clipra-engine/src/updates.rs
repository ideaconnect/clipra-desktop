//! "Check for updates" (spec section 22, ADR 0006): only when the user clicks, Clipra asks
//! GitHub for the latest published release and compares it with the running version, as Helena
//! does (`ideaconnect/helena`, `internal/updatecheck`). Nothing runs automatically. A
//! development build asks too but never compares: it is not any release.
//!
//! The request carries no personal data: a generic User-Agent (GitHub's API asks for one) and
//! GitHub's media type, no cookies and no identifiers.

use std::time::Duration;

use serde::Deserialize;

/// GitHub's "latest release" (drafts and pre-releases are never "latest").
pub const LATEST_URL: &str =
    "https://api.github.com/repos/ideaconnect/clipra-desktop/releases/latest";
/// Where people download releases.
pub const RELEASES_URL: &str = "https://github.com/ideaconnect/clipra-desktop/releases";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name")]
    pub tag: String,
    #[serde(rename = "html_url")]
    pub url: String,
}

/// The User-Agent of the request: the app's name, nothing about the user or the machine.
pub const USER_AGENT: &str = "Clipra";

/// A check gives up after this long without an answer.
const TIMEOUT: Duration = Duration::from_secs(15);

/// The running build against the latest release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    UpToDate,
    UpdateAvailable(Release),
    /// A build newer than the latest release: a pre-release of the next version, or a final
    /// release installed from its draft before publishing.
    Ahead,
    /// A development build, or a version that cannot be compared.
    Unknown,
}

/// The running build. `cargo xtask package` and the Flatpak build releases with
/// `CLIPRA_VERSION` set to the release's version; every other build (`cargo build`,
/// `cargo run`) is a development build of the workspace version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Build {
    Release(String),
    Development(String),
}

impl Build {
    /// This binary's build: `CLIPRA_VERSION` at build time and the workspace version.
    pub fn running() -> Self {
        Self::new(option_env!("CLIPRA_VERSION"), env!("CARGO_PKG_VERSION"))
    }

    /// The build of a binary built with `clipra_version` (the value of `CLIPRA_VERSION`, if
    /// set) from the workspace version `workspace`. A value that is not a version makes a
    /// development build too.
    pub fn new(clipra_version: Option<&str>, workspace: &str) -> Self {
        match clipra_version.map(|v| v.trim().trim_start_matches('v')) {
            Some(v) if Version::parse(v).is_some() => Self::Release(v.to_string()),
            _ => Self::Development(workspace.to_string()),
        }
    }

    /// The version, without the development mark.
    pub fn version(&self) -> &str {
        match self {
            Self::Release(v) | Self::Development(v) => v,
        }
    }

    /// This build against `latest`: a release compares its version, a development build never
    /// does.
    pub fn status(&self, latest: &Release) -> Status {
        match self {
            Self::Release(version) => compare(version, latest),
            Self::Development(_) => Status::Unknown,
        }
    }
}

/// "0.1.0" for a release, "0.1.0 (development build)" otherwise, as `clipra --version` says.
impl std::fmt::Display for Build {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Release(v) => f.write_str(v),
            Self::Development(v) => write!(f, "{v} (development build)"),
        }
    }
}

/// Why a check has no answer.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// GitHub has no published release (it answers 404 until the first one).
    #[error("no release is published yet")]
    NoRelease,
    /// No connection, a timeout, or GitHub answered something else.
    #[error("{0}")]
    Network(String),
    /// The answer was not a release.
    #[error("unexpected answer: {0}")]
    Answer(#[from] serde_json::Error),
}

/// An HTTP GET of `url`: the status code and the body.
pub type Get<'a> = dyn Fn(&str) -> Result<(u16, String), String> + 'a;

/// Asks GitHub for the latest release over HTTPS and compares it with `build`. Blocks for up
/// to the timeout: call it off the UI thread, and only when the user clicked.
pub fn check(build: &Build) -> Result<(Status, Release), CheckError> {
    check_with(build, &http_get)
}

/// [`check`] with its HTTP GET given, so tests never touch the network.
pub fn check_with(build: &Build, get: &Get<'_>) -> Result<(Status, Release), CheckError> {
    let (code, body) = get(LATEST_URL).map_err(CheckError::Network)?;
    match code {
        200 => {
            let latest = parse_latest(&body)?;
            Ok((build.status(&latest), latest))
        }
        404 => Err(CheckError::NoRelease),
        other => Err(CheckError::Network(format!("HTTP {other}"))),
    }
}

/// The GET of [`check`]: ureq with rustls, the generic User-Agent and a timeout.
fn http_get(url: &str) -> Result<(u16, String), String> {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .user_agent(USER_AGENT)
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| e.to_string())?;
    let code = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    Ok((code, body))
}

/// Reads GitHub's answer.
pub fn parse_latest(json: &str) -> Result<Release, serde_json::Error> {
    serde_json::from_str(json)
}

/// A version of "v1.2.3", "1.2.3-beta.1" or "1.2.3+build", ordered as SemVer orders them: a
/// pre-release comes before its release, and build metadata is ignored.
#[derive(Debug)]
struct Version<'a> {
    core: (u64, u64, u64),
    /// The pre-release's dot-separated identifiers; empty for a release.
    pre: Vec<&'a str>,
}

impl<'a> Version<'a> {
    /// `None` when `version` is not one ("dev").
    fn parse(version: &'a str) -> Option<Self> {
        let v = version.trim().trim_start_matches('v');
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (v, None),
        };
        let mut parts = core.split('.').map(|p| p.parse::<u64>());
        let major = parts.next()?.ok()?;
        let minor = parts.next().unwrap_or(Ok(0)).ok()?;
        let patch = parts.next().unwrap_or(Ok(0)).ok()?;
        if parts.next().is_some() {
            return None;
        }
        let pre: Vec<&str> = pre.map(|p| p.split('.').collect()).unwrap_or_default();
        if pre.iter().any(|id| id.is_empty()) {
            return None;
        }
        Some(Self {
            core: (major, minor, patch),
            pre,
        })
    }
}

impl Ord for Version<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        /// SemVer's identifier order: numbers by value and before words, words in ASCII order.
        fn identifier(a: &str, b: &str) -> Ordering {
            let number = |s: &str| {
                s.bytes()
                    .all(|c| c.is_ascii_digit())
                    .then(|| s.parse::<u64>().ok())
                    .flatten()
            };
            match (number(a), number(b)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => a.cmp(b),
            }
        }
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self
                    .pre
                    .iter()
                    .zip(&other.pre)
                    .map(|(a, b)| identifier(a, b))
                    .find(|o| o.is_ne())
                    .unwrap_or_else(|| self.pre.len().cmp(&other.pre.len())),
            })
    }
}

impl PartialEq for Version<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Version<'_> {}

impl PartialOrd for Version<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Compares the version `current` with `latest`.
pub fn compare(current: &str, latest: &Release) -> Status {
    let (Some(c), Some(l)) = (Version::parse(current), Version::parse(&latest.tag)) else {
        return Status::Unknown;
    };
    match c.cmp(&l) {
        std::cmp::Ordering::Less => Status::UpdateAvailable(latest.clone()),
        std::cmp::Ordering::Equal => Status::UpToDate,
        std::cmp::Ordering::Greater => Status::Ahead,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release {
            tag: tag.into(),
            url: format!("{RELEASES_URL}/tag/{tag}"),
        }
    }

    #[test]
    fn compares_versions() {
        assert_eq!(compare("1.0.0", &release("v1.0.0")), Status::UpToDate);
        assert_eq!(
            compare("1.0.0", &release("v1.0.1")),
            Status::UpdateAvailable(release("v1.0.1"))
        );
        assert_eq!(
            compare("1.2.0", &release("v1.10.0")),
            Status::UpdateAvailable(release("v1.10.0"))
        );
        assert_eq!(compare("2.0.0-beta.1", &release("v1.9.9")), Status::Ahead);
        assert_eq!(compare("dev", &release("v1.0.0")), Status::Unknown);
        assert_eq!(
            compare("1.0.0+build.5", &release("v1.0.0")),
            Status::UpToDate
        );
    }

    #[test]
    fn a_pre_release_comes_before_its_release() {
        assert_eq!(
            compare("2.0.0-beta.1", &release("v2.0.0")),
            Status::UpdateAvailable(release("v2.0.0"))
        );
        assert_eq!(
            compare("2.0.0-rc.1", &release("v2.0.0-rc.1")),
            Status::UpToDate
        );
        assert_eq!(compare("2.0.0", &release("v2.0.0-rc.1")), Status::Ahead);
        // SemVer's example order: 1.0.0-alpha < 1.0.0-alpha.1 < 1.0.0-alpha.beta < 1.0.0-beta
        // < 1.0.0-beta.2 < 1.0.0-beta.11 < 1.0.0-rc.1 < 1.0.0.
        let order = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for pair in order.windows(2) {
            let newer = release(&format!("v{}", pair[1]));
            assert_eq!(
                compare(pair[0], &newer),
                Status::UpdateAvailable(newer.clone()),
                "{} < {}",
                pair[0],
                pair[1]
            );
            assert_eq!(compare(pair[1], &release(pair[0])), Status::Ahead);
        }
        assert_eq!(compare("1.0.0-", &release("v1.0.0")), Status::Unknown);
        assert_eq!(compare("1.0.0-a..b", &release("v1.0.0")), Status::Unknown);
    }

    #[test]
    fn only_a_release_build_compares() {
        let latest = release("v0.2.0");
        let dev = Build::new(None, "0.1.0");
        assert_eq!(dev, Build::Development("0.1.0".into()));
        assert_eq!(dev.version(), "0.1.0");
        assert_eq!(dev.to_string(), "0.1.0 (development build)");
        assert_eq!(dev.status(&latest), Status::Unknown);
        assert_eq!(dev.status(&release("v0.0.1")), Status::Unknown);

        let rel = Build::new(Some("v0.1.0"), "0.1.0");
        assert_eq!(rel, Build::Release("0.1.0".into()));
        assert_eq!(rel.to_string(), "0.1.0");
        assert_eq!(rel.status(&latest), Status::UpdateAvailable(latest.clone()));

        // A value that is not a version, as the old "dev", is a development build.
        assert_eq!(
            Build::new(Some("dev"), "0.1.0"),
            Build::Development("0.1.0".into())
        );
        assert_eq!(
            Build::new(Some(""), "0.1.0"),
            Build::Development("0.1.0".into())
        );
    }

    #[test]
    fn a_check_reads_githubs_answer_without_the_network() {
        let json = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/ideaconnect/clipra-desktop/releases/tag/v0.2.0"}"#;
        let asked = std::cell::RefCell::new(Vec::new());
        let get = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            Ok((200, json.to_string()))
        };
        let (status, latest) = check_with(&Build::Release("0.1.0".into()), &get).unwrap();
        assert_eq!(status, Status::UpdateAvailable(release("v0.2.0")));
        assert_eq!(latest, release("v0.2.0"));
        assert_eq!(*asked.borrow(), [LATEST_URL]);

        let up_to_date = check_with(&Build::Release("0.2.0".into()), &get).unwrap();
        assert_eq!(up_to_date.0, Status::UpToDate);

        // A development build still asks, and gets the latest release without a comparison.
        let (status, latest) = check_with(&Build::Development("0.1.0".into()), &get).unwrap();
        assert_eq!(status, Status::Unknown);
        assert_eq!(latest, release("v0.2.0"));
        assert_eq!(asked.borrow().len(), 3);
    }

    #[test]
    fn a_check_says_why_it_failed() {
        let build = Build::Release("0.1.0".into());
        let none = |_: &str| Ok((404, r#"{"message":"Not Found"}"#.to_string()));
        assert!(matches!(
            check_with(&build, &none),
            Err(CheckError::NoRelease)
        ));
        let limited = |_: &str| Ok((403, String::new()));
        assert!(matches!(
            check_with(&build, &limited),
            Err(CheckError::Network(e)) if e == "HTTP 403"
        ));
        let offline = |_: &str| Err("dns failed".to_string());
        assert!(matches!(
            check_with(&build, &offline),
            Err(CheckError::Network(_))
        ));
        let garbage = |_: &str| Ok((200, "<html>".to_string()));
        assert!(matches!(
            check_with(&build, &garbage),
            Err(CheckError::Answer(_))
        ));
    }

    #[test]
    fn reads_githubs_answer() {
        let json = r#"{"tag_name":"v1.2.3","html_url":"https://github.com/ideaconnect/clipra-desktop/releases/tag/v1.2.3","draft":false}"#;
        assert_eq!(parse_latest(json).unwrap(), release("v1.2.3"));
    }
}
