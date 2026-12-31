use std::{net::SocketAddr, time::Instant};

use gpui::{X11Endpoint, X11SocketOpener, X11TcpVerifier};
use x11rb::reexports::x11rb_protocol::parse_display::parse_display_with_file_exists_callback;

use super::{
    automatic_transport::{AutomaticTransport, resolve_automatic_transport},
    tcp_transport::{connect_named_tcp, remaining_probe_time},
};

/// Finds the endpoint reached by an automatic or TCP selector. A TCP endpoint is returned only
/// if its address and server both match the supplied verifier.
/// The filesystem opener must also honor the deadline.
pub fn probe_x11_relaunch_endpoint(
    selector: &str,
    opener: X11SocketOpener,
    expected_tcp: Option<(SocketAddr, &X11TcpVerifier)>,
    deadline: Instant,
) -> anyhow::Result<Option<X11Endpoint>> {
    remaining_probe_time(deadline)?;
    let parsed = parse_display_with_file_exists_callback(selector, |_| false)?;
    let stream = if parsed.protocol.is_none() && parsed.host.is_empty() {
        match resolve_automatic_transport(parsed.display, opener, Some(deadline))? {
            AutomaticTransport::Unix(endpoint, _) => return Ok(Some(endpoint.identity())),
            AutomaticTransport::Tcp(stream) => stream,
        }
    } else {
        connect_named_tcp(&parsed, Some(deadline))?
    };
    let address = stream.peer_addr()?;
    if let Some((expected, verify)) = expected_tcp
        && address == expected
        && verify(stream, usize::from(parsed.screen), deadline)?
    {
        return Ok(Some(X11Endpoint::Tcp(address)));
    }
    Ok(None)
}
