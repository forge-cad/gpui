use anyhow::{Context as _, ensure};
use uuid::Uuid;
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, PropMode, Window},
    wrapper::ConnectionExt as _,
    xcb_ffi::XCBConnection,
};

/// Proves that connections opened separately during attachment reach the same X server.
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
        let root = connection
            .setup()
            .roots
            .get(screen)
            .context("no X11 screen found")?
            .root;
        ensure!(
            root == self.root,
            "the clipboard connection uses a different X11 screen"
        );
        let marker = connection
            .get_property(false, self.window, self.atom, AtomEnum::STRING, 0, 4)?
            .reply()
            .context("could not verify the X11 clipboard connection")?;
        ensure!(
            marker.format == 8
                && marker.value.as_slice() == self.token.as_bytes()
                && marker.bytes_after == 0,
            "the clipboard connection uses a different X11 server"
        );
        Ok(())
    }
}
