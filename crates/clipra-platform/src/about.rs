//! What Settings, About needs from the system: opening a web page in the browser, opening the
//! mail program with a `mailto:` link ("Ideas and bugs"), and knowing how Clipra was installed
//! (spec section 22: today's only Flatpak, the release's single-file bundle, does not update
//! itself; a Flathub install would look the same from inside the sandbox).
//!
//! A link opens in the browser that is already running, in a new tab, and on Wayland that
//! browser's window comes to the front only with an activation token from the compositor
//! (xdg-activation): without one KWin keeps it behind Clipra, and the click seems to do nothing.
//! So the UI asks for the clicked window's token first ([`request_activation_token`]) and hands
//! it to [`open_url`] and [`open_mailto`]. On Linux they go through the desktop's OpenURI portal,
//! which passes the token on to the browser, in the Flatpak sandbox and outside it alike (the
//! sandbox's `xdg-open` drops it); without the portal they fall back to `xdg-open`.
//!
//! Local files and folders ([`crate::open_file`], [`crate::show_in_folder`]) take the same way,
//! through the same portal's `OpenFile` and `OpenDirectory`, which take the item's file
//! descriptor instead of a URI.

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

pub(crate) use imp::{open_file, show_in_folder};

/// Asks the window system for a token that lets the app a link opens come to the front, for
/// `window`, which was just clicked. The token arrives as winit's
/// `WindowEvent::ActivationTokenDone` with the serial returned here. `None` where there is no
/// such token to ask for (Windows and macOS, where the browser comes to the front by itself,
/// and a compositor without xdg-activation).
pub fn request_activation_token(window: &Window) -> Option<AsyncRequestSerial> {
    imp::request_activation_token(window)
}

