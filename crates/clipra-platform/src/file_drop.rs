//! Files dragged in from other apps, such as the file manager, onto the window (spec section 2).
//!
//! On Wayland the drag reaches the clipboard's data device: winit 0.30, which Slint uses, takes
//! no drags there, and Clipra's copy of smithay-clipboard (`third_party/smithay-clipboard`)
//! hands them to this module (ADR 0007). Elsewhere winit takes them itself
//! (`WindowEvent::DroppedFile`, without a position), so [`listen_for_file_drops`] returns `false`
//! there and the UI uses winit's events.
//!
//! In the Flatpak the sandbox sees only part of the host's files (read-only home and removable
//! media), so a drag that offers the files through the file transfer portal is taken that way:
//! the portal shares each dropped file with the app, wherever it is.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub use raw_window_handle::RawWindowHandle;

/// A step of a drag of files over the window. `x` and `y` are in the window's logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum FileDrop {
    /// Files are dragged over the window.
    Over { x: f64, y: f64 },
    /// The drag left the window, or ended without a drop.
    Left,
    /// Files were dropped: their paths, in the drag's order (none when they can't be had).
    Dropped { x: f64, y: f64, files: Vec<PathBuf> },
}

/// Whether the screen on show takes files: drags are refused otherwise.
static ACCEPT: AtomicBool = AtomicBool::new(false);

/// Takes drops from now on, or refuses them (the "no" cursor, and no drop) when the screen on
/// show does nothing with files.
pub fn accept_file_drops(accept: bool) {
    ACCEPT.store(accept, Ordering::Relaxed);
}

/// Takes the files dragged onto `window` from now on, telling `on_drop` each step, from another
/// thread. `false` where drags come through winit instead (everywhere but Wayland).
pub fn listen_for_file_drops(
    window: RawWindowHandle,
    on_drop: impl Fn(FileDrop) + Send + Sync + 'static,
) -> bool {
    imp::listen(window, Arc::new(on_drop))
}

/// The list of URIs a drag of files offers (RFC 2483).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
const URI_LIST: &str = "text/uri-list";

/// The file transfer portal's types: the content is a key the portal gives the files for. GTK
/// offered the second before it settled on the first.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
const PORTAL_TYPES: [&str; 2] = [
    "application/vnd.portal.filetransfer",
    "application/vnd.portal.files",
];

/// The type to take from a drag that offers `offered`: in the sandbox the portal's when there
/// is one, else the URI list; `None` when the drag carries no files.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn chosen_type(offered: &[String], sandboxed: bool) -> Option<&'static str> {
    let offers = |kind: &str| offered.iter().any(|o| o == kind);
    if sandboxed && let Some(portal) = PORTAL_TYPES.into_iter().find(|t| offers(t)) {
        return Some(portal);
    }
    offers(URI_LIST).then_some(URI_LIST)
}

