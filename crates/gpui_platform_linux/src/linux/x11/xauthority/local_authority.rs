use std::{env, ffi::OsStr, io, path::Path};

use super::{AuthorityRecord, XDM_AUTH, lookup_local_record, wrap_xdm_authority, xdmcp_wrap};

pub(in crate::linux::x11) enum LocalAuthority {
    Process,
    Explicit(Option<AuthorityRecord>),
}

impl LocalAuthority {
    pub(in crate::linux::x11) fn resolve(
        display: u16,
        path: Option<&Path>,
        fallback_hostname: Option<&OsStr>,
    ) -> io::Result<Self> {
        match (path, fallback_hostname) {
            (None, None) => Ok(Self::Process),
            (Some(path), _) if path.as_os_str().is_empty() => Ok(Self::Explicit(None)),
            _ => {
                let inherited_hostname;
                let fallback_hostname = match fallback_hostname {
                    Some(hostname) => (!hostname.is_empty()).then_some(hostname),
                    None => {
                        inherited_hostname = env::var_os("XAUTHLOCALHOSTNAME");
                        inherited_hostname.as_deref()
                    }
                };
                lookup_local_record(display, path, fallback_hostname).map(Self::Explicit)
            }
        }
    }

    pub(in crate::linux::x11) fn for_connection(&self, display: u16) -> Option<AuthorityRecord> {
        let (protocol, data) = match self {
            Self::Process => {
                let fallback_hostname = env::var_os("XAUTHLOCALHOSTNAME");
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
