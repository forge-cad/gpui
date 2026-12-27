use std::{
    ffi::{CString, c_char, c_int, c_void},
    io,
    net::{SocketAddr, TcpStream},
    os::{
        fd::{AsFd as _, IntoRawFd as _},
        unix::net::UnixStream,
    },
    ptr,
};

use anyhow::{Context as _, bail, ensure};
use gpui::{X11SocketOpener, X11Transport};
use x11rb::{
    connection::Connection as _, reexports::x11rb_protocol::parse_display::parse_display,
    xcb_ffi::XCBConnection,
};

use super::{
    automatic_transport::{AutomaticTransport, resolve_automatic_transport},
    unix_endpoint::UnixEndpoint,
    xauthority::local_authority,
};

pub(super) enum ClipboardEndpoint {
    DisplayName(String),
    Unix {
        endpoint: UnixEndpoint,
        display: u16,
        screen: usize,
    },
    Tcp {
        address: SocketAddr,
        display: u16,
        screen: usize,
    },
}

impl ClipboardEndpoint {
    pub(super) fn transport(&self) -> Option<X11Transport> {
        match self {
            Self::DisplayName(_) => None,
            Self::Unix { endpoint, .. } => Some(endpoint.transport()),
            Self::Tcp { address, .. } => Some(X11Transport::Tcp(*address)),
        }
    }

    pub(super) fn connect(&self) -> anyhow::Result<(XCBConnection, usize)> {
        match self {
            Self::DisplayName(display) => connect_named(display),
            Self::Unix {
                endpoint,
                display,
                screen,
            } => {
                let connection = connect_unix(endpoint.open()?, *display, *screen)?;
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
                },
                Self::Unix {
                    endpoint: right,
                    display: other_display,
                    screen: other_screen,
                },
            ) => left.matches(right) && display == other_display && screen == other_screen,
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

pub(super) fn connect_window(
    selector: &str,
    opener: Option<X11SocketOpener>,
) -> anyhow::Result<(XCBConnection, usize, ClipboardEndpoint)> {
    let Some(opener) = opener else {
        let (connection, screen) = connect_named(selector)?;
        return Ok((
            connection,
            screen,
            ClipboardEndpoint::DisplayName(selector.to_owned()),
        ));
    };
    ensure!(
        !selector.starts_with('/') && !selector.as_bytes().contains(&0),
        "expected a numbered X11 display selector"
    );
    let selector = selector
        .strip_prefix("unix:")
        .map_or_else(|| selector.to_owned(), |numbers| format!("unix/:{numbers}"));
    let parsed = parse_display(Some(&selector))?;
    let display = parsed.display;
    let screen = usize::from(parsed.screen);

    if parsed.protocol.as_deref() == Some("unix") {
        let endpoint = UnixEndpoint::Filesystem(opener);
        return attach_unix(endpoint.open()?, endpoint, display, screen);
    }

    if parsed.protocol.is_none() && parsed.host.is_empty() {
        return match resolve_automatic_transport(display, opener)? {
            AutomaticTransport::Unix(endpoint, stream) => {
                attach_unix(stream, endpoint, display, screen)
            }
            AutomaticTransport::Tcp(address) => {
                let endpoint = ClipboardEndpoint::Tcp {
                    address,
                    display,
                    screen,
                };
                let (connection, screen) = endpoint.connect()?;
                ensure!(
                    tcp_peer(&connection)? == address,
                    "X11 fallback connected to a different TCP peer"
                );
                Ok((connection, screen, endpoint))
            }
        };
    }
    if !matches!(
        parsed.protocol.as_deref(),
        None | Some("tcp" | "inet" | "inet6")
    ) {
        bail!("unsupported X11 transport in {selector:?}");
    }

    ensure!(
        parsed.host != "unix",
        "expected an explicit Unix X11 selector"
    );
    ensure!(
        display.checked_add(6000).is_some(),
        "X11 display has no TCP port"
    );
    let tcp_selector = if parsed.host.is_empty() {
        let protocol = parsed.protocol.as_deref().unwrap_or("tcp");
        format!("{protocol}/localhost:{display}.{screen}")
    } else {
        selector
    };
    let (connection, screen) = connect_named(&tcp_selector)?;
    let address = tcp_peer(&connection)?;
    Ok((
        connection,
        screen,
        ClipboardEndpoint::Tcp {
            address,
            display,
            screen,
        },
    ))
}

fn tcp_peer(connection: &XCBConnection) -> io::Result<SocketAddr> {
    TcpStream::from(connection.as_fd().try_clone_to_owned()?).peer_addr()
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

fn connect_named(selector: &str) -> anyhow::Result<(XCBConnection, usize)> {
    let name = CString::new(selector).context("X display name contains a NUL byte")?;
    Ok(XCBConnection::connect(Some(&name))?)
}

fn attach_unix(
    stream: UnixStream,
    endpoint: UnixEndpoint,
    display: u16,
    screen: usize,
) -> anyhow::Result<(XCBConnection, usize, ClipboardEndpoint)> {
    let connection = connect_unix(stream, display, screen)?;
    Ok((
        connection,
        screen,
        ClipboardEndpoint::Unix {
            endpoint,
            display,
            screen,
        },
    ))
}

fn connect_unix(stream: UnixStream, display: u16, screen: usize) -> anyhow::Result<XCBConnection> {
    let credentials = local_authority(u32::from(display));
    let mut auth = if let Some((name, data)) = &credentials {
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
    Ok(connection)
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
