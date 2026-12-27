use std::{io, net::TcpStream, os::fd::AsRawFd as _, time::Instant};

use x11rb::{
    reexports::x11rb_protocol::RawFdContainer,
    rust_connection::{DefaultStream, PollMode, Stream},
};

use super::tcp_transport::remaining_probe_time;

/// Applies one deadline to the setup handshake and every request on a probe socket.
pub(super) struct DeadlineStream {
    stream: DefaultStream,
    deadline: Instant,
}

impl DeadlineStream {
    pub(super) fn new(stream: TcpStream, deadline: Instant) -> io::Result<Self> {
        let (stream, _) = DefaultStream::from_tcp_stream(stream)?;
        Ok(Self { stream, deadline })
    }
}

impl Stream for DeadlineStream {
    fn poll(&self, mode: PollMode) -> io::Result<()> {
        let mut events = 0;
        if mode.readable() {
            events |= libc::POLLIN;
        }
        if mode.writable() {
            events |= libc::POLLOUT;
        }
        let mut fd = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events,
            revents: 0,
        };
        loop {
            let millis = remaining_probe_time(self.deadline)?.as_millis();
            let timeout = millis.saturating_add(1).min(libc::c_int::MAX as u128) as libc::c_int;
            // SAFETY: fd is one initialized pollfd for the live stream.
            let ready = unsafe { libc::poll(&raw mut fd, 1, timeout) };
            if ready > 0 {
                return Ok(());
            }
            if ready == 0 {
                continue;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn read(&self, buffer: &mut [u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        remaining_probe_time(self.deadline)?;
        self.stream.read(buffer, fds)
    }

    fn write(&self, buffer: &[u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        remaining_probe_time(self.deadline)?;
        self.stream.write(buffer, fds)
    }
}
