//! Drags from other apps onto the client's surfaces: Clipra's addition to smithay-clipboard
//! (see `README.md`).
//!
//! The clipboard's `wl_data_device` is the only one the client has, and the compositor sends a
//! drag to the data device the same way it sends the selection. A second data device next to
//! this one would not work everywhere: GNOME keeps one per client and the newest replaces the
//! others, so it would take either the clipboard or the drags away. So the drags come here, and
//! the app takes them through a [`DropTarget`].

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

/// What the app does with drags over its surfaces. Every call comes from the clipboard's
/// thread.
pub trait DropTarget: Send {
    /// A drag offering `mime_types` is over `surface` (the `wl_surface` pointer) at `x`, `y` in
    /// surface coordinates: the MIME type to take on a drop, or `None` to refuse it here. Called
    /// when the drag enters a surface and on every move over it.
    fn hover(
        &mut self,
        surface: *mut c_void,
        x: f64,
        y: f64,
        mime_types: &[String],
    ) -> Option<String>;

    /// The drag left the surface, or ended without a drop.
    fn left(&mut self);

    /// The drag was dropped on `surface` at `x`, `y`: `data` is the content in `mime_type`, the
    /// type the last [`DropTarget::hover`] took.
    fn dropped(&mut self, surface: *mut c_void, x: f64, y: f64, mime_type: &str, data: Vec<u8>);
}

static TARGET: Mutex<Option<Box<dyn DropTarget>>> = Mutex::new(None);
static DATA_DEVICE: AtomicBool = AtomicBool::new(false);

/// Sends the drags over the client's surfaces to `target` from now on; `None` refuses them all
/// again, as smithay-clipboard does.
pub fn set_drop_target(target: Option<Box<dyn DropTarget>>) {
    *TARGET.lock().unwrap_or_else(PoisonError::into_inner) = target;
}

/// Whether a clipboard has the data device the drags come to: `false` before the clipboard's
/// thread found it, and on compositors without one.
pub fn takes_drops() -> bool {
    DATA_DEVICE.load(Ordering::Relaxed)
}

pub(crate) fn found_data_device() {
    DATA_DEVICE.store(true, Ordering::Relaxed);
}

/// Runs `f` with the app's target; `None` without one.
pub(crate) fn with_target<T>(f: impl FnOnce(&mut (dyn DropTarget + 'static)) -> T) -> Option<T> {
    let mut target = TARGET.lock().unwrap_or_else(PoisonError::into_inner);
    target.as_deref_mut().map(f)
}
