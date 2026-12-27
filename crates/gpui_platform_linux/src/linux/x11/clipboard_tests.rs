#[path = "clipboard_tests/abstract_relay.rs"]
mod abstract_relay;
#[path = "clipboard_tests/socket_redirect.rs"]
mod socket_redirect;
#[path = "clipboard_tests/xvfb.rs"]
mod xvfb;

use std::{
    env, fs,
    net::TcpStream,
    os::{
        linux::net::SocketAddrExt as _,
        unix::net::{SocketAddr, UnixStream},
    },
    path::PathBuf,
    sync::Arc,
};

use gpui::X11SocketOpener;
use parking_lot::Mutex;
use smol::process::Command;
use x11rb::{
    connection::Connection as _,
    protocol::xproto::ConnectionExt as _,
    rust_connection::{DefaultStream, RustConnection},
    wrapper::ConnectionExt as _,
};

use super::{
    Clipboard, ClipboardData, ClipboardKind, Inner, WaitConfig, wait_for_clipboard_handovers,
};
use crate::linux::x11::{
    clipboard_endpoint::{ClipboardEndpoint, connect_window},
    unix_endpoint::UnixEndpoint,
};

use self::{abstract_relay::relay_abstract_socket, socket_redirect::SocketRedirect, xvfb::Xvfb};

static CLIPBOARD_TEST: Mutex<()> = parking_lot::const_mutex(());

