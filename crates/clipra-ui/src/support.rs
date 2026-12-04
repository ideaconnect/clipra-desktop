//! Supporting Clipra (spec section 17; mobile About's support buttons): Buy me a coffee and
//! Sponsor on GitHub open their pages in the browser, from Home, Settings' About and the
//! "Free software runs on coffee" question that ends the first run (asked until it is answered).
//! Nothing is sent: the browser opens the page, as it does for Releases on GitHub.

use std::rc::Rc;

use slint::ComponentHandle;

use crate::SupportState;
use crate::app::{Ui, with_ui};

/// Buy Me a Coffee's page (mobile `about_coffee_url`).
pub const COFFEE_URL: &str = "https://buymeacoffee.com/idct";
/// GitHub Sponsors' page with one-time preselected (mobile `about_sponsor_url`).
pub const SPONSORS_URL: &str = "https://github.com/sponsors/ideaconnect?frequency=one-time";

/// "Free software runs on coffee" asks over Home until it is answered: when the first run ends,
/// and on a start that opens on Home (so those whose first run came before the question see it
/// too, and a question left open when the app closed comes back).
pub fn ask(ui: &Rc<Ui>) {
    if !ui.ctx.settings.borrow().support_answered {
        ui.window.global::<SupportState>().set_asking(true);
    }
}

/// The question is answered: it goes, it is not asked again, and the keyboard goes back to the
/// shortcuts.
fn close(ui: &Rc<Ui>) {
    let state = ui.window.global::<SupportState>();
    if !state.get_asking() {
        return;
    }
    state.set_asking(false);
    {
        let mut settings = ui.ctx.settings.borrow_mut();
        settings.support_answered = true;
        if let Err(e) = settings.save(&ui.ctx.dirs.settings_file()) {
            log::warn!("can't save the settings: {e}");
        }
    }
    ui.window.invoke_focus_shortcuts();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_support_links_match_mobile() {
        assert_eq!(COFFEE_URL, "https://buymeacoffee.com/idct");
        assert_eq!(
            SPONSORS_URL,
            "https://github.com/sponsors/ideaconnect?frequency=one-time"
        );
    }
}
