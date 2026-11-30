//! Supporting Clipra (spec section 17; mobile About's support buttons): Buy me a coffee and
//! Sponsor on GitHub open their pages in the browser, from Home, Settings' About and the
//! "Free software runs on coffee" question that ends the first run. Nothing is sent: the browser
//! opens the page, as it does for Releases on GitHub.

use std::rc::Rc;

use slint::ComponentHandle;

use crate::SupportState;
use crate::app::{Ui, with_ui};

/// Buy Me a Coffee's page (mobile `about_coffee_url`).
pub const COFFEE_URL: &str = "https://buymeacoffee.com/idct";
/// GitHub Sponsors' page.
pub const SPONSORS_URL: &str = "https://github.com/sponsors/ideaconnect";

/// The first run has ended: "Free software runs on coffee" asks once, over Home.
pub fn ask(ui: &Rc<Ui>) {
    ui.window.global::<SupportState>().set_asking(true);
}

/// The question goes, and the keyboard goes back to the shortcuts.
fn close(ui: &Rc<Ui>) {
    let state = ui.window.global::<SupportState>();
    if state.get_asking() {
        state.set_asking(false);
        ui.window.invoke_focus_shortcuts();
    }
}

/// Opens `url` in the browser; the first run's question, if open, has its answer.
fn open(ui: &Rc<Ui>, url: &str) {
    if let Err(e) = clipra_platform::open_url(url) {
        log::warn!("can't open {url}: {e}");
    }
    close(ui);
}

/// Connects the support buttons and the question.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<SupportState>();
    state.on_coffee(|| with_ui(|ui| open(ui, COFFEE_URL)));
    state.on_sponsor(|| with_ui(|ui| open(ui, SPONSORS_URL)));
    state.on_closed(|| with_ui(close));
}
