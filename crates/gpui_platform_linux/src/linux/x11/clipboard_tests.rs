#[path = "clipboard_tests/socket_redirect.rs"]
mod socket_redirect;
#[path = "clipboard_tests/xvfb.rs"]
mod xvfb;

use std::{
    os::{
        linux::net::SocketAddrExt as _,
        unix::net::{SocketAddr, UnixStream},
    },
    path::PathBuf,
    sync::Arc,
};

use gpui::X11SocketOpener;
use x11rb::{
    connection::Connection as _, protocol::xproto::ConnectionExt as _, wrapper::ConnectionExt as _,
};

use super::{
    Clipboard, ClipboardData, ClipboardKind, Inner, WaitConfig, wait_for_clipboard_handovers,
};
use crate::linux::x11::{
    clipboard_endpoint::{ClipboardEndpoint, connect_window},
    unix_endpoint::UnixEndpoint,
};

use self::{socket_redirect::SocketRedirect, xvfb::Xvfb};

#[test]
#[ignore = "requires Xvfb with Linux abstract sockets"]
fn windows_and_clipboard_use_the_same_transport() -> anyhow::Result<()> {
    let (_abstract_server, display) = Xvfb::start("800x600x24")?;
    let (_filesystem_server, other_display) = Xvfb::start("1024x768x24")?;
    let filesystem_path = socket_path(other_display);
    let _redirect = SocketRedirect::new(socket_path(display), filesystem_path.clone())?;
    let abstract_address =
        SocketAddr::from_abstract_name(socket_path(display).as_os_str().as_encoded_bytes())?;
    let opener: X11SocketOpener = Arc::new(move || UnixStream::connect(&filesystem_path));

    for (selector, width, other) in [
        (
            format!("unix/:{display}"),
            1024,
            UnixEndpoint::Abstract(abstract_address),
        ),
        (
            format!(":{display}"),
            800,
            UnixEndpoint::Filesystem(Arc::clone(&opener)),
        ),
    ] {
        let (window, screen, clipboard) = connect_window(&selector, Some(Arc::clone(&opener)))?;
        assert_eq!(window.setup().roots[screen].width_in_pixels, width);

        let clipboard = Inner::new(clipboard)?;
        let other = Inner::new(ClipboardEndpoint::Unix {
            endpoint: other,
            display,
            screen,
        })?;
        let selection = ClipboardKind::Clipboard;
        clipboard.write(
            vec![ClipboardData {
                bytes: b"selected transport".to_vec(),
                format: clipboard.atoms.UTF8_STRING,
            }],
            selection,
            WaitConfig::None,
        )?;
        clipboard.server.conn.sync()?;
        assert_eq!(
            window
                .get_selection_owner(clipboard.atoms.CLIPBOARD)?
                .reply()?
                .owner,
            clipboard.server.win_id
        );
        assert_eq!(
            other
                .server
                .conn
                .get_selection_owner(other.atoms.CLIPBOARD)?
                .reply()?
                .owner,
            x11rb::NONE
        );

        // A different owner on the chosen server makes the read use a fresh connection.
        let (_, _, owner_endpoint) = connect_window(&selector, Some(Arc::clone(&opener)))?;
        let owner = Clipboard::new(owner_endpoint)?;
        owner.set_text("new owner".into(), selection, WaitConfig::None)?;
        owner.inner.server.conn.sync()?;
        assert_eq!(
            clipboard
                .read(&[clipboard.atoms.UTF8_STRING], selection)?
                .bytes,
            b"new owner"
        );
        drop(owner);
        wait_for_clipboard_handovers();
    }
    Ok(())
}

fn socket_path(display: u16) -> PathBuf {
    PathBuf::from(format!("/tmp/.X11-unix/X{display}"))
}
