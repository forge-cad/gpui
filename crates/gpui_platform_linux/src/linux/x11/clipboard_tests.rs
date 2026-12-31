#[path = "clipboard_tests/abstract_relay.rs"]
mod abstract_relay;
#[path = "clipboard_tests/socket_redirect.rs"]
mod socket_redirect;

use std::{
    env,
    ffi::OsStr,
    fs,
    net::TcpStream,
    os::{
        linux::net::SocketAddrExt as _,
        unix::{
            ffi::OsStrExt as _,
            net::{SocketAddr, UnixStream},
        },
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
    clipboard_endpoint::ClipboardEndpoint, prepared_x11_connection::connect_window,
    unix_endpoint::UnixEndpoint, xauthority::LocalAuthority, xvfb::Xvfb,
};

use self::{abstract_relay::relay_abstract_socket, socket_redirect::SocketRedirect};

static CLIPBOARD_TEST: Mutex<()> = parking_lot::const_mutex(());

#[test]
#[ignore = "requires Xvfb"]
fn local_window_connects_when_the_selected_authority_is_missing() -> anyhow::Result<()> {
    let _test = CLIPBOARD_TEST.lock();
    let scratch = tempfile::tempdir()?;
    let missing = scratch.path().join("missing-authority");
    let (_server, display) = Xvfb::start("800x600x24")?;
    let socket = socket_path(display);
    let opener: X11SocketOpener = Arc::new(move || UnixStream::connect(&socket));
    let prepared = connect_window(
        &format!("unix/:{display}"),
        Some(opener),
        Some(&missing),
        None,
    )?;
    let screen = &prepared.connection.setup().roots[prepared.screen];
    assert_eq!(screen.width_in_pixels, 800);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb"]
fn local_window_and_clipboard_use_the_selected_authority() -> anyhow::Result<()> {
    run_clipboard_authority_scenario(
        "local_window_and_clipboard_use_the_selected_authority",
        None,
        AuthorityHosts::Aliases,
        |display| format!("unix/:{display}"),
    )
}

#[test]
#[ignore = "requires Xvfb and Linux Unix socket diagnostics"]
fn abstract_window_and_clipboard_use_the_selected_authority() -> anyhow::Result<()> {
    run_clipboard_authority_scenario(
        "abstract_window_and_clipboard_use_the_selected_authority",
        None,
        AuthorityHosts::Aliases,
        |display| format!(":{display}"),
    )
}

#[test]
#[ignore = "requires Xvfb"]
fn empty_inherited_authority_hostname_shares_clipboard() -> anyhow::Result<()> {
    run_clipboard_authority_scenario(
        "empty_inherited_authority_hostname_shares_clipboard",
        Some(""),
        AuthorityHosts::Machine,
        |display| format!("unix/:{display}"),
    )
}

#[test]
#[ignore = "requires Xvfb"]
fn unused_inherited_authority_hostname_shares_clipboard() -> anyhow::Result<()> {
    run_clipboard_authority_scenario(
        "unused_inherited_authority_hostname_shares_clipboard",
        None,
        AuthorityHosts::Machine,
        |display| format!("unix/:{display}"),
    )
}

enum AuthorityHosts {
    Machine,
    Aliases,
}

fn run_clipboard_authority_scenario(
    name: &str,
    inherited_hostname: Option<&str>,
    authority_hosts: AuthorityHosts,
    selector: impl FnOnce(u16) -> String,
) -> anyhow::Result<()> {
    const CASE: &str = "GPUI_TEST_X11_CLIPBOARD_AUTHORITY_CASE";
    if env::var(CASE).as_deref() == Ok(name) {
        return check_local_window_and_clipboard_authority(selector, authority_hosts);
    }

    let test_name = format!("linux::x11::clipboard::tests::{name}");
    let alias = inherited_hostname.map_or_else(
        || {
            format!(
                "{}-gpui-clipboard",
                gethostname::gethostname().to_string_lossy()
            )
        },
        str::to_owned,
    );
    let status = smol::block_on(
        Command::new(env::current_exe()?)
            .args(["--exact", &test_name, "--ignored", "--nocapture"])
            .env(CASE, name)
            .env("XAUTHLOCALHOSTNAME", alias)
            .status(),
    )?;
    assert!(
        status.success(),
        "X11 clipboard scenario {name} exited with {status}"
    );
    Ok(())
}

fn check_local_window_and_clipboard_authority(
    selector: impl FnOnce(u16) -> String,
    authority_hosts: AuthorityHosts,
) -> anyhow::Result<()> {
    let _test = CLIPBOARD_TEST.lock();
    let scratch = tempfile::tempdir()?;
    let authority = scratch.path().join("launcher-authority");
    let server_authority = scratch.path().join("server-authority");
    let saved_authority = scratch.path().join("saved-authority");
    let wrong = scratch.path().join("wrong-authority");
    let mut entry = u16::MAX.to_be_bytes().to_vec(); // FamilyWild
    for field in [&b""[..], &b""[..], b"MIT-MAGIC-COOKIE-1", &[0x61; 16]] {
        entry.extend(u16::try_from(field.len())?.to_be_bytes());
        entry.extend(field);
    }
    fs::write(&server_authority, &entry)?;
    *entry.last_mut().expect("cookie") = 0x62;
    fs::write(&wrong, entry)?;
    let (_server, display) = Xvfb::start_with_args(
        "800x600x24",
        &[
            "-auth",
            server_authority.to_str().unwrap(),
            "-nolisten",
            "tcp",
        ],
    )?;
    let alias = env::var("XAUTHLOCALHOSTNAME")?;
    let other_alias = format!("{alias}-other");
    let number = display.to_string();
    let hostname = gethostname::gethostname();
    let hostnames: &[&[u8]] = match authority_hosts {
        AuthorityHosts::Machine => &[hostname.as_bytes()],
        AuthorityHosts::Aliases => &[alias.as_bytes(), other_alias.as_bytes()],
    };
    let mut entries = Vec::new();
    for &hostname in hostnames {
        entries.extend(256_u16.to_be_bytes()); // FamilyLocal
        for field in [
            hostname,
            number.as_bytes(),
            b"MIT-MAGIC-COOKIE-1",
            &[0x61; 16],
        ] {
            entries.extend(u16::try_from(field.len())?.to_be_bytes());
            entries.extend(field);
        }
    }
    fs::write(&authority, entries)?;
    let socket = socket_path(display);
    let opener: X11SocketOpener = Arc::new(move || UnixStream::connect(&socket));

    let selector = selector(display);
    let cleared_hostname = Some(OsStr::new(""));
    let missing = scratch.path().join("missing-authority");
    let error = connect_window(
        &selector,
        Some(Arc::clone(&opener)),
        Some(&missing),
        cleared_hostname,
    )
    .err()
    .expect("the X server requires an authority cookie");
    assert!(format!("{error:#}").contains("XCB connection failed"));
    assert!(
        connect_window(
            &selector,
            Some(Arc::clone(&opener)),
            Some(&wrong),
            cleared_hostname
        )
        .is_err()
    );
    if matches!(authority_hosts, AuthorityHosts::Aliases) {
        assert!(
            connect_window(
                &selector,
                Some(Arc::clone(&opener)),
                Some(&authority),
                cleared_hostname
            )
            .is_err()
        );
    }
    let attach = |hostname| {
        connect_window(
            &selector,
            Some(Arc::clone(&opener)),
            Some(&authority),
            hostname,
        )
    };
    let matching_hostname = match authority_hosts {
        AuthorityHosts::Machine => cleared_hostname,
        AuthorityHosts::Aliases => Some(OsStr::new(&alias)),
    };
    let window = attach(None)?;
    let equivalent = attach(matching_hostname)?;
    let different = attach(Some(OsStr::new(&other_alias)))?;
    let reader = attach(matching_hostname)?;
    fs::rename(&authority, &saved_authority)?;
    let clipboard = Inner::new(reader.clipboard_endpoint, &reader.authority)?;
    let owner = Clipboard::new(
        window.clipboard_endpoint,
        &window.authority,
        &window.connection,
        window.screen,
    )?;
    let shared = Clipboard::new(
        equivalent.clipboard_endpoint,
        &equivalent.authority,
        &equivalent.connection,
        equivalent.screen,
    )?;
    assert!(Arc::ptr_eq(&owner.inner, &shared.inner));
    let different_clipboard = Clipboard::new(
        different.clipboard_endpoint,
        &different.authority,
        &different.connection,
        different.screen,
    );
    match authority_hosts {
        AuthorityHosts::Machine => {
            assert!(Arc::ptr_eq(&owner.inner, &different_clipboard?.inner));
        }
        AuthorityHosts::Aliases => {
            let error = different_clipboard.err().expect(
                "a different fallback used for authentication must not share the clipboard",
            );
            assert!(
                error
                    .to_string()
                    .contains("already attached to another X11 display")
            );
        }
    }
    shared.set_text(
        "launcher authority".into(),
        ClipboardKind::Clipboard,
        WaitConfig::None,
    )?;
    owner.inner.server.conn.sync()?;
    assert_eq!(
        clipboard
            .read(&[clipboard.atoms.UTF8_STRING], ClipboardKind::Clipboard)?
            .bytes,
        b"launcher authority"
    );
    drop(shared);
    drop(owner);
    wait_for_clipboard_handovers();
    Ok(())
}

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
        let prepared = connect_window(&selector, Some(Arc::clone(&opener)), None, None)?;
        let (window, screen) = (prepared.connection, prepared.screen);
        assert_eq!(window.setup().roots[screen].width_in_pixels, width);

        let clipboard = Inner::new(prepared.clipboard_endpoint, &prepared.authority)?;
        let other = Inner::new(
            ClipboardEndpoint::Unix {
                endpoint: other,
                display,
                screen,
                authority_path: None,
                authority_hostname: None,
            },
            &LocalAuthority::Process(None),
        )?;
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
        let prepared = connect_window(&selector, Some(Arc::clone(&opener)), None, None)?;
        let owner = Clipboard::new(
            prepared.clipboard_endpoint,
            &prepared.authority,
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
    let prepared = connect_window(
        &format!(":{display}"),
        Some(Arc::new(|| panic!("expected the abstract relay"))),
        None,
        None,
    )?;
    let (window, screen) = (prepared.connection, prepared.screen);
    let original_endpoint = prepared
        .clipboard_endpoint
        .endpoint()
        .expect("the numbered display has an endpoint");
    let probe_opener: X11SocketOpener = Arc::new(|| panic!("expected the abstract relay"));
    assert_eq!(
        super::super::probe_automatic_x11_endpoint(display, Arc::clone(&probe_opener))?,
        original_endpoint
    );
    let clipboard = Inner::new(prepared.clipboard_endpoint, &prepared.authority)?;
    clipboard.marker.verify(&window, screen)?;
    let original_path = socket_path(original);
    let owner = Clipboard::new(
        ClipboardEndpoint::Unix {
            endpoint: UnixEndpoint::Filesystem(Arc::new(move || {
                UnixStream::connect(&original_path)
            })),
            display: original,
            screen,
            authority_path: None,
            authority_hostname: None,
        },
        &LocalAuthority::Process(None),
        &window,
        screen,
    )?;

    smol::block_on(relay.cancel());
    let _replacement = relay_abstract_socket(&address, socket_path(replacement))?;
    assert_ne!(
        super::super::probe_automatic_x11_endpoint(display, probe_opener)?,
        original_endpoint
    );
    let replacement = connect_window(
        &format!(":{display}"),
        Some(Arc::new(|| panic!("expected the replacement relay"))),
        None,
        None,
    )?;
    assert_eq!(
        replacement.connection.setup().roots[replacement.screen].width_in_pixels,
        1024
    );
    assert!(
        clipboard
            .marker
            .verify(&replacement.connection, replacement.screen)
            .is_err()
    );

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
        let directory = tempfile::tempdir()?;
        let authority = directory.path().join("missing-authority");
        let window = connect_window(&selector, Some(Arc::clone(&opener)), Some(&authority), None)?;
        let clipboard = Inner::new(window.clipboard_endpoint, &window.authority)?;
        clipboard.marker.verify(&window.connection, window.screen)?;
        let prepared = connect_window(&selector, Some(opener), Some(&authority), None)?;
        let owner = Clipboard::new(
            prepared.clipboard_endpoint,
            &prepared.authority,
            &window.connection,
            window.screen,
        )?;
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
