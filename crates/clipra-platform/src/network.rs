//! The network state the model downloads need (spec section 18): whether the connection is
//! metered, so the app asks before downloading on one. Mobile waits for Wi-Fi instead.
//!
//! Linux asks the network monitor portal first (it works inside the Flatpak sandbox), then
//! NetworkManager on the system bus. Other systems return `None` for now.

/// Whether the connection is metered (mobile data, a hotspot, or a connection the user marked
/// metered); `None` when the system cannot tell. It asks the system over its message bus and
/// may take a moment, so call it off the UI thread.
pub fn network_is_metered() -> Option<bool> {
    imp::is_metered()
}

/// NetworkManager's `NMMetered` as a yes or no: `GUESS_YES` counts as metered, as it does in
/// GLib's network monitor; 0 (unknown) and values NetworkManager may add later tell nothing.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn network_manager_metered(value: u32) -> Option<bool> {
    match value {
        1 | 3 => Some(true),
        2 | 4 => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::blocking::connection::Builder;
    use zbus::zvariant::OwnedValue;

    /// A bus that does not answer in this long counts as "can't tell".
    const TIMEOUT: Duration = Duration::from_secs(2);

    pub fn is_metered() -> Option<bool> {
        portal()
            .map_err(|e| log::debug!("network monitor portal: {e}"))
            .ok()
            .or_else(|| {
                network_manager()
                    .map_err(|e| log::debug!("NetworkManager: {e}"))
                    .ok()
                    .flatten()
            })
    }

    fn connect(builder: zbus::Result<Builder<'static>>) -> zbus::Result<Connection> {
        builder?.method_timeout(TIMEOUT).build()
    }

    /// `org.freedesktop.portal.NetworkMonitor.GetMetered` (portal version 2 and later).
    fn portal() -> zbus::Result<bool> {
        let bus = connect(Builder::session())?;
        let reply = bus.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.NetworkMonitor"),
            "GetMetered",
            &(),
        )?;
        reply.body().deserialize::<bool>()
    }

    /// NetworkManager's `Metered` property.
    fn network_manager() -> zbus::Result<Option<bool>> {
        let bus = connect(Builder::system())?;
        let reply = bus.call_method(
            Some("org.freedesktop.NetworkManager"),
            "/org/freedesktop/NetworkManager",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.NetworkManager", "Metered"),
        )?;
        let value: OwnedValue = reply.body().deserialize()?;
        let metered = u32::try_from(value)?;
        Ok(super::network_manager_metered(metered))
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    /// Windows: `INetworkCostManager` will answer here; until then the app does not ask.
    pub fn is_metered() -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_manager_guesses_count() {
        assert_eq!(None, network_manager_metered(0));
        assert_eq!(Some(true), network_manager_metered(1));
        assert_eq!(Some(false), network_manager_metered(2));
        assert_eq!(Some(true), network_manager_metered(3));
        assert_eq!(Some(false), network_manager_metered(4));
        assert_eq!(None, network_manager_metered(5));
    }

    /// The real bus, whatever it says: the call returns instead of hanging or panicking.
    #[test]
    fn asking_the_system_returns() {
        let metered = network_is_metered();
        eprintln!("metered: {metered:?}");
    }
}
