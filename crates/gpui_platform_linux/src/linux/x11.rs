#[cfg(target_os = "linux")]
mod abstract_endpoint;
mod automatic_transport;
mod client;
mod clipboard;
mod clipboard_endpoint;
mod clipboard_marker;
mod clipboard_requestor;
mod deadline_stream;
mod display;
mod event;
mod prepared_x11_connection;
mod relaunch_probe;
#[cfg(target_os = "linux")]
mod socket_diag;
mod tcp_transport;
#[cfg(target_os = "linux")]
mod unix_connect;
mod unix_endpoint;
mod window;
#[cfg(all(test, target_os = "linux"))]
mod window_tests;
mod xauthority;
mod xim_handler;
#[cfg(all(test, target_os = "linux"))]
pub(in crate::linux) mod xvfb;

#[cfg(test)]
pub(in crate::linux) use self::xauthority::on_authority_open;

pub use self::automatic_transport::{probe_automatic_x11_endpoint, probe_automatic_x11_transport};
pub(crate) use self::prepared_x11_connection::PreparedX11Connection;
pub use self::relaunch_probe::probe_x11_relaunch_endpoint;
pub use self::tcp_transport::probe_named_x11_peer;
#[cfg(target_os = "linux")]
pub use self::unix_connect::connect_x11_unix_before;
#[cfg(target_os = "linux")]
pub use self::unix_endpoint::x11_abstract_socket_available;
pub(crate) use client::*;
pub(crate) use clipboard::wait_for_clipboard_handovers;
pub(crate) use display::*;
pub(crate) use event::*;
pub(crate) use window::*;
pub(crate) use xim_handler::*;
