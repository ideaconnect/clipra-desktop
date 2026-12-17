//! The buttons that open something in another app: a web page or the mail program (the support
//! buttons, "Visit idct.tech", Privacy policy, the release pages with the licenses' source code
//! offer, and "Report a feature/bug"), a saved video ("Open" on the Saved screen) and the file
//! manager ("Show in folder", and "Show in file manager" on Home, in Settings and in the editor's
//! media).
//!
//! The other app is often running already, and on Wayland its window comes to the front only
//! with an activation token the compositor gives the window that was clicked: without one the
//! page opens in a tab behind Clipra, or the folder in a file manager window behind it, and the
//! click seems to do nothing. So a click asks the window for a token, and the link opens when it
//! arrives (`WindowEvent::ActivationTokenDone`). Where there is no token to ask for (Windows,
//! macOS, the tests' backend) the link opens at once.

use std::borrow::Cow;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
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
#[derive(Debug, PartialEq)]
enum Link {
    /// An `https://` page, in the browser.
    Page(String),
    /// A `mailto:` link, in the mail program.
    Mail(String),
    /// A local file, in its default app (a saved video in the player).
    File(PathBuf),
    /// A file or folder to show in the file manager: a folder itself, a file in its folder.
    Folder(PathBuf),
}

/// A link to open now, with the token that brings its app to the front.
#[derive(Debug, PartialEq)]
struct Launch {
    link: Link,
    token: Option<String>,
}

/// Links waiting for their window's activation token, by the request's serial:
/// `AsyncRequestSerial` in the app, an integer in the tests.
struct Waiting<S> {
    links: Vec<(S, Link)>,
}

impl<S: PartialEq> Waiting<S> {
    const fn new() -> Self {
        Self { links: Vec::new() }
    }

    /// `link` now waits for the activation token of `serial`.
    fn wait(&mut self, serial: S, link: Link) {
        self.links.push((serial, link));
    }

    /// The token of `serial` came: the link that waited for it, with that token.
    fn arrived(&mut self, serial: S, token: String) -> Option<Launch> {
        let link = self.take(&serial)?;
        Some(Launch {
            link,
            token: Some(token),
        })
    }

    /// `TOKEN_WAIT` passed: the link still waiting for `serial`, without a token.
    fn timed_out(&mut self, serial: S) -> Option<Launch> {
        let link = self.take(&serial)?;
        Some(Launch { link, token: None })
    }

    /// The link that waits for `serial`, no longer waiting.
    fn take(&mut self, serial: &S) -> Option<Link> {
        let at = self.links.iter().position(|(s, _)| s == serial)?;
        Some(self.links.remove(at).1)
    }
}

thread_local! {
    /// Links waiting for their window's activation token, by the request's serial.
    static WAITING: RefCell<Waiting<AsyncRequestSerial>> = const { RefCell::new(Waiting::new()) };
}

/// Opens an `https://` page in the browser and brings it to the front.
pub fn open_page(ui: &Rc<Ui>, url: &str) {
    open(ui, Link::Page(url.to_owned()));
}

/// Opens a `mailto:` link in the mail program and brings it to the front.
pub fn open_mail(ui: &Rc<Ui>, link: &str) {
    open(ui, Link::Mail(link.to_owned()));
}

/// Opens a local file in its default app and brings it to the front.
pub fn open_file(ui: &Rc<Ui>, path: &Path) {
    open(ui, Link::File(path.to_owned()));
}

/// Shows a file or folder in the file manager and brings it to the front.
pub fn show_in_folder(ui: &Rc<Ui>, path: &Path) {
    open(ui, Link::Folder(path.to_owned()));
}

fn open(ui: &Rc<Ui>, link: Link) {
    let serial = ui
        .window
        .window()
        .with_winit_window(clipra_platform::request_activation_token)
        .flatten();
    let Some(serial) = serial else {
        launch(&Launch { link, token: None });
        return;
    };
    WAITING.with(|w| w.borrow_mut().wait(serial, link));
    slint::Timer::single_shot(TOKEN_WAIT, move || {
        if let Some(job) = WAITING.with(|w| w.borrow_mut().timed_out(serial)) {
            log::debug!("no activation token came, so the link opens without one");
            launch(&job);
        }
    });
}

