use std::{
    ffi::{CStr, CString, OsStr, c_char, c_int, c_void},
    fs::{self, File},
    os::{
        fd::IntoRawFd as _,
        unix::{
            fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    ptr,
    sync::Arc,
};

use anyhow::{Context as _, ensure};
use x11rb::{connection::Connection as _, xcb_ffi::XCBConnection};

#[cfg(target_os = "freebsd")]
use std::{
    io,
    mem::{MaybeUninit, offset_of, size_of},
    os::{fd::AsFd, unix::ffi::OsStrExt as _},
};

use super::xauthority::local_authority;
#[cfg(target_os = "linux")]
use crate::connect_pinned_display_socket;

const X11_SOCKET_DIRECTORY: &str = "/tmp/.X11-unix";

/// The connection settings shared by the window and every clipboard connection.
/// Pathname endpoints keep the display number resolved at attachment for later Xauthority lookups.
pub(super) enum X11Endpoint {
    Named(CString),
    #[cfg(target_os = "freebsd")]
    CheckedNamed {
        selector: CString,
        socket: X11SocketIdentity,
    },
    #[cfg(target_os = "freebsd")]
    CheckedPath {
        socket: X11SocketIdentity,
        screen: usize,
        numbered_display: Option<u32>,
    },
    #[cfg(target_os = "linux")]
    Pinned {
        socket: Arc<File>,
        screen: usize,
        numbered_display: Option<u32>,
    },
}

pub(super) struct ConnectedX11Endpoint {
    pub(super) connection: XCBConnection,
    pub(super) screen: usize,
    pub(super) clipboard: X11Endpoint,
    pub(super) filesystem_socket: Option<X11SocketIdentity>,
}

#[cfg_attr(target_os = "freebsd", derive(Clone))]
pub(super) struct X11SocketIdentity {
    path: PathBuf,
    pin: Arc<File>,
}

impl X11SocketIdentity {
    pub(super) fn is_current(&self) -> bool {
        socket_matches_path(&self.pin, &self.path)
    }

    #[cfg(target_os = "freebsd")]
    fn check_current(&self) -> anyhow::Result<()> {
        ensure!(self.is_current(), "the X11 socket changed");
        Ok(())
    }

    #[cfg(target_os = "freebsd")]
    fn check_connection(&self, connection: &impl AsFd) -> anyhow::Result<()> {
        self.check_current()?;
        let peer = socket2::SockRef::from(connection)
            .peer_addr()
            .context("could not inspect the X11 connection")?;
        let pathname = peer
            .as_pathname()
            .context("the X11 connection does not use a filesystem socket")?;
        let absolute_path;
        let pathname = if pathname.is_absolute() {
            pathname
        } else {
            absolute_path = peer_working_directory(connection)
                .context("could not resolve the relative X11 peer address")?
                .join(pathname);
            &absolute_path
        };
        ensure!(
            socket_matches_path(&self.pin, pathname),
            "the X11 connection does not use the inspected filesystem socket"
        );
        self.check_current()
    }

    #[cfg(target_os = "linux")]
    fn attach(
        self,
        probe: XCBConnection,
        screen: usize,
        display: u32,
    ) -> anyhow::Result<ConnectedX11Endpoint> {
        // A filesystem peer's address can name a path that changed during the probe.
        ensure!(
            self.is_current(),
            "the numbered X11 socket changed during attachment"
        );
        let clipboard = X11Endpoint::Pinned {
            socket: self.pin.clone(),
            screen,
            numbered_display: Some(display),
        };
        let (connection, screen) = clipboard.connect()?;
        ensure!(
            self.is_current(),
            "the numbered X11 socket changed during attachment"
        );
        // The server can reset or exit when its last client disconnects.
        drop(probe);
        Ok(ConnectedX11Endpoint {
            connection,
            screen,
            clipboard,
            filesystem_socket: Some(self),
        })
    }
}

#[cfg(target_os = "freebsd")]
fn peer_working_directory(connection: &impl AsFd) -> anyhow::Result<PathBuf> {
    use std::os::fd::AsRawFd as _;

    let mut credentials = MaybeUninit::<libc::xucred>::zeroed();
    let mut length = size_of::<libc::xucred>().try_into()?;
    // SAFETY: The descriptor stays open and the length describes writable xucred storage.
    let result = unsafe {
        libc::getsockopt(
            connection.as_fd().as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERCRED,
            credentials.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error()).context("could not read X11 peer credentials");
    }
    ensure!(
        length as usize == size_of::<libc::xucred>(),
        "unexpected X11 peer credentials size"
    );
    // SAFETY: getsockopt succeeded and returned the full xucred structure.
    let credentials = unsafe { credentials.assume_init() };
    ensure!(
        credentials.cr_version == libc::XUCRED_VERSION,
        "unexpected X11 peer credentials version"
    );
    // SAFETY: FreeBSD fills the PID member of this union for LOCAL_PEERCRED.
    let pid = unsafe { credentials.cr_pid__c_anonymous_union.cr_pid };
    ensure!(pid > 0, "the X11 peer has no process ID");

    let mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_CWD, pid];
    let mut record = [0u8; size_of::<libc::kinfo_file>()];
    let mut length = record.len();
    // SAFETY: The MIB is initialized and the read-only query writes at most length bytes.
    let result = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            mib.len() as libc::c_uint,
            record.as_mut_ptr().cast(),
            &mut length,
            ptr::null(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error()).context("could not read the X11 peer directory");
    }
    let bytes = record
        .get(offset_of!(libc::kinfo_file, kf_path)..length)
        .context("invalid X11 peer directory record")?;
    let path = Path::new(OsStr::from_bytes(
        CStr::from_bytes_until_nul(bytes)?.to_bytes(),
    ));
    ensure!(path.is_absolute(), "the X11 peer directory is unavailable");
    Ok(path.to_owned())
}

