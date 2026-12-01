//! The editor's panes as they were dragged (spec section 20): the timeline's height and the
//! library's and the inspector's widths (`EditorPanes`). They come back from the settings when
//! the app starts and are kept each time a border is let go or put back.

use std::rc::Rc;

use clipra_engine::settings::PaneSizes;
use slint::ComponentHandle;

use crate::EditorPanes;
use crate::app::{Ui, with_ui};

/// A size read from the settings, if it can be shown (the UI keeps it within the window).
fn sane(value: f32) -> Option<f32> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// Puts the panes as they were last dragged.
fn restore(ui: &Rc<Ui>) {
    let Some(sizes) = ui.ctx.settings.borrow().editor_panes else {
        return;
    };
    let panes = ui.window.global::<EditorPanes>();
    if let Some(height) = sane(sizes.timeline_height) {
        panes.set_timeline_height(height);
    }
    if let Some(width) = sane(sizes.library_width) {
        panes.set_library_width(width);
    }
    if let Some(width) = sane(sizes.inspector_width) {
        panes.set_inspector_width(width);
    }
}

/// Keeps the panes as they are now.
fn keep(ui: &Rc<Ui>) {
    let panes = ui.window.global::<EditorPanes>();
    let sizes = PaneSizes {
        timeline_height: panes.get_timeline_height(),
        library_width: panes.get_library_width(),
        inspector_width: panes.get_inspector_width(),
    };
    let mut settings = ui.ctx.settings.borrow_mut();
    if settings.editor_panes == Some(sizes) {
        return;
    }
    settings.editor_panes = Some(sizes);
    if let Err(e) = settings.save(&ui.ctx.dirs.settings_file()) {
        log::warn!("can't save the settings: {e}");
    }
}

/// Restores the panes and keeps them when they change.
pub fn bind(ui: &Rc<Ui>) {
    restore(ui);
    ui.window
        .global::<EditorPanes>()
        .on_changed(|| with_ui(keep));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sizes_that_can_be_shown_come_back() {
        assert_eq!(sane(420.0), Some(420.0));
        assert_eq!(sane(0.0), Some(0.0));
        assert_eq!(sane(-1.0), None);
        assert_eq!(sane(f32::NAN), None);
        assert_eq!(sane(f32::INFINITY), None);
    }
}
