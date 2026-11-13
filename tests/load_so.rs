//! Loads the built .so like lsteamclient.

mod common;

use std::ffi::CString;

use aurelia_steamworks_abi::SteamApiCallCompleted;
use common::*;
use steamclient::ipc;

#[test]
fn loaded_so_serves_pipes_users_and_callbacks() {
    let log = std::env::temp_dir().join(format!("aurelia-steamworks-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let socket = std::env::temp_dir().join(format!("aurelia-sw-load-{}.sock", std::process::id()));
    fake_daemon(&socket, ipc::welcome::OK);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var("AURELIA_STEAMWORKS_LOG", &log);
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }

    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let get_cb: BGetCallback = lib.sym("Steam_BGetCallback");
    let free_cb: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let get_result: GetApiCallResult = lib.sym("Steam_GetAPICallResult");
    let is_known: IsKnown = lib.sym("Steam_IsKnownInterface");
    let notify: NotifyMissing = lib.sym("Steam_NotifyMissingInterface");
    let release_tls: ReleaseTls = lib.sym("Steam_ReleaseThreadLocalMemory");
    let post: PostCallback = lib.sym("AureliaSteamworks_TestPostCallback");
    let start: StartCall = lib.sym("AureliaSteamworks_TestStartCall");
    let finish: FinishCall = lib.sym("AureliaSteamworks_TestFinishCall");

    let version = CString::new("SteamClient020").unwrap();
    let mut rc = -1;
    let this = unsafe { create(version.as_ptr(), &mut rc) };
    assert!(!this.is_null());
    assert_eq!(rc, 0);
    let client = Object {
        this,
        version: "SteamClient020",
    };

    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    assert!(pipe > 0);
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(user > 0);

    let user_v = CString::new("SteamUser021").unwrap();
    let steam_user =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user, pipe, user_v.as_ptr()) };
    assert!(!steam_user.is_null());
    let bad =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user + 50, pipe, user_v.as_ptr()) };
    assert!(bad.is_null());
    let missing_v = CString::new("SteamUser999").unwrap();
    let missing =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user, pipe, missing_v.as_ptr()) };
    assert!(missing.is_null());

    let user_obj = Object {
        this: steam_user,
        version: "SteamUser021",
    };
    let logged_on = unsafe { user_obj.slot::<AnyCall>("BLoggedOn")(steam_user) };
    assert_eq!(logged_on, 0, "stubs fail closed");

    assert!(next(get_cb, pipe).is_none());
    let payload = [1u8, 2, 3, 4];
    assert!(unsafe { post(pipe, 101, payload.as_ptr(), 4) });
    let msg = next(get_cb, pipe).expect("queued callback");
    assert_eq!(
        ({ msg.user }, { msg.callback }, { msg.param_size }),
        (user, 101, 4)
    );
    assert_eq!(
        unsafe { std::slice::from_raw_parts(msg.param, 4) },
        &payload
    );
    unsafe { free_cb(pipe) };
    assert!(next(get_cb, pipe).is_none());

    let call = unsafe { start(pipe) };
    assert_ne!(call, 0);
    let result = [7u8; 8];
    assert!(unsafe { finish(call, 1234, result.as_ptr(), 8, false) });
    let msg = next(get_cb, pipe).expect("completion callback");
    assert_eq!({ msg.callback }, SteamApiCallCompleted::ID);
    let done = unsafe { std::slice::from_raw_parts(msg.param, 16) };
    assert_eq!(&done[..8], &call.to_ne_bytes());
    unsafe { free_cb(pipe) };

    let utils_v = CString::new("SteamUtils010").unwrap();
    let utils = unsafe { client.slot::<GetUtils>("GetISteamUtils")(this, pipe, utils_v.as_ptr()) };
    assert!(!utils.is_null());

    let mut out = [0u8; 8];
    let mut failed = true;
    let got = unsafe { get_result(pipe, call, out.as_mut_ptr().cast(), 8, 1234, &mut failed) };
    assert!(got);
    assert!(!failed);
    assert_eq!(out, result);

    let known = CString::new("SteamFriends017").unwrap();
    assert!(unsafe { is_known(known.as_ptr()) });
    let unknown = CString::new("SteamNothing001").unwrap();
    assert!(!unsafe { is_known(unknown.as_ptr()) });
    unsafe { notify(pipe, unknown.as_ptr()) };
    unsafe { release_tls(false) };

    unsafe { client.slot::<ReleaseUser>("ReleaseUser")(this, pipe, user) };
    assert!(unsafe { client.slot::<ReleasePipe>("BReleaseSteamPipe")(this, pipe) });
    assert!(!unsafe { client.slot::<ReleasePipe>("BReleaseSteamPipe")(this, pipe) });

    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("unimplemented: SteamUser021::BLoggedOn"),
        "{text}"
    );
    assert!(text.contains("missing interface: SteamUser999"), "{text}");
    assert!(
        text.contains("missing interface: SteamNothing001"),
        "{text}"
    );
    assert!(
        text.contains("game reports missing interface: SteamNothing001"),
        "{text}"
    );
    assert!(text.contains("connected to daemon for app 480"), "{text}");
    let _ = std::fs::remove_file(&log);
    let _ = std::fs::remove_file(&socket);
}