impl X11Endpoint {
    pub(super) fn new(
        selector: &OsStr,
        #[cfg(target_os = "linux")] socket: Option<(Arc<File>, u32)>,
        #[cfg(target_os = "freebsd")] socket: Option<(PathBuf, Arc<File>, u32)>,
    ) -> anyhow::Result<Self> {
        Self::new_in(selector, socket, Path::new(X11_SOCKET_DIRECTORY))
    }

    fn new_in(
        selector: &OsStr,
        #[cfg(target_os = "linux")] pinned_socket: Option<(Arc<File>, u32)>,
        #[cfg(target_os = "freebsd")] inspected_socket: Option<(PathBuf, Arc<File>, u32)>,
        socket_directory: &Path,
    ) -> anyhow::Result<Self> {
        #[cfg(target_os = "linux")]
        if let Some((socket, screen)) = pinned_socket {
            return Ok(Self::Pinned {
                numbered_display: numbered_local_socket(&socket, socket_directory),
                socket,
                screen: screen.try_into()?,
            });
        }
        #[cfg(target_os = "freebsd")]
        if let Some((path, pin, screen)) = inspected_socket {
            return Ok(Self::CheckedPath {
                numbered_display: numbered_local_socket(&pin, socket_directory),
                socket: X11SocketIdentity { path, pin },
                screen: screen.try_into()?,
            });
        }
        let selector = selector.to_str().context("DISPLAY is not valid UTF-8")?;
        let selector = CString::new(selector).context("X display name contains a NUL byte")?;
        Ok(Self::Named(selector))
    }

    pub(super) fn connect(&self) -> anyhow::Result<(XCBConnection, usize)> {
        match self {
            Self::Named(selector) => Ok(XCBConnection::connect(Some(selector))?),
            #[cfg(target_os = "freebsd")]
            Self::CheckedNamed { selector, socket } => {
                socket.check_current()?;
                let (connection, screen) = XCBConnection::connect(Some(selector))?;
                socket.check_connection(&connection)?;
                Ok((connection, screen))
            }
            #[cfg(target_os = "freebsd")]
            Self::CheckedPath {
                socket,
                screen,
                numbered_display,
            } => {
                socket.check_current()?;
                let stream = UnixStream::connect(&socket.path)
                    .context("could not connect to the inspected X11 socket")?;
                socket.check_connection(&stream)?;
                let (connection, screen) = connect_pinned(stream, *screen, *numbered_display)?;
                socket.check_connection(&connection)?;
                Ok((connection, screen))
            }
            #[cfg(target_os = "linux")]
            Self::Pinned {
                socket,
                screen,
                numbered_display,
            } => {
                let stream = connect_pinned_display_socket(socket)
                    .context("could not connect to the pinned X11 socket")?;
                connect_pinned(stream, *screen, *numbered_display)
            }
        }
    }

