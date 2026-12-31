use std::{
    ffi::{CString, OsString, c_char, c_int, c_void},
    net::SocketAddr,
    os::{fd::IntoRawFd as _, unix::net::UnixStream},
    path::PathBuf,
    ptr,
};

use anyhow::{Context as _, bail, ensure};
use gpui::X11Endpoint;
use x11rb::{connection::Connection as _, xcb_ffi::XCBConnection};

use super::{unix_endpoint::UnixEndpoint, xauthority::LocalAuthority};

pub(super) enum ClipboardEndpoint {
    DisplayName(String),
    Unix {
        endpoint: UnixEndpoint,
        display: u16,
        screen: usize,
        authority_path: Option<PathBuf>,
        /// The fallback hostname that supplied this attachment's credentials.
        authority_hostname: Option<OsString>,
    },
    Tcp {
        address: SocketAddr,
        display: u16,
        screen: usize,
    },
}

impl ClipboardEndpoint {
    pub(super) fn endpoint(&self) -> Option<X11Endpoint> {
        match self {
            Self::DisplayName(_) => None,
            Self::Unix { endpoint, .. } => Some(endpoint.identity()),
            Self::Tcp { address, .. } => Some(X11Endpoint::Tcp(*address)),
        }
    }

    pub(super) fn connect(
        &self,
        authority: &LocalAuthority,
    ) -> anyhow::Result<(XCBConnection, usize)> {
        match self {
            Self::DisplayName(display) => connect_named(display),
            Self::Unix {
                endpoint,
                display,
                screen,
                ..
            } => {
                let (connection, _) = connect_unix(endpoint.open()?, *display, *screen, authority)?;
                Ok((connection, *screen))
            }
            Self::Tcp {
                address,
                display,
                screen,
            } => connect_named(&tcp_display(*address, *display, *screen)),
        }
    }

    pub(super) fn can_share(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::DisplayName(left), Self::DisplayName(right)) => left == right,
            (
                Self::Unix {
                    endpoint: left,
                    display,
                    screen,
                    authority_path,
                    authority_hostname,
                },
                Self::Unix {
                    endpoint: right,
                    display: other_display,
                    screen: other_screen,
                    authority_path: other_authority_path,
                    authority_hostname: other_authority_hostname,
                },
            ) => {
                left.matches(right)
                    && display == other_display
                    && screen == other_screen
                    && authority_path == other_authority_path
                    && authority_hostname == other_authority_hostname
            }
            (
                Self::Tcp {
                    address,
                    display,
                    screen,
                },
                Self::Tcp {
                    address: other_address,
                    display: other_display,
                    screen: other_screen,
                },
            ) => address == other_address && display == other_display && screen == other_screen,
            _ => false,
        }
    }
}

fn tcp_display(address: SocketAddr, display: u16, screen: usize) -> String {
    // A numeric selector keeps libxcb's authentication support and the original TCP peer.
    let endpoint = address.to_string();
    let (host, _) = endpoint
        .rsplit_once(':')
        .expect("SocketAddr includes a port");
    let protocol = if address.is_ipv4() { "inet" } else { "inet6" };
    format!("{protocol}/{host}:{display}.{screen}")
}

pub(super) fn connect_named(selector: &str) -> anyhow::Result<(XCBConnection, usize)> {
    let name = CString::new(selector).context("X display name contains a NUL byte")?;
    Ok(XCBConnection::connect(Some(&name))?)
}

pub(super) fn connect_unix(
    stream: UnixStream,
    display: u16,
    screen: usize,
    authority: &LocalAuthority,
) -> anyhow::Result<(XCBConnection, Option<OsString>)> {
    let selection = authority.for_connection(display);
    let mut auth = if let Some(((name, data), _)) = &selection {
        Some(XcbAuthInfo {
            namelen: name.to_bytes().len().try_into()?,
            name: name.as_ptr(),
            datalen: data.len().try_into()?,
            data: data.as_ptr().cast(),
        })
    } else {
        None
    };
    let auth = auth.as_mut().map_or(ptr::null_mut(), ptr::from_mut);
    // SAFETY: XCB owns the connected descriptor after this call. Auth buffers stay live until it returns.
    let connection = unsafe { xcb_connect_to_fd(stream.into_raw_fd(), auth) };
    // SAFETY: XCB returns a non-null connection pointer even on failure.
    let error = unsafe { xcb_connection_has_error(connection) };
    if error != 0 {
        // SAFETY: Rust has not taken ownership of the XCB connection.
        unsafe { xcb_disconnect(connection) };
        bail!("XCB connection failed (code {error})");
    }
    // SAFETY: XCB finished setup. The wrapper takes sole ownership of the connection.
    let connection = unsafe { XCBConnection::from_raw_xcb_connection(connection, true) }?;
    ensure!(
        screen < connection.setup().roots.len(),
        "X11 screen {screen} does not exist"
    );
    Ok((
        connection,
        selection.and_then(|(_, used_fallback)| used_fallback),
    ))
}

#[repr(C)]
struct XcbAuthInfo {
    namelen: c_int,
    name: *const c_char,
    datalen: c_int,
    data: *const c_char,
}

#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect_to_fd(fd: c_int, auth: *mut XcbAuthInfo) -> *mut c_void;
    fn xcb_connection_has_error(connection: *mut c_void) -> c_int;
    fn xcb_disconnect(connection: *mut c_void);
}
