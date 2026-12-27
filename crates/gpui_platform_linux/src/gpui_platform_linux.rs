#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

#[cfg(all(feature = "x11", target_os = "linux"))]
pub use self::linux::x11_abstract_socket_available;
pub use linux::{current_platform, linux_platform};
