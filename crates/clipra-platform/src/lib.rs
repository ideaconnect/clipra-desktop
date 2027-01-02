//! OS integration: directories, file dialogs, opening files and folders, notifications, the
//! GPU's render node, files dragged in from other apps (docs/architecture.md, section 10).
//! Everything OS-specific lives here, behind portable functions, so the rest of the app builds
//! and runs unchanged on Windows later (CLAUDE.md, coding rules).

mod about;
mod control;
mod dialogs;
mod dirs_;
mod drm;
mod file_drop;
mod network;
mod notify;
mod uri;

pub use about::{is_flatpak, open_mailto, open_url, request_activation_token};
pub use control::{
    ControlListener, ControlStream, connect_control, control_address, start_detached,
};
pub use dialogs::{FileKind, FileType, pick_files, pick_save_path};
pub use dirs_::AppDirs;
pub use drm::{Dmabuf, render_node_path};
pub use file_drop::{FileDrop, RawWindowHandle, accept_file_drops, listen_for_file_drops};
pub use network::network_is_metered;
pub use notify::notify;
pub use uri::{file_uri, uri_path};

/// The app id: the name of the desktop file (`packaging/linux`), which the desktop uses to find
/// the app's name and icon for its window and its notifications.
pub const APP_ID: &str = "tech.idct.Clipra";

/// Opens a file with the system's default app (Saved screen: "Open"), bringing that app to the
/// front with `activation_token` where the system has such tokens
/// ([`request_activation_token`]). On Linux this goes through the OpenURI portal's `OpenFile`, in
/// the Flatpak and outside it, with `xdg-open` when the portal fails. The portal asks which app to
/// use unless only one app opens the file's type or the user picked the same one three times
/// before. The app starts in the background, so a failure after the start is only logged.
pub fn open_file(path: &std::path::Path, activation_token: Option<&str>) -> std::io::Result<()> {
    about::open_file(path, activation_token)
}

/// Makes the names in `folder` durable: a file renamed into it is still there after a power
/// loss. On Unix the folder itself is synced; Windows has no such call (its file system orders
/// renames itself), so there it does nothing.
pub fn sync_folder(folder: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(folder)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        Ok(())
    }
}

/// Shows a file or folder in the file manager ("Show in folder", "Show in file manager"),
/// bringing it to the front with `activation_token` as [`open_file`] does. A folder opens
/// itself; a file opens its folder. On Linux the OpenURI portal also selects the file there
/// (`OpenDirectory`) where the file manager can; `xdg-open`, when the portal fails, and the other
/// systems open the folder only.
pub fn show_in_folder(
    path: &std::path::Path,
    activation_token: Option<&str>,
) -> std::io::Result<()> {
    about::show_in_folder(path, activation_token)
}
