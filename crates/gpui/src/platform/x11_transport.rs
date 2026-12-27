/// The transport selected when attaching to a numbered X11 display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X11Transport {
    /// A named filesystem socket, opened through the supplied socket opener.
    Filesystem,
    /// A Linux abstract Unix socket for the display number.
    Abstract,
    /// The numeric peer of the TCP connection.
    Tcp(std::net::SocketAddr),
}
