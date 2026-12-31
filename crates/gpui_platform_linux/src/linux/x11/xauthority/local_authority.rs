use std::{io, path::Path};

use super::{AuthorityRecord, XDM_AUTH, lookup_local_record, wrap_xdm_authority, xdmcp_wrap};

pub(in crate::linux::x11) enum LocalAuthority {
    Process,
    Explicit(Option<AuthorityRecord>),
}

impl LocalAuthority {
    pub(in crate::linux::x11) fn resolve(display: u16, path: Option<&Path>) -> io::Result<Self> {
        match path {
            None => Ok(Self::Process),
            Some(path) if path.as_os_str().is_empty() => Ok(Self::Explicit(None)),
            Some(path) => lookup_local_record(display, Some(path)).map(Self::Explicit),
        }
    }

    pub(in crate::linux::x11) fn for_connection(&self, display: u16) -> Option<AuthorityRecord> {
        let (protocol, data) = match self {
            Self::Process => lookup_local_record(display, None).ok()??,
            Self::Explicit(record) => record.clone()?,
        };
        if protocol == XDM_AUTH {
            let credential = wrap_xdm_authority(xdmcp_wrap()?, &data)?;
            return Some((protocol, credential.to_vec()));
        }
        Some((protocol, data))
    }
}