    pub(super) fn connect_for_attachment(self) -> anyhow::Result<ConnectedX11Endpoint> {
        let candidate = if let Self::Named(selector) = &self {
            numbered_display(selector).map(|display| {
                let path = Path::new(X11_SOCKET_DIRECTORY).join(format!("X{display}"));
                let pin = fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_PATH)
                    .open(&path);
                (display, path, pin)
            })
        } else {
            None
        };
        let (connection, screen) = self.connect()?;
        if let Some((display, path, pin)) = candidate
            && socket2::SockRef::from(&connection)
                .peer_addr()
                .context("could not inspect the numbered X11 connection")?
                .as_pathname()
                .is_some()
        {
            let pin =
                Arc::new(pin.context("could not pin the numbered X11 socket before connecting")?);
            let socket = X11SocketIdentity { path, pin };
            #[cfg(target_os = "linux")]
            return socket.attach(connection, screen, display);
            #[cfg(target_os = "freebsd")]
            {
                let _ = display;
                let Self::Named(selector) = self else {
                    unreachable!("only named X11 endpoints have a numbered socket candidate");
                };
                socket.check_connection(&connection)?;
                return Ok(ConnectedX11Endpoint {
                    connection,
                    screen,
                    clipboard: Self::CheckedNamed {
                        selector,
                        socket: socket.clone(),
                    },
                    filesystem_socket: Some(socket),
                });
            }
        }
        #[cfg(target_os = "freebsd")]
        let filesystem_socket = match &self {
            Self::CheckedNamed { socket, .. } | Self::CheckedPath { socket, .. } => {
                Some(socket.clone())
            }
            Self::Named(_) => None,
        };
        #[cfg(target_os = "linux")]
        let filesystem_socket = None;
        Ok(ConnectedX11Endpoint {
            connection,
            screen,
            clipboard: self,
            filesystem_socket,
        })
    }

    pub(super) fn can_share_clipboard(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Named(_), Self::Named(_)) => true,
            #[cfg(target_os = "freebsd")]
            (
                Self::CheckedNamed { selector, socket },
                Self::CheckedNamed {
                    selector: other_selector,
                    socket: other_socket,
                },
            ) => selector == other_selector && Arc::ptr_eq(&socket.pin, &other_socket.pin),
            #[cfg(target_os = "freebsd")]
            (
                Self::CheckedPath {
                    socket,
                    screen,
                    numbered_display,
                },
                Self::CheckedPath {
                    socket: other_socket,
                    screen: other_screen,
                    numbered_display: other_numbered_display,
                },
            ) => {
                Arc::ptr_eq(&socket.pin, &other_socket.pin)
                    && screen == other_screen
                    && numbered_display == other_numbered_display
            }
            #[cfg(target_os = "linux")]
            (
                Self::Pinned {
                    socket,
                    screen,
                    numbered_display,
                },
                Self::Pinned {
                    socket: other_socket,
                    screen: other_screen,
                    numbered_display: other_numbered_display,
                },
            ) => {
                Arc::ptr_eq(socket, other_socket)
                    && screen == other_screen
                    && numbered_display == other_numbered_display
            }
            _ => false,
        }
    }
}

fn numbered_display(selector: &CStr) -> Option<u32> {
    let bytes = selector.to_bytes();
    if bytes.is_empty() || bytes.starts_with(b"/") || bytes.starts_with(b"unix:") {
        return None;
    }

    // The selector supplies a candidate only. The connected peer determines the transport.
    let mut host = ptr::null_mut();
    let mut display = 0;
    // SAFETY: The selector is NUL-terminated. The output pointers are writable, and XCB permits
    // a null screen output. On success, the caller owns the malloc-allocated host string.
    unsafe {
        if xcb_parse_display(selector.as_ptr(), &mut host, &mut display, ptr::null_mut()) == 0 {
            return None;
        }
        libc::free(host.cast());
    }
    display.try_into().ok()
}

fn numbered_local_socket(socket: &File, directory: &Path) -> Option<u32> {
    let pinned = socket.metadata().ok()?;
    let mut matched_display = None;
    // Follow numbered entries even when their targets use a different filename or directory.
    for entry in directory.read_dir().ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let display = if let Some(digits) = name.to_str().and_then(|name| name.strip_prefix('X'))
            && let Ok(display) = digits.parse::<u32>()
            && digits == display.to_string()
            && metadata_matches_path(&pinned, &entry.path())
        {
            display
        } else {
            continue;
        };
        if matched_display.replace(display).is_some() {
            return None;
        }
    }
    matched_display
}