/// The local files of a `text/uri-list`: one URI a line, `#` lines are comments, and URIs of
/// anything but a local file are left out.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn uri_list_paths(list: &str) -> Vec<PathBuf> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|uri| match uri.strip_prefix("file://localhost/") {
            Some(path) => crate::uri_path(&format!("file:///{path}")),
            None => crate::uri_path(uri),
        })
        .filter(|path| path.is_absolute())
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use zbus::blocking::connection::Builder;
    use zbus::zvariant::Value;

    use super::{ACCEPT, FileDrop, RawWindowHandle, URI_LIST, chosen_type, uri_list_paths};

    type OnDrop = Arc<dyn Fn(FileDrop) + Send + Sync>;

    pub fn listen(window: RawWindowHandle, on_drop: OnDrop) -> bool {
        let RawWindowHandle::Wayland(handle) = window else {
            return false;
        };
        if !smithay_clipboard::takes_drops() {
            log::warn!("the clipboard has no Wayland data device yet: drops may not arrive");
        }
        smithay_clipboard::set_drop_target(Some(Box::new(Target {
            surface: handle.surface.as_ptr() as usize,
            on_drop,
            over: false,
            sandboxed: crate::is_flatpak(),
        })));
        true
    }

    /// The window's side of the drags the clipboard's thread passes on.
    struct Target {
        /// The window's `wl_surface`: drags over other surfaces are refused.
        surface: usize,
        on_drop: OnDrop,
        /// A drag is over the window and taken.
        over: bool,
        sandboxed: bool,
    }

    impl Target {
        fn leave(&mut self) {
            if std::mem::take(&mut self.over) {
                (self.on_drop)(FileDrop::Left);
            }
        }
    }

    impl smithay_clipboard::DropTarget for Target {
        fn hover(
            &mut self,
            surface: *mut c_void,
            x: f64,
            y: f64,
            mime_types: &[String],
        ) -> Option<String> {
            let taken = if surface as usize == self.surface && ACCEPT.load(Ordering::Relaxed) {
                chosen_type(mime_types, self.sandboxed)
            } else {
                None
            };
            let Some(taken) = taken else {
                self.leave();
                return None;
            };
            self.over = true;
            (self.on_drop)(FileDrop::Over { x, y });
            Some(taken.to_string())
        }

        fn left(&mut self) {
            self.leave();
        }

        fn dropped(
            &mut self,
            surface: *mut c_void,
            x: f64,
            y: f64,
            mime_type: &str,
            data: Vec<u8>,
        ) {
            self.over = false;
            if surface as usize != self.surface {
                return;
            }
            let text = String::from_utf8_lossy(&data);
            if mime_type == URI_LIST {
                (self.on_drop)(FileDrop::Dropped {
                    x,
                    y,
                    files: uri_list_paths(&text),
                });
                return;
            }
            // The portal answers over D-Bus, on a thread of its own: this one also answers the
            // clipboard's requests.
            let key = text
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .to_string();
            let on_drop = self.on_drop.clone();
            let asked = std::thread::Builder::new()
                .name("file-drop".into())
                .spawn(move || {
                    let files = portal_files(&key)
                        .map_err(|e| log::warn!("the portal didn't give the dropped files: {e}"))
                        .unwrap_or_default();
                    on_drop(FileDrop::Dropped { x, y, files });
                });
            if let Err(e) = asked {
                log::warn!("the dropped files can't be asked for: {e}");
                (self.on_drop)(FileDrop::Left);
            }
        }
    }

    /// The files the file transfer portal shares for `key`
    /// (`org.freedesktop.portal.FileTransfer.RetrieveFiles`).
    fn portal_files(key: &str) -> zbus::Result<Vec<PathBuf>> {
        let bus = Builder::session()?
            .method_timeout(Duration::from_secs(10))
            .build()?;
        let reply = bus.call_method(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            Some("org.freedesktop.portal.FileTransfer"),
            "RetrieveFiles",
            &(key, HashMap::<&str, Value>::new()),
        )?;
        let files: Vec<String> = reply.body().deserialize()?;
        Ok(files.into_iter().map(PathBuf::from).collect())
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
mod imp {
    use std::sync::Arc;

    use super::{FileDrop, RawWindowHandle};

    /// Windows and macOS: winit delivers the dropped files.
    pub fn listen(_: RawWindowHandle, _: Arc<dyn Fn(FileDrop) + Send + Sync>) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(types: &[&str]) -> Vec<String> {
        types.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn files_come_as_a_uri_list_or_through_the_portal_in_the_sandbox() {
        let dolphin = offered(&["text/uri-list", "text/plain", "application/x-kde4-urilist"]);
        assert_eq!(chosen_type(&dolphin, false), Some("text/uri-list"));
        assert_eq!(chosen_type(&dolphin, true), Some("text/uri-list"));
        let nautilus = offered(&[
            "application/vnd.portal.filetransfer",
            "text/uri-list",
            "text/plain;charset=utf-8",
        ]);
        assert_eq!(chosen_type(&nautilus, false), Some("text/uri-list"));
        assert_eq!(
            chosen_type(&nautilus, true),
            Some("application/vnd.portal.filetransfer")
        );
        let older_gtk = offered(&["application/vnd.portal.files", "text/uri-list"]);
        assert_eq!(
            chosen_type(&older_gtk, true),
            Some("application/vnd.portal.files")
        );
        // Text dragged from an editor carries no files.
        let text = offered(&["text/plain;charset=utf-8", "UTF8_STRING"]);
        assert_eq!(chosen_type(&text, false), None);
        assert_eq!(chosen_type(&text, true), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_uri_list_gives_its_local_files_in_order() {
        let list = "# dragged from Dolphin\r\n\
                    file:///home/me/Wideo/%C5%82%C3%B3d%C5%BA%202026.mp4\r\n\
                    https://example.com/a.mp4\r\n\
                    \r\n\
                    file://localhost/home/me/Muzyka/song.flac\r\n\
                    file://nas/video/b.mp4\n\
                    file:///home/me/Obrazy/a.jpg";
        assert_eq!(
            uri_list_paths(list),
            vec![
                PathBuf::from("/home/me/Wideo/łódź 2026.mp4"),
                PathBuf::from("/home/me/Muzyka/song.flac"),
                PathBuf::from("/home/me/Obrazy/a.jpg"),
            ]
        );
        assert!(uri_list_paths("").is_empty());
    }

    /// Slint's clipboard must be Clipra's copy of smithay-clipboard: a Slint release on another
    /// version would bring the crates.io one back beside it, and drops on Wayland would stop
    /// without a word. Move the copy to that version then (ADR 0007).
    #[test]
    fn the_clipboard_is_the_copy_that_takes_drops() {
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
                .expect("Cargo.lock");
        let copies: Vec<&str> = lock
            .split("[[package]]")
            .filter(|block| block.contains("\nname = \"smithay-clipboard\"\n"))
            .collect();
        assert_eq!(
            copies.len(),
            1,
            "more than one smithay-clipboard: {copies:?}"
        );
        assert!(
            !copies[0].contains("\nsource = "),
            "smithay-clipboard comes from a registry, not third_party: {}",
            copies[0]
        );
    }
}
