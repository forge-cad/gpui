#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

#[cfg(feature = "x11")]
pub use self::linux::probe_automatic_x11_transport;
#[cfg(all(feature = "x11", target_os = "linux"))]
pub use self::linux::x11_abstract_socket_available;
pub use linux::{current_platform, linux_platform};
