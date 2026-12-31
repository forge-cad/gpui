#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

#[cfg(all(feature = "x11", target_os = "linux"))]
pub use self::linux::{connect_x11_unix_before, x11_abstract_socket_available};
#[cfg(feature = "x11")]
pub use self::linux::{
    probe_automatic_x11_endpoint, probe_automatic_x11_transport, probe_named_x11_peer,
    probe_x11_relaunch_endpoint,
};
pub use linux::{current_platform, linux_platform};
