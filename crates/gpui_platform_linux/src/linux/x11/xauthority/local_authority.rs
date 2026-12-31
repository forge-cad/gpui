use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

use super::{AuthorityRecord, XDM_AUTH, lookup_local_record, wrap_xdm_authority, xdmcp_wrap};

pub(in crate::linux::x11) enum LocalAuthority {
    Process(Option<OsString>),
    Explicit(Option<AuthorityRecord>),
}

impl LocalAuthority {
    pub(in crate::linux::x11) fn resolve(
        display: u16,
        path: Option<&Path>,
        hostname_override: Option<&OsStr>,
    ) -> io::Result<(Self, Option<OsString>)> {
        if path.is_some_and(|path| path.as_os_str().is_empty()) {
            return Ok((Self::Explicit(None), None));
        }

        let fallback_hostname = hostname_override
            .map(OsStr::to_os_string)
            .or_else(|| env::var_os("XAUTHLOCALHOSTNAME"))
            .filter(|hostname| !hostname.is_empty());
        let authority = match path {
            Some(path) => Self::Explicit(lookup_local_record(
                display,
                Some(path),
                fallback_hostname.as_deref(),
            )?),
            None if hostname_override.is_some() => {
                // Inherited authority reads are best effort, as with libXau's default lookup.
                let record = inherited_authority_path().and_then(|path| {
                    lookup_local_record(display, Some(&path), fallback_hostname.as_deref())
                        .unwrap_or_default()
                });
                Self::Explicit(record)
            }
            None => Self::Process(fallback_hostname.clone()),
        };
        Ok((authority, fallback_hostname))
    }

    pub(in crate::linux::x11) fn for_connection(&self, display: u16) -> Option<AuthorityRecord> {
        let (protocol, data) = match self {
            Self::Process(fallback_hostname) => {
                lookup_local_record(display, None, fallback_hostname.as_deref()).ok()??
            }
            Self::Explicit(record) => record.clone()?,
        };
        if protocol == XDM_AUTH {
            let credential = wrap_xdm_authority(xdmcp_wrap()?, &data)?;
            return Some((protocol, credential.to_vec()));
        }
        Some((protocol, data))
    }
}

fn inherited_authority_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("XAUTHORITY") {
        return (!path.is_empty()).then(|| path.into());
    }

    let mut home = env::var_os("HOME")?;
    home.push(if home == "/" {
        ".Xauthority"
    } else {
        "/.Xauthority"
    });
    Some(home.into())
}