fn socket_matches_path(socket: &File, path: &Path) -> bool {
    socket
        .metadata()
        .is_ok_and(|pinned| metadata_matches_path(&pinned, path))
}

fn metadata_matches_path(pinned: &fs::Metadata, path: &Path) -> bool {
    pinned.file_type().is_socket()
        && fs::metadata(path)
            .is_ok_and(|current| pinned.dev() == current.dev() && pinned.ino() == current.ino())
}

fn connect_pinned(
    stream: UnixStream,
    screen: usize,
    display: Option<u32>,
) -> anyhow::Result<(XCBConnection, usize)> {
    let credentials = display.and_then(local_authority);
    let mut auth = match &credentials {
        Some((name, data)) => Some(XcbAuthInfo {
            namelen: name.to_bytes().len().try_into()?,
            name: name.as_ptr(),
            datalen: data.len().try_into()?,
            data: data.as_ptr().cast(),
        }),
        None => None,
    };
    let auth = auth.as_mut().map_or(ptr::null_mut(), ptr::from_mut);
    // SAFETY: XCB takes ownership of the connected descriptor even on failure.
    // The optional length-delimited credentials remain valid until XCB returns.
    let connection = unsafe { xcb_connect_to_fd(stream.into_raw_fd(), auth) };
    // SAFETY: XCB always returns a connection pointer, including on failure.
    let error = unsafe { xcb_connection_has_error(connection) };
    if error != 0 {
        // SAFETY: The connection has not been transferred to a Rust wrapper.
        unsafe { xcb_disconnect(connection) };
    }
    ensure!(error == 0, "XCB connection failed (code {error})");
    // SAFETY: The connection completed setup successfully. The wrapper takes ownership.
    let connection = unsafe { XCBConnection::from_raw_xcb_connection(connection, true) }?;
    ensure!(
        screen < connection.setup().roots.len(),
        "X11 screen {screen} does not exist"
    );
    Ok((connection, screen))
}

#[repr(C)]
struct XcbAuthInfo {
    namelen: c_int,
    name: *const c_char,
    datalen: c_int,
    data: *const c_char,
}

#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect_to_fd(fd: c_int, auth: *mut XcbAuthInfo) -> *mut c_void;
    fn xcb_connection_has_error(connection: *mut c_void) -> c_int;
    fn xcb_disconnect(connection: *mut c_void);
    fn xcb_parse_display(
        name: *const c_char,
        host: *mut *mut c_char,
        display: *mut c_int,
        screen: *mut c_int,
    ) -> c_int;
}

#[cfg(test)]
#[test]
fn display_number_covers_libxcb_numbered_selectors() {
    for (selector, number) in [
        (c":0", Some(0)),
        (c"unix/:1", Some(1)),
        (c"unix/localhost:2.1", Some(2)),
        (c"unix/[::1]:3.2", Some(3)),
        (c"unix/localhost:70000", Some(70_000)),
        (c"tcp/localhost:4.1", Some(4)),
        (c"/tmp/x11:5", None),
        (c"unix:/tmp/x11:6", None),
        (c"unix/localhost:7.invalid", None),
        (c"", None),
    ] {
        assert_eq!(numbered_display(selector), number, "{selector:?}");
    }
}

#[cfg(all(test, target_os = "freebsd"))]
mod freebsd_tests {
    use std::{
        fs, io,
        os::unix::{
            fs::symlink,
            net::{UnixListener, UnixStream},
        },
        path::Path,
        sync::{Arc, mpsc},
        thread,
        time::{Duration, Instant},
    };

    use smol::process::{Command, Stdio};

    use super::{X11Endpoint, X11SocketIdentity, pin_socket};

