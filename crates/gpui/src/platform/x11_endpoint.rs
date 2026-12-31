use super::X11Transport;

/// The endpoint verified for a numbered X11 display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X11Endpoint {
    /// A filesystem socket whose identity is tracked by the supplied opener.
    Filesystem,
    /// The kernel identity of the Linux abstract listener.
    Abstract([u32; 2]),
    /// The numeric peer of the TCP connection.
    Tcp(std::net::SocketAddr),
}

impl X11Endpoint {
    /// Returns the kind of transport used by this endpoint.
    pub fn transport(self) -> X11Transport {
        match self {
            Self::Filesystem => X11Transport::Filesystem,
            Self::Abstract(_) => X11Transport::Abstract,
            Self::Tcp(peer) => X11Transport::Tcp(peer),
        }
    }
}
