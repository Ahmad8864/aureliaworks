//! `ISteamUtils` call-result methods.

use std::ffi::{c_char, c_void};

use aureliaworks_abi::{Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::state::{self, Fetch, state};
use crate::{activity, licensing};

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

extern "C" fn get_app_id(_this: *mut Iface) -> u32 {
    guard("GetAppID", 0, licensing::app_id)
}

extern "C" fn get_server_real_time(this: *mut Iface) -> u32 {
    guard("GetServerRealTime", 0, || {
        let (pipe, user) = pipe_user(this);
        licensing::server_time(pipe, user)
    })
}

extern "C" fn get_ip_country(this: *mut Iface) -> *const c_char {
    guard("GetIPCountry", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        licensing::intern(&licensing::ip_country(pipe, user))
    })
}

/// `k_EUniversePublic`, like Valve's client.
extern "C" fn get_connected_universe(_this: *mut Iface) -> i32 {
    1
}

/// Configured UI language; english fallback.
extern "C" fn get_steam_ui_language(this: *mut Iface) -> *const c_char {
    guard("GetSteamUILanguage", c"english".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        match licensing::languages(pipe, user) {
            Some(l) if !l.ui.is_empty() => licensing::intern(&l.ui),
            _ => c"english".as_ptr(),
        }
    })
}

/// No overlay without Valve's client.
extern "C" fn is_overlay_enabled(_this: *mut Iface) -> bool {
    false
}

extern "C" fn get_image_size(_this: *mut Iface, handle: i32, w: *mut u32, h: *mut u32) -> bool {
    guard("GetImageSize", false, || {
        let Some(image) = crate::avatars::image(handle) else {
            return false;
        };
        // SAFETY: caller passes writable ints.
        unsafe {
            if !w.is_null() {
                *w = image.width;
            }
            if !h.is_null() {
                *h = image.height;
            }
        }
        true
    })
}

extern "C" fn get_image_rgba(_this: *mut Iface, handle: i32, out: *mut u8, size: i32) -> bool {
    guard("GetImageRGBA", false, || {
        let Some(image) = crate::avatars::image(handle) else {
            return false;
        };
        let cap = usize::try_from(size).unwrap_or(0);
        if out.is_null() || cap < image.rgba.len() {
            return false;
        }
        // SAFETY: caller passes `size` bytes.
        unsafe { std::ptr::copy_nonoverlapping(image.rgba.as_ptr(), out, image.rgba.len()) };
        true
    })
}

/// Not Valve's Deck client.
extern "C" fn is_running_on_steam_deck(_this: *mut Iface) -> bool {
    false
}

/// No Big Picture without Valve's client.
extern "C" fn is_in_big_picture_mode(_this: *mut Iface) -> bool {
    false
}

/// Callbacks come via `Steam_BGetCallback`.
extern "C" fn run_frame(_this: *mut Iface) {}

/// `k_ESteamHardwareTypeNone`: not Valve hardware.
extern "C" fn running_on_steam_hardware(_this: *mut Iface) -> i32 {
    0
}

extern "C" fn seconds_since_app_active(_this: *mut Iface) -> u32 {
    guard("GetSecondsSinceAppActive", 0, activity::app_idle)
}

extern "C" fn seconds_since_computer_active(_this: *mut Iface) -> u32 {
    guard("GetSecondsSinceComputerActive", 0, activity::computer_idle)
}

extern "C" fn battery_power(_this: *mut Iface) -> u8 {
    guard(
        "GetCurrentBatteryPower",
        activity::ON_MAINS,
        activity::battery,
    )
}

/// `CheckFileSignature_t` callback ID.
const CHECK_SIGNATURE: i32 = 705;
/// `k_ECheckFileSignatureNoSignaturesFoundForThisApp`.
const NO_SIGNATURES: i32 = 3;

extern "C" fn check_file_signature(this: *mut Iface, _name: *const c_char) -> SteamApiCall {
    guard("CheckFileSignature", 0, || {
        let mut s = state();
        let call = s.start_call(pipe_of(this));
        if call != 0 {
            s.finish_call(call, CHECK_SIGNATURE, &NO_SIGNATURES.to_le_bytes(), false);
        }
        call
    })
}

extern "C" fn init_filter_text(_this: *mut Iface, _options: u32) -> bool {
    true
}

/// Copies text through; nothing filtered.
fn pass_text(input: *const c_char, out: *mut c_char, cap: u32) -> i32 {
    // SAFETY: caller passes a C string.
    let text = unsafe { iface::c_str(input) }.unwrap_or_default();
    let cap = usize::try_from(cap).unwrap_or(0);
    // SAFETY: caller passes `cap` bytes.
    unsafe { licensing::copy_c_string(&text, out, cap) };
    0
}

