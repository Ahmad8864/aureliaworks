//! `ISteamClient` methods.

use std::ffi::{c_char, c_void};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::guard::guard;
use crate::iface::{self, Iface};
use crate::state::state;
use crate::{ipc, log, networking};

extern "C" fn create_steam_pipe(_this: *mut Iface) -> HSteamPipe {
    guard("CreateSteamPipe", 0, || state().create_pipe())
}

extern "C" fn release_steam_pipe(_this: *mut Iface, pipe: HSteamPipe) -> bool {
    guard("BReleaseSteamPipe", false, || {
        crate::game_server::released(pipe);
        let released = state().release_pipe(pipe);
        // Last pipe ends the launch.
        if released && state().pipe_count() == 0 {
            ipc::disconnect();
        }
        released
    })
}

extern "C" fn connect_to_global_user(_this: *mut Iface, pipe: HSteamPipe) -> HSteamUser {
    guard("ConnectToGlobalUser", 0, || {
        if !state().has_pipe(pipe) {
            return 0;
        }
        // No daemon session, no user.
        let daemon = match ipc::ensure_connected() {
            Ok(daemon) => daemon,
            Err(e) => {
                log::line(&format!("ConnectToGlobalUser failed: {e}"));
                return 0;
            }
        };
        let user = state().connect_user(pipe);
        if daemon.started_offline() {
            crate::session_link::started_offline(pipe);
        }
        user
    })
}

/// Users a process may create itself.
mod account_type {
    pub const GAME_SERVER: i32 = 3;
    pub const ANON_GAME_SERVER: i32 = 4;
}

/// How game servers get their pipe.
extern "C" fn create_local_user(_this: *mut Iface, pipe: *mut HSteamPipe, kind: i32) -> HSteamUser {
    guard("CreateLocalUser", 0, || {
        if pipe.is_null() {
            return 0;
        }
        if !matches!(
            kind,
            account_type::GAME_SERVER | account_type::ANON_GAME_SERVER
        ) {
            log::line(&format!("CreateLocalUser refused: account type {kind}"));
            return 0;
        }
        if let Err(e) = ipc::ensure_connected() {
            log::line(&format!("CreateLocalUser failed: {e}"));
            return 0;
        }
        let mut st = state();
        // SAFETY: checked; caller's pipe variable.
        let given = unsafe { pipe.read_unaligned() };
        if given != 0 {
            return st.connect_server(given);
        }
        let created = st.create_pipe();
        // SAFETY: as above.
        unsafe { pipe.write_unaligned(created) };
        st.connect_server(created)
    })
}

extern "C" fn set_local_ip_binding(_this: *mut Iface, _ip: *const c_void, _port: u16) {}

extern "C" fn release_user(_this: *mut Iface, pipe: HSteamPipe, user: HSteamUser) {
    guard("ReleaseUser", (), || state().release_user(pipe, user))
}

/// SDK fetches these with user 0.
pub fn is_pipe_level(version: &str) -> bool {
    matches!(
        aureliaworks_abi::family(version),
        "SteamUtils" | "SteamNetworkingUtils"
    )
}

/// Shared by every `GetISteam*` getter.
extern "C" fn get_interface(
    _this: *mut Iface,
    user: HSteamUser,
    pipe: HSteamPipe,
    version: *const c_char,
) -> *mut c_void {
    guard("GetISteamInterface", std::ptr::null_mut(), || {
        // SAFETY: caller passes C string.
        let Some(version) = (unsafe { iface::c_str(version) }) else {
            return std::ptr::null_mut();
        };
        let pipe_wide = user == 0 && is_pipe_level(&version) && state().has_pipe(pipe);
        if !pipe_wide && !state().has_user(pipe, user) {
            log::line(&format!(
                "refused {version}: user {user} not on pipe {pipe}"
            ));
            return std::ptr::null_mut();
        }
        let Some(version) = iface::resolve(&version) else {
            return std::ptr::null_mut();
        };
        if networking::serves(version) {
            return networking::object(version, pipe, user);
        }
        iface::object(version, pipe, user)
    })
}

extern "C" fn get_isteam_utils(
    _this: *mut Iface,
    pipe: HSteamPipe,
    version: *const c_char,
) -> *mut c_void {
    guard("GetISteamUtils", std::ptr::null_mut(), || {
        // SAFETY: caller passes C string.
        let Some(version) = (unsafe { iface::c_str(version) }) else {
            return std::ptr::null_mut();
        };
        if !state().has_pipe(pipe) {
            log::line(&format!("refused {version}: unknown pipe {pipe}"));
            return std::ptr::null_mut();
        }
        if networking::serves(&version) {
            return networking::object(&version, pipe, 0);
        }
        iface::object(&version, pipe, 0)
    })
}

