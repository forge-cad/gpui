use std::{
    ffi::{CStr, CString},
    io,
    net::{SocketAddr, SocketAddrV4, SocketAddrV6, TcpStream},
    ptr,
    time::{Duration, Instant},
};

use anyhow::{Context as _, ensure};
use x11rb::reexports::x11rb_protocol::parse_display::{
    ParsedDisplay, parse_display_with_file_exists_callback,
};

/// Probes the TCP peer a named or explicitly TCP X11 selector would use now.
/// The probe drops the stream before starting X11 setup or authentication.
pub fn probe_named_x11_peer(selector: &str) -> anyhow::Result<SocketAddr> {
    let parsed = parse_display_with_file_exists_callback(selector, |_| false)?;
    Ok(connect_named_tcp(&parsed, None)?.peer_addr()?)
}

pub(super) fn connect_named_tcp(
    parsed: &ParsedDisplay,
    deadline: Option<Instant>,
) -> anyhow::Result<TcpStream> {
    let family = match parsed.protocol.as_deref() {
        None if !parsed.host.is_empty() => libc::AF_UNSPEC,
        Some("tcp") => libc::AF_UNSPEC,
        Some("inet") => libc::AF_INET,
        Some("inet6") => libc::AF_INET6,
        _ => anyhow::bail!("expected a named TCP X11 display selector"),
    };
    ensure!(
        parsed.host != "unix",
        "expected a named TCP X11 display selector"
    );

    // libxcb treats bracketed hosts as numeric IPv6 and otherwise uses the OS address order.
    let host = &parsed.host;
    if let Some(literal) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        ensure!(
            family != libc::AF_INET,
            "an inet/ X11 selector requires an IPv4 address"
        );
        let literal = CString::new(literal)?;
        return connect_tcp(
            &literal,
            parsed.display,
            libc::AF_INET6,
            libc::AI_NUMERICHOST,
            deadline,
        );
    }
    let host = if host.is_empty() {
        c"localhost".to_owned()
    } else {
        CString::new(host.as_str())?
    };
    connect_tcp(&host, parsed.display, family, 0, deadline)
}

pub(super) fn connect_tcp(
    host: &CStr,
    display: u16,
    family: libc::c_int,
    flags: libc::c_int,
    deadline: Option<Instant>,
) -> anyhow::Result<TcpStream> {
    let port = display
        .checked_add(6000)
        .context("X11 display has no TCP port")?;
    if let Some(deadline) = deadline {
        remaining_probe_time(deadline)?;
    }
    let addresses = tcp_addresses(host, port, family, flags)?;
    match deadline {
        Some(deadline) => connect_before(&addresses, deadline),
        None => TcpStream::connect(addresses.as_slice()),
    }
    .with_context(|| format!("connect to X11 port {port} on {}", host.to_string_lossy()))
}

fn connect_before(addresses: &[SocketAddr], deadline: Instant) -> io::Result<TcpStream> {
    let mut last_error = io::Error::new(io::ErrorKind::AddrNotAvailable, "no X11 addresses");
    for address in addresses {
        match TcpStream::connect_timeout(address, remaining_probe_time(deadline)?) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

pub(super) fn remaining_probe_time(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "X11 probe deadline expired"))
}

fn tcp_addresses(
    host: &CStr,
    port: u16,
    family: libc::c_int,
    flags: libc::c_int,
) -> anyhow::Result<Vec<SocketAddr>> {
    // SAFETY: The zeroed fields of addrinfo are valid null pointers or integer zeroes.
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = family;
    hints.ai_socktype = libc::SOCK_STREAM;
    hints.ai_flags = flags | libc::AI_NUMERICSERV;
    let service = CString::new(port.to_string())?;
    let mut addresses = ptr::null_mut();
    // SAFETY: The strings are NUL-terminated and the hints and result are valid for the call.
    let error =
        unsafe { libc::getaddrinfo(host.as_ptr(), service.as_ptr(), &hints, &mut addresses) };
    if error == libc::EAI_SYSTEM {
        return Err(io::Error::last_os_error())
            .with_context(|| format!("resolve X11 host {}", host.to_string_lossy()));
    }
    if error != 0 {
        // SAFETY: gai_strerror returns a static NUL-terminated string for an error code.
        let message = unsafe { CStr::from_ptr(libc::gai_strerror(error)) };
        anyhow::bail!(
            "could not resolve X11 host {}: {}",
            host.to_string_lossy(),
            message.to_string_lossy()
        );
    }

    let mut result = Vec::new();
    let mut current = addresses;
    // SAFETY: getaddrinfo returned an owned list. Each address has the type and size
    // described by its entry. The list is freed once, after all addresses have been copied.
    unsafe {
        while let Some(entry) = current.as_ref() {
            if !entry.ai_addr.is_null() {
                match entry.ai_family {
                    libc::AF_INET
                        if entry.ai_addrlen as usize >= size_of::<libc::sockaddr_in>() =>
                    {
                        let address = &*entry.ai_addr.cast::<libc::sockaddr_in>();
                        result.push(
                            SocketAddrV4::new(
                                address.sin_addr.s_addr.to_ne_bytes().into(),
                                u16::from_be(address.sin_port),
                            )
                            .into(),
                        );
                    }
                    libc::AF_INET6
                        if entry.ai_addrlen as usize >= size_of::<libc::sockaddr_in6>() =>
                    {
                        let address = &*entry.ai_addr.cast::<libc::sockaddr_in6>();
                        result.push(
                            SocketAddrV6::new(
                                address.sin6_addr.s6_addr.into(),
                                u16::from_be(address.sin6_port),
                                u32::from_be(address.sin6_flowinfo),
                                address.sin6_scope_id,
                            )
                            .into(),
                        );
                    }
                    _ => {}
                }
            }
            current = entry.ai_next;
        }
        libc::freeaddrinfo(addresses);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::{
        io::Read as _,
        net::{Ipv4Addr, Ipv6Addr, TcpListener},
        time::Duration,
    };

    use super::probe_named_x11_peer;

    #[test]
    fn named_tcp_probe_opens_and_closes_a_stream_without_sending_data() -> anyhow::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let display = address.port().checked_sub(6000).unwrap();
        for selector in [
            format!("127.0.0.1:{display}.1"),
            format!("tcp/localhost:{display}"),
            format!("inet/:{display}"),
        ] {
            assert_eq!(probe_named_x11_peer(&selector)?, address);
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(1)))?;
            assert_eq!(stream.read(&mut [0])?, 0);
        }
        assert!(probe_named_x11_peer(&format!("inet6/127.0.0.1:{display}")).is_err());
        Ok(())
    }

    #[test]
    fn named_tcp_probe_accepts_bracketed_ipv6() -> anyhow::Result<()> {
        let listener = match TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) {
            Ok(listener) => listener,
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EAFNOSUPPORT | libc::EADDRNOTAVAIL | libc::EPROTONOSUPPORT)
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        let address = listener.local_addr()?;
        let display = address.port().checked_sub(6000).unwrap();
        assert_eq!(
            probe_named_x11_peer(&format!("inet6/[::1]:{display}"))?,
            address
        );
        assert!(probe_named_x11_peer(&format!("inet/[::1]:{display}")).is_err());
        Ok(())
    }

    #[test]
    fn named_tcp_probe_rejects_other_transports_and_port_overflow() {
        for selector in [
            ":0",
            "unix/:0",
            "udp/localhost:0",
            "127.0.0.1:65535",
            "/tmp/X0",
        ] {
            assert!(probe_named_x11_peer(selector).is_err(), "{selector}");
        }
    }
}
