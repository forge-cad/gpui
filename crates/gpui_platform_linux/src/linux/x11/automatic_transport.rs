use std::{
    ffi::{CStr, CString},
    io,
    net::{SocketAddr, SocketAddrV4, SocketAddrV6, TcpStream},
    os::unix::net::UnixStream,
    ptr,
};

use anyhow::Context as _;
use gpui::{X11SocketOpener, X11Transport};

use super::unix_endpoint::UnixEndpoint;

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
    Ok(match resolve_automatic_transport(display, opener)? {
        AutomaticTransport::Unix(endpoint, _) => endpoint.transport(),
        AutomaticTransport::Tcp(address) => X11Transport::Tcp(address),
    })
}

pub(super) fn resolve_automatic_transport(
    display: u16,
    opener: X11SocketOpener,
) -> anyhow::Result<AutomaticTransport> {
    #[cfg(target_os = "linux")]
    {
        let endpoint = UnixEndpoint::abstract_for_display(display)?;
        if let Some(stream) = endpoint.try_open()? {
            return Ok(AutomaticTransport::Unix(endpoint, stream));
        }
    }
    let endpoint = UnixEndpoint::Filesystem(opener);
    if let Some(stream) = endpoint.try_open()? {
        return Ok(AutomaticTransport::Unix(endpoint, stream));
    }

    let port = display
        .checked_add(6000)
        .context("X11 display has no TCP port")?;
    let addresses = localhost_addresses(port)?;
    let stream =
        TcpStream::connect(addresses.as_slice()).context("connect to localhost X11 port")?;
    Ok(AutomaticTransport::Tcp(stream.peer_addr()?))
}

fn localhost_addresses(port: u16) -> anyhow::Result<Vec<SocketAddr>> {
    // Use libxcb's address hints and the OS's ordering for an automatic TCP fallback.
    // SAFETY: The zeroed fields of addrinfo are valid null pointers or integer zeroes.
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = libc::AF_UNSPEC;
    hints.ai_socktype = libc::SOCK_STREAM;
    hints.ai_flags = libc::AI_ADDRCONFIG | libc::AI_NUMERICSERV;
    let service = CString::new(port.to_string())?;
    let mut addresses = ptr::null_mut();
    // SAFETY: The strings are NUL-terminated and the hints and result are valid for the call.
    let error = unsafe {
        libc::getaddrinfo(
            c"localhost".as_ptr(),
            service.as_ptr(),
            &hints,
            &mut addresses,
        )
    };
    if error == libc::EAI_SYSTEM {
        return Err(io::Error::last_os_error()).context("resolve localhost X11 port");
    }
    if error != 0 {
        // SAFETY: gai_strerror returns a static NUL-terminated string for an error code.
        let message = unsafe { CStr::from_ptr(libc::gai_strerror(error)) };
        anyhow::bail!(
            "could not resolve localhost X11 port: {}",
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