    #[test]
    fn relative_peer_address_uses_the_listeners_working_directory() -> anyhow::Result<()> {
        const CHILD: &str = "FORGE_TEST_RELATIVE_X11_PEER";
        const SOCKET: &str = "x11";
        if std::env::var_os(CHILD).is_some() {
            let _listener = UnixListener::bind(SOCKET)?;
            io::copy(&mut io::stdin().lock(), &mut io::sink())?;
            return Ok(());
        }

        let scratch = tempfile::tempdir_in("/tmp")?;
        let original = scratch.path().join("original");
        let other = scratch.path().join("other");
        fs::create_dir(&original)?;
        fs::create_dir(&other)?;
        let executable = std::env::current_exe()?;
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::relative_peer_address_uses_the_listeners_working_directory");
        let start = |directory: &Path| {
            Command::new(&executable)
                .args(["--exact", &test])
                .env(CHILD, "1")
                .current_dir(directory)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
        };

        let mut original_child = start(&original)?;
        let mut other_child = start(&other)?;
        let result = (|| {
            let connect = |directory: &Path| {
                let start = Instant::now();
                loop {
                    match UnixStream::connect(directory.join(SOCKET)) {
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                            ) && start.elapsed() < Duration::from_secs(5) =>
                        {
                            thread::sleep(Duration::from_millis(10));
                        }
                        result => return result,
                    }
                }
            };
            let expected = connect(&original)?;
            let unexpected = connect(&other)?;
            assert_eq!(expected.peer_addr()?.as_pathname(), Some(Path::new(SOCKET)));
            assert_eq!(
                unexpected.peer_addr()?.as_pathname(),
                Some(Path::new(SOCKET))
            );
            let path = original.join(SOCKET);
            let socket = X11SocketIdentity {
                pin: Arc::new(pin_socket(&path)?),
                path,
            };
            socket.check_connection(&expected)?;
            let error = socket.check_connection(&unexpected).unwrap_err();
            assert_eq!(
                error.to_string(),
                "the X11 connection does not use the inspected filesystem socket"
            );
            Ok(())
        })();
        drop(original_child.stdin.take());
        drop(other_child.stdin.take());
        assert!(smol::block_on(original_child.status())?.success());
        assert!(smol::block_on(other_child.status())?.success());
        result
    }

    #[test]
    fn checked_clipboard_connection_rejects_a_retargeted_socket() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let original = scratch.path().join("original");
        let replacement = scratch.path().join("replacement");
        let alias = scratch.path().join("display");
        let _original_server = UnixListener::bind(&original)?;
        let replacement_server = UnixListener::bind(&replacement)?;
        replacement_server.set_nonblocking(true)?;
        symlink(&original, &alias)?;

        let pin = Arc::new(pin_socket(&alias)?);
        let endpoint = X11Endpoint::new(alias.as_os_str(), Some((alias.clone(), pin, 0)))?;
        fs::remove_file(&alias)?;
        symlink(&replacement, &alias)?;

        let (finished, reading) = mpsc::channel::<()>();
        let observer = thread::spawn(move || {
            loop {
                match replacement_server.accept() {
                    Ok(_) => return Ok(true),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
                if reading.recv_timeout(Duration::from_millis(10))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    return Ok(false);
                }
            }
        });
        let result = endpoint.connect();
        drop(finished);
        assert!(!observer.join().expect("the socket fixture completed")?);
        let error = result.err().expect("the clipboard connection must fail");
        assert_eq!(error.to_string(), "the X11 socket changed");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        io::{self, Read, Write as _},
        os::unix::{ffi::OsStrExt as _, fs::symlink, net::UnixListener},
        path::Path,
        sync::Arc,
        thread,
        time::Duration,
    };

    #[cfg(target_os = "linux")]
    use std::{net::TcpListener, os::unix::net::UnixStream};

    use smol::process::Command;
    use x11rb::{
        connection::Connection as _,
        protocol::xproto::{Screen, Setup},
        x11_utils::Serialize as _,
    };

    use super::{X11Endpoint, pin_socket};
    #[cfg(target_os = "linux")]
    use super::{X11SocketIdentity, connect_pinned};

    #[cfg(target_os = "linux")]
    #[test]
    fn numbered_tcp_attachment_does_not_require_a_filesystem_socket() -> anyhow::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let display = listener.local_addr()?.port().checked_sub(6000).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            read_setup_request(&mut stream)?;
            stream.write_all(&setup_response(100))?;
            Ok::<_, io::Error>(stream)
        });
        let selector = format!("tcp/127.0.0.1:{display}.1");
        let attached = X11Endpoint::new(selector.as_ref(), None)?.connect_for_attachment()?;
        assert_eq!(attached.screen, 1);
        assert_eq!(attached.connection.setup().roots[attached.screen].root, 101);
        assert!(attached.filesystem_socket.is_none());
        assert!(matches!(attached.clipboard, X11Endpoint::Named(_)));
        server.join().expect("the TCP X11 fixture completed")?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn numbered_attachment_uses_the_same_pin_for_window_and_clipboard() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let first_path = scratch.path().join("first");
        let second_path = scratch.path().join("second");
        let numbered_path = scratch.path().join("X7");
        let first = serve_x11_setup(UnixListener::bind(&first_path)?, 100, 2, false);
        let second = serve_x11_setup(UnixListener::bind(&second_path)?, 200, 1, false);
        symlink(&first_path, &numbered_path)?;
        let pin = Arc::new(pin_socket(&numbered_path)?);

        fs::remove_file(&numbered_path)?;
        symlink(&second_path, &numbered_path)?;
        let (probe, screen) = connect_pinned(UnixStream::connect(&numbered_path)?, 1, None)?;
        assert_eq!(probe.setup().roots[screen].root, 201);
        fs::remove_file(&numbered_path)?;
        symlink(&first_path, &numbered_path)?;

        let numbered = X11SocketIdentity {
            path: numbered_path,
            pin,
        };
        let attached = numbered.attach(probe, screen, 7)?;
        let (clipboard, clipboard_screen) = attached.clipboard.connect()?;
        assert_eq!(attached.screen, 1);
        assert_eq!(clipboard_screen, 1);
        assert_eq!(attached.connection.setup().roots[attached.screen].root, 101);
        assert_eq!(clipboard.setup().roots[clipboard_screen].root, 101);
        assert!(attached.filesystem_socket.unwrap().is_current());

        first.join().expect("the pinned X11 fixture completed")?;
        second.join().expect("the X11 probe fixture completed")?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn numbered_attachment_keeps_the_probe_connected_during_setup() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let path = scratch.path().join("X7");
        let server = serve_x11_setup(UnixListener::bind(&path)?, 100, 2, true);
        let pin = Arc::new(pin_socket(&path)?);
        let (probe, screen) = connect_pinned(UnixStream::connect(&path)?, 1, None)?;

        let attached = X11SocketIdentity { path, pin }.attach(probe, screen, 7)?;
        assert_eq!(attached.connection.setup().roots[attached.screen].root, 101);
        server.join().expect("the X11 fixture completed")?;
        Ok(())
    }

    #[test]
    fn pathname_clipboard_keeps_display_number_and_refreshes_auth() -> anyhow::Result<()> {
        const TEST_DIRECTORY: &str = "FORGE_TEST_X11_AUTHORITY_DIRECTORY";
        let Some(directory) = env::var_os(TEST_DIRECTORY) else {
            let scratch = tempfile::tempdir_in("/tmp")?;
            let (_, module) = module_path!().split_once("::").unwrap();
            let test =
                format!("{module}::pathname_clipboard_keeps_display_number_and_refreshes_auth");
            let output = smol::block_on(
                Command::new(env::current_exe()?)
                    .args(["--exact", &test])
                    .env(TEST_DIRECTORY, scratch.path())
                    .env("XAUTHORITY", scratch.path().join("authority"))
                    .output(),
            )?;
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return Ok(());
        };

        let directory = Path::new(&directory);
        let path = directory.join("display");
        let numbered = directory.join("X7");
        let listener = UnixListener::bind(&path)?;
        symlink(&path, &numbered)?;
        write_test_authority(&directory.join("authority"), b"first-cookie")?;

        let server = thread::spawn(move || -> io::Result<_> {
            let mut connections = Vec::new();
            for cookie in [b"first-cookie", b"fresh-cookie"] {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let (name, data) = read_setup_request(&mut stream)?;
                assert_eq!(name, b"MIT-MAGIC-COOKIE-1");
                assert_eq!(data.as_slice(), cookie);
                stream.write_all(&setup_response(100))?;
                connections.push(stream);
            }
            Ok(connections)
        });

        let pin = Arc::new(pin_socket(&path)?);
        #[cfg(target_os = "linux")]
        let socket = (pin, 1);
        #[cfg(target_os = "freebsd")]
        let socket = (path.clone(), pin, 1);
        let attached = X11Endpoint::new_in(path.as_os_str(), Some(socket), directory)?
            .connect_for_attachment()?;
        fs::remove_file(&numbered)?;
        write_test_authority(&directory.join("authority"), b"fresh-cookie")?;
        let (clipboard, screen) = attached.clipboard.connect()?;

        assert_eq!(screen, attached.screen);
        assert_eq!(clipboard.setup().roots[screen].root, 101);
        server
            .join()
            .expect("the X11 authority fixture completed")?;
        Ok(())
    }

    fn write_test_authority(path: &Path, cookie: &[u8]) -> io::Result<()> {
        let host = gethostname::gethostname();
        let mut entry = 256u16.to_be_bytes().to_vec();
        for field in [host.as_bytes(), b"7", b"MIT-MAGIC-COOKIE-1", cookie] {
            entry.extend(u16::try_from(field.len()).unwrap().to_be_bytes());
            entry.extend_from_slice(field);
        }
        fs::write(path, entry)
    }

    #[cfg(target_os = "linux")]
    fn serve_x11_setup(
        listener: UnixListener,
        root: u32,
        connections: usize,
        require_probe: bool,
    ) -> thread::JoinHandle<io::Result<Vec<UnixStream>>> {
        thread::spawn(move || {
            let response = setup_response(root);
            let mut connected: Vec<UnixStream> = Vec::with_capacity(connections);
            for _ in 0..connections {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                read_setup_request(&mut stream)?;
                if require_probe && let Some(probe) = connected.first_mut() {
                    probe.set_nonblocking(true)?;
                    if !matches!(probe.read(&mut [0]), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
                    {
                        return Err(io::Error::other("the probe disconnected before setup"));
                    }
                }
                stream.write_all(&response)?;
                connected.push(stream);
            }
            Ok(connected)
        })
    }

    fn setup_response(root: u32) -> Vec<u8> {
        let mut setup = Setup {
            status: 1,
            protocol_major_version: 11,
            resource_id_base: 1 << 20,
            resource_id_mask: (1 << 20) - 1,
            maximum_request_length: u16::MAX,
            roots: vec![
                Screen {
                    root,
                    ..Screen::default()
                },
                Screen {
                    root: root + 1,
                    ..Screen::default()
                },
            ],
            ..Setup::default()
        };
        setup.length = ((setup.serialize().len() - 8) / 4).try_into().unwrap();
        setup.serialize()
    }

    fn read_setup_request(stream: &mut impl Read) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let mut header = [0; 12];
        stream.read_exact(&mut header)?;
        let name_len = usize::from(u16::from_ne_bytes([header[6], header[7]]));
        let data_len = usize::from(u16::from_ne_bytes([header[8], header[9]]));
        let mut credentials = vec![0; name_len.next_multiple_of(4) + data_len.next_multiple_of(4)];
        stream.read_exact(&mut credentials)?;
        let data_offset = name_len.next_multiple_of(4);
        Ok((
            credentials[..name_len].to_vec(),
            credentials[data_offset..data_offset + data_len].to_vec(),
        ))
    }
}

