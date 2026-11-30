//! Desktop notifications (spec section 16: "A desktop notification says when it is done"). On
//! Linux, `org.freedesktop.Notifications` on the session bus, or the notification portal when
//! that service can't be reached (a sandbox that only allows the portals). Other systems show
//! nothing yet. Nothing leaves the machine: both are local D-Bus services.

/// The app id, which notification servers use to find the app's name and icon.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
const APP_ID: &str = "tech.idct.Clipra";

/// Shows a notification with `title` and `body`. Blocks while the bus answers, so call it off
/// the UI thread. Best effort: an error only says why nothing was shown.
pub fn notify(title: &str, body: &str) -> std::io::Result<()> {
    imp::notify(title, body)
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::collections::HashMap;

    use zbus::blocking::Connection;
    use zbus::zvariant::Value;

    use super::APP_ID;

    pub fn notify(title: &str, body: &str) -> std::io::Result<()> {
        let bus = Connection::session().map_err(std::io::Error::other)?;
        freedesktop(&bus, title, body).or_else(|first| {
            portal(&bus, title, body)
                .map_err(|e| std::io::Error::other(format!("{first}; the portal: {e}")))
        })
    }

    /// The Desktop Notifications Specification's `Notify`.
    fn freedesktop(bus: &Connection, title: &str, body: &str) -> zbus::Result<()> {
        let hints: HashMap<&str, Value<'_>> =
            HashMap::from([("desktop-entry", Value::from(APP_ID))]);
        bus.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "Clipra",
                0u32,
                APP_ID,
                title,
                body,
                Vec::<&str>::new(),
                hints,
                -1i32,
            ),
        )?;
        Ok(())
    }

    /// The XDG desktop portal's `AddNotification`, for sandboxes without the service above.
    fn portal(bus: &Connection, title: &str, body: &str) -> zbus::Result<()> {
        let notification: HashMap<&str, Value<'_>> =
            HashMap::from([("title", Value::from(title)), ("body", Value::from(body))]);
        bus.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Notification"),
            "AddNotification",
            &("clipra-export", notification),
        )?;
        Ok(())
    }
}

/// Windows and others: no notifications yet (they come with the port).
#[cfg(not(all(unix, not(target_os = "macos"))))]
mod imp {
    pub fn notify(_title: &str, _body: &str) -> std::io::Result<()> {
        Ok(())
    }
}
