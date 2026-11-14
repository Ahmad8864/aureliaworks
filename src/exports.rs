//! Symbols loaders resolve from steamclient.so.

use std::ffi::{c_char, c_int, c_void};

use aurelia_steamworks_abi::{
    CallbackMsg, HSteamPipe, IFACE_FAILED, IFACE_OK, SteamApiCall, is_known_interface,
};

use crate::guard::guard;
use crate::state::state;
use crate::{auth_tickets, iface, log, utils};

/// # Safety
/// Pointers null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateInterface(name: *const c_char, rc: *mut c_int) -> *mut c_void {
    guard("CreateInterface", std::ptr::null_mut(), || {
        // SAFETY: caller passes a C string.
        let name = unsafe { iface::c_str(name) }.unwrap_or_default();
        let obj = if name.starts_with("SteamClient") {
            iface::object(&name, 0, 0)
        } else {
            log::once(
                &format!("create:{name}"),
                &format!("CreateInterface refused: {name}"),
            );
            std::ptr::null_mut()
        };
        if !rc.is_null() {
            let code = if obj.is_null() {
                IFACE_FAILED
            } else {
                IFACE_OK
            };
            // SAFETY: caller passes valid pointer.
            unsafe { *rc = code };
        }
        obj
    })
}

/// # Safety
/// `msg` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Steam_BGetCallback(pipe: HSteamPipe, msg: *mut CallbackMsg) -> bool {
    guard("Steam_BGetCallback", false, || {
        if msg.is_null() {
            return false;
        }
        // GNS posts into the queue.
        crate::networking::pump();
        auth_tickets::pump();
        match state().next_callback(pipe) {
            Some(next) => {
                // SAFETY: caller passes writable struct.
                unsafe { msg.write_unaligned(next) };
                true
            }
            None => false,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn Steam_FreeLastCallback(pipe: HSteamPipe) {
    guard("Steam_FreeLastCallback", (), || {
        state().free_last_callback(pipe)
    })
}

/// # Safety
/// `out` holds `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Steam_GetAPICallResult(
    pipe: HSteamPipe,
    call: SteamApiCall,
    out: *mut c_void,
    size: c_int,
    expected: c_int,
    failed: *mut bool,
) -> bool {
    guard("Steam_GetAPICallResult", false, || {
        // SAFETY: forwarded caller contract.
        unsafe { utils::fetch_into(pipe, call, out, size, expected, failed) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn Steam_ReleaseThreadLocalMemory(_thread_exit: bool) {}

/// # Safety
/// `version` null or C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Steam_IsKnownInterface(version: *const c_char) -> bool {
    guard("Steam_IsKnownInterface", false, || {
        // SAFETY: caller passes a C string.
        let Some(version) = (unsafe { iface::c_str(version) }) else {
            return false;
        };
        let known = is_known_interface(&version);
        if !known {
            log::once(
                &format!("missing:{version}"),
                &format!("missing interface: {version}"),
            );
        }
        known
    })
}

/// # Safety
/// `version` null or C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Steam_NotifyMissingInterface(pipe: HSteamPipe, version: *const c_char) {
    guard("Steam_NotifyMissingInterface", (), || {
        // SAFETY: caller passes a C string.
        let version = unsafe { iface::c_str(version) }.unwrap_or_default();
        log::once(
            &format!("notify:{version}"),
            &format!("game reports missing interface: {version} (pipe {pipe})"),
        );
    })
}

/// Test-only hooks; never in release.
#[cfg(feature = "test-hooks")]
pub mod hooks {
    use super::*;

    /// # Safety
    /// `data` holds `size` bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn AureliaSteamworks_TestPostCallback(
        pipe: HSteamPipe,
        id: c_int,
        data: *const u8,
        size: c_int,
    ) -> bool {
        guard("TestPostCallback", false, || {
            // SAFETY: caller contract.
            let bytes = unsafe { bytes(data, size) };
            state().post_callback(pipe, id, bytes)
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn AureliaSteamworks_TestStartCall(pipe: HSteamPipe) -> SteamApiCall {
        guard("TestStartCall", 0, || state().start_call(pipe))
    }

    /// # Safety
    /// `data` holds `size` bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn AureliaSteamworks_TestFinishCall(
        call: SteamApiCall,
        id: c_int,
        data: *const u8,
        size: c_int,
        failed: bool,
    ) -> bool {
        guard("TestFinishCall", false, || {
            // SAFETY: caller contract.
            let bytes = unsafe { bytes(data, size) };
            state().finish_call(call, id, bytes, failed)
        })
    }

    unsafe fn bytes<'a>(data: *const u8, size: c_int) -> &'a [u8] {
        match usize::try_from(size) {
            Ok(len) if len > 0 && !data.is_null() => {
                // SAFETY: caller guarantees `len` bytes.
                unsafe { std::slice::from_raw_parts(data, len) }
            }
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn create_interface_serves_client_versions_only() {
        let mut rc = -1;
        let name = CString::new("SteamClient020").unwrap();
        let obj = unsafe { CreateInterface(name.as_ptr(), &mut rc) };
        assert!(!obj.is_null());
        assert_eq!(rc, IFACE_OK);
        let name = CString::new("SteamClient999").unwrap();
        assert!(unsafe { CreateInterface(name.as_ptr(), &mut rc) }.is_null());
        assert_eq!(rc, IFACE_FAILED);
        let name = CString::new("SteamUser023").unwrap();
        assert!(unsafe { CreateInterface(name.as_ptr(), &mut rc) }.is_null());
        assert!(unsafe { CreateInterface(std::ptr::null(), std::ptr::null_mut()) }.is_null());
    }

    #[test]
    fn known_interface_checks() {
        let yes = CString::new("SteamUser023").unwrap();
        let no = CString::new("SteamUser999").unwrap();
        assert!(unsafe { Steam_IsKnownInterface(yes.as_ptr()) });
        assert!(!unsafe { Steam_IsKnownInterface(no.as_ptr()) });
        assert!(!unsafe { Steam_IsKnownInterface(std::ptr::null()) });
        unsafe { Steam_NotifyMissingInterface(1, no.as_ptr()) };
    }

    #[test]
    fn bget_callback_rejects_null_and_empty() {
        let pipe = state().create_pipe();
        assert!(!unsafe { Steam_BGetCallback(pipe, std::ptr::null_mut()) });
        let mut msg = std::mem::MaybeUninit::<CallbackMsg>::zeroed();
        assert!(!unsafe { Steam_BGetCallback(pipe, msg.as_mut_ptr()) });
        state().post_callback(pipe, 5, &[9]);
        assert!(unsafe { Steam_BGetCallback(pipe, msg.as_mut_ptr()) });
        let msg = unsafe { msg.assume_init() };
        assert_eq!({ msg.callback }, 5);
        Steam_FreeLastCallback(pipe);
        state().release_pipe(pipe);
    }
}
