//! Networking interfaces from embedded GNS.
//!
//! Direct UDP and ICE, no relays.

use std::ffi::c_void;

use aurelia_steamworks_abi::HSteamPipe;

/// Versions served by embedded GNS.
pub const SOCKETS: &str = "SteamNetworkingSockets012";
pub const UTILS: &str = "SteamNetworkingUtils004";
pub const MESSAGES: &str = "SteamNetworkingMessages002";

/// Whether GNS owns this version.
pub fn serves(version: &str) -> bool {
    cfg!(gns) && matches!(version, SOCKETS | UTILS | MESSAGES)
}

#[cfg(gns)]
mod imp {
    use super::*;
    use std::ffi::c_char;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI32, Ordering};

    use crate::state::state;
    use crate::{ipc, log};

    type Post = extern "C" fn(i32, *const c_void, i32);

    unsafe extern "C" {
        fn aurelia_gns_init(steam_id: u64, post: Post, err: *mut c_char, len: i32) -> bool;
        fn aurelia_gns_sockets() -> *mut c_void;
        fn aurelia_gns_utils() -> *mut c_void;
        fn aurelia_gns_messages() -> *mut c_void;
        fn aurelia_gns_run_callbacks();
    }

    /// Pipe receiving networking callbacks.
    static PIPE: AtomicI32 = AtomicI32::new(0);
    /// SteamID GNS was started with.
    static STARTED: Mutex<Option<u64>> = Mutex::new(None);

    extern "C" fn post(id: i32, data: *const c_void, size: i32) {
        crate::guard::guard("gns callback", (), || {
            let len = usize::try_from(size).unwrap_or(0);
            if data.is_null() || len == 0 {
                return;
            }
            // SAFETY: GNS passes `size` readable bytes.
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
            state().post_callback(PIPE.load(Ordering::SeqCst), id, bytes);
        })
    }

    /// Starts GNS once with `steam_id`.
    pub fn start(steam_id: u64) -> Result<(), String> {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        match *started {
            Some(id) if id == steam_id => return Ok(()),
            Some(id) => return Err(format!("GNS already runs as {id}")),
            None => {}
        }
        let mut err = [0 as c_char; 1024];
        // SAFETY: buffer length matches.
        let ok = unsafe { aurelia_gns_init(steam_id, post, err.as_mut_ptr(), 1024) };
        if !ok {
            // SAFETY: shim NUL-terminates the buffer.
            let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
            return Err(msg.to_string_lossy().into_owned());
        }
        *started = Some(steam_id);
        Ok(())
    }

    /// Interface object, or null.
    pub fn object(version: &str, pipe: HSteamPipe) -> *mut c_void {
        let Some(steam_id) = ipc::current().map(|d| d.steam_id()) else {
            log::line(&format!("refused {version}: no daemon session"));
            return std::ptr::null_mut();
        };
        object_as(version, pipe, steam_id)
    }

    /// [`object`] with a known SteamID.
    pub fn object_as(version: &str, pipe: HSteamPipe, steam_id: u64) -> *mut c_void {
        if let Err(e) = start(steam_id) {
            log::line(&format!("refused {version}: GNS init failed: {e}"));
            return std::ptr::null_mut();
        }
        // Keep the first still-open pipe.
        let current = PIPE.load(Ordering::SeqCst);
        if current == 0 || !state().has_pipe(current) {
            PIPE.store(pipe, Ordering::SeqCst);
        }
        // SAFETY: GNS is initialized.
        unsafe {
            match version {
                SOCKETS => aurelia_gns_sockets(),
                UTILS => aurelia_gns_utils(),
                MESSAGES => aurelia_gns_messages(),
                _ => std::ptr::null_mut(),
            }
        }
    }

    /// Queue pending GNS callbacks.
    pub fn pump() {
        let running = STARTED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if running {
            // SAFETY: GNS is initialized.
            unsafe { aurelia_gns_run_callbacks() };
        }
    }
}

#[cfg(gns)]
pub use imp::{object, object_as, pump, start};

/// Without GNS nothing is served.
#[cfg(not(gns))]
pub fn object(_version: &str, _pipe: HSteamPipe) -> *mut c_void {
    std::ptr::null_mut()
}

#[cfg(not(gns))]
pub fn pump() {}

#[cfg(all(test, gns))]
#[path = "networking_tests.rs"]
mod tests;