#[test]
#[ignore = "requires Xvfb with Linux abstract sockets"]
fn windows_and_clipboard_use_the_same_transport() -> anyhow::Result<()> {
    let _test = CLIPBOARD_TEST.lock();
    let (_abstract_server, display) = Xvfb::start("800x600x24")?;
    let (_filesystem_server, other_display) = Xvfb::start("1024x768x24")?;
    let filesystem_path = socket_path(other_display);
    let _redirect = SocketRedirect::new(socket_path(display), filesystem_path.clone())?;
    let (abstract_endpoint, _) = UnixEndpoint::try_abstract_for_display(display, None)?
        .expect("Xvfb started with an abstract listener");
    let opener: X11SocketOpener = Arc::new(move || UnixStream::connect(&filesystem_path));

    for (selector, width, other) in [
        (format!("unix/:{display}"), 1024, abstract_endpoint),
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

        // A different owner on the chosen server makes the read use the reader connection.
        let owner = Clipboard::new(
            connect_window(&selector, Some(Arc::clone(&opener)))?.2,
            &window,
            screen,
        )?;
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

#[test]
#[ignore = "requires Xvfb with Linux abstract sockets"]
fn clipboard_reads_survive_abstract_listener_replacement() -> anyhow::Result<()> {
    let _test = CLIPBOARD_TEST.lock();
    let (_original_server, original) = Xvfb::start("800x600x24")?;
    let (_replacement_server, replacement) = Xvfb::start("1024x768x24")?;
    let display = 30_000;
    let address =
        SocketAddr::from_abstract_name(socket_path(display).as_os_str().as_encoded_bytes())?;
    let relay = relay_abstract_socket(&address, socket_path(original))?;
    let (window, screen, endpoint) = connect_window(
        &format!(":{display}"),
        Some(Arc::new(|| panic!("expected the abstract relay"))),
    )?;
    let original_endpoint = endpoint
        .endpoint()
        .expect("the numbered display has an endpoint");
    let probe_opener: X11SocketOpener = Arc::new(|| panic!("expected the abstract relay"));
    assert_eq!(
        super::super::probe_automatic_x11_endpoint(display, Arc::clone(&probe_opener))?,
        original_endpoint
    );
    let clipboard = Inner::new(endpoint)?;
    clipboard.marker.verify(&window, screen)?;
    let original_path = socket_path(original);
    let owner = Clipboard::new(
        ClipboardEndpoint::Unix {
            endpoint: UnixEndpoint::Filesystem(Arc::new(move || {
                UnixStream::connect(&original_path)
            })),
            display: original,
            screen,
        },
        &window,
        screen,
    )?;

    smol::block_on(relay.cancel());
    let _replacement = relay_abstract_socket(&address, socket_path(replacement))?;
    assert_ne!(
        super::super::probe_automatic_x11_endpoint(display, probe_opener)?,
        original_endpoint
    );
    let (new_window, new_screen, _) = connect_window(
        &format!(":{display}"),
        Some(Arc::new(|| panic!("expected the replacement relay"))),
    )?;
    assert_eq!(new_window.setup().roots[new_screen].width_in_pixels, 1024);
    assert!(clipboard.marker.verify(&new_window, new_screen).is_err());

    for text in ["first original selection", "second original selection"] {
        owner.set_text(text.into(), ClipboardKind::Clipboard, WaitConfig::None)?;
        owner.inner.server.conn.sync()?;
        assert_eq!(
            clipboard
                .read(&[clipboard.atoms.UTF8_STRING], ClipboardKind::Clipboard)?
                .bytes,
            text.as_bytes()
        );
    }
    drop(owner);
    wait_for_clipboard_handovers();
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and libxcb with XDM authorization support"]
fn tcp_clipboard_uses_xdm_authorization() -> anyhow::Result<()> {
    const TEST_DISPLAY: &str = "GPUI_TEST_XDM_DISPLAY";
    let _test = CLIPBOARD_TEST.lock();
    if let Ok(display) = env::var(TEST_DISPLAY) {
        let display: u16 = display.parse()?;
        let stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, 6000 + display))?;
        let (stream, _) = DefaultStream::from_tcp_stream(stream)?;
        assert!(RustConnection::connect_to_stream(stream, 0).is_err());

        let selector = format!("inet/127.0.0.1:{display}");
        let opener: X11SocketOpener = Arc::new(|| panic!("expected a TCP connection"));
        let (window, screen, endpoint) = connect_window(&selector, Some(Arc::clone(&opener)))?;
        let clipboard = Inner::new(endpoint)?;
        clipboard.marker.verify(&window, screen)?;
        let (_, _, endpoint) = connect_window(&selector, Some(opener))?;
        let owner = Clipboard::new(endpoint, &window, screen)?;
        owner.set_text(
            "authorized clipboard".into(),
            ClipboardKind::Clipboard,
            WaitConfig::None,
        )?;
        owner.inner.server.conn.sync()?;
        assert_eq!(
            clipboard
                .read(&[clipboard.atoms.UTF8_STRING], ClipboardKind::Clipboard)?
                .bytes,
            b"authorized clipboard"
        );
        drop(owner);
        wait_for_clipboard_handovers();
        return Ok(());
    }

    let scratch = tempfile::tempdir()?;
    let authority = scratch.path().join("Xauthority");
    let mut entry = u16::MAX.to_be_bytes().to_vec(); // FamilyWild
    let xdm = [
        0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    ];
    for field in [&b""[..], &b""[..], b"XDM-AUTHORIZATION-1", &xdm] {
        entry.extend(u16::try_from(field.len())?.to_be_bytes());
        entry.extend(field);
    }
    fs::write(&authority, entry)?;
    let (_server, display) = Xvfb::start_with_args(
        "800x600x24",
        &["-auth", authority.to_str().unwrap(), "-listen", "tcp"],
    )?;
    let status = smol::block_on(
        Command::new(env::current_exe()?)
            .args([
                "--exact",
                "linux::x11::clipboard::tests::tcp_clipboard_uses_xdm_authorization",
                "--ignored",
                "--nocapture",
            ])
            .env(TEST_DISPLAY, display.to_string())
            .env("XAUTHORITY", authority)
            .status(),
    )?;
    assert!(status.success(), "XDM clipboard child exited with {status}");
    Ok(())
}

fn socket_path(display: u16) -> PathBuf {
    PathBuf::from(format!("/tmp/.X11-unix/X{display}"))
}
