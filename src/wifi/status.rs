//! Wi-Fi connection [`Status`]. The value is shared between the Wi-Fi supervisor
//! (writer) and the UI (reader) via an `Arc<Mutex<Status>>` held in the `Model`.

use std::fmt;
use std::net::Ipv4Addr;

/// Wi-Fi connection status, for the UI to display. `Uninitialized` also doubles
/// as the "TCP/IP stack not up yet" signal the HTTP task waits on before binding.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    /// The Wi-Fi stack hasn't been brought up yet (initial state).
    #[default]
    Uninitialized,
    /// Not associated yet, or reconnecting.
    Connecting,
    /// Associated, with the assigned IP.
    Connected(Ipv4Addr),
    /// The configured network isn't reachable.
    Offline,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Status::Uninitialized => f.write_str("starting..."),
            Status::Connecting => f.write_str("connecting..."),
            Status::Connected(ip) => write!(f, "{ip}"),
            Status::Offline => f.write_str("no wifi"),
        }
    }
}
