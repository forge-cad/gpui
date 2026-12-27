use std::{net::SocketAddr, os::unix::net::UnixStream};

use gpui::{X11Endpoint, X11SocketOpener, X11Transport};

use super::{tcp_transport::resolve_tcp_peer, unix_endpoint::UnixEndpoint};

pub(super) enum AutomaticTransport {
    Unix(UnixEndpoint, UnixStream),
    Tcp(SocketAddr),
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
    Ok(match resolve_automatic_transport(display, opener)? {
        AutomaticTransport::Unix(endpoint, _) => endpoint.identity(),
        AutomaticTransport::Tcp(address) => X11Endpoint::Tcp(address),
    })
}

pub(super) fn resolve_automatic_transport(
    display: u16,
    opener: X11SocketOpener,
) -> anyhow::Result<AutomaticTransport> {
    #[cfg(target_os = "linux")]
    if let Some((endpoint, stream)) = UnixEndpoint::try_abstract_for_display(display)? {
        return Ok(AutomaticTransport::Unix(endpoint, stream));
    }
    let endpoint = UnixEndpoint::Filesystem(opener);
    if let Some(stream) = endpoint.try_open()? {
        return Ok(AutomaticTransport::Unix(endpoint, stream));
    }

    let address = resolve_tcp_peer(c"localhost", display, libc::AF_UNSPEC, libc::AI_ADDRCONFIG)?;
    Ok(AutomaticTransport::Tcp(address))
}
