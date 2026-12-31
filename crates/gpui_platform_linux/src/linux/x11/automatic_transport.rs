use std::{net::TcpStream, os::unix::net::UnixStream, time::Instant};

use gpui::{X11Endpoint, X11SocketOpener, X11Transport};

use super::{tcp_transport::connect_tcp, unix_endpoint::UnixEndpoint};

pub(super) enum AutomaticTransport {
    Unix(UnixEndpoint, UnixStream),
    Tcp(TcpStream),
}

/// Probes the transport an automatic local X11 selector would use now.
/// The probe opens and drops a stream without starting X11 setup or authentication.
pub fn probe_automatic_x11_transport(
    display: u16,
    opener: X11SocketOpener,
) -> anyhow::Result<X11Transport> {
    probe_automatic_x11_endpoint(display, opener).map(X11Endpoint::transport)
}

/// Probes the verified endpoint an automatic local X11 selector would use now.
/// The probe closes its socket before starting X11 setup or authentication.
pub fn probe_automatic_x11_endpoint(
    display: u16,
    opener: X11SocketOpener,
) -> anyhow::Result<X11Endpoint> {
    Ok(match resolve_automatic_transport(display, opener, None)? {
        AutomaticTransport::Unix(endpoint, _) => endpoint.identity(),
        AutomaticTransport::Tcp(stream) => X11Endpoint::Tcp(stream.peer_addr()?),
    })
}

pub(super) fn resolve_automatic_transport(
    display: u16,
    opener: X11SocketOpener,
    deadline: Option<Instant>,
) -> anyhow::Result<AutomaticTransport> {
    #[cfg(target_os = "linux")]
    if let Some((endpoint, stream)) = UnixEndpoint::try_abstract_for_display(display, deadline)? {
        return Ok(AutomaticTransport::Unix(endpoint, stream));
    }
    let endpoint = UnixEndpoint::Filesystem(opener);
    if let Some(stream) = endpoint.try_open()? {
        return Ok(AutomaticTransport::Unix(endpoint, stream));
    }

    let stream = connect_tcp(
        c"localhost",
        display,
        libc::AF_UNSPEC,
        libc::AI_ADDRCONFIG,
        deadline,
    )?;
    Ok(AutomaticTransport::Tcp(stream))
}
