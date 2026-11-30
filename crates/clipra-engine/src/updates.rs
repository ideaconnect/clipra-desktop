//! "Check for updates" (spec section 22, ADR 0006): only when the user clicks, Clipra asks
//! GitHub for the latest published release and compares it with the running version, as Helena
//! does (`ideaconnect/helena`, `internal/updatecheck`). Nothing runs automatically.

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
    fn reads_githubs_answer() {
        let json = r#"{"tag_name":"v1.2.3","html_url":"https://github.com/ideaconnect/clipra-desktop/releases/tag/v1.2.3","draft":false}"#;
        assert_eq!(parse_latest(json).unwrap(), release("v1.2.3"));
    }
}