extern "C" fn filter_text(
    _this: *mut Iface,
    _context: i32,
    _source: u64,
    input: *const c_char,
    out: *mut c_char,
    cap: u32,
) -> i32 {
    guard("FilterText", 0, || pass_text(input, out, cap))
}

extern "C" fn filter_text_v009(
    _this: *mut Iface,
    out: *mut c_char,
    cap: u32,
    input: *const c_char,
    _legal_only: bool,
) -> i32 {
    guard("FilterText", 0, || pass_text(input, out, cap))
}

/// The DLL only runs in Wine.
extern "C" fn running_under_proton(_this: *mut Iface) -> bool {
    cfg!(windows)
}

/// Implemented utils slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let slot = match name {
        "IsAPICallCompleted" => is_api_call_completed as Slot,
        "GetAPICallFailureReason" => get_api_call_failure_reason as Slot,
        "GetAPICallResult" => get_api_call_result as Slot,
        "GetAppID" => get_app_id as Slot,
        "GetServerRealTime" => get_server_real_time as Slot,
        "GetIPCountry" => get_ip_country as Slot,
        "GetConnectedUniverse" => get_connected_universe as Slot,
        "GetSteamUILanguage" => get_steam_ui_language as Slot,
        "IsOverlayEnabled" => is_overlay_enabled as Slot,
        "GetImageSize" => get_image_size as Slot,
        "GetImageRGBA" => get_image_rgba as Slot,
        "IsSteamRunningOnSteamDeck" => is_running_on_steam_deck as Slot,
        "IsSteamInBigPictureMode" => is_in_big_picture_mode as Slot,
        "RunFrame" => run_frame as Slot,
        "GetSecondsSinceAppActive" => seconds_since_app_active as Slot,
        "GetSecondsSinceComputerActive" => seconds_since_computer_active as Slot,
        "GetCurrentBatteryPower" => battery_power as Slot,
        "CheckFileSignature" => check_file_signature as Slot,
        "InitFilterText" => init_filter_text as Slot,
        "FilterText" if version == "SteamUtils009" => filter_text_v009 as Slot,
        "FilterText" => filter_text as Slot,
        "IsRunningUnderProton" => running_under_proton as Slot,
        "IsRunningOnSteamHardware" => running_on_steam_hardware as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureliaworks_abi::slots;

    type Completed = extern "C" fn(*mut Iface, SteamApiCall, *mut bool) -> bool;
    type Reason = extern "C" fn(*mut Iface, SteamApiCall) -> i32;
    type Result = extern "C" fn(*mut Iface, SteamApiCall, *mut c_void, i32, i32, *mut bool) -> bool;

    #[test]
    fn deck_big_picture_and_run_frame() {
        let this = std::ptr::null_mut();
        assert!(!is_running_on_steam_deck(this));
        assert!(!is_in_big_picture_mode(this));
        run_frame(this);
        assert_eq!(running_on_steam_hardware(this), 0);
        assert_eq!(get_connected_universe(this), 1);
        for v in ["SteamUtils002", "SteamUtils007", "SteamUtils011"] {
            assert!(slots(v).unwrap().contains(&"GetConnectedUniverse"));
        }
        assert!(method("SteamUtils011", "GetConnectedUniverse").is_some());
        assert!(
            slots("SteamUtils011")
                .unwrap()
                .contains(&"IsRunningOnSteamHardware")
        );
        assert!(method("SteamUtils011", "IsRunningOnSteamHardware").is_some());
        for name in [
            "IsSteamRunningOnSteamDeck",
            "IsSteamInBigPictureMode",
            "RunFrame",
        ] {
            assert!(slots("SteamUtils010").unwrap().contains(&name));
            assert!(method("SteamUtils010", name).is_some(), "{name}");
        }
    }

    #[test]
    fn text_passes_unfiltered() {
        let this = std::ptr::null_mut();
        let mut out = [1 as c_char; 8];
        let text = c"hello";
        let n = filter_text(this, 0, 0, text.as_ptr(), out.as_mut_ptr(), 8);
        // SAFETY: the copy is terminated.
        let read = |out: &[c_char]| unsafe { std::ffi::CStr::from_ptr(out.as_ptr()) }.to_owned();
        assert_eq!((n, read(&out).as_c_str()), (0, text));
        let n = filter_text_v009(this, out.as_mut_ptr(), 4, text.as_ptr(), false);
        assert_eq!((n, read(&out).as_c_str()), (0, c"hel"));
    }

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
