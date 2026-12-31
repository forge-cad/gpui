use std::{
    ffi::OsStr,
    io,
    net::{SocketAddr, TcpStream},
    os::{fd::AsFd as _, unix::net::UnixStream},
    path::Path,
};

use anyhow::{Context as _, ensure};
use gpui::{GraphicalEnvironment, X11SocketOpener};
use x11rb::{reexports::x11rb_protocol::parse_display::parse_display, xcb_ffi::XCBConnection};

use super::{
    automatic_transport::{AutomaticTransport, resolve_automatic_transport},
    clipboard_endpoint::{ClipboardEndpoint, connect_named, connect_unix},
    tcp_transport::connect_named_tcp,
    unix_endpoint::UnixEndpoint,
    xauthority::LocalAuthority,
};

pub(crate) struct PreparedX11Connection {
    pub(super) connection: XCBConnection,
    pub(super) screen: usize,
    pub(super) clipboard_endpoint: ClipboardEndpoint,
    pub(super) authority: LocalAuthority,
}

impl PreparedX11Connection {
    pub(crate) fn connect(
        environment: &GraphicalEnvironment,
        opener: Option<X11SocketOpener>,
    ) -> anyhow::Result<Self> {
        let display = environment
            .x11_display
            .as_ref()
            .filter(|display| !display.is_empty())
            .context("DISPLAY is not set")?
            .to_str()
            .context("DISPLAY is not valid UTF-8")?;
        connect_window(
            display,
            opener,
            environment.x11_authority_file.as_deref(),
            environment.x11_authority_hostname.as_deref(),
        )
        .with_context(|| format!("failed to connect to X server {display:?}"))
    }
}

pub(super) fn connect_window(
    selector: &str,
    opener: Option<X11SocketOpener>,
    authority: Option<&Path>,
    authority_hostname: Option<&OsStr>,
) -> anyhow::Result<PreparedX11Connection> {
    let Some(opener) = opener else {
        let (connection, screen) = connect_named(selector)?;
        return Ok(PreparedX11Connection {
            connection,
            screen,
            clipboard_endpoint: ClipboardEndpoint::DisplayName(selector.to_owned()),
            authority: LocalAuthority::Process(None),
        });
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
        return attach_unix(
            endpoint.open()?,
            endpoint,
            display,
            screen,
            authority,
            authority_hostname,
        );
    }

    let stream = if parsed.protocol.is_none() && parsed.host.is_empty() {
        match resolve_automatic_transport(display, opener, None)? {
            AutomaticTransport::Unix(endpoint, stream) => {
                return attach_unix(
                    stream,
                    endpoint,
                    display,
                    screen,
                    authority,
                    authority_hostname,
                );
            }
            AutomaticTransport::Tcp(stream) => stream,
        }
    } else {
        connect_named_tcp(&parsed, None)?
    };
    let address = stream.peer_addr()?;
    drop(stream);
    let endpoint = ClipboardEndpoint::Tcp {
        address,
        display,
        screen,
    };
    let authority = LocalAuthority::Process(None);
    let (connection, screen) = endpoint.connect(&authority)?;
    ensure!(
        tcp_peer(&connection)? == address,
        "X11 connected to a different TCP peer"
    );
    Ok(PreparedX11Connection {
        connection,
        screen,
        clipboard_endpoint: endpoint,
        authority,
    })
}

fn tcp_peer(connection: &XCBConnection) -> io::Result<SocketAddr> {
    TcpStream::from(connection.as_fd().try_clone_to_owned()?).peer_addr()
}

fn attach_unix(
    stream: UnixStream,
    endpoint: UnixEndpoint,
    display: u16,
    screen: usize,
    authority_path: Option<&Path>,
    authority_hostname: Option<&OsStr>,
) -> anyhow::Result<PreparedX11Connection> {
    let (authority, effective_hostname) =
        LocalAuthority::resolve(display, authority_path, authority_hostname)
            .context("failed to read the selected X11 authority file")?;
    let connection = connect_unix(stream, display, screen, &authority)?;
    Ok(PreparedX11Connection {
        connection,
        screen,
        clipboard_endpoint: ClipboardEndpoint::Unix {
            endpoint,
            display,
            screen,
            authority_path: authority_path.map(Path::to_path_buf),
            authority_hostname: effective_hostname,
        },
        authority,
    })
}
