//! Stands in for Steam's `ipcserver` on macOS.
//!
//! `libsteam_api` asks this launchd service for Steam's folder,
//! then loads `steamclient.dylib` from there. Inserted with
//! `DYLD_INSERT_LIBRARIES`, this library answers with its own
//! folder, so the game loads it. Only this process sees it.

use std::ffi::{CStr, OsStr, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::sync::OnceLock;

use crate::log;

type MachPort = u32;
type KernReturn = c_int;

const SERVICE: &CStr = c"com.valvesoftware.steam.ipctool";
const SUCCESS: KernReturn = 0;

const PORT_RECEIVE: u32 = 1;
const MAKE_SEND: u32 = 20;
const MOVE_SEND: u32 = 17;
const MOVE_SEND_ONCE: u32 = 18;
/// Reply right the caller sent us.
const REMOTE_TYPE: u32 = 0x1f;
const SEND_MSG: c_int = 1;
const RCV_MSG: c_int = 2;
const SEND_TIMEOUT: c_int = 0x10;
const REPLY_TIMEOUT_MS: u32 = 1000;

/// Commands `libsteam_api` sends.
mod command {
    /// Protocol version of the server.
    pub const VERSION: u32 = 0x186a1;
    /// Steam's path and process.
    pub const STEAM_PATH: u32 = 0xe;
}

/// Room for a path in a reply.
const PATH: usize = 0x200;

#[repr(C)]
#[derive(Clone, Copy)]
struct Header {
    bits: u32,
    size: u32,
    remote: MachPort,
    local: MachPort,
    voucher: MachPort,
    /// Protocol version; echoed back.
    id: i32,
}

/// Request with room for a trailer.
#[repr(C)]
struct Request {
    header: Header,
    command: u32,
    rest: [u8; 0x400],
}

/// Reply to either command.
#[repr(C)]
struct Reply {
    header: Header,
    status: u32,
    /// Version, or Steam's process.
    value: u32,
    path: [u8; PATH],
}

const REQUEST_SIZE: u32 = size_of::<Request>() as u32;
const PATH_REPLY: u32 = size_of::<Reply>() as u32;
const VERSION_REPLY: u32 = PATH_REPLY - PATH as u32;

unsafe extern "C" {
    static mach_task_self_: MachPort;
    fn bootstrap_look_up(
        bootstrap: MachPort,
        name: *const c_char,
        out: *mut MachPort,
    ) -> KernReturn;
    fn mach_port_allocate(task: MachPort, right: u32, out: *mut MachPort) -> KernReturn;
    fn mach_port_insert_right(
        task: MachPort,
        name: MachPort,
        right: MachPort,
        kind: u32,
    ) -> KernReturn;
    fn mach_msg(
        msg: *mut Header,
        option: c_int,
        send_size: u32,
        rcv_size: u32,
        rcv_name: MachPort,
        timeout: u32,
        notify: MachPort,
    ) -> KernReturn;
    fn mach_msg_destroy(msg: *mut Header);
}

/// Tells dyld to swap one function.
#[repr(C)]
struct Interpose(*const c_void, *const c_void);
// SAFETY: two constant code addresses.
unsafe impl Sync for Interpose {}

#[used]
#[unsafe(link_section = "__DATA,__interpose")]
static LOOK_UP: Interpose = Interpose(look_up as *const c_void, bootstrap_look_up as *const c_void);

/// Our port for Steam's service, else the real lookup.
unsafe extern "C" fn look_up(
    bootstrap: MachPort,
    name: *const c_char,
    out: *mut MachPort,
) -> KernReturn {
    // SAFETY: the caller's C string and out pointer.
    unsafe {
        if !name.is_null()
            && !out.is_null()
            && CStr::from_ptr(name) == SERVICE
            && let Some(port) = service()
            // The caller drops its right when done.
            && mach_port_insert_right(mach_task_self_, port, port, MAKE_SEND) == SUCCESS
        {
            *out = port;
            return SUCCESS;
        }
        bootstrap_look_up(bootstrap, name, out)
    }
}

/// Port of the answering thread, started once.
fn service() -> Option<MachPort> {
    static PORT: OnceLock<Option<MachPort>> = OnceLock::new();
    *PORT.get_or_init(|| {
        let path = own_path()?;
        let mut port = 0;
        // SAFETY: a new port in our own task.
        if unsafe { mach_port_allocate(mach_task_self_, PORT_RECEIVE, &mut port) } != SUCCESS {
            log::line("macOS: could not create the Steam path port");
            return None;
        }
        std::thread::Builder::new()
            .name("steam-path".into())
            .spawn(move || serve(port, &path))
            .ok()?;
        Some(port)
    })
}

/// This library's file, which names Steam's folder.
fn own_path() -> Option<[u8; PATH]> {
    let mut info = std::mem::MaybeUninit::<libc::Dl_info>::zeroed();
    // SAFETY: an address in this image; dladdr fills `info`.
    let file = unsafe {
        if libc::dladdr(service as *const c_void, info.as_mut_ptr()) == 0 {
            return None;
        }
        CStr::from_ptr(info.assume_init().dli_fname)
    };
    // The game may change folder later.
    let file = std::fs::canonicalize(OsStr::from_bytes(file.to_bytes())).ok()?;
    let bytes = file.as_os_str().as_bytes();
    let mut path = [0; PATH];
    if bytes.len() >= PATH {
        log::line("macOS: the stand-in's path is too long");
        return None;
    }
    path[..bytes.len()].copy_from_slice(bytes);
    Some(path)
}

/// Answer requests until the process ends.
fn serve(port: MachPort, path: &[u8; PATH]) {
    loop {
        // SAFETY: plain data; `mach_msg` gets its real size.
        let mut request: Request = unsafe { std::mem::zeroed() };
        let head = &raw mut request.header;
        // SAFETY: as above.
        if unsafe { mach_msg(head, RCV_MSG, 0, REQUEST_SIZE, port, 0, 0) } != SUCCESS {
            continue;
        }
        let Some((mut reply, size)) = answer(&request, path) else {
            log::once("macOS:ipc", "macOS: unknown request to Steam's ipcserver");
            // SAFETY: a received message; frees its rights.
            unsafe { mach_msg_destroy(head) };
            continue;
        };
        let reply = &raw mut reply.header;
        let options = SEND_MSG | SEND_TIMEOUT;
        // SAFETY: a whole reply of `size` bytes.
        unsafe {
            if mach_msg(reply, options, size, 0, 0, REPLY_TIMEOUT_MS, 0) != SUCCESS {
                mach_msg_destroy(reply);
            }
        }
    }
}

/// Reply and its size for a known command.
fn answer(request: &Request, path: &[u8; PATH]) -> Option<(Reply, u32)> {
    let (value, size) = match request.command {
        command::VERSION => (request.header.id as u32, VERSION_REPLY),
        // Ours: the game checks that it runs.
        command::STEAM_PATH => (std::process::id(), PATH_REPLY),
        _ => return None,
    };
    let kind = match request.header.bits & REMOTE_TYPE {
        MOVE_SEND_ONCE => MOVE_SEND_ONCE,
        _ => MOVE_SEND,
    };
    let header = Header {
        bits: kind,
        size,
        remote: request.header.remote,
        local: 0,
        voucher: 0,
        id: request.header.id,
    };
    let reply = Reply {
        header,
        status: 0,
        value,
        path: *path,
    };
    Some((reply, size))
}
