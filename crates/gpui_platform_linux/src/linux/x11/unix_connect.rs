use std::{
    io,
    os::{
        fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
        linux::net::SocketAddrExt as _,
        unix::{
            ffi::OsStrExt as _,
            net::{SocketAddr, UnixStream},
        },
    },
    thread,
    time::{Duration, Instant},
};

use super::tcp_transport::remaining_probe_time;

/// Connects to a Linux filesystem or abstract X11 socket within the probe deadline.
pub fn connect_x11_unix_before(address: &SocketAddr, deadline: Instant) -> io::Result<UnixStream> {
    // SAFETY: Zeroed storage is valid for this C struct. Set the family before use.
    let mut raw: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    raw.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let (name, start) = if let Some(path) = address.as_pathname() {
        (path.as_os_str().as_bytes(), 0)
    } else if let Some(name) = address.as_abstract_name() {
        (name, 1)
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unnamed X11 socket",
        ));
    };
    if name.len() >= raw.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "X11 socket name is too long",
        ));
    }
    for (out, byte) in raw.sun_path[start..].iter_mut().zip(name) {
        *out = *byte as libc::c_char;
    }
    // Count the leading NUL for an abstract name or trailing NUL for a pathname.
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len() + 1;

    loop {
        remaining_probe_time(deadline)?;
        // SAFETY: The arguments select a valid nonblocking Unix stream socket.
        let fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: socket returned a new descriptor owned by this function.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: The descriptor is live and the address and length describe initialized storage.
        let result = unsafe {
            libc::connect(
                socket.as_raw_fd(),
                (&raw const raw).cast(),
                length as libc::socklen_t,
            )
        };
        if result == 0 {
            remaining_probe_time(deadline)?;
            let stream = UnixStream::from(socket);
            stream.set_nonblocking(false)?;
            return Ok(stream);
        }
        let error = io::Error::last_os_error();
        drop(socket);
        match error.kind() {
            // Linux reports a full Unix listener queue as EAGAIN. Retry the connect;
            // polling this socket for writability cannot wait for room in the queue.
            io::ErrorKind::WouldBlock => {
                thread::sleep(remaining_probe_time(deadline)?.min(Duration::from_millis(10)));
            }
            io::ErrorKind::Interrupted => {}
            _ => return Err(error),
        }
    }
}
