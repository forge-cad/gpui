use std::{
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd as _,
        unix::{fs::MetadataExt as _, net::UnixStream},
    },
    path::Path,
};

/// Connects through the procfs link for a pinned filesystem socket.
pub fn connect_pinned_display_socket(socket: &File) -> io::Result<UnixStream> {
    connect_through_descriptor_directory(socket, Path::new("/proc/self/fd"))
}

fn connect_through_descriptor_directory(
    socket: &File,
    descriptor_directory: &Path,
) -> io::Result<UnixStream> {
    let descriptor = socket.metadata()?;
    let path = descriptor_directory.join(socket.as_raw_fd().to_string());
    let link = fs::metadata(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "pinned display connections require accessible procfs at /proc/self/fd: {error}"
            ),
        )
    })?;
    if (descriptor.dev(), descriptor.ino()) != (link.dev(), link.ino()) {
        return Err(io::Error::other(
            "the /proc/self/fd link does not refer to the pinned display socket",
        ));
    }
    UnixStream::connect(path)
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{File, OpenOptions},
        io,
        os::unix::{fs::OpenOptionsExt as _, net::UnixListener},
        path::Path,
    };

    use super::{connect_pinned_display_socket, connect_through_descriptor_directory};

    #[test]
    fn missing_descriptor_directory_reports_the_procfs_requirement() -> io::Result<()> {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let path = scratch.path().join("display");
        let _listener = UnixListener::bind(&path)?;
        let pin = pin_socket(&path)?;
        let error = connect_through_descriptor_directory(&pin, &scratch.path().join("missing"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(
            error
                .to_string()
                .contains("require accessible procfs at /proc/self/fd")
        );
        Ok(())
    }

    #[test]
    fn stale_socket_preserves_the_connection_error() -> io::Result<()> {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let path = scratch.path().join("display");
        let listener = UnixListener::bind(&path)?;
        let pin = pin_socket(&path)?;
        drop(listener);

        let error = connect_pinned_display_socket(&pin).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        Ok(())
    }

    fn pin_socket(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(path)
    }
}
