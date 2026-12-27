use std::{io, os::unix::net::UnixStream, sync::Arc};
#[cfg(target_os = "linux")]
use std::{os::linux::net::SocketAddrExt as _, os::unix::net::SocketAddr as UnixAddr};

use gpui::{X11SocketOpener, X11Transport};

pub(super) enum UnixEndpoint {
    Filesystem(X11SocketOpener),
    #[cfg(target_os = "linux")]
    Abstract(UnixAddr),
}

impl UnixEndpoint {
    pub(super) fn transport(&self) -> X11Transport {
        match self {
            Self::Filesystem(_) => X11Transport::Filesystem,
            #[cfg(target_os = "linux")]
            Self::Abstract(_) => X11Transport::Abstract,
        }
    }

    pub(super) fn open(&self) -> io::Result<UnixStream> {
        match self {
            Self::Filesystem(open) => open(),
            #[cfg(target_os = "linux")]
            Self::Abstract(address) => UnixStream::connect_addr(address),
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
    pub(super) fn abstract_for_display(display: u16) -> io::Result<Self> {
        Ok(Self::Abstract(UnixAddr::from_abstract_name(format!(
            "/tmp/.X11-unix/X{display}"
        ))?))
    }

    pub(super) fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Filesystem(left), Self::Filesystem(right)) => Arc::ptr_eq(left, right),
            #[cfg(target_os = "linux")]
            (Self::Abstract(left), Self::Abstract(right)) => {
                left.as_abstract_name() == right.as_abstract_name()
            }
            #[cfg(target_os = "linux")]
            _ => false,
        }
    }
}

/// Probes the abstract socket an automatic local X11 selector would try first.
/// This only opens a Unix stream. It does not perform X11 setup or authentication.
#[cfg(target_os = "linux")]
pub fn x11_abstract_socket_available(display: u16) -> io::Result<bool> {
    Ok(UnixEndpoint::abstract_for_display(display)?
        .try_open()?
        .is_some())
}
