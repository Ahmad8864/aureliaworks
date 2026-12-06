//! Modern `SteamAPI_Init` interface fetches.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CString, c_char, c_int, c_void};

use common::*;

/// Valid SteamID for the welcome.
const SID: u64 = 76_561_197_960_287_930;

type GetUser = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void;
type GetUtils = unsafe extern "C" fn(*mut c_void, i32, *const c_char) -> *mut c_void;

/// SDK 1.5x accessors; true: user 0.
const ACCESSORS: &[(&str, bool)] = &[
    ("SteamUtils010", true),
    ("SteamUser021", false),
    ("SteamFriends017", false),
    ("SteamMatchMaking009", false),
    ("SteamMatchMakingServers002", false),
    ("SteamMatchGameSearch001", false),
    ("SteamParties002", false),
    ("STEAMUSERSTATS_INTERFACE_VERSION012", false),
    ("STEAMAPPS_INTERFACE_VERSION008", false),
    ("SteamNetworking006", false),
    ("STEAMREMOTESTORAGE_INTERFACE_VERSION016", false),
    ("STEAMSCREENSHOTS_INTERFACE_VERSION003", false),
    ("STEAMHTTP_INTERFACE_VERSION003", false),
    ("SteamController008", false),
    ("SteamInput002", false),
    ("STEAMUGC_INTERFACE_VERSION015", false),
    ("STEAMAPPLIST_INTERFACE_VERSION001", false),
    ("STEAMMUSIC_INTERFACE_VERSION001", false),
    ("STEAMMUSICREMOTE_INTERFACE_VERSION001", false),
    ("STEAMHTMLSURFACE_INTERFACE_VERSION_005", false),
    ("STEAMINVENTORY_INTERFACE_V003", false),
    ("STEAMVIDEO_INTERFACE_V002", false),
    ("STEAMPARENTALSETTINGS_INTERFACE_VERSION001", false),
    ("STEAMREMOTEPLAY_INTERFACE_VERSION001", false),
    #[cfg(all(feature = "networking", target_arch = "x86_64"))]
    ("SteamNetworkingUtils004", true),
    #[cfg(all(feature = "networking", target_arch = "x86_64"))]
    ("SteamNetworkingSockets012", false),
    #[cfg(all(feature = "networking", target_arch = "x86_64"))]
    ("SteamNetworkingMessages002", false),
];

#[test]
fn steam_api_init_sequence_gets_every_interface() {
    let log = std::env::temp_dir().join(format!("aurelia-sw-init-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let socket = std::env::temp_dir().join(format!("aurelia-sw-init-{}.sock", std::process::id()));
    fake_daemon_answering(&socket, ipc::welcome::OK, SID, |_, _, _| {
        (ipc::status::UNSUPPORTED, Vec::new())
    });
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var("AURELIAWORKS_LOG", &log);
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");

    // SteamAPI_Init: client, pipe, user.
    let version = CString::new("SteamClient020").unwrap();
    let mut rc: c_int = -1;
    let this = unsafe { create(version.as_ptr(), &mut rc) };
    assert!(!this.is_null());
    let client = Object {
        this,
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(pipe > 0 && user > 0);

    // Init's own checks.
    let user_v = CString::new("SteamUser021").unwrap();
    let get_user = client.slot::<GetUser>("GetISteamUser");
    assert!(!unsafe { get_user(this, user, pipe, user_v.as_ptr()) }.is_null());
    let utils_v = CString::new("SteamUtils010").unwrap();
    let get_utils = client.slot::<GetUtils>("GetISteamUtils");
    assert!(!unsafe { get_utils(this, pipe, utils_v.as_ptr()) }.is_null());

    // Accessors: FindOrCreateUserInterface.
    let generic = client.slot::<GetUser>("GetISteamGenericInterface");
    for (version, pipe_level) in ACCESSORS {
        let v = CString::new(*version).unwrap();
        let handle = if *pipe_level { 0 } else { user };
        let obj = unsafe { generic(this, handle, pipe, v.as_ptr()) };
        assert!(!obj.is_null(), "{version} with user {handle}");
    }
    // Per-user interfaces need a user.
    let apps_v = CString::new("STEAMAPPS_INTERFACE_VERSION008").unwrap();
    assert!(unsafe { generic(this, 0, pipe, apps_v.as_ptr()) }.is_null());

    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(text.matches("refused").count(), 1, "{text}");
    assert!(
        text.contains("refused STEAMAPPS_INTERFACE_VERSION008: user 0"),
        "{text}"
    );
    assert!(unsafe { client.slot::<ReleasePipe>("BReleaseSteamPipe")(this, pipe) });
    let _ = std::fs::remove_file(&log);
    let _ = std::fs::remove_file(&socket);
}
