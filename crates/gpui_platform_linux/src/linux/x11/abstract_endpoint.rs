use std::{
    io,
    os::{
        linux::net::SocketAddrExt as _,
        unix::net::{SocketAddr, UnixStream},
    },
};

use super::socket_diag::listener_cookie;

pub(super) struct AbstractEndpoint {
    address: SocketAddr,
    pub(super) cookie: [u32; 2],
}

impl AbstractEndpoint {
    pub(super) fn try_connect(display: u16) -> io::Result<Option<(Self, UnixStream)>> {
        Self::connect_to(abstract_address(display)?)
    }

    fn connect_to(address: SocketAddr) -> io::Result<Option<(Self, UnixStream)>> {
        let name = address
            .as_abstract_name()
            .expect("expected an abstract address");
        let before = listener_cookie(name);
        let Some(stream) = open_abstract(&address)? else {
            return Ok(None);
        };
        // A closed abstract listener cannot reclaim its name with the same kernel cookie.
        // Matching snapshots bracket the connection to the same listener.
        let verify_error = |error| {
            io::Error::other(format!(
                "could not verify the abstract X11 listener: {error}"
            ))
        };
        let after = listener_cookie(name).map_err(verify_error)?;
        let Some(cookie) = before
            .map_err(verify_error)?
            .filter(|cookie| Some(*cookie) == after)
        else {
            return Err(io::Error::other(
                "the abstract X11 listener changed during connection",
            ));
        };
        Ok(Some((Self { address, cookie }, stream)))
    }

    pub(super) fn open(&self) -> io::Result<UnixStream> {
        let Some((endpoint, stream)) = Self::connect_to(self.address.clone())? else {
            return Err(io::ErrorKind::ConnectionRefused.into());
        };
        if endpoint.cookie != self.cookie {
            return Err(io::Error::other("the abstract X11 listener was replaced"));
        }
        Ok(stream)
    }
}

pub(super) fn abstract_address(display: u16) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("/tmp/.X11-unix/X{display}"))
}

pub(super) fn open_abstract(address: &SocketAddr) -> io::Result<Option<UnixStream>> {
    match UnixStream::connect_addr(address) {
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
