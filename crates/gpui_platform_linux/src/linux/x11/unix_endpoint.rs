#[cfg(target_os = "linux")]
use std::time::Instant;
use std::{io, os::unix::net::UnixStream, sync::Arc};

use gpui::{X11Endpoint, X11SocketOpener};

#[cfg(target_os = "linux")]
use super::abstract_endpoint::{AbstractEndpoint, abstract_address, open_abstract};

pub(super) enum UnixEndpoint {
    Filesystem(X11SocketOpener),
    #[cfg(target_os = "linux")]
    Abstract(AbstractEndpoint),
}

impl UnixEndpoint {
    pub(super) fn identity(&self) -> X11Endpoint {
        match self {
            Self::Filesystem(_) => X11Endpoint::Filesystem,
            #[cfg(target_os = "linux")]
            Self::Abstract(endpoint) => X11Endpoint::Abstract(endpoint.cookie),
        }
    }

    pub(super) fn open(&self) -> io::Result<UnixStream> {
        match self {
            Self::Filesystem(open) => open(),
            #[cfg(target_os = "linux")]
            Self::Abstract(endpoint) => endpoint.open(),
        }
    }

    pub(super) fn try_open(&self) -> io::Result<Option<UnixStream>> {
        match self.open() {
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

    #[cfg(target_os = "linux")]
    pub(super) fn try_abstract_for_display(
        display: u16,
        deadline: Option<Instant>,
    ) -> io::Result<Option<(Self, UnixStream)>> {
        Ok(AbstractEndpoint::try_connect(display, deadline)?
            .map(|(endpoint, stream)| (Self::Abstract(endpoint), stream)))
    }

    pub(super) fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Filesystem(left), Self::Filesystem(right)) => Arc::ptr_eq(left, right),
            #[cfg(target_os = "linux")]
            (Self::Abstract(left), Self::Abstract(right)) => left.cookie == right.cookie,
            #[cfg(target_os = "linux")]
            _ => false,
        }
    }
}

/// Probes the abstract socket an automatic local X11 selector would try first.
/// This only opens a Unix stream. It does not perform X11 setup or authentication.
#[cfg(target_os = "linux")]
pub fn x11_abstract_socket_available(display: u16) -> io::Result<bool> {
    Ok(open_abstract(&abstract_address(display)?, None)?.is_some())
}
