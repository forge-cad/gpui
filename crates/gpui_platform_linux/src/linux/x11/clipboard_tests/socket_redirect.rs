use std::{fs, io, os::unix::fs::symlink, path::PathBuf};

pub(super) struct SocketRedirect {
    path: PathBuf,
    original: PathBuf,
}

impl SocketRedirect {
    pub(super) fn new(path: PathBuf, destination: PathBuf) -> io::Result<Self> {
        let original = path.with_extension("gpui-clipboard-test");
        fs::rename(&path, &original)?;
        let redirect = Self { path, original };
        symlink(destination, &redirect.path)?;
        Ok(redirect)
    }
}

impl Drop for SocketRedirect {
    fn drop(&mut self) {
        let _ = fs::rename(&self.original, &self.path);
    }
}
