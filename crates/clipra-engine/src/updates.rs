//! "Check for updates" (spec section 22, ADR 0006): only when the user clicks, Clipra asks
//! GitHub for the latest published release and compares it with the running version, as Helena
//! does (`ideaconnect/helena`, `internal/updatecheck`). Nothing runs automatically.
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
    /// A build newer than the latest release (a development build of the next version).
    Ahead,
    /// A build whose version cannot be compared ("dev").
    Unknown,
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

/// Asks GitHub for the latest release over HTTPS and compares it with `current`. Blocks for up
/// to the timeout: call it off the UI thread, and only when the user clicked.
pub fn check(current: &str) -> Result<(Status, Release), CheckError> {
    check_with(current, &http_get)
}

/// [`check`] with its HTTP GET given, so tests never touch the network.
pub fn check_with(current: &str, get: &Get<'_>) -> Result<(Status, Release), CheckError> {
    let (code, body) = get(LATEST_URL).map_err(CheckError::Network)?;
    match code {
        200 => {
            let latest = parse_latest(&body)?;
            Ok((compare(current, &latest), latest))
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

/// `major.minor.patch` of "v1.2.3", "1.2.3-beta.1" or "1.2.3+build"; `None` otherwise.
fn numbers(version: &str) -> Option<(u64, u64, u64)> {
    let v = version.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    let patch = parts.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

/// Compares the running `current` version with `latest`.
pub fn compare(current: &str, latest: &Release) -> Status {
    let (Some(c), Some(l)) = (numbers(current), numbers(&latest.tag)) else {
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
    }

    #[test]
    fn a_check_reads_githubs_answer_without_the_network() {
        let json = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/ideaconnect/clipra-desktop/releases/tag/v0.2.0"}"#;
        let asked = std::cell::RefCell::new(Vec::new());
        let get = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            Ok((200, json.to_string()))
        };
        let (status, latest) = check_with("0.1.0", &get).unwrap();
        assert_eq!(status, Status::UpdateAvailable(release("v0.2.0")));
        assert_eq!(latest, release("v0.2.0"));
        assert_eq!(*asked.borrow(), [LATEST_URL]);

        let up_to_date = check_with("0.2.0", &get).unwrap();
        assert_eq!(up_to_date.0, Status::UpToDate);
    }

    #[test]
    fn a_check_says_why_it_failed() {
        let none = |_: &str| Ok((404, r#"{"message":"Not Found"}"#.to_string()));
        assert!(matches!(
            check_with("0.1.0", &none),
            Err(CheckError::NoRelease)
        ));
        let limited = |_: &str| Ok((403, String::new()));
        assert!(matches!(
            check_with("0.1.0", &limited),
            Err(CheckError::Network(e)) if e == "HTTP 403"
        ));
        let offline = |_: &str| Err("dns failed".to_string());
        assert!(matches!(
            check_with("0.1.0", &offline),
            Err(CheckError::Network(_))
        ));
        let garbage = |_: &str| Ok((200, "<html>".to_string()));
        assert!(matches!(
            check_with("0.1.0", &garbage),
            Err(CheckError::Answer(_))
        ));
    }

    #[test]
    fn reads_githubs_answer() {
        let json = r#"{"tag_name":"v1.2.3","html_url":"https://github.com/ideaconnect/clipra-desktop/releases/tag/v1.2.3","draft":false}"#;
        assert_eq!(parse_latest(json).unwrap(), release("v1.2.3"));
    }
}
