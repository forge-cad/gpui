use std::{net::TcpStream, time::Instant};

use anyhow::{Context as _, ensure};
use uuid::Uuid;
use x11rb::{
    connection::Connection,
    errors::ReplyError,
    protocol::{
        ErrorKind,
        xproto::{Atom, AtomEnum, ConnectionExt as _, PropMode, Window},
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    xcb_ffi::XCBConnection,
};

use super::deadline_stream::DeadlineStream;

/// Proves that connections opened separately during attachment reach the same X server.
#[derive(Clone, Copy)]
pub(super) struct ClipboardMarker {
    window: Window,
    root: Window,
    atom: Atom,
    token: Uuid,
}

impl ClipboardMarker {
    pub(super) fn publish(
        owner: &XCBConnection,
        window: Window,
        root: Window,
        atom: Atom,
    ) -> anyhow::Result<Self> {
        let token = Uuid::new_v4();
        owner
            .change_property8(
                PropMode::REPLACE,
                window,
                atom,
                AtomEnum::STRING,
                token.as_bytes(),
            )?
            .check()?;
        Ok(Self {
            window,
            root,
            atom,
            token,
        })
    }

    pub(super) fn verify(&self, connection: &XCBConnection, screen: usize) -> anyhow::Result<()> {
        ensure!(
            self.matches(connection, screen)
                .context("could not verify the X11 clipboard connection")?,
            "the clipboard connection uses a different X11 server"
        );
        Ok(())
    }

    pub(super) fn verify_tcp(
        &self,
        stream: TcpStream,
        screen: usize,
        deadline: Instant,
    ) -> anyhow::Result<bool> {
        let stream = DeadlineStream::new(stream, deadline)?;
        let connection = RustConnection::connect_to_stream(stream, screen)
            .context("could not open a credential-free X11 connection")?;
        self.matches(&connection, screen)
    }

    fn matches(&self, connection: &impl Connection, screen: usize) -> anyhow::Result<bool> {
        let root = connection
            .setup()
            .roots
            .get(screen)
            .context("no X11 screen found")?
            .root;
        if root != self.root {
            return Ok(false);
        }
        let marker = connection
            .get_property(false, self.window, self.atom, AtomEnum::STRING, 0, 4)?
            .reply();
        match marker {
            Ok(marker) => Ok(marker.type_ == u32::from(AtomEnum::STRING)
                && marker.format == 8
                && marker.value.as_slice() == self.token.as_bytes()
                && marker.bytes_after == 0),
            Err(ReplyError::X11Error(error))
                if matches!(error.error_kind, ErrorKind::Atom | ErrorKind::Window) =>
            {
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }
}
