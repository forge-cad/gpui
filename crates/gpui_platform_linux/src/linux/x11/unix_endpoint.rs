use std::{io, os::unix::net::UnixStream, sync::Arc};
#[cfg(target_os = "linux")]
use std::{os::linux::net::SocketAddrExt as _, os::unix::net::SocketAddr as UnixAddr};

use gpui::X11SocketOpener;

pub(super) enum UnixEndpoint {
    Filesystem(X11SocketOpener),
    #[cfg(target_os = "linux")]
    Abstract(UnixAddr),
}

impl UnixEndpoint {
    pub(super) fn open(&self) -> io::Result<UnixStream> {
        match self {
            Self::Filesystem(open) => open(),
            #[cfg(target_os = "linux")]
            Self::Abstract(address) => UnixStream::connect_addr(address),
        }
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