extern "C" fn no_op(_this: *mut Iface) {}

extern "C" fn ignore_ptr(_this: *mut Iface, _ptr: *const c_void) {}

extern "C" fn ipc_call_count(_this: *mut Iface) -> u32 {
    0
}

extern "C" fn shutdown_if_all_pipes_closed(_this: *mut Iface) -> bool {
    guard("BShutdownIfAllPipesClosed", false, || {
        state().pipe_count() == 0
    })
}

/// Implemented client slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "CreateSteamPipe" => create_steam_pipe as Slot,
        "BReleaseSteamPipe" => release_steam_pipe as Slot,
        "ConnectToGlobalUser" => connect_to_global_user as Slot,
        "CreateLocalUser" => create_local_user as Slot,
        "SetLocalIPBinding" => set_local_ip_binding as Slot,
        "ReleaseUser" => release_user as Slot,
        "GetISteamUtils" => get_isteam_utils as Slot,
        "GetISteamPS3OverlayRender" => return None,
        n if n.starts_with("GetISteam") || n == "DEPRECATED_GetISteamUnifiedMessages" => {
            get_interface as Slot
        }
        "RunFrame" | "DestroyAllInterfaces" => no_op as Slot,
        "GetIPCCallCount" => ipc_call_count as Slot,
        "SetWarningMessageHook"
        | "DEPRECATED_Set_SteamAPI_CPostAPIResultInProcess"
        | "DEPRECATED_Remove_SteamAPI_CPostAPIResultInProcess"
        | "Set_SteamAPI_CPostAPIResultInProcess"
        | "Remove_SteamAPI_CPostAPIResultInProcess"
        | "Set_SteamAPI_CCheckCallbackRegisteredInProcess" => ignore_ptr as Slot,
        "BShutdownIfAllPipesClosed" => shutdown_if_all_pipes_closed as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureliaworks_abi::{client_versions, slots};

    #[test]
    fn pipe_and_interface_slots_exist_in_every_version() {
        for version in client_versions() {
            let names = slots(version).unwrap();
            for needed in [
                "CreateSteamPipe",
                "BReleaseSteamPipe",
                "ConnectToGlobalUser",
                "ReleaseUser",
                "GetISteamUser",
                "GetISteamUtils",
                "GetISteamApps",
            ] {
                assert!(names.contains(&needed), "{version} lacks {needed}");
            }
        }
    }

    #[test]
    fn only_utils_are_pipe_level() {
        for v in ["SteamUtils010", "SteamUtils005", "SteamNetworkingUtils004"] {
            assert!(is_pipe_level(v), "{v}");
        }
        for v in [
            "SteamUser021",
            "STEAMAPPS_INTERFACE_VERSION008",
            "SteamFriends017",
        ] {
            assert!(!is_pipe_level(v), "{v}");
        }
    }

    #[test]
    fn user_zero_gets_pipe_level_only() {
        let pipe = state().create_pipe();
        let ask = |user, pipe, v: &std::ffi::CStr| {
            get_interface(std::ptr::null_mut(), user, pipe, v.as_ptr())
        };
        assert!(!ask(0, pipe, c"SteamUtils010").is_null());
        assert!(ask(0, pipe, c"SteamUser021").is_null());
        assert!(ask(0, pipe, c"STEAMAPPS_INTERFACE_VERSION008").is_null());
        // A pipe is still required.
        assert!(ask(0, pipe + 1000, c"SteamUtils010").is_null());
        // Same object as GetISteamUtils.
        let direct = get_isteam_utils(std::ptr::null_mut(), pipe, c"SteamUtils010".as_ptr());
        assert_eq!(direct, ask(0, pipe, c"SteamUtils010"));
        state().release_pipe(pipe);
    }

    #[test]
    fn client_table_wires_methods() {
        let obj = iface::object("SteamClient023", 0, 0);
        let table = iface::vtable_of(obj);
        let names = slots("SteamClient023").unwrap();
        for (i, name) in names.iter().enumerate() {
            match method(name) {
                Some(slot) => assert_eq!(table[i], slot, "{name}"),
                None => assert!(!table[i].is_null(), "{name}"),
            }
        }
    }
}