#[cfg(test)]
mod authority_tests {
    use std::{
        fs, io,
        os::unix::{fs::symlink, net::UnixListener},
    };

    use super::{numbered_local_socket, pin_socket};

    #[test]
    fn pathname_credentials_follow_the_unique_numbered_socket_inode() -> io::Result<()> {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let standard = scratch.path().join(".X11-unix");
        let actual = scratch.path().join("sockets");
        fs::create_dir(&actual)?;
        symlink(&actual, &standard)?;
        let socket = scratch.path().join("renamed");
        let _listener = UnixListener::bind(&socket)?;
        symlink(&socket, standard.join("X7"))?;
        let alias = scratch.path().join("alias");
        symlink(&socket, &alias)?;

        let unrelated = scratch.path().join("X0");
        let _unrelated_listener = UnixListener::bind(&unrelated)?;
        let unrelated = pin_socket(&unrelated)?;
        let numbered_alias = pin_socket(&alias)?;
        assert_eq!(numbered_local_socket(&numbered_alias, &standard), Some(7));
        assert_eq!(numbered_local_socket(&unrelated, &standard), None);

        symlink(&socket, standard.join("X07"))?;
        assert_eq!(numbered_local_socket(&numbered_alias, &standard), Some(7));
        symlink(&socket, standard.join("X8"))?;
        assert_eq!(numbered_local_socket(&numbered_alias, &standard), None);
        fs::remove_file(standard.join("X8"))?;

        fs::rename(&socket, scratch.path().join("retired"))?;
        let _replacement = UnixListener::bind(&socket)?;
        assert_eq!(numbered_local_socket(&numbered_alias, &standard), None);
        assert_eq!(
            numbered_local_socket(&pin_socket(&alias)?, &standard),
            Some(7)
        );
        Ok(())
    }
}

#[cfg(test)]
fn pin_socket(path: &Path) -> std::io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)
}
