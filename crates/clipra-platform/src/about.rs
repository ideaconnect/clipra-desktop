//! What Settings, About needs from the system: opening a web page in the browser, opening the
//! mail program with a `mailto:` link ("Ideas and bugs"), and knowing how Clipra was installed
//! (spec section 22: the Flatpak build updates from the software centre).
//!
//! A link opens in the browser that is already running, in a new tab, and on Wayland that
//! browser's window comes to the front only with an activation token from the compositor
//! (xdg-activation): without one KWin keeps it behind Clipra, and the click seems to do nothing.
//! So the UI asks for the clicked window's token first ([`request_activation_token`]) and hands
//! it to [`open_url`] and [`open_mailto`]. On Linux they go through the desktop's OpenURI portal,
//! which passes the token on to the browser, in the Flatpak sandbox and outside it alike (the
//! sandbox's `xdg-open` drops it); without the portal they fall back to `xdg-open`.

use winit::event_loop::AsyncRequestSerial;
use winit::window::Window;

/// Opens an `https://` page with the system's browser, bringing it to the front with
/// `activation_token` where the system has such tokens. Other schemes are refused, so a link
/// can never start a program. The browser starts in the background, so a failure after the
/// checks is only logged.
pub fn open_url(url: &str, activation_token: Option<&str>) -> std::io::Result<()> {
    if !url.starts_with("https://") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("not a web page: {url}"),
        ));
    }
    imp::open_uri(url, activation_token)
}

/// Opens a `mailto:` link with the system's mail program (About's "Ideas and bugs"), as
/// [`open_url`] does a page. Other schemes are refused, so a link can never start a program.
pub fn open_mailto(link: &str, activation_token: Option<&str>) -> std::io::Result<()> {
    if !link.starts_with("mailto:") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("not a mailto link: {link}"),
        ));
    }
    imp::open_uri(link, activation_token)
}

/// Asks the window system for a token that lets the app a link opens come to the front, for
/// `window`, which was just clicked. The token arrives as winit's
/// `WindowEvent::ActivationTokenDone` with the serial returned here. `None` where there is no
/// such token to ask for (Windows and macOS, where the browser comes to the front by itself,
/// and a compositor without xdg-activation).
pub fn request_activation_token(window: &Window) -> Option<AsyncRequestSerial> {
    imp::request_activation_token(window)
}

/// Clipra runs inside a Flatpak sandbox (the Flathub build, ADR 0006).
pub fn is_flatpak() -> bool {
    std::env::var_os("FLATPAK_ID").is_some() || std::path::Path::new("/.flatpak-info").exists()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::time::Duration;

    use winit::event_loop::AsyncRequestSerial;
    use winit::platform::startup_notify::WindowExtStartupNotify;
    use winit::window::Window;
    use zbus::blocking::connection::Builder;
    use zbus::zvariant::Value;

    /// A portal that does not answer in this long counts as missing.
    const TIMEOUT: Duration = Duration::from_secs(5);

    pub fn request_activation_token(window: &Window) -> Option<AsyncRequestSerial> {
        window
            .request_activation_token()
            .map_err(|e| log::debug!("no activation token: {e}"))
            .ok()
    }

    /// Opens `uri` off the UI thread: starting the portal, or a browser, can take a moment.
    pub fn open_uri(uri: &str, activation_token: Option<&str>) -> std::io::Result<()> {
        let uri = uri.to_owned();
        let token = activation_token.map(str::to_owned);
        std::thread::Builder::new()
            .name("open-link".into())
            .spawn(move || {
                if let Err(e) = portal(&uri, token.as_deref()) {
                    log::debug!("the OpenURI portal can't open {uri} ({e}), so xdg-open does");
                    if let Err(e) = open::that_detached(&uri) {
                        log::warn!("can't open {uri}: {e}");
                    }
                }
            })?;
        Ok(())
    }

    /// `org.freedesktop.portal.OpenURI.OpenURI`: the desktop opens `uri` with its default app
    /// and starts it with the token (`activation_token`, version 4 of the portal; earlier ones
    /// ignore it). The portal opens web and mail links without asking which app to use.
    fn portal(uri: &str, activation_token: Option<&str>) -> zbus::Result<()> {
        let bus = Builder::session()?.method_timeout(TIMEOUT).build()?;
        let mut options: HashMap<&str, Value> = HashMap::new();
        if let Some(token) = activation_token {
            options.insert("activation_token", Value::from(token));
        }
        // No parent window: the portal asks nothing for these links.
        bus.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.OpenURI"),
            "OpenURI",
            &("", uri, options),
        )?;
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use winit::event_loop::AsyncRequestSerial;
    use winit::window::Window;

    pub fn request_activation_token(_window: &Window) -> Option<AsyncRequestSerial> {
        None
    }

    pub fn open_uri(uri: &str, _activation_token: Option<&str>) -> std::io::Result<()> {
        open::that_detached(uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_pages_open() {
        let refused = open_url("file:///etc/passwd", None).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
        assert!(open_url("javascript:alert(1)", Some("token")).is_err());
    }

    #[test]
    fn only_mailto_links_open() {
        let refused = open_mailto("https://example.com", None).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
        assert!(open_mailto("file:///etc/passwd", Some("token")).is_err());
    }
}
