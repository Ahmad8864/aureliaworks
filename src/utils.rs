//! `ISteamUtils` call-result methods.

use std::ffi::c_void;

use aurelia_steamworks_abi::{Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::Iface;
use crate::state::{self, Fetch, state};

fn pipe_of(this: *const Iface) -> i32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: always our own object.
    unsafe { (*this).pipe }
}

/// Shared by export and interface.
///
/// # Safety
/// `out` holds `size` bytes.
pub unsafe fn fetch_into(
    pipe: i32,
    call: SteamApiCall,
    out: *mut c_void,
    size: i32,
    expected: i32,
    failed: *mut bool,
) -> bool {
    let Ok(len) = usize::try_from(size) else {
        return false;
    };
    if out.is_null() && len > 0 {
        return false;
    }
    let buf: &mut [u8] = if len == 0 {
        &mut []
    } else {
        // SAFETY: caller guarantees `len` writable bytes.
        unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), len) }
    };
    match state().fetch_result(pipe, call, buf, expected) {
        Fetch::Copied { failed: io } => {
            if !failed.is_null() {
                // SAFETY: caller passes valid pointer.
                unsafe { *failed = io };
            }
            true
        }
        Fetch::NotReady => false,
    }
}

extern "C" fn is_api_call_completed(
    this: *mut Iface,
    call: SteamApiCall,
    failed: *mut bool,
) -> bool {
    guard("IsAPICallCompleted", false, || {
        let Some(io) = state().call_completed(pipe_of(this), call) else {
            return false;
        };
        if !failed.is_null() {
            // SAFETY: caller passes valid pointer.
            unsafe { *failed = io };
        }
        true
    })
}

extern "C" fn get_api_call_failure_reason(this: *mut Iface, call: SteamApiCall) -> i32 {
    guard(
        "GetAPICallFailureReason",
        state::failure::INVALID_HANDLE,
        || state().failure_reason(pipe_of(this), call),
    )
}

extern "C" fn get_api_call_result(
    this: *mut Iface,
    call: SteamApiCall,
    out: *mut c_void,
    size: i32,
    expected: i32,
    failed: *mut bool,
) -> bool {
    guard("GetAPICallResult", false, || {
        // SAFETY: C caller contract.
        unsafe { fetch_into(pipe_of(this), call, out, size, expected, failed) }
    })
}

/// Implemented utils slot by name.
pub fn method(name: &str) -> Option<Slot> {
    match name {
        "IsAPICallCompleted" => Some(is_api_call_completed as Slot),
        "GetAPICallFailureReason" => Some(get_api_call_failure_reason as Slot),
        "GetAPICallResult" => Some(get_api_call_result as Slot),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iface;
    use aurelia_steamworks_abi::slots;

    type Completed = extern "C" fn(*mut Iface, SteamApiCall, *mut bool) -> bool;
    type Reason = extern "C" fn(*mut Iface, SteamApiCall) -> i32;
    type Result = extern "C" fn(*mut Iface, SteamApiCall, *mut c_void, i32, i32, *mut bool) -> bool;

    #[test]
    fn utils_resolve_calls_on_their_pipe() {
        let pipe = state().create_pipe();
        let call = state().start_call(pipe);
        let obj = iface::object("SteamUtils010", pipe, 0);
        let table = iface::vtable_of(obj);
        let index = |n: &str| {
            slots("SteamUtils010")
                .unwrap()
                .iter()
                .position(|s| *s == n)
                .unwrap()
        };
        let completed: Completed =
            unsafe { std::mem::transmute(table[index("IsAPICallCompleted")]) };
        let reason: Reason =
            unsafe { std::mem::transmute(table[index("GetAPICallFailureReason")]) };
        let result: Result = unsafe { std::mem::transmute(table[index("GetAPICallResult")]) };

        let mut failed = true;
        assert!(!completed(obj.cast(), call, &mut failed));
        assert!(state().finish_call(call, 42, &[1, 2], false));
        assert!(completed(obj.cast(), call, &mut failed));
        assert!(!failed);
        assert_eq!(reason(obj.cast(), call), state::failure::NONE);

        let mut out = [0u8; 2];
        failed = true;
        let ok = result(
            obj.cast(),
            call,
            out.as_mut_ptr().cast(),
            2,
            42,
            &mut failed,
        );
        assert!(ok);
        assert!(!failed);
        assert_eq!(out, [1, 2]);
        assert_eq!(reason(obj.cast(), call), state::failure::INVALID_HANDLE);
        state().release_pipe(pipe);
    }
}
