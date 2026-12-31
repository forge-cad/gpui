use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::Path,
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

        let fallback_hostname = match hostname_override {
            Some(hostname) if hostname.is_empty() => None,
            Some(hostname) => Some(hostname.to_os_string()),
            None => env::var_os("XAUTHLOCALHOSTNAME"),
        };
        let authority = if path.is_none() && hostname_override.is_none() {
            Self::Process(fallback_hostname.clone())
        } else {
            Self::Explicit(lookup_local_record(
                display,
                path,
                fallback_hostname.as_deref(),
            )?)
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
