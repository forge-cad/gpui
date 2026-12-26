#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::connect_pinned_display_socket;
pub use linux::{
    current_platform, current_platform_without_wayland_inheritance, linux_platform,
    linux_platform_without_wayland_inheritance,
};
