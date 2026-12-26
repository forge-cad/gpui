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
#[cfg(target_os = "linux")]
use std::{os::linux::net::SocketAddrExt as _, os::unix::net::SocketAddr as UnixAddr};

use anyhow::{Context as _, bail, ensure};
use gpui::X11SocketOpener;
use x11rb::{
    connection::Connection as _,
    reexports::x11rb_protocol::{parse_display::parse_display, xauth::get_auth},
    rust_connection::{DefaultStream, RustConnection},
    xcb_ffi::XCBConnection,
};

use super::{unix_endpoint::UnixEndpoint, xauthority::local_authority};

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
    pub(super) fn connect(&self) -> anyhow::Result<(RustConnection, usize)> {
        let (stream, screen, auth) = match self {
            Self::DisplayName(display) => return Ok(RustConnection::connect(Some(display))?),
            Self::Unix {
                endpoint,
                display,
                screen,
            } => {
                let (stream, _) = DefaultStream::from_unix_stream(endpoint.open()?)?;
                let auth = local_authority(u32::from(*display))
                    .map(|(name, data)| (name.to_bytes().to_vec(), data));
                (stream, *screen, auth)
            }
            Self::Tcp {
                address,
                display,
                screen,
            } => {
                let (stream, (family, host)) =
                    DefaultStream::from_tcp_stream(TcpStream::connect(address)?)?;
                let auth = get_auth(family, &host, *display).unwrap_or(None);
                (stream, *screen, auth)
            }
        };
        let (name, data) = auth.unwrap_or_default();
        let connection =
            RustConnection::connect_to_stream_with_auth_info(stream, screen, name, data)?;
        Ok((connection, screen))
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
        return connect_unix(endpoint.open()?, endpoint, display, screen);
    }

    let automatic_local = parsed.protocol.is_none() && parsed.host.is_empty();
    if automatic_local {
        #[cfg(target_os = "linux")]
        {
            let address = UnixAddr::from_abstract_name(format!("/tmp/.X11-unix/X{display}"))?;
            let endpoint = UnixEndpoint::Abstract(address);
            if let Some(stream) = try_local(&endpoint)? {
                return connect_unix(stream, endpoint, display, screen);
            }
        }
        let endpoint = UnixEndpoint::Filesystem(opener);
        if let Some(stream) = try_local(&endpoint)? {
            return connect_unix(stream, endpoint, display, screen);
        }
    } else if !matches!(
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
    let address = TcpStream::from(connection.as_fd().try_clone_to_owned()?).peer_addr()?;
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

fn try_local(endpoint: &UnixEndpoint) -> io::Result<Option<UnixStream>> {
    match endpoint.open() {
        Ok(stream) => Ok(Some(stream)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn connect_named(selector: &str) -> anyhow::Result<(XCBConnection, usize)> {
    let name = CString::new(selector).context("X display name contains a NUL byte")?;
    Ok(XCBConnection::connect(Some(&name))?)
}

fn connect_unix(
    stream: UnixStream,
    endpoint: UnixEndpoint,
    display: u16,
    screen: usize,
) -> anyhow::Result<(XCBConnection, usize, ClipboardEndpoint)> {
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
