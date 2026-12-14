//! The buttons that open a web page or the mail program: the support buttons, "Visit
//! idct.tech", Privacy policy, the release pages (with the licenses' source code offer) and
//! "Report a feature/bug".
//!
//! The page opens in the browser that is already running, and on Wayland its window comes to
//! the front only with an activation token the compositor gives the window that was clicked:
//! without one the page opens in a tab behind Clipra and the click seems to do nothing. So a
//! click asks the window for a token, and the link opens when it arrives
//! (`WindowEvent::ActivationTokenDone`). Where there is no token to ask for (Windows, macOS, the
//! tests' backend) the link opens at once.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::event_loop::AsyncRequestSerial;

use crate::app::Ui;

/// A compositor that has not answered in this long gets no more waiting: the link opens
/// without a token, behind Clipra perhaps, rather than not at all.
const TOKEN_WAIT: Duration = Duration::from_secs(1);

/// What a button opens.
#[derive(Debug)]
enum Link {
    /// An `https://` page, in the browser.
    Page(String),
    /// A `mailto:` link, in the mail program.
    Mail(String),
}

thread_local! {
    /// Links waiting for their window's activation token, by the request's serial.
    static WAITING: RefCell<Vec<(AsyncRequestSerial, Link)>> = const { RefCell::new(Vec::new()) };
}

/// Opens an `https://` page in the browser and brings it to the front.
pub fn open_page(ui: &Rc<Ui>, url: &str) {
    open(ui, Link::Page(url.to_owned()));
}

/// Opens a `mailto:` link in the mail program and brings it to the front.
pub fn open_mail(ui: &Rc<Ui>, link: &str) {
    open(ui, Link::Mail(link.to_owned()));
}

fn open(ui: &Rc<Ui>, link: Link) {
    let serial = ui
        .window
        .window()
        .with_winit_window(clipra_platform::request_activation_token)
        .flatten();
    let Some(serial) = serial else {
        launch(&link, None);
        return;
    };
    WAITING.with(|w| w.borrow_mut().push((serial, link)));
    slint::Timer::single_shot(TOKEN_WAIT, move || {
        if let Some(link) = take(serial) {
            log::debug!("no activation token came, so the link opens without one");
            launch(&link, None);
        }
    });
}

/// The window's events: a token that arrived opens the link that waits for it.
pub fn window_event(event: &WindowEvent) {
    if let WindowEvent::ActivationTokenDone { serial, token } = event
        && let Some(link) = take(*serial)
    {
        launch(&link, Some(&token.clone().into_raw()));
    }
}

/// The link that waits for the token of `serial`, no longer waiting.
fn take(serial: AsyncRequestSerial) -> Option<Link> {
    WAITING.with(|w| {
        let mut waiting = w.borrow_mut();
        let at = waiting.iter().position(|(s, _)| *s == serial)?;
        Some(waiting.remove(at).1)
    })
}

fn launch(link: &Link, token: Option<&str>) {
    let (opened, what) = match link {
        Link::Page(url) => (clipra_platform::open_url(url, token), url.as_str()),
        Link::Mail(link) => (
            clipra_platform::open_mailto(link, token),
            "the mail program",
        ),
    };
    if let Err(e) = opened {
        log::warn!("can't open {what}: {e}");
    }
}
