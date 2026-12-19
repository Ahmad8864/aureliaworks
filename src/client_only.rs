//! Answers for client-only interfaces.
//!
//! Valve's client draws, records or streams.
//! Nothing here can, so each says so.

use std::ffi::{c_char, c_void};

use aureliaworks_abi::{API_CALL_INVALID, Slot, SteamApiCall, family};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::pack::Packed;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const GAME_STATS_SESSION: i32 = 2001;
    pub const GAME_STATS_CLOSED: i32 = 2002;
    pub const HTML_BROWSER_READY: i32 = 4501;
    pub const VIDEO_URL: i32 = 4611;
    pub const VIDEO_OPF: i32 = 4624;
    pub const GAME_PHASE_RECORDING: i32 = 6001;
    pub const EVENT_RECORDING: i32 = 6002;
}

/// `EResult` fail.
const FAIL: i32 = 2;
/// `k_EGameSearchErrorCode_Failed_Offline`.
const SEARCH_OFFLINE: i32 = 7;

/// Families only Valve's client serves.
const FAMILIES: &[&str] = &[
    "STEAMHTMLSURFACE_INTERFACE_VERSION_",
    "STEAMMUSIC_INTERFACE_VERSION",
    "STEAMMUSICREMOTE_INTERFACE_VERSION",
    "STEAMPARENTALSETTINGS_INTERFACE_VERSION",
    "STEAMREMOTEPLAY_INTERFACE_VERSION",
    "STEAMTIMELINE_INTERFACE_V",
    "STEAMTV_INTERFACE_V",
    "STEAMVIDEO_INTERFACE_V",
    "SteamGameStats",
    "SteamMatchGameSearch",
    "SteamStreamLauncher",
];

/// Whether zeros are the real answer.
pub fn is_client_only(version: &str) -> bool {
    FAMILIES.contains(&family(version))
}

/// Finishes a call that cannot work.
pub fn failed_call(this: *const Iface, callback: i32, data: &[u8]) -> SteamApiCall {
    let (pipe, _) = pipe_user(this);
    let mut s = state();
    let call = s.start_call(pipe);
    if call != API_CALL_INVALID {
        s.finish_call(call, callback, data, true);
    }
    call
}

extern "C" fn no_op(_this: *mut Iface) {}

extern "C" fn deny(_this: *mut Iface) -> bool {
    false
}

/// Games waiting for 4501 move on.
extern "C" fn create_browser(
    this: *mut Iface,
    _agent: *const c_char,
    _css: *const c_char,
) -> SteamApiCall {
    guard("CreateBrowser", API_CALL_INVALID, || {
        failed_call(this, cb::HTML_BROWSER_READY, &Packed::new().u32(0).finish())
    })
}

/// No clip was ever recorded.
extern "C" fn phase_recording(this: *mut Iface, id: *const c_char) -> SteamApiCall {
    guard("DoesGamePhaseRecordingExist", API_CALL_INVALID, || {
        // SAFETY: caller passes C string.
        let id = unsafe { iface::c_str(id) }.unwrap_or_default();
        let len = id.len().min(63);
        let data = Packed::new()
            .bytes(&id.as_bytes()[..len], 64)
            .u64(0)
            .u64(0)
            .u32(0)
            .u32(0)
            .finish();
        answered(this, cb::GAME_PHASE_RECORDING, &data)
    })
}

extern "C" fn event_recording(this: *mut Iface, event: u64) -> SteamApiCall {
    guard("DoesEventRecordingExist", API_CALL_INVALID, || {
        let data = Packed::new().u64(event).bool(false).finish();
        answered(this, cb::EVENT_RECORDING, &data)
    })
}

/// A truthful "no" that succeeded.
fn answered(this: *const Iface, callback: i32, data: &[u8]) -> SteamApiCall {
    let (pipe, _) = pipe_user(this);
    let mut s = state();
    let call = s.start_call(pipe);
    if call != API_CALL_INVALID {
        s.finish_call(call, callback, data, false);
    }
    call
}

