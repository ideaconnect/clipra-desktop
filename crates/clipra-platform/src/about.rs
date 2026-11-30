//! What Settings, About needs from the system: opening a web page in the browser and knowing
//! how Clipra was installed (spec section 22: the Flatpak build updates from the software
//! centre).

/// Opens an `https://` page with the system's browser. Other schemes are refused, so a link
/// can never start a program.
pub fn open_url(url: &str) -> std::io::Result<()> {
    if !url.starts_with("https://") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("not a web page: {url}"),
        ));
    }
    open::that_detached(url)
}

/// Clipra runs inside a Flatpak sandbox (the Flathub build, ADR 0006).
pub fn is_flatpak() -> bool {
    std::env::var_os("FLATPAK_ID").is_some() || std::path::Path::new("/.flatpak-info").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_pages_open() {
        let refused = open_url("file:///etc/passwd").unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
        assert!(open_url("javascript:alert(1)").is_err());
    }
}
