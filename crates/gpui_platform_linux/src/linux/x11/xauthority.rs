use std::{
    ffi::{CStr, OsStr, OsString, c_char, c_int, c_ushort},
    io,
    os::unix::ffi::OsStrExt as _,
    path::Path,
    slice,
    sync::{
        LazyLock,
        atomic::{AtomicU32, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use libloading::Library;

mod authority_file;
mod local_authority;

use self::authority_file::AuthorityFile;
#[cfg(test)]
pub(in crate::linux) use self::authority_file::on_authority_open;
pub(super) use self::local_authority::LocalAuthority;

const FAMILY_LOCAL: c_ushort = 256;
const FAMILY_WILD: c_ushort = 65535;
const MIT_COOKIE: &CStr = c"MIT-MAGIC-COOKIE-1";
const XDM_AUTH: &CStr = c"XDM-AUTHORIZATION-1";

type XdmcpWrap = unsafe extern "C" fn(*const u8, *const u8, *mut u8, c_int);

static XDMCP: LazyLock<Option<Library>> = LazyLock::new(|| {
    // SAFETY: Load the system X.Org library only when connecting to a numbered local socket.
    unsafe { Library::new("libXdmcp.so.6").ok() }
});

type AuthorityRecord = (&'static CStr, Vec<u8>);
type AuthoritySelection = (AuthorityRecord, Option<OsString>);

fn xdmcp_wrap() -> Option<XdmcpWrap> {
    XDMCP.as_ref().and_then(|library| {
        // SAFETY: The symbol has the Xdmcp.h signature and the library stays loaded.
        unsafe { library.get::<XdmcpWrap>(b"XdmcpWrap") }
            .ok()
            .map(|symbol| *symbol)
    })
}

fn lookup_local_record(
    display: u16,
    path: Option<&Path>,
    fallback_hostname: Option<&OsStr>,
) -> io::Result<Option<AuthoritySelection>> {
    let protocols = [XDM_AUTH, MIT_COOKIE];
    let protocols = &protocols[usize::from(xdmcp_wrap().is_none())..];
    let display = display.to_string();
    let lookup = |host: &OsStr| -> io::Result<_> {
        let record = match path {
            Some(path) => {
                lookup_file_authority(path, host.as_bytes(), display.as_bytes(), protocols)?
            }
            None => lookup_authority(host, &display, protocols),
        };
        Ok(record.filter(|(protocol, data)| *protocol != XDM_AUTH || data.len() == 16))
    };
    if let Some(record) = lookup(&gethostname::gethostname())? {
        return Ok(Some((record, None)));
    }
    let Some(host) = fallback_hostname else {
        return Ok(None);
    };
    Ok(lookup(host)?.map(|record| (record, Some(host.to_os_string()))))
}

fn lookup_authority(
    host: &OsStr,
    display: &str,
    protocols: &[&'static CStr],
) -> Option<(&'static CStr, Vec<u8>)> {
    let host = host.as_bytes();
    let names: Vec<_> = protocols.iter().map(|name| name.as_ptr()).collect();
    let lengths: Vec<_> = protocols
        .iter()
        .map(|name| name.to_bytes().len() as c_int)
        .collect();
    // SAFETY: Xau reads length-delimited host and display strings and arrays of matching size.
    let entry = unsafe {
        XauGetBestAuthByAddr(
            FAMILY_LOCAL,
            host.len().try_into().ok()?,
            host.as_ptr().cast(),
            display.len().try_into().ok()?,
            display.as_ptr().cast(),
            names.len().try_into().ok()?,
            names.as_ptr(),
            lengths.as_ptr(),
        )
    };
    // SAFETY: Xau returns either NULL or an owned, initialized Xauth record.
    let record = unsafe { entry.as_ref() }?;
    let result = credentials(record, protocols).map(|(rank, data)| (protocols[rank], data));
    // SAFETY: All reads have finished and the returned data owns its copy.
    unsafe { XauDisposeAuth(entry) };
    result
}

fn lookup_file_authority(
    path: &Path,
    host: &[u8],
    display: &[u8],
    protocols: &[&'static CStr],
) -> io::Result<Option<(&'static CStr, Vec<u8>)>> {
    let file = match AuthorityFile::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut best: Option<(usize, Vec<u8>)> = None;
    loop {
        // SAFETY: The stream stays open throughout the lookup. Each record is owned by the caller.
        let entry = unsafe { XauReadAuth(file.0.as_ptr()) };
        // SAFETY: Xau returns NULL or an initialized record.
        let Some(record) = (unsafe { entry.as_ref() }) else {
            break;
        };
        if matches_local(record, host, display)
            && let Some((rank, data)) = credentials(record, protocols)
            && best.as_ref().is_none_or(|(previous, _)| rank < *previous)
        {
            best = Some((rank, data));
        }
        // SAFETY: All uses of the Xau record are complete and any credentials have been copied.
        unsafe { XauDisposeAuth(entry) };
        if best.as_ref().is_some_and(|(rank, _)| *rank == 0) {
            break;
        }
    }
    // SAFETY: The file stream remains open for the call.
    if unsafe { libc::ferror(file.0.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(best.map(|(rank, data)| (protocols[rank], data)))
}

fn wrap_xdm_authority(wrap: XdmcpWrap, record: &[u8]) -> Option<[u8; 24]> {
    let record: &[u8; 16] = record.try_into().ok()?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    // Local connections put a synthetic address and the process ID in the socket fields.
    // Use a fresh address for each connection, including clipboard reads.
    static NEXT_ADDRESS: AtomicU32 = AtomicU32::new(0x8000_0000);
    let address = NEXT_ADDRESS.fetch_add(1, Ordering::Relaxed);
    let mut input = [0; 24];
    input[..8].copy_from_slice(&record[..8]);
    input[8..12].copy_from_slice(&address.to_be_bytes());
    input[12..14].copy_from_slice(&std::process::id().to_be_bytes()[2..]);
    input[14..18].copy_from_slice(&timestamp.as_secs().to_be_bytes()[4..]);
    let mut output = [0; 24];
    // SAFETY: XdmcpWrap reads an eight-byte key and wraps three eight-byte input blocks.
    unsafe {
        wrap(
            input.as_ptr(),
            record[8..].as_ptr(),
            output.as_mut_ptr(),
            24,
        )
    };
    Some(output)
}

#[repr(C)]
struct Xauth {
    family: c_ushort,
    address_length: c_ushort,
    address: *mut c_char,
    number_length: c_ushort,
    number: *mut c_char,
    name_length: c_ushort,
    name: *mut c_char,
    data_length: c_ushort,
    data: *mut c_char,
}

fn matches_local(record: &Xauth, host: &[u8], display: &[u8]) -> bool {
    // SAFETY: The nonempty buffers are owned by Xau and valid for the reported lengths.
    let host_matches = record.family == FAMILY_WILD
        || (record.family == FAMILY_LOCAL
            && usize::from(record.address_length) == host.len()
            && (host.is_empty()
                || unsafe { slice::from_raw_parts(record.address.cast::<u8>(), host.len()) }
                    == host));
    // SAFETY: A nonzero number length corresponds to an initialized display field.
    let display_matches = record.number_length == 0
        || (usize::from(record.number_length) == display.len()
            && unsafe { slice::from_raw_parts(record.number.cast::<u8>(), display.len()) }
                == display);
    host_matches && display_matches
}

fn credentials(record: &Xauth, protocols: &[&CStr]) -> Option<(usize, Vec<u8>)> {
    if record.name_length == 0 || record.data_length == 0 {
        return None;
    }
    // SAFETY: Xau owns both nonempty buffers until the caller disposes of the record.
    let (name, data) = unsafe {
        (
            slice::from_raw_parts(record.name.cast::<u8>(), usize::from(record.name_length)),
            slice::from_raw_parts(record.data.cast::<u8>(), usize::from(record.data_length)),
        )
    };
    let rank = protocols
        .iter()
        .position(|protocol| protocol.to_bytes() == name)?;
    Some((rank, data.to_vec()))
}

#[link(name = "Xau")]
unsafe extern "C" {
    fn XauReadAuth(file: *mut libc::FILE) -> *mut Xauth;
    fn XauGetBestAuthByAddr(
        family: c_ushort,
        address_length: c_ushort,
        address: *const c_char,
        number_length: c_ushort,
        number: *const c_char,
        types_length: c_int,
        type_names: *const *const c_char,
        type_lengths: *const c_int,
    ) -> *mut Xauth;
    fn XauDisposeAuth(record: *mut Xauth);
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsStr,
        fs,
        io::{self, Write as _},
        os::unix::ffi::OsStrExt as _,
        path::Path,
    };

    use super::{FAMILY_LOCAL, LocalAuthority, MIT_COOKIE, lookup_file_authority};

    #[test]
    fn missing_explicit_authority_selects_no_credentials() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let missing = directory.path().join("missing-authority");
        assert!(matches!(
            LocalAuthority::resolve(42, Some(&missing), None)?,
            LocalAuthority::Explicit(None)
        ));
        assert!(matches!(
            LocalAuthority::resolve(42, Some(directory.path()), None),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput
        ));
        Ok(())
    }

    #[test]
    fn explicit_authority_matches_the_requested_host_and_display() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let authority = directory.path().join("Xauthority");
        let mut file = fs::File::create(&authority)?;
        let hostname = gethostname::gethostname();
        let alias = [hostname.as_bytes(), b"-gpui-test-\xff"].concat();
        let unrelated = [hostname.as_bytes(), b"-gpui-test-unrelated"].concat();
        for (host, display, cookie) in [
            (unrelated.as_slice(), b"42".as_slice(), &[1; 16]),
            (alias.as_slice(), b"99".as_slice(), &[2; 16]),
            (alias.as_slice(), b"42".as_slice(), &[3; 16]),
        ] {
            file.write_all(&FAMILY_LOCAL.to_be_bytes())?;
            for field in [host, display, MIT_COOKIE.to_bytes(), cookie] {
                file.write_all(&u16::try_from(field.len()).unwrap().to_be_bytes())?;
                file.write_all(field)?;
            }
        }
        drop(file);
        assert_eq!(
            LocalAuthority::resolve(42, Some(&authority), Some(OsStr::from_bytes(&alias)))?
                .for_connection(42),
            Some((
                (MIT_COOKIE, vec![3; 16]),
                Some(OsStr::from_bytes(&alias).to_os_string())
            )),
        );
        assert!(lookup_file_authority(&authority, &alias, b"13", &[MIT_COOKIE])?.is_none());
        assert!(
            LocalAuthority::resolve(42, Some(&authority), Some(OsStr::new("")))?
                .for_connection(42)
                .is_none()
        );
        assert!(matches!(
            LocalAuthority::resolve(42, Some(Path::new("")), Some(OsStr::from_bytes(&alias)))?,
            LocalAuthority::Explicit(None)
        ));
        Ok(())
    }
}
