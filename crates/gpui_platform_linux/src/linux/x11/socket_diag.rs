use std::{
    io,
    os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
    time::{Duration, Instant},
};

// Linux UAPI from sock_diag.h and unix_diag.h.
const SOCK_DIAG_BY_FAMILY: u16 = 20;
const TCP_LISTEN: u8 = 10;
const UDIAG_SHOW_NAME: u32 = 1;
const UNIX_DIAG_NAME: u16 = 0;
const HEADER_LEN: usize = 16;
const SEQUENCE: u32 = 1;

pub(super) fn listener_cookie(
    name: &[u8],
    probe_deadline: Option<Instant>,
) -> io::Result<Option<[u32; 2]>> {
    // SAFETY: The address family and protocol select the kernel's socket diagnostic endpoint.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_SOCK_DIAG,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: socket returned a new descriptor owned by this function.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: A zeroed sockaddr_nl has a valid unicast port and group.
    let mut kernel: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    kernel.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    let address_len = size_of::<libc::sockaddr_nl>() as libc::socklen_t;

    let mut request = [0u8; HEADER_LEN + 24];
    let request_len = request.len() as u32;
    request[..4].copy_from_slice(&request_len.to_ne_bytes());
    request[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    request[6..8].copy_from_slice(&((libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16).to_ne_bytes());
    request[8..12].copy_from_slice(&SEQUENCE.to_ne_bytes());
    request[16] = libc::AF_UNIX as u8;
    request[20..24].copy_from_slice(&(1u32 << TCP_LISTEN).to_ne_bytes());
    request[28..32].copy_from_slice(&UDIAG_SHOW_NAME.to_ne_bytes());
    // SAFETY: The request and kernel address are initialized buffers of the given lengths.
    let written = unsafe {
        libc::sendto(
            socket.as_raw_fd(),
            request.as_ptr().cast(),
            request.len(),
            libc::MSG_DONTWAIT,
            (&raw const kernel).cast(),
            address_len,
        )
    };
    if written < 0 {
        return Err(io::Error::last_os_error());
    }
    if written as usize != request.len() {
        return Err(invalid_reply());
    }

    let mut buffer = vec![0u8; 64 * 1024];
    let mut cookie = None;
    let limit = Instant::now() + Duration::from_secs(1);
    let deadline = probe_deadline.map_or(limit, |deadline| deadline.min(limit));
    loop {
        let mut messages = receive(&socket, &mut buffer, deadline)?;
        while !messages.is_empty() {
            let length = u32_at(messages, 0)? as usize;
            let message = next_record(&mut messages, HEADER_LEN, length)?;
            let flags = i32::from(u16_at(message, 6)?);
            if u32_at(message, 8)? != SEQUENCE || flags & libc::NLM_F_DUMP_INTR != 0 {
                return Err(invalid_reply());
            }
            let payload = &message[HEADER_LEN..];
            match i32::from(u16_at(message, 4)?) {
                libc::NLMSG_DONE => {
                    if !payload.is_empty() {
                        check_status(payload)?;
                    }
                    return Ok(cookie);
                }
                libc::NLMSG_ERROR => check_status(payload)?,
                kind if kind == i32::from(SOCK_DIAG_BY_FAMILY) => {
                    if let Some(found) = parse_listener(payload, name)?
                        && cookie.replace(found).is_some()
                    {
                        return Err(invalid_reply());
                    }
                }
                _ => return Err(invalid_reply()),
            }
        }
    }
}

fn receive<'a>(socket: &OwnedFd, buffer: &'a mut [u8], deadline: Instant) -> io::Result<&'a [u8]> {
    let mut fd = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let timeout = remaining.as_millis().max(1) as libc::c_int;
        // SAFETY: fd is one initialized, writable pollfd for the live socket.
        let ready = unsafe { libc::poll(&raw mut fd, 1, timeout) };
        if ready == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }

        // SAFETY: recvfrom writes the sender's address into this initialized sockaddr.
        let mut sender: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        let mut sender_len = size_of::<libc::sockaddr_nl>() as libc::socklen_t;
        // SAFETY: The buffer and address storage are writable for the supplied lengths.
        let received = unsafe {
            libc::recvfrom(
                socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                libc::MSG_DONTWAIT | libc::MSG_TRUNC,
                (&raw mut sender).cast(),
                &raw mut sender_len,
            )
        };
        if received < 0 {
            let error = io::Error::last_os_error();
            if matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
            ) {
                continue;
            }
            return Err(error);
        }
        if sender_len as usize != size_of::<libc::sockaddr_nl>()
            || sender.nl_family != libc::AF_NETLINK as libc::sa_family_t
            || sender.nl_pid != 0
            || sender.nl_groups != 0
            || received == 0
            || received as usize > buffer.len()
        {
            return Err(invalid_reply());
        }
        return Ok(&buffer[..received as usize]);
    }
}

fn parse_listener(payload: &[u8], name: &[u8]) -> io::Result<Option<[u32; 2]>> {
    const DIAG_MESSAGE_LEN: usize = 16;
    if payload.len() < DIAG_MESSAGE_LEN {
        return Err(invalid_reply());
    }
    if payload[0] != libc::AF_UNIX as u8
        || payload[1] != libc::SOCK_STREAM as u8
        || payload[2] != TCP_LISTEN
    {
        return Ok(None);
    }
    let mut attributes = &payload[DIAG_MESSAGE_LEN..];
    while !attributes.is_empty() {
        let length = usize::from(u16_at(attributes, 0)?);
        let attribute = next_record(&mut attributes, 4, length)?;
        if u16_at(attribute, 2)? == UNIX_DIAG_NAME
            && attribute[4..].strip_prefix(&[0]) == Some(name)
        {
            return Ok(Some([u32_at(payload, 8)?, u32_at(payload, 12)?]));
        }
    }
    Ok(None)
}

fn next_record<'a>(remaining: &mut &'a [u8], header: usize, length: usize) -> io::Result<&'a [u8]> {
    if length < header || length > remaining.len() {
        return Err(invalid_reply());
    }
    let record = &remaining[..length];
    *remaining = remaining
        .get(length.next_multiple_of(4)..)
        .ok_or_else(invalid_reply)?;
    Ok(record)
}

fn check_status(payload: &[u8]) -> io::Result<()> {
    let code = u32_at(payload, 0)? as i32;
    match code {
        0 => Ok(()),
        i32::MIN..0 => Err(io::Error::from_raw_os_error(code.saturating_neg())),
        _ => Err(invalid_reply()),
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> io::Result<u16> {
    Ok(u16::from_ne_bytes(
        bytes
            .get(offset..offset + 2)
            .ok_or_else(invalid_reply)?
            .try_into()
            .unwrap(),
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> io::Result<u32> {
    Ok(u32::from_ne_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or_else(invalid_reply)?
            .try_into()
            .unwrap(),
    ))
}

fn invalid_reply() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Unix socket diagnostic reply",
    )
}