/// Clipra runs inside a Flatpak sandbox: today the release's single-file bundle (ADR 0006 item 9);
/// a Flathub install looks the same from inside.
pub fn is_flatpak() -> bool {
    std::env::var_os("FLATPAK_ID").is_some() || std::path::Path::new("/.flatpak-info").exists()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Duration;

    use winit::event_loop::AsyncRequestSerial;
    use winit::platform::startup_notify::WindowExtStartupNotify;
    use winit::window::Window;
    use zbus::blocking::connection::Builder;
    use zbus::zvariant::{Fd, Value};

    /// A portal that does not answer in this long counts as missing.
    const TIMEOUT: Duration = Duration::from_secs(5);

    /// The OpenURI portal: its bus name, object and interface.
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const OPEN_URI: &str = "org.freedesktop.portal.OpenURI";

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
                open_with(&uri, token.as_deref(), portal, |uri| {
                    open::that_detached(uri)
                });
            })?;
        Ok(())
    }

    /// Opens `uri` through `portal` with the token, and through `fallback` (`xdg-open`) only
    /// when the portal fails.
    fn open_with<E: std::fmt::Display>(
        uri: &str,
        activation_token: Option<&str>,
        portal: impl FnOnce(&str, Option<&str>) -> Result<(), E>,
        fallback: impl FnOnce(&str) -> std::io::Result<()>,
    ) {
        if let Err(e) = portal(uri, activation_token) {
            log::debug!("the OpenURI portal can't open {uri} ({e}), so xdg-open does");
            if let Err(e) = fallback(uri) {
                log::warn!("can't open {uri}: {e}");
            }
        }
    }

    /// `org.freedesktop.portal.OpenURI.OpenURI`: the desktop opens `uri` with its default app
    /// and starts it with the token (`activation_token`, version 4 of the portal; earlier ones
    /// ignore it). The portal opens web and mail links without asking which app to use.
    fn portal(uri: &str, activation_token: Option<&str>) -> zbus::Result<()> {
        let bus = Builder::session()?.method_timeout(TIMEOUT).build()?;
        let options = portal_options(activation_token);
        // No parent window: the portal asks nothing for these links.
        bus.call_method(
            Some(PORTAL),
            PORTAL_PATH,
            Some(OPEN_URI),
            "OpenURI",
            &("", uri, options),
        )?;
        Ok(())
    }

    /// `OpenURI`'s options: `activation_token`, where there is a token.
    fn portal_options(activation_token: Option<&str>) -> HashMap<&'static str, Value<'_>> {
        let mut options: HashMap<&str, Value> = HashMap::new();
        if let Some(token) = activation_token {
            options.insert("activation_token", Value::from(token));
        }
        options
    }

    /// The OpenURI portal's call that opens a local file or folder by its descriptor.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Method {
        /// `OpenFile`: the item with the default app for its type. A folder's type is
        /// `inode/directory`, which opens in the file manager without asking.
        OpenFile,
        /// `OpenDirectory` (version 3 of the portal): the file manager on the folder that
        /// contains the item, with the item selected where the file manager can do that.
        OpenDirectory,
    }

    impl Method {
        const fn name(self) -> &'static str {
            match self {
                Self::OpenFile => "OpenFile",
                Self::OpenDirectory => "OpenDirectory",
            }
        }
    }

    /// Opens the file at `path` with its default app, off the UI thread as [`open_uri`] does.
    pub fn open_file(path: &Path, activation_token: Option<&str>) -> std::io::Result<()> {
        let path = path.to_owned();
        let token = activation_token.map(str::to_owned);
        std::thread::Builder::new()
            .name("open-file".into())
            .spawn(move || {
                open_file_with(&path, token.as_deref(), local_portal, |path| {
                    open::that_detached(path)
                });
            })?;
        Ok(())
    }

    /// Shows the file or folder at `path` in the file manager, off the UI thread.
    pub fn show_in_folder(path: &Path, activation_token: Option<&str>) -> std::io::Result<()> {
        let path = path.to_owned();
        let token = activation_token.map(str::to_owned);
        std::thread::Builder::new()
            .name("show-in-folder".into())
            .spawn(move || {
                show_in_folder_with(&path, token.as_deref(), local_portal, |folder| {
                    open::that_detached(folder)
                });
            })?;
        Ok(())
    }

    /// Opens the file at `path` through `portal` (`OpenFile`) with the token, and through
    /// `fallback` (`xdg-open`) only when the portal fails.
    fn open_file_with<E: std::fmt::Display>(
        path: &Path,
        activation_token: Option<&str>,
        portal: impl FnOnce(Method, &Path, Option<&str>) -> Result<(), E>,
        fallback: impl FnOnce(&Path) -> std::io::Result<()>,
    ) {
        open_local_with(
            Method::OpenFile,
            path,
            path,
            activation_token,
            portal,
            fallback,
        );
    }

    /// Shows `path` in the file manager through `portal` with the token. A folder goes to
    /// `OpenFile`, which opens the folder itself: `OpenDirectory` would open the folder that
    /// contains it. A file goes to `OpenDirectory`, which opens its folder with the file
    /// selected. When the portal fails, `fallback` (`xdg-open`) gets the folder: the folder
    /// itself, or the file's folder, since `xdg-open` of the file would play it.
    fn show_in_folder_with<E: std::fmt::Display>(
        path: &Path,
        activation_token: Option<&str>,
        portal: impl FnOnce(Method, &Path, Option<&str>) -> Result<(), E>,
        fallback: impl FnOnce(&Path) -> std::io::Result<()>,
    ) {
        if path.is_dir() {
            open_local_with(
                Method::OpenFile,
                path,
                path,
                activation_token,
                portal,
                fallback,
            );
        } else {
            let folder = path.parent().unwrap_or(path);
            open_local_with(
                Method::OpenDirectory,
                path,
                folder,
                activation_token,
                portal,
                fallback,
            );
        }
    }

    /// Hands `path` to `portal` with `method` and the token, and `fallback_path` to `fallback`
    /// only when the portal fails.
    fn open_local_with<E: std::fmt::Display>(
        method: Method,
        path: &Path,
        fallback_path: &Path,
        activation_token: Option<&str>,
        portal: impl FnOnce(Method, &Path, Option<&str>) -> Result<(), E>,
        fallback: impl FnOnce(&Path) -> std::io::Result<()>,
    ) {
        if let Err(e) = portal(method, path, activation_token) {
            log::debug!(
                "the OpenURI portal's {} can't open {} ({e}), so xdg-open opens {}",
                method.name(),
                path.display(),
                fallback_path.display()
            );
            if let Err(e) = fallback(fallback_path) {
                log::warn!("can't open {}: {e}", fallback_path.display());
            }
        }
    }

    /// `org.freedesktop.portal.OpenURI.OpenFile` or `OpenDirectory` with the descriptor of
    /// `path` and the token (`activation_token`, version 4 of the portal; earlier ones ignore it).
    /// A portal older than version 3 has no `OpenDirectory`, and the call fails.
    fn local_portal(
        method: Method,
        path: &Path,
        activation_token: Option<&str>,
    ) -> zbus::Result<()> {
        // Opened here, so that an item that was moved or deleted fails this step and `xdg-open`
        // still gets its turn.
        let file = descriptor(path)?;
        let bus = Builder::session()?.method_timeout(TIMEOUT).build()?;
        let options = portal_options(activation_token);
        // No parent window, as for the links.
        bus.call_method(
            Some(PORTAL),
            PORTAL_PATH,
            Some(OPEN_URI),
            method.name(),
            &("", Fd::from(&file), options),
        )?;
        Ok(())
    }

    /// The descriptor the portal gets: read-only. Inside the Flatpak the portal refuses a
    /// descriptor that can write unless the call asks for `writable`, and it refuses after the
    /// call has returned, so `xdg-open` would never run and the click would do nothing.
    fn descriptor(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::File::open(path)
    }

    #[cfg(test)]
    mod tests {
        use std::cell::RefCell;

        use super::*;

        #[test]
        fn a1_the_portal_opens_the_link_and_the_fallback_is_not_used() {
            let calls = RefCell::new(Vec::new());

            open_with(
                "https://example.com",
                Some("tok"),
                |uri, token| {
                    calls.borrow_mut().push(format!("portal {uri} {token:?}"));
                    Ok::<(), std::convert::Infallible>(())
                },
                |uri| {
                    calls.borrow_mut().push(format!("fallback {uri}"));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec!["portal https://example.com Some(\"tok\")".to_owned()]
            );
        }

        #[test]
        fn a2_the_portal_fails_so_the_fallback_opens_the_link() {
            let calls = RefCell::new(Vec::new());

            open_with(
                "mailto:ideas@example.com",
                None,
                |uri, token| {
                    calls.borrow_mut().push(format!("portal {uri} {token:?}"));
                    Err("no portal")
                },
                |uri| {
                    calls.borrow_mut().push(format!("fallback {uri}"));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec![
                    "portal mailto:ideas@example.com None".to_owned(),
                    "fallback mailto:ideas@example.com".to_owned(),
                ]
            );
        }

        #[test]
        fn a3_the_portals_options_carry_the_token_only_where_there_is_one() {
            let with_token = portal_options(Some("tok"));
            assert_eq!(with_token.len(), 1);
            assert_eq!(
                with_token.get("activation_token"),
                Some(&Value::from("tok"))
            );

            assert!(portal_options(None).is_empty());
        }

        /// A folder with a file in it under the temp dir, removed when dropped.
        struct Scratch {
            folder: std::path::PathBuf,
        }

        impl Scratch {
            fn new(test: &str) -> Self {
                let folder =
                    std::env::temp_dir().join(format!("clipra-open-{test}-{}", std::process::id()));
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("video.mp4"), b"").unwrap();
                Self { folder }
            }

            fn file(&self) -> std::path::PathBuf {
                self.folder.join("video.mp4")
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.folder).ok();
            }
        }

        /// What `portal` was asked: the method, the path and the token.
        fn asked(method: Method, path: &Path, token: Option<&str>) -> String {
            format!("portal {} {} {token:?}", method.name(), path.display())
        }

        fn fell_back(path: &Path) -> String {
            format!("fallback {}", path.display())
        }

        #[test]
        fn p1_a_file_is_shown_in_its_folder_through_open_directory() {
            let scratch = Scratch::new("p1");
            let file = scratch.file();
            let calls = RefCell::new(Vec::new());

            show_in_folder_with(
                &file,
                Some("tok"),
                |method, path, token| {
                    calls.borrow_mut().push(asked(method, path, token));
                    Ok::<(), std::convert::Infallible>(())
                },
                |path| {
                    calls.borrow_mut().push(fell_back(path));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec![asked(Method::OpenDirectory, &file, Some("tok"))]
            );
        }

        #[test]
        fn p2_the_portal_fails_so_the_fallback_opens_the_files_folder() {
            let scratch = Scratch::new("p2");
            let file = scratch.file();
            let calls = RefCell::new(Vec::new());

            show_in_folder_with(
                &file,
                None,
                |method, path, token| {
                    calls.borrow_mut().push(asked(method, path, token));
                    Err("no OpenDirectory")
                },
                |path| {
                    calls.borrow_mut().push(fell_back(path));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec![
                    asked(Method::OpenDirectory, &file, None),
                    fell_back(&scratch.folder),
                ]
            );
        }

        #[test]
        fn p3_a_folder_opens_itself_through_open_file_and_the_fallback_gets_it_too() {
            let scratch = Scratch::new("p3");
            let calls = RefCell::new(Vec::new());

            show_in_folder_with(
                &scratch.folder,
                Some("tok"),
                |method, path, token| {
                    calls.borrow_mut().push(asked(method, path, token));
                    Err("no portal")
                },
                |path| {
                    calls.borrow_mut().push(fell_back(path));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec![
                    asked(Method::OpenFile, &scratch.folder, Some("tok")),
                    fell_back(&scratch.folder),
                ]
            );
        }

        #[test]
        fn p4_open_file_falls_back_to_the_file_when_the_portal_fails() {
            let scratch = Scratch::new("p4");
            let file = scratch.file();
            let calls = RefCell::new(Vec::new());

            open_file_with(
                &file,
                Some("tok"),
                |method, path, token| {
                    calls.borrow_mut().push(asked(method, path, token));
                    Err("no portal")
                },
                |path| {
                    calls.borrow_mut().push(fell_back(path));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec![
                    asked(Method::OpenFile, &file, Some("tok")),
                    fell_back(&file),
                ]
            );
        }

        #[test]
        fn p5_open_file_through_the_portal_does_not_use_the_fallback() {
            let scratch = Scratch::new("p5");
            let file = scratch.file();
            let calls = RefCell::new(Vec::new());

            open_file_with(
                &file,
                Some("tok"),
                |method, path, token| {
                    calls.borrow_mut().push(asked(method, path, token));
                    Ok::<(), std::convert::Infallible>(())
                },
                |path| {
                    calls.borrow_mut().push(fell_back(path));
                    Ok(())
                },
            );

            assert_eq!(
                calls.into_inner(),
                vec![asked(Method::OpenFile, &file, Some("tok"))]
            );
        }

        #[test]
        fn p6_the_portals_descriptor_is_read_only_and_a_gone_file_fails_it() {
            use std::io::Write;

            let scratch = Scratch::new("p6");
            let mut file = descriptor(&scratch.file()).unwrap();
            assert!(file.write_all(b"x").is_err());
            assert!(descriptor(&scratch.folder).is_ok());

            let gone = descriptor(&scratch.folder.join("moved.mp4")).unwrap_err();
            assert_eq!(gone.kind(), std::io::ErrorKind::NotFound);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::path::Path;

    use winit::event_loop::AsyncRequestSerial;
    use winit::window::Window;

    pub fn request_activation_token(_window: &Window) -> Option<AsyncRequestSerial> {
        None
    }

    pub fn open_uri(uri: &str, _activation_token: Option<&str>) -> std::io::Result<()> {
        open::that_detached(uri)
    }

    pub fn open_file(path: &Path, _activation_token: Option<&str>) -> std::io::Result<()> {
        open::that_detached(path)
    }

    /// Opens the folder: selecting the file in it is not portable, so the folder is enough.
    pub fn show_in_folder(path: &Path, _activation_token: Option<&str>) -> std::io::Result<()> {
        let folder = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        open::that_detached(folder)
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
