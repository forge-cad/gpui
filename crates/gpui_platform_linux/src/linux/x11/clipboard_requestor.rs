use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT,
    connection::Connection as _,
    protocol::xproto::{ConnectionExt as _, CreateWindowAux, EventMask, Window, WindowClass},
    xcb_ffi::XCBConnection,
};

/// Gives each conversion a separate window so late replies cannot satisfy another read.
pub(super) struct ClipboardRequestor<'a> {
    pub(super) conn: &'a XCBConnection,
    pub(super) win_id: Window,
}

impl<'a> ClipboardRequestor<'a> {
    pub(super) fn new(conn: &'a XCBConnection, root: Window) -> anyhow::Result<Self> {
        let win_id = create_selection_window(conn, root, EventMask::PROPERTY_CHANGE)?;
        Ok(Self { conn, win_id })
    }
}

impl Drop for ClipboardRequestor<'_> {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.win_id);
        let _ = self.conn.flush();
    }
}

pub(super) fn create_selection_window(
    conn: &XCBConnection,
    root: Window,
    event_mask: EventMask,
) -> anyhow::Result<Window> {
    let win_id = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win_id,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::COPY_FROM_PARENT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new().event_mask(event_mask),
    )?
    .check()?;
    Ok(win_id)
}
