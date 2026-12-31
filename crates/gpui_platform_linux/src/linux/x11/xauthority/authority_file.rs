use std::{
    fs::OpenOptions,
    io,
    os::{
        fd::{AsRawFd as _, IntoRawFd as _},
        unix::fs::OpenOptionsExt as _,
    },
    path::Path,
    ptr::NonNull,
};

pub(super) struct AuthorityFile(pub(super) NonNull<libc::FILE>);

#[cfg(test)]
type OpenHook = (std::path::PathBuf, Box<dyn FnOnce() + Send>);
#[cfg(test)]
static OPEN_HOOK: parking_lot::Mutex<Option<OpenHook>> = parking_lot::const_mutex(None);

#[cfg(test)]
pub(in crate::linux) fn on_authority_open(
    path: std::path::PathBuf,
    hook: impl FnOnce() + Send + 'static,
) {
    assert!(OPEN_HOOK.lock().replace((path, Box::new(hook))).is_none());
}

impl AuthorityFile {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        #[cfg(test)]
        {
            let hook = {
                let mut pending_hook = OPEN_HOOK.lock();
                if pending_hook
                    .as_ref()
                    .is_some_and(|(expected, _)| expected == path)
                {
                    pending_hook.take()
                } else {
                    None
                }
            };
            if let Some((_, hook)) = hook {
                hook();
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "X11 authority must be a regular file",
            ));
        }
        // SAFETY: The descriptor is open for reading. Transfer ownership only on success.
        let stream = unsafe { libc::fdopen(file.as_raw_fd(), c"r".as_ptr()) };
        let stream = NonNull::new(stream).ok_or_else(io::Error::last_os_error)?;
        let _ = file.into_raw_fd();
        Ok(Self(stream))
    }
}

impl Drop for AuthorityFile {
    fn drop(&mut self) {
        // SAFETY: This stream was opened with fdopen and is uniquely owned here.
        unsafe { libc::fclose(self.0.as_ptr()) };
    }
}