extern "C" fn get_video_url(this: *mut Iface, app: u32) {
    guard("GetVideoURL", (), || {
        let data = Packed::new().i32(FAIL).u32(app).bytes(&[], 256).finish();
        state().post_callback(pipe_user(this).0, cb::VIDEO_URL, &data);
    })
}

extern "C" fn get_opf_settings(this: *mut Iface, app: u32) {
    guard("GetOPFSettings", (), || {
        let data = Packed::new().i32(FAIL).u32(app).finish();
        state().post_callback(pipe_user(this).0, cb::VIDEO_OPF, &data);
    })
}

extern "C" fn is_broadcasting(_this: *mut Iface, viewers: *mut i32) -> bool {
    if !viewers.is_null() {
        // SAFETY: caller passes writable int.
        unsafe { *viewers = 0 };
    }
    false
}

extern "C" fn game_stats_session(
    this: *mut Iface,
    _kind: i8,
    _account: u64,
    _app: i32,
    _started: u32,
) -> SteamApiCall {
    guard("GetNewSession", API_CALL_INVALID, || {
        let data = Packed::new().u64(0).i32(FAIL).bool(false).bool(false);
        failed_call(this, cb::GAME_STATS_SESSION, &data.finish())
    })
}

extern "C" fn game_stats_end(
    this: *mut Iface,
    session: u64,
    _ended: u32,
    _reason: i32,
) -> SteamApiCall {
    guard("EndSession", API_CALL_INVALID, || {
        let data = Packed::new().u64(session).i32(FAIL).finish();
        failed_call(this, cb::GAME_STATS_CLOSED, &data)
    })
}

extern "C" fn result_fail(_this: *mut Iface) -> i32 {
    FAIL
}

extern "C" fn search_offline(_this: *mut Iface) -> i32 {
    SEARCH_OFFLINE
}

/// Only "installed app" unknown answers.
extern "C" fn app_list_unknown(_this: *mut Iface, _app: u32, out: *mut c_void, max: i32) -> i32 {
    if !out.is_null() && max > 0 {
        // SAFETY: caller passes `max` bytes.
        unsafe { out.cast::<u8>().write(0) };
    }
    -1
}

/// Explicit answers; the rest is zero.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let slot = match (family(version), name) {
        ("STEAMHTMLSURFACE_INTERFACE_VERSION_", "Destructor" | "DeletingDestructor") => {
            no_op as Slot
        }
        // False tells games to skip it.
        ("STEAMHTMLSURFACE_INTERFACE_VERSION_", "Init" | "Shutdown") => deny as Slot,
        ("STEAMHTMLSURFACE_INTERFACE_VERSION_", "CreateBrowser") => create_browser as Slot,
        ("STEAMTIMELINE_INTERFACE_V", "DoesGamePhaseRecordingExist") => phase_recording as Slot,
        ("STEAMTIMELINE_INTERFACE_V", "DoesEventRecordingExist") => event_recording as Slot,
        ("STEAMVIDEO_INTERFACE_V", "GetVideoURL") => get_video_url as Slot,
        ("STEAMVIDEO_INTERFACE_V", "GetOPFSettings") => get_opf_settings as Slot,
        ("STEAMVIDEO_INTERFACE_V", "IsBroadcasting") => is_broadcasting as Slot,
        ("SteamGameStats", "GetNewSession") => game_stats_session as Slot,
        ("SteamGameStats", "EndSession") => game_stats_end as Slot,
        ("SteamGameStats", _) => result_fail as Slot,
        ("SteamMatchGameSearch", _) => search_offline as Slot,
        ("STEAMAPPLIST_INTERFACE_VERSION", "GetAppName" | "GetAppInstallDir") => {
            app_list_unknown as Slot
        }
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "client_only_tests.rs"]
mod tests;
