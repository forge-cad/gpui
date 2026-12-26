use std::{
    env,
    ffi::{CStr, OsStr, c_char, c_int, c_ushort},
    os::unix::ffi::OsStrExt as _,
    slice,
    sync::{
        LazyLock,
        atomic::{AtomicU32, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use libloading::Library;

const FAMILY_LOCAL: c_ushort = 256;
const MIT_COOKIE: &CStr = c"MIT-MAGIC-COOKIE-1";
const XDM_AUTH: &CStr = c"XDM-AUTHORIZATION-1";

type XdmcpWrap = unsafe extern "C" fn(*const u8, *const u8, *mut u8, c_int);

static XDMCP: LazyLock<Option<Library>> = LazyLock::new(|| {
    // SAFETY: Load the system X.Org library only when connecting to a numbered local socket.
    unsafe { Library::new("libXdmcp.so.6").ok() }
});

pub(super) fn local_authority(display: u32) -> Option<(&'static CStr, Vec<u8>)> {
    let wrap = XDMCP.as_ref().and_then(|library| {
        // SAFETY: The symbol has the Xdmcp.h signature and the library stays loaded.
        unsafe { library.get::<XdmcpWrap>(b"XdmcpWrap") }
            .ok()
            .map(|symbol| *symbol)
    });
    let protocols = [XDM_AUTH, MIT_COOKIE];
    let protocols = &protocols[usize::from(wrap.is_none())..];
    let display = display.to_string();
    let lookup = |host: &OsStr| {
        let (protocol, data) = lookup_authority(host, &display, protocols)?;
        if protocol == XDM_AUTH {
            let credential = wrap_xdm_authority(wrap?, &data)?;
            return Some((protocol, credential.to_vec()));
        }
        Some((protocol, data))
    };
    lookup(&gethostname::gethostname())
        .or_else(|| env::var_os("XAUTHLOCALHOSTNAME").and_then(|host| lookup(&host)))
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
    let result = if record.name_length == 0 || record.data_length == 0 {
        None
    } else {
        // SAFETY: Xau owns these nonempty buffers until XauDisposeAuth.
        let (name, data) = unsafe {
            (
                slice::from_raw_parts(record.name.cast::<u8>(), usize::from(record.name_length)),
                slice::from_raw_parts(record.data.cast::<u8>(), usize::from(record.data_length)),
            )
        };
        protocols
            .iter()
            .copied()
            .find(|protocol| protocol.to_bytes() == name)
            .map(|protocol| (protocol, data.to_vec()))
    };
    // SAFETY: All reads have finished and the returned data owns its copy.
    unsafe { XauDisposeAuth(entry) };
    result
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

#[link(name = "Xau")]
unsafe extern "C" {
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