/// The window's events: a token that arrived opens the link that waits for it.
pub fn window_event(event: &WindowEvent) {
    if let WindowEvent::ActivationTokenDone { serial, token } = event
        && let Some(job) =
            WAITING.with(|w| w.borrow_mut().arrived(*serial, token.clone().into_raw()))
    {
        launch(&job);
    }
}

fn launch(job: &Launch) {
    let token = job.token.as_deref();
    let (opened, what): (_, Cow<str>) = match &job.link {
        Link::Page(url) => (clipra_platform::open_url(url, token), url.into()),
        Link::Mail(link) => (
            clipra_platform::open_mailto(link, token),
            "the mail program".into(),
        ),
        Link::File(path) => (
            clipra_platform::open_file(path, token),
            path.to_string_lossy(),
        ),
        Link::Folder(path) => (
            clipra_platform::show_in_folder(path, token),
            path.to_string_lossy(),
        ),
    };
    if let Err(e) = opened {
        log::warn!("can't open {what}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(name: &str) -> Link {
        Link::Mail(name.to_owned())
    }

    #[test]
    fn l1_a_token_for_a_waiting_link_returns_it_with_the_token() {
        let mut waiting: Waiting<u32> = Waiting::new();
        waiting.wait(1, link("a"));

        assert_eq!(
            waiting.arrived(1, "tok".to_owned()),
            Some(Launch {
                link: link("a"),
                token: Some("tok".to_owned()),
            })
        );
    }

    #[test]
    fn l2_a_link_that_got_its_token_is_not_found_again() {
        let mut waiting: Waiting<u32> = Waiting::new();
        waiting.wait(1, link("a"));
        assert_eq!(
            waiting.arrived(1, "tok".to_owned()),
            Some(Launch {
                link: link("a"),
                token: Some("tok".to_owned()),
            })
        );

        assert_eq!(waiting.timed_out(1), None);
        assert_eq!(waiting.arrived(1, "tok2".to_owned()), None);
    }

    #[test]
    fn l3_a_timed_out_link_opens_without_a_token_and_is_not_found_again() {
        let mut waiting: Waiting<u32> = Waiting::new();
        waiting.wait(1, link("a"));

        assert_eq!(
            waiting.timed_out(1),
            Some(Launch {
                link: link("a"),
                token: None,
            })
        );
        assert_eq!(waiting.arrived(1, "late".to_owned()), None);
    }

    #[test]
    fn l4_each_serial_finds_its_own_link() {
        let mut waiting: Waiting<u32> = Waiting::new();
        waiting.wait(1, link("a"));
        waiting.wait(2, link("b"));
        waiting.wait(3, link("c"));

        assert_eq!(
            waiting.arrived(2, "tok-b".to_owned()),
            Some(Launch {
                link: link("b"),
                token: Some("tok-b".to_owned()),
            })
        );
        assert_eq!(waiting.arrived(4, "tok-x".to_owned()), None);
        assert_eq!(
            waiting.timed_out(1),
            Some(Launch {
                link: link("a"),
                token: None,
            })
        );
        assert_eq!(
            waiting.arrived(3, "tok-c".to_owned()),
            Some(Launch {
                link: link("c"),
                token: Some("tok-c".to_owned()),
            })
        );
    }

    #[test]
    fn l5_a_folder_to_show_waits_for_its_token_like_a_link() {
        let mut waiting: Waiting<u32> = Waiting::new();
        waiting.wait(1, Link::Folder(PathBuf::from("Exports")));

        assert_eq!(
            waiting.arrived(1, "tok".to_owned()),
            Some(Launch {
                link: Link::Folder(PathBuf::from("Exports")),
                token: Some("tok".to_owned()),
            })
        );
    }
}
